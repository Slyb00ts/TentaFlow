// ===== File: events/store.rs - the run timeline: kinds, payloads and the writer =====
//
// Everything a run's UI shows about timing is a DIFFERENCE BETWEEN EVENTS in
// this log (§2.7): TTFT is `request_started` → `first_token`, decoding is
// `first_token` → `assistant_message`, a tool's duration is `tool_call` →
// `tool_result` paired by `call_id`. `flow_executions` and `agent_runs` stay as
// projections - cheap indexes over the same facts - and when they disagree with
// the timeline, the timeline wins (§2.4.3).
//
// Three properties are enforced here rather than left to callers.
//
// **One writer allocates `seq`.** It is taken as `MAX(seq) + 1` INSIDE the
// insert transaction, and the two halves of invariant 2 do different jobs.
// The IMMEDIATE transaction is what makes concurrent writers safe: they QUEUE
// on the busy handler and each comes out with a `seq` of its own, so nothing is
// refused and nothing interleaves. `PRIMARY KEY (run_id, seq)` is the backstop
// for a writer that allocated OUTSIDE its transaction - its snapshot is fresh,
// SQLite has nothing to complain about, and only the constraint stops it from
// filing a second row under a `seq` that is already taken.
//
// **A retry is a no-op, not a duplicate and not an error.** The caller's
// `idempotency_key` is probed first and an existing row comes back as
// `duplicate`. A crash between "the effect happened" and "the event was
// written" therefore resolves by simply writing the event again (§2.4.2).
//
// **Redaction happens before the write** (invariant 3), through
// `code_studio::redact` - the scrubber that already governs every audited
// string in this crate. There is deliberately no second redactor and no
// function here that accepts an environment map: env blocks carry tickets and
// provider keys in bulk and are never logged at all, redacted or not.
//
// **A security-relevant event and its audit copy are ONE transaction** (§2.8).
// If the outbox insert fails the event does not exist either, which is the
// correct direction: an unaudited security event is worse than a retried one.

use std::collections::BTreeMap;

use anyhow::{anyhow, Result};
use rusqlite::{OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use crate::auth::actor::ActorKind;
use crate::code_studio::redact;
use crate::db::DbPool;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin, FlowRequestMeta};

/// Largest page ANY reader of `run_events` will return, whatever the caller
/// asks for - `read_run` and the browse query share it, so no entry point can
/// turn a page request into a full dump of the log.
pub const MAX_READ_LIMIT: usize = 1000;

/// Kind of a timeline entry (§2.3). DERIVED from the payload rather than
/// supplied next to it, so the column and the body can never contradict each
/// other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    RequestStarted,
    FirstToken,
    AssistantMessage,
    ToolCall,
    ToolResult,
    StepStart,
    StepEnd,
    TurnStart,
    TurnEnd,
    Error,
    StepIo,
    RequestFinished,
}

impl EventKind {
    /// Stable wire spelling - persisted in `run_events.kind` and rendered by
    /// the UI. Kept identical to the serde tag of the matching payload variant.
    pub fn slug(self) -> &'static str {
        match self {
            EventKind::RequestStarted => "request_started",
            EventKind::FirstToken => "first_token",
            EventKind::AssistantMessage => "assistant_message",
            EventKind::ToolCall => "tool_call",
            EventKind::ToolResult => "tool_result",
            EventKind::StepStart => "step_start",
            EventKind::StepEnd => "step_end",
            EventKind::TurnStart => "turn_start",
            EventKind::TurnEnd => "turn_end",
            EventKind::Error => "error",
            EventKind::StepIo => "step_io",
            EventKind::RequestFinished => "request_finished",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        let kind = match slug {
            "request_started" => EventKind::RequestStarted,
            "first_token" => EventKind::FirstToken,
            "assistant_message" => EventKind::AssistantMessage,
            "tool_call" => EventKind::ToolCall,
            "tool_result" => EventKind::ToolResult,
            "step_start" => EventKind::StepStart,
            "step_end" => EventKind::StepEnd,
            "turn_start" => EventKind::TurnStart,
            "turn_end" => EventKind::TurnEnd,
            "error" => EventKind::Error,
            "step_io" => EventKind::StepIo,
            "request_finished" => EventKind::RequestFinished,
            _ => return None,
        };
        Some(kind)
    }
}

/// Coordinates of the bus record that triggered a run: where to find it in the
/// TentaBus preview. Coordinates only, never the record's content (TB-02.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusRecordRef {
    /// The TentaBus instance the record lives on: a coordinate like the rest,
    /// needed to open the right preview when several instances are enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    pub topic: String,
    pub partition: u32,
    pub offset: u64,
}

