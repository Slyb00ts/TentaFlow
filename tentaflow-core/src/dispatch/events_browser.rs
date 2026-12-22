// =============================================================================
// File: dispatch/events_browser.rs
// Purpose: Binary RPCs for Zarzadzanie -> Zdarzenia (§2.10) - the admin browser
//          over the run event log. Two questions, one `EventsBody` family: a
//          page of events across runs (`events::browse`) and the timeline of
//          one run (`events::read_run`).
//
// VISIBILITY is the load-bearing part of this file, so it is stated once here
// and enforced in exactly two places below: `resolve_scope` with the browse
// filter for a page, `ensure_run_readable` for one run.
//
//   `events.read_all` -> every run of the caller's organisation (the browse is
//                        pinned to it; only the platform super-admin, the
//                        account role `admin`, browses across organisations).
//   `events.read`     -> ONLY runs whose `actor_user_id` is the calling
//                        principal. `actor_user_id`, not `actor_id`: a run made
//                        by an API key bound to this user is this user's run,
//                        and `actor_id` would carry the key's uid instead.
//   neither           -> PolicyDenied.
//
// Two permissions rather than a role-name check because migration v133 created
// them for exactly this split (`db/migrations.rs`), and a role string would put
// the policy in a place no grant can change.
//
// The narrowing is pushed into SQL (`EventFilter::restrict_to_actor_user_id`),
// never applied to a result set that already came back. And a caller asking for
// ONE run they do not own gets `not_found`, not `PolicyDenied` - same as
// `agent_run_detail`: a denial would confirm that somebody else's run with that
// id exists, which is the fact being withheld.
//
// Provenance fields are read, never accepted: there is no request field naming
// an origin, an actor kind or an `actor_user_id` for a row, so nothing a client
// sends can relabel what the writer stamped.
// =============================================================================

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    EventRowWire, EventsBrowseRequest, EventsBrowseResponse, EventsCursor, EventsPayload,
    EventsRunRequest, EventsRunResponse, EventsStepIoRequest, EventsStepIoResponse, MessageBody,
    ProtocolError, ProtocolErrorCode, SessionAuth,
};

use super::handlers::user_id_to_uuid;
use super::HandlerContext;
use crate::events::browse::{NamedBlock, Search};
use crate::events::{self, EventCursor, EventFilter, StoredEvent, MAX_READ_LIMIT};
use crate::flow_engine::block_names::flow_block_names;
use crate::flow_engine::dispatcher::FlowOrigin;

/// Reading one's own runs.
const PERM_READ: &str = "events.read";
/// Reading every run on the node.
const PERM_READ_ALL: &str = "events.read_all";

/// Page size for a request that names none. Not a clamp - the clamp is
/// `MAX_READ_LIMIT` in the store - just the size the browser gets when the
/// field is absent, which is what a peer predating it sends.
const DEFAULT_PAGE: usize = 100;

/// How much of the log the caller may see.
enum Scope {
    /// `events.read_all`.
    Node,
    /// `events.read`: only runs whose `actor_user_id` is this principal.
    OwnRuns(String),
}

/// Resolves the scope from the permission snapshot AND the session.
///
/// The principal comes from `ctx.session` rather than from `OrgContext.user_id`
/// deliberately: the session is the authenticated fact, the org context is a
/// snapshot derived from it. Taking identity from the authenticated half means
/// no future change to how the org context is assembled can widen who a page
/// belongs to.
///
/// `events.read_all` is accepted on its own: it is strictly the wider
/// capability, and requiring both would make a grant of only the wider one deny
/// everything.
fn resolve_scope(ctx: &HandlerContext) -> Result<Scope, ProtocolError> {
    let org = ctx.org_context.as_ref().ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
    })?;
    if org.has(PERM_READ_ALL) {
        return Ok(Scope::Node);
    }
    if !org.has(PERM_READ) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "events.read permission required",
        ));
    }
    match &ctx.session {
        SessionAuth::UserSession { user_id, .. } => Ok(Scope::OwnRuns(user_id_to_uuid(user_id))),
        // Only a user session has a principal to scope to, and `events.read`
        // without `events.read_all` is defined entirely in terms of one.
        _ => Err(ProtocolError::new(
            ProtocolErrorCode::AuthRequired,
            "this operation requires a logged-in user session",
        )),
    }
}

/// The organisation a browse page is restricted to.
///
/// Always the caller's own, whatever the request names and whatever scope the
/// caller holds: `events.read_all` widens WHICH RUNS OF THE ORGANISATION are
/// visible, not which organisation. Only the platform super-admin (the account
/// role `admin`, as `tentanas` reads it) may browse across organisations, and
/// then the request's `org_id` filter applies as before (`None` = every
/// organisation). Without the pin a `read_all` holder of one organisation read
/// another's runs by naming it.
fn browse_org_filter(
    ctx: &HandlerContext,
    requested: Option<&str>,
) -> Result<Option<String>, ProtocolError> {
    if super::SessionAuthKind::Admin.session_satisfies(&ctx.session) {
        return Ok(requested.map(str::to_string));
    }
    let org = ctx.org_context.as_ref().ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
    })?;
    Ok(Some(org.org_id.clone()))
}