/// Body of one timeline entry, stored as `payload_json`.
///
/// Internally tagged with the same `kind` spelling as the column: the row stays
/// self-describing for a reader holding only the JSON, and the tag cannot drift
/// from the column because both come from the variant.
///
/// Fields that the schema already carries as columns - `call_id`, `node_id`,
/// `session_id` - are NOT repeated here. `tool` is named `name` because §2.7's
/// tool-duration query reads it as `payload_json ->> '$.name'`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventPayload {
    /// Opens a run. This is the accountability record of "who asked what, from
    /// where" and the only kind mirrored into `audit_log`.
    RequestStarted {
        model: Option<String>,
        flow_id: Option<String>,
        service_type: Option<String>,
        modality: Option<String>,
        /// The record that triggered a bus-origin run. Absent for every other
        /// origin and for a reactor batch (no single triggering record).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bus_source: Option<BusRecordRef>,
    },
    /// First NON-EMPTY delta of a streaming node (§2.6). Carries no body: its
    /// whole content is the instant it happened, and `at_ms` already holds it.
    FirstToken {},
    AssistantMessage {
        /// The model's answer, or the reason it is not here. Never a bare
        /// string: the body is stored only for an organisation that asked for
        /// it, and an omission has to READ as an omission (invariant 6).
        body: ResponseBody,
        /// Absent when the engine reported none - a missing count is a gap in
        /// the log, never a fabricated zero (invariant 6).
        tokens: Option<u64>,
    },
    ToolCall {
        name: String,
        arguments: BTreeMap<String, String>,
    },
    ToolResult {
        ok: bool,
        summary: String,
    },
    StepStart {
        step: String,
    },
    StepEnd {
        step: String,
        status: String,
    },
    TurnStart {
        turn: u32,
    },
    TurnEnd {
        turn: u32,
        status: String,
    },
    Error {
        stage: String,
        message: String,
    },
    /// What the step it follows received and returned, zstd-compressed and
    /// base64-encoded in `z` (see `events::step_io`). The sizes stay in the
    /// clear so a list can show them without unpacking anything.
    StepIo {
        z: String,
        input_bytes: u64,
        output_bytes: u64,
        truncated: bool,
        /// For a `llm` step: the model name the flow asked for (often an
        /// alias), the model the backend says it served, and the tokens spent.
        /// Kept beside `z` so a list can show them without unpacking anything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        served_model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completion_tokens: Option<u64>,
    },
    /// Closes a run: the one row that says the request is over, for every
    /// origin and whether or not an LLM was called. It carries no content, only
    /// the outcome and timing; ids (run, correlation, org) are the row's own
    /// columns. Written once per top-level run, so a bus-origin run needs no
    /// special case: there is nothing in it to withhold.
    ///
    /// `status` is `completed`, `failed` or `cancelled` and is minted by the
    /// engine, never taken from a node's own text. `duration_ms` is the
    /// difference between this row's `at_ms` and the run's `request_started`
    /// row (invariant 5); absent when that opening row was never written.
    RequestFinished {
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
}

/// The body half of an `assistant_message` row: either the answer, or a named
/// reason the answer is not stored.
///
/// One field, two variants, so the two states cannot both be half-set. Serde
/// writes them as `{"text":"..."}` and `{"omitted":"not_enabled"}`, which is
/// what makes the omission VISIBLE to a reader - an empty string would be
/// indistinguishable from a model that answered with nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseBody {
    /// The response as the model produced it, redacted like every other free
    /// text in the log.
    Text(String),
    /// The response was NOT written to disk, and why.
    Omitted(BodyOmission),
}

impl ResponseBody {
    /// The stored answer, or `None` when the body was omitted. A reader that
    /// wants the reason matches on the enum instead.
    pub fn text(&self) -> Option<&str> {
        match self {
            ResponseBody::Text(text) => Some(text),
            ResponseBody::Omitted(_) => None,
        }
    }
}

/// Why an assistant response body is absent from a row.
///
/// `NotEnabled` and `NoOrganisation` belong to the retired per-organisation
/// opt-in and are no longer written; rows written under it still read back.
/// `NotCarried` is what a Bus run (which keeps no content) and an event that
/// never held the text read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyOmission {
    /// Retired: the run's organisation had not opted in. Kept so older rows read.
    NotEnabled,
    /// Retired: the run named no organisation, so no opt-in could apply. Kept so
    /// older rows read.
    NoOrganisation,
    /// The event this row was translated from did not carry the answer. The
    /// engine's progress stream announces that a streaming node FINISHED, never
    /// what it produced, so a row built from it can say when the message
    /// completed and nothing about what it said (§2.6). Storing an empty string
    /// instead would read as a model that answered with nothing (invariant 6).
    NotCarried,
}

/// Decides whether an assistant response body goes to disk: every AI run keeps
/// its answer, whatever the organisation, because the event log is where an AI
/// run is audited in full. The one exception is a Bus run, whose handlers see
/// records the publisher's field policies may hide (medical data): it keeps the
/// timeline and no content, so a body that reaches the writer for one is
/// dropped here as well, whatever the caller meant.
fn resolve_response_body(origin: FlowOrigin, body: ResponseBody) -> ResponseBody {
    match (origin, body) {
        (FlowOrigin::Bus, ResponseBody::Text(_)) => ResponseBody::Omitted(BodyOmission::NotCarried),
        (_, body) => body,
    }
}

impl EventPayload {
    pub fn kind(&self) -> EventKind {
        match self {
            EventPayload::RequestStarted { .. } => EventKind::RequestStarted,
            EventPayload::FirstToken {} => EventKind::FirstToken,
            EventPayload::AssistantMessage { .. } => EventKind::AssistantMessage,
            EventPayload::ToolCall { .. } => EventKind::ToolCall,
            EventPayload::ToolResult { .. } => EventKind::ToolResult,
            EventPayload::StepStart { .. } => EventKind::StepStart,
            EventPayload::StepEnd { .. } => EventKind::StepEnd,
            EventPayload::TurnStart { .. } => EventKind::TurnStart,
            EventPayload::TurnEnd { .. } => EventKind::TurnEnd,
            EventPayload::Error { .. } => EventKind::Error,
            EventPayload::StepIo { .. } => EventKind::StepIo,
            EventPayload::RequestFinished { .. } => EventKind::RequestFinished,
        }
    }

    /// Which entries are mirrored into the main database's `audit_log` (§2.8).
    ///
    /// Only the opening of a run. That row answers the accountability question
    /// - which actor, from which origin, against which model - and carries the
    /// `correlation_id` that turns an audit entry into a link back to this
    /// point on the timeline (the column migration v129 added for exactly that).
    /// The rest of the log is DIAGNOSTIC: mirroring every token and tool result
    /// would multiply the hash-chained audit log by the traffic of the node
    /// while adding nothing an investigator cannot reach through the link.
    /// `write_event` skips the mirror for runs of origin `bus` (one run per
    /// record would flood the audit trail).
    pub fn security_relevant(&self) -> bool {
        matches!(self, EventPayload::RequestStarted { .. })
    }

    /// Runs every free-text field through the scrubber. Called by the writer,
    /// so redaction is a property of the write path and not of caller
    /// discipline (invariant 3).
    ///
    /// Free text is everything a caller can put a credential into: a message,
    /// a tool argument, a result summary, an error message, and the `status`
    /// strings, which the engine copies from a node's own outcome. Left alone
    /// are the fields that cannot carry one - `ok`, `turn` and the `kind` tag -
    /// and the server-minted labels `step`, `stage`, `name` and the
    /// `RequestStarted` descriptors: scrubbing those would only add ways for a
    /// rule to eat a value the log exists to show.
    pub fn redacted(self) -> Self {
        match self {
            EventPayload::AssistantMessage { body, tokens } => EventPayload::AssistantMessage {
                body: match body {
                    ResponseBody::Text(text) => ResponseBody::Text(redact::redact_text(&text)),
                    omitted @ ResponseBody::Omitted(_) => omitted,
                },
                tokens,
            },
            EventPayload::ToolCall { name, arguments } => EventPayload::ToolCall {
                name,
                arguments: arguments
                    .into_iter()
                    .map(|(key, value)| (key, redact::redact_text(&value)))
                    .collect(),
            },
            EventPayload::ToolResult { ok, summary } => EventPayload::ToolResult {
                ok,
                summary: redact::redact_text(&summary),
            },
            EventPayload::Error { stage, message } => EventPayload::Error {
                stage,
                message: redact::redact_text(&message),
            },
            EventPayload::StepEnd { step, status } => EventPayload::StepEnd {
                step,
                status: redact::redact_text(&status),
            },
            EventPayload::TurnEnd { turn, status } => EventPayload::TurnEnd {
                turn,
                status: redact::redact_text(&status),
            },
            // Listed one by one rather than caught by an `other => other` arm:
            // the arm that costs least to write is the one that would let a
            // variant added later carry free text past the scrubber without a
            // compiler error. Everything below has no field a credential fits
            // in - server-minted labels, a turn number, or no body at all.
            payload @ (EventPayload::RequestStarted { .. }
            | EventPayload::FirstToken {}
            | EventPayload::StepStart { .. }
            | EventPayload::StepIo { .. }
            | EventPayload::RequestFinished { .. }
            | EventPayload::TurnStart { .. }) => payload,
        }
    }
}