/// The rule of the browse, applied to one run: `Scope::OwnRuns` reads only the
/// caller's own, and every scope reads only inside the caller's organisation;
/// the super-admin is exempt from the latter. A run naming no user (camera,
/// scheduler, unbound service key) belongs to nobody, so it belongs to no caller
/// either. Somebody else's run, a run of another organisation, a run without one
/// and a run that does not exist answer identically: the difference between them
/// is exactly the fact a caller may not learn.
fn ensure_run_readable(
    ctx: &HandlerContext,
    scope: &Scope,
    pool: &crate::db::DbPool,
    run_id: &str,
    not_found: impl Fn() -> ProtocolError,
) -> Result<(), ProtocolError> {
    if let Scope::OwnRuns(user_id) = scope {
        let owner = events::run_actor_user_id(pool, run_id)
            .map_err(|e| db_error("run_owner", e))?
            .flatten();
        if owner.as_ref() != Some(user_id) {
            return Err(not_found());
        }
    }
    if matches!(scope, Scope::Node) && super::SessionAuthKind::Admin.session_satisfies(&ctx.session) {
        return Ok(());
    }
    let org = ctx.org_context.as_ref().ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
    })?;
    let run_org = events::run_org_id(pool, run_id)
        .map_err(|e| db_error("run_org", e))?
        .ok_or_else(&not_found)?;
    if run_org.as_deref() != Some(org.org_id.as_str()) {
        return Err(not_found());
    }
    Ok(())
}

/// Whether this browser would open the run for the caller, so that a screen
/// elsewhere links to it only then. A run whose log has expired does not open.
pub(super) fn run_opens(ctx: &HandlerContext, run_id: &str) -> bool {
    let Ok(pool) = events::db::pool() else {
        return false;
    };
    let hidden = || ProtocolError::not_found("run not found");
    matches!(events::run_org_id(&pool, run_id), Ok(Some(_)))
        && resolve_scope(ctx)
            .and_then(|scope| ensure_run_readable(ctx, &scope, &pool, run_id, hidden))
            .is_ok()
}

fn db_error(scope: &str, error: anyhow::Error) -> ProtocolError {
    tracing::warn!(scope, error = %error, "events browser database error");
    ProtocolError::internal("events database error")
}

/// Names for the ids a page of rows carries, looked up once per distinct id.
/// A row that names nobody the lookup can find keeps `None`: the screen says the
/// name is unknown rather than printing an id nobody can read.
struct Names<'a> {
    ctx: &'a HandlerContext,
    actors: std::collections::HashMap<(String, String), Option<String>>,
    sessions: std::collections::HashMap<String, Option<String>>,
    flows: std::collections::HashMap<String, Option<String>>,
    /// Blocks of the flow each run executed, by run id.
    run_blocks: std::collections::HashMap<
        String,
        std::collections::HashMap<String, crate::flow_engine::block_names::FlowBlockName>,
    >,
}

impl<'a> Names<'a> {
    fn new(ctx: &'a HandlerContext) -> Self {
        Self {
            ctx,
            actors: Default::default(),
            sessions: Default::default(),
            flows: Default::default(),
            run_blocks: Default::default(),
        }
    }

    fn query_one(&self, sql: &str, id: &str) -> Option<String> {
        let conn = self.ctx.state.db.read().ok()?;
        conn.query_row(sql, rusqlite::params![id], |row| row.get::<_, Option<String>>(0))
            .ok()
            .flatten()
            .filter(|name| !name.is_empty())
    }

    fn actor(&mut self, kind: &str, id: Option<&str>) -> Option<String> {
        let id = id?;
        let key = (kind.to_string(), id.to_string());
        if let Some(hit) = self.actors.get(&key) {
            return hit.clone();
        }
        let name = match kind {
            "user" => self.query_one(
                "SELECT COALESCE(NULLIF(display_name, ''), username) FROM user_accounts WHERE id = ?1",
                id,
            ),
            "api_key" => self.query_one("SELECT name FROM api_keys WHERE uid = ?1", id),
            "addon" => self
                .query_one(
                    "SELECT instance_name FROM addon_instances WHERE instance_id = ?1",
                    id,
                )
                // An addon actor is usually the addon's own slug, which is
                // already a name.
                .or_else(|| uuid::Uuid::parse_str(id).is_err().then(|| id.to_string())),
            // A project acting for itself (an ingest job outlives the session
            // that queued it) is named after the project, never by its id.
            _ if id.starts_with("project:") => {
                let project_id = &id["project:".len()..];
                super::project_studio::require_read(self.ctx).ok()
                    .and_then(|org| super::project_studio::require_project_access(self.ctx, org, project_id).ok())
                    .map(|(record,_)|record.name).filter(|name| !name.is_empty())
            }
            // System components are named by what they are (`scheduler`, …).
            _ => uuid::Uuid::parse_str(id).is_err().then(|| id.to_string()),
        };
        self.actors.insert(key, name.clone());
        name
    }