/// What a caller hands to `append`.
///
/// `origin` and the actor are typed and come from a [`FlowActor`] built by an
/// entry point after authorization - never from `envelope.meta`, which every
/// node including a WASM addon block can rewrite (invariant 1).
#[derive(Debug, Clone)]
pub struct RunEvent {
    /// Identity of the run, and the sequence space `seq` is allocated in.
    pub run_id: String,
    pub at_ms: i64,
    pub origin: FlowOrigin,
    pub actor_kind: ActorKind,
    pub actor_id: Option<String>,
    /// The user behind an API key; `None` marks a service key with no binding,
    /// which the UI shows explicitly rather than as an empty field.
    pub actor_user_id: Option<String>,
    pub correlation_id: Option<String>,
    pub session_id: Option<String>,
    /// Flow node that produced the entry (§2.6 `FirstToken { node_id }`), not a
    /// mesh node.
    pub node_id: Option<String>,
    /// Pairs a `tool_call` with its `tool_result`. Matching by tool NAME broke
    /// once tools started running in parallel.
    pub call_id: Option<String>,
    /// Stable identity of this write; `None` opts out of deduplication, which
    /// is what an event with no natural key (a token, a message) wants.
    pub idempotency_key: Option<String>,
    /// Tenant this run belongs to. Stored on the timeline row AND carried into
    /// the audit copy: retention terms are resolved per organisation, so a row
    /// that cannot name its tenant cannot be purged on that tenant's term
    /// (§2.9). Server-minted like `origin` and the actor - it comes from
    /// `FlowRequestMeta.org_id`, which the entry points fill from
    /// `CallerContext.org_id` or from an already membership-checked project,
    /// never from `envelope.meta` (invariant 1).
    ///
    /// `None` means no organisation was minted for this run - a camera,
    /// scheduler or maintenance trigger. It is written as NULL and NOT
    /// substituted with the default tenant: a guessed owner is a fabricated
    /// fact (invariant 6).
    pub org_id: Option<String>,
    pub payload: EventPayload,
}

impl RunEvent {
    pub fn new(
        run_id: impl Into<String>,
        at_ms: i64,
        origin: FlowOrigin,
        actor: &FlowActor,
        payload: EventPayload,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            at_ms,
            origin,
            actor_kind: actor.kind(),
            actor_id: actor.id().map(str::to_string),
            actor_user_id: actor.user_id().map(str::to_string),
            correlation_id: None,
            session_id: None,
            node_id: None,
            call_id: None,
            idempotency_key: None,
            org_id: None,
            payload,
        }
    }

    /// Builds an event from the provenance an entry point already stamped onto
    /// the request. This is the constructor the progress sink uses: it copies
    /// the stamp rather than re-deriving it, so there is no second place where
    /// an origin could be invented.
    pub fn from_meta(meta: &FlowRequestMeta, at_ms: i64, payload: EventPayload) -> Self {
        Self {
            run_id: meta.request_id.clone(),
            at_ms,
            origin: meta.origin,
            actor_kind: meta.actor_kind,
            actor_id: meta.actor_id.clone(),
            actor_user_id: meta.actor_user_id.clone(),
            correlation_id: meta.correlation_id.clone(),
            session_id: meta.session_id.clone(),
            node_id: None,
            call_id: None,
            idempotency_key: None,
            org_id: meta.org_id.clone(),
            payload,
        }
    }

    pub fn with_node(mut self, node_id: impl Into<String>) -> Self {
        self.node_id = Some(node_id.into());
        self
    }

    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    pub fn with_correlation(mut self, correlation_id: impl Into<String>) -> Self {
        self.correlation_id = Some(correlation_id.into());
        self
    }

    pub fn with_session(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn with_org(mut self, org_id: impl Into<String>) -> Self {
        self.org_id = Some(org_id.into());
        self
    }
}

/// Result of an append. `duplicate` tells a caller that its retry hit an
/// already recorded event - not an error, and not a second entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendedEvent {
    pub seq: i64,
    pub duplicate: bool,
}

/// One row as stored, with its payload decoded back into the typed enum.
///
/// `origin` and `actor_kind` stay as the stored slugs: `FlowOrigin` and
/// `ActorKind` expose `as_str` but no inverse, and inventing a second mapping
/// here is exactly the parallel enum that must not exist. The typing that
/// matters is on the WRITE side, where a typo would otherwise reach the disk.
#[derive(Debug, Clone)]
pub struct StoredEvent {
    pub run_id: String,
    pub seq: i64,
    pub at_ms: i64,
    pub kind: EventKind,
    pub origin: String,
    pub actor_kind: String,
    pub actor_id: Option<String>,
    pub actor_user_id: Option<String>,
    /// Tenant the row belongs to; `None` = no organisation was minted for the
    /// run, which the browser shows as such rather than as a tenant.
    pub org_id: Option<String>,
    pub correlation_id: Option<String>,
    pub session_id: Option<String>,
    pub node_id: Option<String>,
    pub call_id: Option<String>,
    pub payload: EventPayload,
}

/// Body of an audit-outbox row: everything `audit_log` needs, carrying the
/// ALREADY REDACTED payload.
///
/// Self-contained on purpose - see the schema comment in `db.rs`. The audit
/// copy must survive the retention sweep that removes the event it came from,
/// so it may not reach back into `run_events` for anything.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEnvelope {
    pub run_id: String,
    pub seq: i64,
    pub kind: String,
    pub at_ms: i64,
    pub created_at: String,
    pub org_id: Option<String>,
    pub origin: String,
    pub actor_kind: String,
    pub actor_id: Option<String>,
    pub actor_user_id: Option<String>,
    pub correlation_id: Option<String>,
    pub session_id: Option<String>,
    pub payload: EventPayload,
}