    fn session(&mut self, origin: &str, session_id: Option<&str>) -> Option<String> {
        let id = session_id?;
        if origin != "project" {
            return None;
        }
        if let Some(hit) = self.sessions.get(id) {
            return hit.clone();
        }
        use tentaflow_protocol::project_studio::access::{ProjectArea, ProjectPermissionLevel};
        // Event-read permission does not grant access to another person's private chat titles.
        let label = super::project_studio::require_read(self.ctx).ok().and_then(|org| {
            let (project_id,title) = {
                let pool=crate::project_studio::db::pool().ok()?;
                let conn=pool.read().ok()?;
                conn.query_row("SELECT project_id, title FROM project_chats WHERE session_id=?1 AND user_id=?2",
                    rusqlite::params![id, org.user_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))).ok()?
            };
            let (project,_) = super::project_studio::require_project(self.ctx,org,&project_id,ProjectArea::Chat,ProjectPermissionLevel::Read).ok()?;
            Some(match title.filter(|t| !t.is_empty()) {
                Some(title) => format!("{} · {title}",project.name),
                None => project.name,
            })
        });
        self.sessions.insert(id.to_string(), label.clone());
        label
    }

    fn flow(&mut self, payload: &crate::events::EventPayload) -> Option<String> {
        let crate::events::EventPayload::RequestStarted {
            flow_id: Some(flow_id),
            ..
        } = payload
        else {
            return None;
        };
        if let Some(hit) = self.flows.get(flow_id) {
            return hit.clone();
        }
        let name = self.query_one("SELECT name FROM flows WHERE id = ?1", flow_id);
        self.flows.insert(flow_id.clone(), name.clone());
        name
    }

    /// Whether a step's block belongs to the run's own flow, and the name the
    /// flow gives it. The run's flow is read once from the events store.
    fn block(&mut self, run_id: &str, node_id: Option<&str>, kind:&str) -> (bool, Option<String>) {
        let Some(node_id) = node_id else {
            return (false, None);
        };
        if !self.run_blocks.contains_key(run_id) {
            let blocks = events::db::pool()
                .ok()
                .and_then(|pool| events::run_flow_id(&pool, run_id).ok().flatten())
                .map(|flow_id| flow_block_names(&self.ctx.state.db, &flow_id))
                .unwrap_or_default();
            self.run_blocks.insert(run_id.to_string(), blocks);
        }
        match self.run_blocks.get(run_id).and_then(|blocks| blocks.get(node_id)) {
            Some(block) if block.node_type == kind => (true, block.label.clone()),
            _ => (false, None),
        }
    }
}