/// Appends one event in its own transaction.
///
/// IMMEDIATE, not the default deferred: `seq` is read and then written, and a
/// deferred transaction that has already read cannot upgrade behind another
/// writer - it fails with `SQLITE_BUSY` that no busy-timeout can resolve. Under
/// IMMEDIATE two writers on two connections queue on the busy handler and come
/// out with distinct `seq`; neither is refused. The `PRIMARY KEY` stays the
/// backstop for any path that allocates `seq` outside its own transaction.
pub fn append(pool: &DbPool, event: RunEvent) -> Result<AppendedEvent> {
    let mut conn = pool.write().map_err(|e| anyhow!("events db write: {e}"))?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let appended = write_event(&tx, event)?;
    tx.commit()?;
    Ok(appended)
}

/// Appends one event inside a transaction the caller already owns, for the
/// callers whose state change and the event recording it must commit together
/// or not at all.
pub fn append_in_tx(tx: &Transaction<'_>, event: RunEvent) -> Result<AppendedEvent> {
    write_event(tx, event)
}

/// The one place a row is built, and therefore the one place the response-body
/// rule can be applied. It runs BEFORE the insert on purpose: a body filtered
/// at read time would already be on disk, which is what the Bus rule exists to
/// prevent.
fn write_event(tx: &Transaction<'_>, event: RunEvent) -> Result<AppendedEvent> {
    if let Some(key) = event.idempotency_key.as_deref() {
        if let Some(seq) = tx
            .query_row(
                "SELECT seq FROM run_events WHERE run_id = ?1 AND idempotency_key = ?2",
                rusqlite::params![event.run_id, key],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
        {
            return Ok(AppendedEvent {
                seq,
                duplicate: true,
            });
        }
    }

    // The event is recorded either way - the timeline still has to say that an
    // assistant message happened and when, which is what the decode-time metric
    // is a difference of. Only the BODY is subject to the Bus rule.
    let payload = match event.payload {
        EventPayload::AssistantMessage { body, tokens } => EventPayload::AssistantMessage {
            body: resolve_response_body(event.origin, body),
            tokens,
        },
        other => other,
    };
    let payload = payload.redacted();
    let kind = payload.kind();
    // A bus-origin run is not mirrored: a reactor starts one per record, the
    // publisher's own bus audit already exists, and the timeline row stays.
    let security_relevant = payload.security_relevant()
        && event.origin != crate::flow_engine::dispatcher::FlowOrigin::Bus;
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM run_events WHERE run_id = ?1",
        rusqlite::params![event.run_id],
        |row| row.get(0),
    )?;
    let payload_json = to_json(&payload)?;
    let origin = event.origin.as_str();
    let actor_kind = event.actor_kind.as_str();

    tx.execute(
        "INSERT INTO run_events \
          (run_id, seq, at_ms, kind, origin, actor_kind, actor_id, actor_user_id, \
           org_id, correlation_id, session_id, node_id, call_id, payload_json, \
           idempotency_key) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        rusqlite::params![
            event.run_id,
            seq,
            event.at_ms,
            kind.slug(),
            origin,
            actor_kind,
            event.actor_id,
            event.actor_user_id,
            event.org_id,
            event.correlation_id,
            event.session_id,
            event.node_id,
            event.call_id,
            payload_json,
            event.idempotency_key,
        ],
    )?;

    if security_relevant {
        let envelope = AuditEnvelope {
            run_id: event.run_id.clone(),
            seq,
            kind: kind.slug().to_string(),
            at_ms: event.at_ms,
            created_at: timestamp(),
            org_id: event.org_id.clone(),
            origin: origin.to_string(),
            actor_kind: actor_kind.to_string(),
            actor_id: event.actor_id.clone(),
            actor_user_id: event.actor_user_id.clone(),
            correlation_id: event.correlation_id.clone(),
            session_id: event.session_id.clone(),
            payload,
        };
        tx.execute(
            "INSERT INTO audit_outbox (run_id, seq, payload_json, created_at) \
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![event.run_id, seq, to_json(&envelope)?, envelope.created_at],
        )?;
    }

    Ok(AppendedEvent {
        seq,
        duplicate: false,
    })
}

/// The columns every reader of `run_events` selects, in the order
/// [`read_stored_row`] expects them. One constant so the browse query and the
/// per-run cursor cannot drift into different column orders - the kind of bug
/// that turns a `node_id` into a `call_id` silently.
pub(super) const STORED_COLUMNS: &str = "run_id, seq, at_ms, kind, origin, actor_kind, actor_id, \
     actor_user_id, org_id, correlation_id, session_id, node_id, call_id, payload_json";

/// Raw column tuple, before `kind` and `payload_json` are parsed.
///
/// Split from the parsing because `query_map` may only fail with a
/// `rusqlite::Error`, while an unreadable kind or payload is OUR error with our
/// message - and a row that cannot be parsed must name the run and seq it came
/// from, which is only knowable after the columns are read.
pub(super) type StoredRow = (
    String,
    i64,
    i64,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

pub(super) fn read_stored_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
        row.get(12)?,
        row.get(13)?,
    ))
}

/// Turns a raw row into a [`StoredEvent`], REFUSING a `kind` slug this build
/// does not know rather than guessing one. A stored value we cannot read is a
/// gap in the log, and a fallback would report it as some other kind of event.
pub(super) fn decode_stored_row(raw: StoredRow) -> Result<StoredEvent> {
    let (
        run_id,
        seq,
        at_ms,
        kind,
        origin,
        actor_kind,
        actor_id,
        actor_user_id,
        org_id,
        correlation_id,
        session_id,
        node_id,
        call_id,
        payload_json,
    ) = raw;
    let kind = EventKind::from_slug(&kind)
        .ok_or_else(|| anyhow!("run {run_id} seq {seq} has unknown kind '{kind}'"))?;
    Ok(StoredEvent {
        run_id,
        seq,
        at_ms,
        kind,
        origin,
        actor_kind,
        actor_id,
        actor_user_id,
        org_id,
        correlation_id,
        session_id,
        node_id,
        call_id,
        payload: from_json(&payload_json)?,
    })
}

/// Timeline cursor: everything of one run after `after_seq`, oldest first.
pub fn read_run(
    pool: &DbPool,
    run_id: &str,
    after_seq: i64,
    limit: usize,
) -> Result<Vec<StoredEvent>> {
    read_run_rows(pool, run_id, after_seq, limit, STORED_COLUMNS)
}

/// [`read_run`] for a timeline view: a `step_io` row comes back with its packed
/// body (`z`) blanked IN THE QUERY, so a page of a long run never loads up to
/// 1000 compressed prompts only to throw them away. The sizes stay.
pub fn read_run_headers(
    pool: &DbPool,
    run_id: &str,
    after_seq: i64,
    limit: usize,
) -> Result<Vec<StoredEvent>> {
    const HEADER_COLUMNS: &str = "run_id, seq, at_ms, kind, origin, actor_kind, actor_id, \
         actor_user_id, org_id, correlation_id, session_id, node_id, call_id, \
         CASE WHEN kind = 'step_io' THEN json_set(payload_json, '$.z', '') \
              ELSE payload_json END";
    read_run_rows(pool, run_id, after_seq, limit, HEADER_COLUMNS)
}

fn read_run_rows(
    pool: &DbPool,
    run_id: &str,
    after_seq: i64,
    limit: usize,
    columns: &str,
) -> Result<Vec<StoredEvent>> {
    let limit = limit.clamp(1, MAX_READ_LIMIT);
    let conn = pool.read().map_err(|e| anyhow!("events db read: {e}"))?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {columns} FROM run_events \
         WHERE run_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
    ))?;
    let rows = stmt.query_map(
        rusqlite::params![run_id, after_seq, limit as i64],
        read_stored_row,
    )?;

    let mut events = Vec::new();
    for row in rows {
        events.push(decode_stored_row(row?)?);
    }
    Ok(events)
}

/// Which principal a run belongs to, for the browser's per-run ACL.
///
/// `Ok(None)` = no such run on this node. `Ok(Some(None))` = the run exists but
/// names no user (a camera, the scheduler, an unbound service key), which is
/// NOT the same as "belongs to the caller" and must not be read as one.
///
/// Answered from the FIRST event of the run: `request_started` is what an entry
/// point stamps the actor onto, and the primary key `(run_id, seq)` makes that
/// lookup a single index seek.
pub fn run_actor_user_id(pool: &DbPool, run_id: &str) -> Result<Option<Option<String>>> {
    let conn = pool.read().map_err(|e| anyhow!("events db read: {e}"))?;
    conn.query_row(
        "SELECT actor_user_id FROM run_events WHERE run_id = ?1 ORDER BY seq LIMIT 1",
        rusqlite::params![run_id],
        |row| row.get::<_, Option<String>>(0),
    )
    .optional()
    .map_err(|e| anyhow!("events db read: {e}"))
}

/// The organisation a run was recorded under: `None` when the run has no rows,
/// `Some(None)` when its first row names no organisation.
pub fn run_org_id(pool: &DbPool, run_id: &str) -> Result<Option<Option<String>>> {
    let conn = pool.read().map_err(|e| anyhow!("events db read: {e}"))?;
    conn.query_row(
        "SELECT org_id FROM run_events WHERE run_id = ?1 ORDER BY seq LIMIT 1",
        rusqlite::params![run_id],
        |row| row.get::<_, Option<String>>(0),
    )
    .optional()
    .map_err(|e| anyhow!("events db read: {e}"))
}

/// The flow a run executed, read from its `request_started` row. `None` when
/// the run has no such row or the row names no flow.
pub fn run_flow_id(pool: &DbPool, run_id: &str) -> Result<Option<String>> {
    let conn = pool.read().map_err(|e| anyhow!("events db read: {e}"))?;
    let raw = conn
        .query_row(
            "SELECT payload_json FROM run_events \
             WHERE run_id = ?1 AND kind = 'request_started' ORDER BY seq LIMIT 1",
            rusqlite::params![run_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| anyhow!("events db read: {e}"))?;
    Ok(raw.and_then(|raw| match from_json::<EventPayload>(&raw).ok()? {
        EventPayload::RequestStarted { flow_id, .. } => flow_id,
        _ => None,
    }))
}

pub(crate) fn to_json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|e| anyhow!("json encode: {e}"))
}