/// The flows and flow blocks whose name contains `text`, whatever its case.
///
/// These are the names `Names::flow` and `Names::block` put on a row, and they
/// only select rows the browse filter already lets the caller read: a name no
/// such row carries finds nothing, like a name that does not exist. A project or
/// chat title is left out, because its reader is checked per row and not here.
fn named_like(
    db: &crate::db::DbPool,
    text: &str,
) -> anyhow::Result<(Vec<String>, Vec<NamedBlock>)> {
    let needle = text.trim().to_lowercase();
    let (mut flows, mut blocks) = (Vec::new(), Vec::new());
    if needle.is_empty() {
        return Ok((flows, blocks));
    }
    let stored: Vec<(String, String)> = {
        let conn = db
            .read()
            .map_err(|e| anyhow::anyhow!("main db read: {e}"))?;
        let mut stmt = conn.prepare("SELECT id, name FROM flows")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let named = |name: &str| name.to_lowercase().contains(&needle);
    for (flow_id, name) in stored {
        for (node_id, block) in flow_block_names(db, &flow_id) {
            if block.label.as_deref().is_some_and(named) {
                blocks.push(NamedBlock {
                    flow_id: flow_id.clone(),
                    node_id,
                    step: block.node_type,
                });
            }
        }
        if named(&name) {
            flows.push(flow_id);
        }
    }
    Ok((flows, blocks))
}

/// One stored row on the wire. `payload_json` is re-serialised from the decoded
/// payload rather than passed through as a string: the decode already happened
/// (it is how an unreadable row is refused), and re-encoding the typed value
/// guarantees the browser never receives a payload this build could not parse.
/// The content is unchanged - including an `assistant_message` whose body the
/// writer omitted, which stays an omission marker here.
fn to_wire(event: StoredEvent, names: &mut Names) -> Result<EventRowWire, ProtocolError> {
    // A page of rows must not carry every step's prompt: the body of a
    // `step_io` row is fetched on its own (`step_io`), the page keeps the sizes.
    let mut payload = event.payload;
    if let crate::events::EventPayload::StepIo { z, .. } = &mut payload {
        z.clear();
    }
    let payload_json =
        crate::events::store::to_json(&payload).map_err(|e| db_error("payload_encode", e))?;
    let actor_name = names.actor(event.actor_kind.as_str(), event.actor_id.as_deref());
    let session_label = names.session(event.origin.as_str(), event.session_id.as_deref());
    let flow_name = names.flow(&payload);
    let actor_user_name = names.actor("user", event.actor_user_id.as_deref());
    // Node ids are local to a flow definition. A nested agent can also contain "t1".
    let (flow_block, node_label) = match &payload {
        crate::events::EventPayload::StepStart { step, parent_call_id:None } if step != "loop_region" => {
            names.block(&event.run_id, event.node_id.as_deref(), step)
        }
        _ => (false, None),
    };
    Ok(EventRowWire {
        run_id: event.run_id,
        seq: event.seq,
        at_ms: event.at_ms,
        kind: event.kind.slug().to_string(),
        origin: event.origin,
        actor_kind: event.actor_kind,
        actor_id: event.actor_id,
        actor_user_id: event.actor_user_id,
        org_id: event.org_id,
        correlation_id: event.correlation_id,
        session_id: event.session_id,
        node_id: event.node_id,
        call_id: event.call_id,
        payload_json,
        actor_name,
        session_label,
        flow_name,
        actor_user_name,
        flow_block,
        node_label,
    })
}

/// Turns the wire slugs into the closed origin enum. An unknown slug is a bad
/// request, not an empty page: a stale client filtering on an origin this build
/// dropped would otherwise be told the node has no such traffic.
fn parse_origins(raw: &Option<Vec<String>>) -> Result<Option<Vec<FlowOrigin>>, ProtocolError> {
    let Some(slugs) = raw else {
        return Ok(None);
    };
    slugs
        .iter()
        .map(|slug| {
            FlowOrigin::parse(slug)
                .ok_or_else(|| ProtocolError::bad_request(format!("unknown origin '{slug}'")))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

enum EventView<'a>{
    Rows,
    Tree(events::browse::Branch<'a>),
}

fn browse(ctx: &HandlerContext, req: &EventsBrowseRequest, view:EventView<'_>) -> Result<MessageBody, ProtocolError> {
    let scope = resolve_scope(ctx)?;
    let origins = parse_origins(&req.origins)?;
    let pool = events::db::pool().map_err(|e| db_error("pool", e))?;

    let cursor = req.cursor.as_ref().map(|c| EventCursor {
        at_ms: c.at_ms,
        run_id: c.run_id.clone(),
        seq: c.seq,
    });
    let restrict_to_actor_user_id = match &scope {
        Scope::Node => None,
        Scope::OwnRuns(user_id) => Some(user_id.as_str()),
    };
    // The pin is a `Scope::Node` rule; a plain `events.read` holder is already
    // narrowed to their own runs, NULL-org ones included.
    let requested_org = req.org_id.as_deref().filter(|s| !s.is_empty());
    let org_id = browse_org_filter(ctx,requested_org)?;
    let text = req.search.as_deref().unwrap_or_default();
    let (flows, blocks) =
        named_like(&ctx.state.db, text).map_err(|e| db_error("search_names", e))?;
    let filter = EventFilter {
        origins: origins.as_deref(),
        actor_id: req.actor_id.as_deref().filter(|s| !s.is_empty()),
        org_id: org_id.as_deref(),
        session_id: req.session_id.as_deref().filter(|s| !s.is_empty()),
        correlation_id: req.correlation_id.as_deref().filter(|s| !s.is_empty()),
        from_ms: req.from_ms,
        to_ms: req.to_ms,
        search: Some(Search {
            text,
            flows: &flows,
            blocks: &blocks,
        }),
        restrict_to_actor_user_id,
        cursor: cursor.as_ref(),
    };

    let limit = if req.limit == 0 {
        DEFAULT_PAGE
    } else {
        req.limit as usize
    };
    if let EventView::Tree(branch)=view {
        if let events::browse::Branch::Conversation(run_id)|events::browse::Branch::Questions(run_id)=branch {
            if run_id.is_empty() || run_id.len()>512{return Err(ProtocolError::bad_request("invalid parent run"));}
            let hidden=||ProtocolError::not_found("run not found");
            ensure_run_readable(ctx,&scope,&pool,run_id,hidden)?;
        }
        let (groups,next)=events::browse::tree(&pool,&filter,branch,limit).map_err(|e|db_error("event_tree",e))?;
        let mut names=Names::new(ctx);
        let groups=groups.into_iter().map(|g|Ok(tentaflow_protocol::EventGroup{
            anchor:to_wire(g.anchor,&mut names)?,first_ms:g.first_ms,last_ms:g.last_ms,
            questions:g.questions,steps:g.steps,failures:g.failures,cancelled:g.cancelled,finished:g.finished,hits:g.hits,position:g.position,total:g.total,
            executions:g.executions.into_iter().map(|e|Ok(tentaflow_protocol::EventExecution{
                anchor:to_wire(e.anchor,&mut names)?,first_ms:e.first_ms,last_ms:e.last_ms,
                steps:e.steps,failed:e.failed,cancelled:e.cancelled,finished:e.finished,hits:e.hits,repeat:e.repeat,
            })).collect::<Result<_,ProtocolError>>()?,
        })).collect::<Result<Vec<_>,ProtocolError>>()?;
        return Ok(MessageBody::EventsBody(EventsPayload::TreeResponse{
            groups,next_cursor:next.map(|c|EventsCursor{at_ms:c.at_ms,run_id:c.run_id,seq:c.seq}),
            scoped_to_self:restrict_to_actor_user_id.is_some(),
        }));
    }
    let page = events::browse(&pool, &filter, limit).map_err(|e| db_error("browse", e))?;
    let mut names = Names::new(ctx);
    let rows = page
        .events
        .into_iter()
        .map(|event| to_wire(event, &mut names))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(MessageBody::EventsBody(EventsPayload::BrowseResponse(
        EventsBrowseResponse {
            rows,
            next_cursor: page.next_cursor.map(|c| EventsCursor {
                at_ms: c.at_ms,
                run_id: c.run_id,
                seq: c.seq,
            }),
            scoped_to_self: restrict_to_actor_user_id.is_some(),
        },
    )))
}

fn run_timeline(
    ctx: &HandlerContext,
    req: &EventsRunRequest,
) -> Result<MessageBody, ProtocolError> {
    if req.run_id.is_empty() {
        return Err(ProtocolError::bad_request("run_id is required"));
    }
    let scope = resolve_scope(ctx)?;
    let pool = events::db::pool().map_err(|e| db_error("pool", e))?;

    let not_found = || ProtocolError::not_found(format!("run not found: {}", req.run_id));
    ensure_run_readable(ctx, &scope, &pool, &req.run_id, not_found)?;

    let limit = if req.limit == 0 {
        DEFAULT_PAGE
    } else {
        req.limit as usize
    };
    let limit = limit.clamp(1, MAX_READ_LIMIT);
    let events = events::read_run_headers(&pool, &req.run_id, req.after_seq, limit)
        .map_err(|e| db_error("read_run", e))?;
    // A short page is the only evidence the run's log ended here; a full page
    // yields a resume point even when nothing follows it.
    let next_after_seq = (events.len() == limit)
        .then(|| events.last().map(|e| e.seq))
        .flatten();
    let mut names = Names::new(ctx);
    let events = events
        .into_iter()
        .map(|event| to_wire(event, &mut names))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(MessageBody::EventsBody(EventsPayload::RunResponse(
        EventsRunResponse {
            run_id: req.run_id.clone(),
            events,
            next_after_seq,
        },
    )))
}

/// The unpacked content of one `step_io` row, under the same visibility rule as
/// the timeline of its run.
fn step_io(ctx: &HandlerContext, req: &EventsStepIoRequest) -> Result<MessageBody, ProtocolError> {
    if req.run_id.is_empty() || req.seq < 1 {
        return Err(ProtocolError::bad_request("run_id and a positive seq are required"));
    }
    let scope = resolve_scope(ctx)?;
    let pool = events::db::pool().map_err(|e| db_error("pool", e))?;
    let not_found = || ProtocolError::not_found(format!("step content not found: {}", req.run_id));

    ensure_run_readable(ctx, &scope, &pool, &req.run_id, not_found)?;

    let row = events::read_run(&pool, &req.run_id, req.seq - 1, 1)
        .map_err(|e| db_error("read_run", e))?
        .into_iter()
        .find(|e| e.seq == req.seq)
        .ok_or_else(not_found)?;
    let crate::events::EventPayload::StepIo {
        z,
        metadata_only,
        input_bytes,
        output_bytes,
        truncated,
        ..
    } = row.payload
    else {
        return Err(not_found());
    };
    if metadata_only {
        return Ok(MessageBody::EventsBody(EventsPayload::StepIoResponse(
            EventsStepIoResponse { metadata_only, input_bytes, output_bytes, truncated, ..Default::default() },
        )));
    }
    let body = events::step_io::unpack(&z).map_err(|e| db_error("step_io_unpack", e))?;
    // The log keeps up to `MAX_SIDE_BYTES` per side; one frame cannot carry two
    // of them. The reply is a preview, cut with the same flag a stored cut sets.
    let (input, input_omitted) = fit_to_frame(body.input);
    let (output, output_omitted) = fit_to_frame(body.output);
    Ok(MessageBody::EventsBody(EventsPayload::StepIoResponse(
        EventsStepIoResponse {
            metadata_only,
            input,
            output,
            input_bytes,
            output_bytes,
            truncated: truncated || input_omitted > 0 || output_omitted > 0,
            input_omitted_bytes: input_omitted as u64,
            output_omitted_bytes: output_omitted as u64,
        },
    )))
}

/// Largest side one `StepIoResponse` carries: two sides plus the envelope stay
/// well inside a transport frame.
const RESPONSE_SIDE_BYTES: usize = tentaflow_transport::MAX_FRAME_SIZE / 8 * 3;
const _: () = assert!(2 * RESPONSE_SIDE_BYTES < tentaflow_transport::MAX_FRAME_SIZE);

/// Cuts a side to [`RESPONSE_SIDE_BYTES`] on a character boundary and returns
/// how many bytes were left out; the bytes themselves stay whole in the log.
/// The count travels as data, not as words in the text, so the screen can say it
/// in the viewer's language.
fn fit_to_frame(mut text: String) -> (String, usize) {
    if text.len() <= RESPONSE_SIDE_BYTES {
        return (text, 0);
    }
    let mut end = RESPONSE_SIDE_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let dropped = text.len() - end;
    text.truncate(end);
    (text, dropped)
}

#[handler(variant = "EventsBody", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn events_browser_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::EventsBody(p) => p,
        _ => return Err(ProtocolError::bad_request("expected EventsBody")),
    };
    match payload {
        EventsPayload::BrowseRequest(r) => browse(ctx, r, EventView::Rows),
        EventsPayload::TreeRequest {filter,parent_run_id,conversation_run_id}=>{
            use events::browse::Branch;
            browse(ctx,filter,EventView::Tree(match (parent_run_id,conversation_run_id) {
                (Some(run),None)=>Branch::Questions(run),
                (None,Some(run))=>Branch::Conversation(run),
                (None,None)=>Branch::Conversations,
                (Some(_),Some(_))=>return Err(ProtocolError::bad_request("ambiguous event branch")),
            }))
        },
        EventsPayload::RunRequest(r) => run_timeline(ctx, r),
        EventsPayload::StepIoRequest(r) => step_io(ctx, r),
        EventsPayload::BrowseResponse(_)
        | EventsPayload::RunResponse(_)
        | EventsPayload::TreeResponse{..}
        | EventsPayload::StepIoResponse(_) => Err(ProtocolError::bad_request(
            "response variant cannot be sent as a request",
        )),
    }
}

/// `dispatch::find` keys the registry by SUB-variant name, so each request
/// variant needs its own inventory entry - without one the router answers
/// `NotImplemented` even though the handler above exists.
///
/// `UserSession` is the tier: the permission split (`events.read` vs
/// `events.read_all`) is finer than any session tier can express, so the real
/// gate is `resolve_scope`, and a role-based `Admin` tier here would lock out
/// the very users `events.read` was seeded for.
macro_rules! register_events_variant {
    ($variant:literal, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::UserSession,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_events_browser_dispatch,
            }
        }
    };
}

register_events_variant!("EventsBrowseRequest", "tentaflow_ws_handler_events_browse");
register_events_variant!("EventsTreeRequest", "tentaflow_ws_handler_events_tree");
register_events_variant!("EventsRunRequest", "tentaflow_ws_handler_events_run");
register_events_variant!("EventsStepIoRequest", "tentaflow_ws_handler_events_step_io");

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    use crate::db::DbPool;
    use crate::events::store::{append, RunEvent};
    use crate::events::EventPayload;
    use crate::flow_engine::dispatcher::FlowActor;
    use crate::services::rbac::OrgContext;

    /// The event log is reached through a process-global pool, so the tests
    /// share ONE temporary database - kept alive here for the length of the
    /// process. Every test therefore scopes its assertions to a session id of
    /// its own instead of assuming an empty table.
    static EVENTS_DIR: OnceLock<tempfile::TempDir> = OnceLock::new();

    fn events_pool() -> DbPool {
        let dir = EVENTS_DIR.get_or_init(|| tempfile::tempdir().expect("tempdir"));
        let _ = crate::events::db::init(&dir.path().join("events.db"));
        crate::events::db::pool().expect("events pool")
    }

    fn request_started() -> EventPayload {
        EventPayload::RequestStarted {
            model: Some("qwen3".into()),
            flow_id: None,
            service_type: Some("llm".into()),
            modality: Some("text".into()),
            bus_source: None,
            repeats: None,
        }
    }

    /// A principal: the session's 16 raw bytes and the uuid string the writer
    /// stamps into `actor_user_id`, which is what the ACL compares.
    struct Principal {
        bytes: [u8; 16],
        uuid: String,
    }

    fn principal() -> Principal {
        let id = uuid::Uuid::new_v4();
        Principal {
            bytes: *id.as_bytes(),
            uuid: id.to_string(),
        }
    }

    fn ctx_with(who: &Principal, permissions: &[&str]) -> HandlerContext {
        let ctx = HandlerContext {
            session: SessionAuth::UserSession {
                user_id: who.bytes,
                role: None,
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: crate::dispatch::state::AppState::for_test(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: Some(OrgContext {
                user_id: who.uuid.clone(),
                org_id: "org-test".to_string(),
                role_id: "role-test".to_string(),
                permissions: permissions.iter().map(|p| p.to_string()).collect(),
            }),
        };
        crate::dispatch::seed_session_account(&ctx);
        ctx
    }

    /// Seeds one run owned by `who`, inside `session_id` so the test can find
    /// its own rows in the shared log.
    fn seed_run(run_id: &str, session_id: &str, who: &str, at_ms: i64) {
        let pool = events_pool();
        append(
            &pool,
            RunEvent::new(
                run_id,
                at_ms,
                FlowOrigin::Chat,
                &FlowActor::user(who),
                request_started(),
            )
            .with_session(session_id)
            .with_org("org-test"),
        )
        .expect("append");
    }

    /// Like `seed_run`, in another organisation.
    fn seed_run_in_org(run_id: &str, session_id: &str, org_id: &str) {
        append(
            &events_pool(),
            RunEvent::new(
                run_id,
                300,
                FlowOrigin::Chat,
                &FlowActor::user("someone"),
                request_started(),
            )
            .with_session(session_id)
            .with_org(org_id),
        )
        .expect("append");
    }

    fn expect_browse(body: MessageBody) -> EventsBrowseResponse {
        match body {
            MessageBody::EventsBody(EventsPayload::BrowseResponse(r)) => r,
            other => panic!("unexpected response: {other:?}"),
        }
    }

    /// `events.read_all` widens the runs of the caller's organisation, never the
    /// organisation: naming another one in the request does not reach it.
    #[tokio::test]
    async fn read_all_is_pinned_to_the_callers_organisation() {
        let auditor = principal();
        let session = format!("sess-{}", uuid::Uuid::new_v4());
        let auditor_ctx = ctx_with(&auditor, &[PERM_READ_ALL]);
        seed_run("run-own-org", &session, "anna", 100);
        seed_run_in_org("run-other-org", &session, "org-other");

        let unnamed = expect_browse(
            browse(
                &auditor_ctx,
                &EventsBrowseRequest {
                    session_id: Some(session.clone()),
                    ..EventsBrowseRequest::default()
                },
                EventView::Rows,
            )
            .expect("browse"),
        );
        let runs: Vec<&str> = unnamed.rows.iter().map(|r| r.run_id.as_str()).collect();
        assert_eq!(runs, vec!["run-own-org"]);

        let named = expect_browse(
            browse(
                &auditor_ctx,
                &EventsBrowseRequest {
                    session_id: Some(session.clone()),
                    org_id: Some("org-other".into()),
                    ..EventsBrowseRequest::default()
                },
                EventView::Rows,
            )
            .expect("browse"),
        );
        let runs: Vec<&str> = named.rows.iter().map(|r| r.run_id.as_str()).collect();
        assert_eq!(
            runs,
            vec!["run-own-org"],
            "naming another organisation must not reach its runs"
        );
    }

    /// The criterion the whole feature exists to satisfy: the visibility scope
    /// comes from the SESSION, and nothing in the request can widen it.
    ///
    /// The restriction and the request filters meet here on purpose. Elsewhere
    /// they never do - the filter tests run unrestricted and the ACL tests send
    /// no filters - so a change that let a named `actor_id` (or an org, session
    /// or free-text filter) escape the narrowing would be invisible. Each filter
    /// below names a value that belongs to ANOTHER principal, and each must come
    /// back empty rather than come back with her rows.
    #[tokio::test]
    async fn a_restricted_caller_cannot_widen_scope_by_naming_another_principal() {
        let anna = principal();
        let marek = principal();
        let session = format!("sess-{}", uuid::Uuid::new_v4());
        let marek_ctx = ctx_with(&marek, &[PERM_READ]);
        let anna_run = format!("run-anna-{}", uuid::Uuid::new_v4());
        let marek_run = format!("run-marek-{}", uuid::Uuid::new_v4());

        seed_run(&anna_run, &session, &anna.uuid, 100);
        seed_run(&marek_run, &session, &marek.uuid, 200);

        // The payload names anna as the actor. `actor_user_id` is derived from
        // marek's session and the two are ANDed, so the page is empty - the
        // request field selects WITHIN the caller's scope and never replaces it.
        let named = EventsBrowseRequest {
            session_id: Some(session.clone()),
            actor_id: Some(anna.uuid.clone()),
            ..EventsBrowseRequest::default()
        };
        let resp = expect_browse(browse(&marek_ctx, &named,EventView::Rows).expect("browse"));
        assert!(
            resp.rows.is_empty(),
            "naming another principal's actor_id must not reach her rows: {:?}",
            resp.rows.iter().map(|r| &r.run_id).collect::<Vec<_>>()
        );
        assert!(resp.scoped_to_self, "the page is still a narrowed one");

        // Free text that matches only anna's run id: the search predicate is
        // ANDed with the visibility predicate, not substituted for it.
        let searched = EventsBrowseRequest {
            session_id: Some(session.clone()),
            search: Some(anna_run.clone()),
            ..EventsBrowseRequest::default()
        };
        let resp = expect_browse(browse(&marek_ctx, &searched,EventView::Rows).expect("browse"));
        assert!(
            resp.rows.is_empty(),
            "searching for another principal's run id must not surface it"
        );

        // Every filter the request carries, all pointed at anna at once.
        let everything = EventsBrowseRequest {
            origins: Some(vec!["chat".into()]),
            actor_id: Some(anna.uuid.clone()),
            org_id: Some("org-test".into()),
            session_id: Some(session.clone()),
            search: Some(anna_run.clone()),
            from_ms: Some(0),
            to_ms: Some(1_000),
            limit: 100,
            ..EventsBrowseRequest::default()
        };
        let resp = expect_browse(browse(&marek_ctx, &everything,EventView::Rows).expect("browse"));
        assert!(
            resp.rows.is_empty(),
            "no combination of request filters widens a session-derived scope"
        );

        // And the narrowing is a narrowing, not a blanket empty page: marek
        // naming HIMSELF still reads his own rows, so the refusals above are the
        // ACL and not a filter that matches nothing.
        let own = EventsBrowseRequest {
            session_id: Some(session.clone()),
            actor_id: Some(marek.uuid.clone()),
            ..EventsBrowseRequest::default()
        };
        let resp = expect_browse(browse(&marek_ctx, &own,EventView::Rows).expect("browse"));
        let runs: Vec<&str> = resp.rows.iter().map(|r| r.run_id.as_str()).collect();
        assert_eq!(runs, vec![marek_run.as_str()]);
    }

    /// The log keeps the ids of a flow and its blocks, the page shows their
    /// names: a search has to find a run under what its reader sees, on every
    /// page and branch, and only among the runs that reader may see.
    #[tokio::test]
    async fn search_finds_runs_by_the_flow_and_block_names_they_are_shown_under() {
        let (anna, marek) = (principal(), principal());
        let ctx = ctx_with(&anna, &[PERM_READ]);
        let flow = |name: &str, block: &str| {
            let id = uuid::Uuid::new_v4().to_string();
            let node = serde_json::json!({ "id": "m1", "type": "llm", "label": block });
            let graph = serde_json::json!({ "nodes": [node], "edges": [] });
            let db = ctx.state.db.write().expect("main db");
            db.execute(
                "INSERT INTO flows (id, name, flow_json) VALUES (?1, ?2, ?3)",
                rusqlite::params![id, name, graph.to_string()],
            )
            .expect("flow");
            id
        };
        let run = |who: &Principal, flow_id: &str, at_ms: i64, parent: Option<&str>| {
            let id = uuid::Uuid::new_v4().to_string();
            let started = EventPayload::RequestStarted {
                model: None,
                flow_id: Some(flow_id.into()),
                service_type: None,
                modality: None,
                bus_source: None,
                repeats: None,
            };
            let step = EventPayload::StepStart {
                step: "llm".into(),
                parent_call_id: parent.map(Into::into),
            };
            let event = |payload| {
                RunEvent::new(&id, at_ms, FlowOrigin::Chat, &FlowActor::user(&who.uuid), payload)
                    .with_org("org-test")
                    .with_session(&id)
            };
            append(&events_pool(), event(started)).expect("append");
            append(&events_pool(), event(step).with_node("m1")).expect("append");
            id
        };
        let returns = flow("Obsługa ZWROTÓW", "Świeża odpowiedź");
        let other = flow("Faktury", "Klasyfikacja");
        let first = run(&anna, &returns, 1, None);
        // The same node id inside an agent is a block of another flow.
        let nested = run(&anna, &returns, 2, Some("call"));
        let last = run(&anna, &returns, 3, None);
        let invoice = run(&anna, &other, 4, None);
        run(&marek, &returns, 5, None);

        let request = |search: &str| EventsBrowseRequest {
            search: Some(search.into()),
            limit: 2,
            ..EventsBrowseRequest::default()
        };
        let conversations = |search: &str| {
            let mut asked = request(search);
            let mut found = Vec::new();
            loop {
                let branch = events::browse::Branch::Conversations;
                let page = browse(&ctx, &asked, EventView::Tree(branch)).expect("tree");
                let MessageBody::EventsBody(EventsPayload::TreeResponse {
                    groups, next_cursor, ..
                }) = page
                else {
                    panic!("unexpected response: {page:?}")
                };
                found.extend(groups.into_iter().map(|g| g.anchor.run_id));
                asked.cursor = next_cursor;
                if asked.cursor.is_none() {
                    return found;
                }
            }
        };
        let of_flow = [last.clone(), nested, first.clone()];
        assert_eq!(conversations("Obsługa ZWROTÓW"), of_flow);
        assert_eq!(conversations("zwrotó"), of_flow);
        assert_eq!(conversations("ŚWIEŻA"), [last, first.clone()]);
        assert_eq!(conversations("klasyfikacja"), [invoice]);
        for literal in ["Obsługa_ZWROTÓW", "Obsługa%", "%"] {
            assert!(conversations(literal).is_empty(), "{literal}");
        }

        let branch = events::browse::Branch::Questions(&first);
        let questions = browse(&ctx, &request("zwrotów"), EventView::Tree(branch)).expect("branch");
        assert!(matches!(questions,
            MessageBody::EventsBody(EventsPayload::TreeResponse { groups, .. }) if groups.len() == 1));
        let rows = expect_browse(browse(&ctx, &request("zwrotów"), EventView::Rows).expect("rows"));
        assert_eq!(rows.rows.len(), 2);
        assert!(rows.rows.iter().all(|r| r.flow_name.as_deref() == Some("Obsługa ZWROTÓW")));
    }

    /// Other screens link to a run only for a caller this browser would show it
    /// to, so the answer has to follow the same scope and leak nothing itself.
    #[tokio::test]
    async fn a_run_opens_only_for_a_caller_who_may_read_it() {
        let anna = principal();
        let marek = principal();
        let run = format!("run-opens-{}", uuid::Uuid::new_v4());
        let foreign = format!("run-foreign-{}", uuid::Uuid::new_v4());
        seed_run(&run, "sess-opens", &anna.uuid, 100);
        seed_run_in_org(&foreign, "sess-opens", "org-other");

        assert!(run_opens(&ctx_with(&anna, &[PERM_READ]), &run));
        assert!(!run_opens(&ctx_with(&anna, &[]), &run));
        assert!(!run_opens(&ctx_with(&marek, &[PERM_READ]), &run));
        let auditor = ctx_with(&marek, &[PERM_READ_ALL]);
        assert!(run_opens(&auditor, &run));
        assert!(!run_opens(&auditor, &foreign));
        assert!(!run_opens(&auditor, "run-that-expired"));
    }
}