pub(crate) fn from_json<T: for<'de> Deserialize<'de>>(raw: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(|e| anyhow!("json decode: {e}"))
}

/// Wall clock for `at_ms` - epoch milliseconds, the unit §2.3 stores.
pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// UTC in the exact shape SQLite's `datetime('now')` produces, so a timestamp
/// written from Rust sorts next to one written by a default. This is the format
/// `audit_log.timestamp` is chained over.
pub(crate) fn timestamp() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::test_support::{events_db, open_events_db};

    fn actor() -> FlowActor {
        FlowActor::user("u-1")
    }

    fn event(run_id: &str, payload: EventPayload) -> RunEvent {
        RunEvent::new(run_id, now_ms(), FlowOrigin::Chat, &actor(), payload)
    }

    fn assistant(text: &str) -> EventPayload {
        EventPayload::AssistantMessage {
            body: ResponseBody::Text(text.to_string()),
            tokens: Some(12),
        }
    }

    fn request_started() -> EventPayload {
        EventPayload::RequestStarted {
            model: Some("qwen3".into()),
            flow_id: None,
            service_type: Some("llm".into()),
            modality: Some("text".into()),
            bus_source: None,
        }
    }

    /// The serde tag and the `kind` column both come from the variant, so a
    /// payload can never claim to be something the column denies.
    #[test]
    fn the_stored_tag_agrees_with_the_kind_column() {
        let (_dir, pool) = events_db();
        append(&pool, event("r-1", request_started())).unwrap();
        append(
            &pool,
            event(
                "r-1",
                EventPayload::ToolCall {
                    name: "search".into(),
                    arguments: BTreeMap::new(),
                },
            ),
        )
        .unwrap();

        let conn = pool.read().unwrap();
        let mut stmt = conn
            .prepare("SELECT kind, payload_json ->> '$.kind' FROM run_events ORDER BY seq")
            .unwrap();
        let rows: Vec<(String, String)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                ("request_started".to_string(), "request_started".to_string()),
                ("tool_call".to_string(), "tool_call".to_string()),
            ]
        );

        // §2.7 reads the tool name straight out of the payload.
        let tool: String = conn
            .query_row(
                "SELECT payload_json ->> '$.name' FROM run_events WHERE kind = 'tool_call'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tool, "search");
    }

    /// Invariant 2, first half: the IMMEDIATE transaction the append path opens.
    ///
    /// Two THREADS on two independent connections to the same file - going
    /// through one `DbPool` would only demonstrate that a `Mutex` works. Every
    /// write must land on a `seq` of its own, and NONE may be refused: under
    /// IMMEDIATE the second writer queues on the busy handler and allocates
    /// after the first commits. A refusal here means the allocation no longer
    /// happens inside the transaction - two writers then compute the same `seq`
    /// and one of them dies on the primary key.
    ///
    /// §2.11 stage 2 words the acceptance criterion as "a loud error, not an
    /// interleave". Queuing is the stronger outcome of the two - no writer is
    /// turned away and no timeline loses a row - so the assertion below pins
    /// what the code actually guarantees.
    #[test]
    fn two_concurrent_writers_queue_and_never_share_a_seq() {
        let dir = tempfile::tempdir().unwrap();
        // Create the file and run the migration once up front: the race under
        // test is between two APPENDS, not between two schema installs.
        drop(open_events_db(dir.path()));
        let writers = 2usize;
        let per_writer = 25usize;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(writers));

        let handles: Vec<_> = (0..writers)
            .map(|writer| {
                let path = dir.path().to_path_buf();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let pool = open_events_db(&path);
                    barrier.wait();
                    let mut accepted = Vec::new();
                    let mut refusals = Vec::new();
                    for i in 0..per_writer {
                        let payload = EventPayload::StepStart {
                            step: format!("w{writer}-{i}"),
                        };
                        match append(&pool, event("r-hot", payload)) {
                            Ok(appended) => {
                                assert!(!appended.duplicate);
                                accepted.push(appended.seq);
                            }
                            Err(error) => refusals.push(error.to_string()),
                        }
                    }
                    (accepted, refusals)
                })
            })
            .collect();

        let mut accepted = Vec::new();
        let mut refusals: Vec<String> = Vec::new();
        for handle in handles {
            let (seqs, failures) = handle.join().expect("writer thread panicked");
            accepted.extend(seqs);
            refusals.extend(failures);
        }

        assert!(
            refusals.is_empty(),
            "a concurrent writer was refused instead of queued - the append path is not \
             allocating seq inside its IMMEDIATE transaction: {refusals:?}"
        );
        assert_eq!(
            accepted.len(),
            writers * per_writer,
            "not every write was accepted"
        );

        let mut sorted = accepted.clone();
        sorted.sort_unstable();
        let mut deduped = sorted.clone();
        deduped.dedup();
        assert_eq!(
            sorted, deduped,
            "two accepted writes were handed the same seq: {sorted:?}"
        );

        let pool = open_events_db(dir.path());
        let conn = pool.read().unwrap();
        let (rows, distinct, max_seq): (i64, i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COUNT(DISTINCT seq), COALESCE(MAX(seq), 0) \
                 FROM run_events WHERE run_id = 'r-hot'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            rows, distinct,
            "the log interleaved: {rows} rows, {distinct} distinct seq"
        );
        assert_eq!(
            rows,
            accepted.len() as i64,
            "{} write(s) reported success without reaching the file",
            accepted.len() as i64 - rows
        );
        // A gapless sequence is the whole point of allocating inside the
        // transaction: MAX(seq) may not run ahead of the number of rows.
        assert_eq!(max_seq, rows, "seq allocation left a gap");
    }

    /// Invariant 3. Asserted against the COLUMN, read back off disk - an
    /// assertion on the in-memory struct would prove only that a function was
    /// called, not that the file is clean.
    #[test]
    fn secrets_are_redacted_before_the_write_not_after_the_read() {
        let (_dir, pool) = events_db();
        let bearer = "ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8";
        let password = "S3cretPassw0rdValue";
        let query_token = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9";

        append(
            &pool,
            event(
                "r-1",
                assistant(&format!("calling with Authorization: Bearer {bearer}")),
            )
            .with_org("org-red"),
        )
        .unwrap();
        append(
            &pool,
            event(
                "r-1",
                EventPayload::ToolCall {
                    name: "http_get".into(),
                    arguments: BTreeMap::from([
                        (
                            "url".to_string(),
                            format!("https://svc:{password}@internal.example.com/v1"),
                        ),
                        (
                            "callback".to_string(),
                            format!("https://api.example.com/v1?token={query_token}"),
                        ),
                    ]),
                },
            ),
        )
        .unwrap();
        append(
            &pool,
            event(
                "r-1",
                EventPayload::Error {
                    stage: "llm".into(),
                    message: format!("upstream rejected Bearer {bearer}"),
                },
            ),
        )
        .unwrap();

        let stored: String = {
            let conn = pool.read().unwrap();
            let mut stmt = conn
                .prepare("SELECT payload_json FROM run_events ORDER BY seq")
                .unwrap();
            stmt.query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<String>>>()
                .unwrap()
                .join("\n")
        };

        for secret in [bearer, password, query_token] {
            assert!(
                !stored.contains(secret),
                "the log kept a credential on disk: {stored}"
            );
        }
        assert!(
            stored.contains(redact::REDACTED),
            "nothing was redacted at all: {stored}"
        );
        // The surrounding text must survive - a scrubber that eats the whole
        // line makes the log useless for the diagnosis it exists for.
        assert!(stored.contains("http_get"), "{stored}");
        assert!(stored.contains("internal.example.com"), "{stored}");
    }

    /// A service key must stay distinguishable from a key bound to a user -
    /// §2.5 says the UI shows that gap explicitly rather than as an empty
    /// field, which it cannot do if the two collapse in storage.
    #[test]
    fn a_service_key_is_stored_as_a_null_binding_not_as_an_empty_one() {
        let (_dir, pool) = events_db();
        let service = FlowActor::api_key("key-svc", None);
        append(
            &pool,
            RunEvent::new("r-1", 1, FlowOrigin::Api, &service, request_started()),
        )
        .unwrap();
        let conn = pool.read().unwrap();
        let bound: Option<String> = conn
            .query_row("SELECT actor_user_id FROM run_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(bound, None);
    }

    /// Invariant 4, over EVERY table the event log actually holds - read out of
    /// `sqlite_master`, so a table added to this file later is covered without
    /// anyone remembering to extend a list here. None of them may carry a core
    /// sync descriptor, and since the ledger only ever reads the tables it holds
    /// descriptors for, a disjoint set is the whole of the guarantee. That the
    /// ledger reads them from the MAIN pool is the second, structural half:
    /// `<data>/events.db` is a different file, and no test can pin that beyond
    /// the disjointness asserted here.
    #[test]
    fn no_table_of_the_event_log_is_a_core_sync_table() {
        use crate::sync::core_registry::{descriptor_for_table, is_core_sync_table};
        let (_dir, pool) = events_db();
        let conn = pool.read().unwrap();
        let tables: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .unwrap();
            stmt.query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert!(
            tables.iter().any(|t| t == "run_events"),
            "the event log has no run_events table: {tables:?}"
        );
        for table in &tables {
            assert!(
                !is_core_sync_table(table),
                "{table} lives in events.db and must stay out of core sync"
            );
            assert!(
                descriptor_for_table(table).is_none(),
                "{table} lives in events.db and must have no sync descriptor"
            );
        }
    }
}
