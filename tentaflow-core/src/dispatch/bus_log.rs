// =============================================================================
// File: dispatch/bus_log.rs - TentaBus message journal browser (TB-05 D3)
// =============================================================================
// SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md section 3.9-3.14. A child module
// of `dispatch/bus.rs` (declared there with `#[path]`) so it reaches the gates
// that stay private to that file.
//
// `LogQueryRequest` is gated by `bus.log` (matrix, risk "medium"): reading what
// went over the bus is not part of administering it, and an organization Admin
// does not get it for free. `LogExternalScriptRequest` is a configuration aid
// and keeps the gate of the bridges (`bus.bridge` + org Admin).
//
// Only rows of topics the caller may consume leave a node: the statement itself
// names them, so another topic shows neither a row nor a cursor. `bus.log`
// alone shows nothing.
//
// Where the rows are:
//   - PostgreSQL: one database for the whole mesh. The node that holds the
//     password secret of the bridge asks it; any other node passes the request
//     to the nodes of the instance at once and takes the first answer (the
//     request travels as an ordinary app-route call, so the executing node
//     rebuilds the rights of the caller from its own database).
//   - SQLite: one file per node. The node asked queries its own file and every
//     other node of the instance (the list the statistics ask) in parallel,
//     merges the pages (a record the files of two nodes both hold is shown
//     once) and names the nodes that gave nothing, with why, so the screen can
//     say the answer is partial.
//
// The key of a message is searched by its keyed hash, computed here with the
// key the organization uses on write. The clear key goes to no SQL statement,
// no audit row and no log; it does travel (inside the encrypted mesh channel)
// to a peer that has to run the query, which hashes it itself.
//
// Audit: one `bus.log.browse` row on every node that answers a request. A
// request relayed by another node (`Routing::Forward` from a client, or this
// handler asking its peers) is recorded with `via=<that node>`, which comes
// from the assertion the request arrived with: a client cannot leave a browse
// without a row. A relayed request does not fan out again. A row carries the
// filters, never the content and never the key. No page leaves a node whose
// audit row was not written.
//
// Only a node of a build that keeps these rules is asked, or reached by an
// explicit forward (`BUS_FEATURE_JOURNAL_BROWSE`), and what a peer answers is
// checked against the topics THIS node lets the caller read before it is
// merged: a peer whose rights differ is named as incomplete, never trimmed in
// silence (a trimmed page would still show its cursor and its "more").
//
// A bridge of another environment than the node is refused before its secret,
// its file or its database is touched: a dev node must never read prod data
// because the configuration of a prod bridge reached it.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::time::Duration;

use futures::StreamExt;

use tentaflow_protocol::{
    BusBridgeSecretValue, BusEnvelope, BusLogCursorWire, BusLogNodeWire, BusLogRowWire,
    BusLogSourceWire, BusPayload, MessageBody, ProtocolError, ProtocolErrorCode,
};

use super::{gate, gate_bridge, run_blocking, Gate, HandlerContext};
use crate::bus::bridge::journal::browse::{
    self, BrowseError, Fetched, NodePage, Query, DEFAULT_LIMIT, DEFAULT_RANGE_MS, MAX_LIMIT,
    STATEMENT_TIMEOUT,
};
use crate::bus::bridge::journal::{self, Backend, JournalSettings};
use crate::bus::bridge::model::{BridgeConfig, BridgeKind, BridgeSecret, SECRET_NAMES};
use crate::bus::bridge::store::{self, BridgeStoreError};
use crate::bus::replication::frames::BUS_FEATURE_JOURNAL_BROWSE;
use crate::bus::{self, BusCallContext};
use crate::code_studio::remote_proxy;
use crate::db::repository;
use crate::dispatch::RequestOrigin;
use crate::metrics::traffic::cluster::PeerTarget;

/// The permission of the journal screen (matrix of the instance).
pub(crate) const PERM_LOG: &str = "bus.log";

/// How long the answer of a peer is waited for (the banner of the screen says
/// "no data from node X within 3 seconds"). A peer that has to open a
/// PostgreSQL connection is given the statement timeout on top.
const PEER_TIMEOUT: Duration = Duration::from_secs(3);
/// What the query of a file may take for a relayed request: less than the time
/// the asking node waits, so a slow file is reported and not only missed.
const PEER_FILE_TIMEOUT: Duration = Duration::from_millis(2_500);
/// The longest content of one row sent to the screen.
const MAX_CONTENT_BYTES: usize = 64 * 1024;
/// A clock a little ahead of ours must not hide the newest rows.
const CLOCK_SKEW_MS: i64 = 60_000;

const PAYLOAD_STATES: &[&str] = &[
    "none",
    "masked",
    "full",
    "truncated",
    "omitted_binary",
    "omitted_error",
];

/// `bus.log` in the instance matrix. Not tied to the org Admin role: the
/// owner of the instance decides who may read the journal.
pub(super) fn gate_log(ctx: &HandlerContext, instance_id: &str) -> Result<Gate, ProtocolError> {
    gate(ctx, instance_id, PERM_LOG)
}

// -----------------------------------------------------------------------------
// Errors
// -----------------------------------------------------------------------------

fn invalid(detail: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::bad_request(format!("bus.log_invalid_query: {detail}"))
}

const SECRET_UNAVAILABLE: &str = "bus.log_secret_unavailable";

fn secret_unavailable() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::NotAvailable,
        format!("{SECRET_UNAVAILABLE}: no node holds the password of the journal database"),
    )
}

const KEY_UNAVAILABLE: &str = "bus.log_key_unavailable";

/// The key that hashes message keys is not on this node (not arrived yet, or
/// unreadable): a search by key would miss rows without saying so.
fn key_unavailable() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::NotAvailable,
        format!("{KEY_UNAVAILABLE}: the key that hashes message keys is not available"),
    )
}

fn topic_denied(topic: &str) -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::PolicyDenied,
        format!("bus.log_topic_denied: no right to read the topic '{topic}'"),
    )
}

const NODE_TIMEOUT: &str = "bus.log_node_timeout";

const RIGHTS_MISMATCH: &str = "bus.log_rights_mismatch";

/// A peer answered rows of a topic this node does not let the caller read: its
/// rights differ from ours (or its build predates the filter). Its page is not
/// used at all.
fn rights_mismatch() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::NotAvailable,
        format!("{RIGHTS_MISMATCH}: the node answered rows the caller may not read here"),
    )
}

fn environment_mismatch(bridge: &str, node: &str) -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::PolicyDenied,
        format!(
            "bus.log_environment_mismatch: the journal is of the environment '{bridge}', this node of '{node}'"
        ),
    )
}

fn node_unsupported(node_id: &str) -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::NotAvailable,
        format!(
            "bus.log_node_unsupported: node '{node_id}' cannot browse the journal on behalf of another node"
        ),
    )
}

fn audit_failed() -> ProtocolError {
    ProtocolError::internal("bus.log_audit_failed: the browse could not be audited")
}

fn browse_error(e: BrowseError) -> ProtocolError {
    if e.code == "secret_unavailable" {
        return secret_unavailable();
    }
    let code = if e.code == "timeout" || e.code == "query_timeout" {
        "bus.log_timeout"
    } else {
        "bus.log_backend_error"
    };
    ProtocolError::new(
        ProtocolErrorCode::NotAvailable,
        format!("{code}: {}", e.code),
    )
}

fn store_error(e: BridgeStoreError) -> ProtocolError {
    tracing::warn!(error = %e, "tentabus journal browser: bridge store error");
    ProtocolError::internal("bus.bridge_db_error")
}

// -----------------------------------------------------------------------------
// The request, resolved
// -----------------------------------------------------------------------------

/// What the request asks for, with the defaults filled in and the limits kept.
#[derive(Clone)]
struct Params {
    bridge_id: String,
    topic: Option<String>,
    from_ms: i64,
    to_ms: i64,
    partition: Option<i32>,
    offset: Option<i64>,
    correlation_id: Option<String>,
    key: Option<BusBridgeSecretValue>,
    payload_state: Option<String>,
    limit: usize,
    newer: bool,
    cursor: Option<BusLogCursorWire>,
    include_content: bool,
}

fn non_empty(text: &Option<String>) -> Option<String> {
    text.as_ref()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

impl Params {
    fn resolve(request: &BusPayload) -> Result<Self, ProtocolError> {
        let BusPayload::LogQueryRequest {
            bridge_id,
            topic,
            from_ms,
            to_ms,
            partition,
            offset,
            correlation_id,
            key,
            payload_state,
            limit,
            direction,
            cursor,
            include_content,
        } = request
        else {
            return Err(ProtocolError::internal("bus.log_wrong_variant"));
        };
        let newer = match direction.as_str() {
            "" | "older" => false,
            "newer" => true,
            other => return Err(invalid(format!("direction '{other}'"))),
        };
        if newer && cursor.is_none() {
            return Err(invalid("direction 'newer' needs a cursor"));
        }
        let now = bus::now_ms();
        let to = to_ms.unwrap_or(now + CLOCK_SKEW_MS);
        let from = from_ms.unwrap_or(to.saturating_sub(DEFAULT_RANGE_MS));
        if from >= to {
            return Err(invalid("the range of time is empty"));
        }
        let limit = match *limit as usize {
            0 => DEFAULT_LIMIT,
            n => n.min(MAX_LIMIT),
        };
        let payload_state = non_empty(payload_state);
        if let Some(state) = &payload_state {
            if !PAYLOAD_STATES.contains(&state.as_str()) {
                return Err(invalid(format!("payload_state '{state}'")));
            }
        }
        let partition = partition
            .map(|p| i32::try_from(p).map_err(|_| invalid("partition")))
            .transpose()?;
        let offset = offset
            .map(|o| i64::try_from(o).map_err(|_| invalid("offset")))
            .transpose()?;
        Ok(Self {
            bridge_id: bridge_id.clone(),
            topic: non_empty(topic),
            from_ms: from,
            to_ms: to,
            partition,
            offset,
            correlation_id: non_empty(correlation_id),
            key: key.clone().filter(|k| !k.expose().is_empty()),
            payload_state,
            limit,
            newer,
            cursor: cursor.clone(),
            include_content: *include_content,
        })
    }

    /// The request as a peer receives it: the range and the limit are the ones
    /// this node decided on, so every node answers the same question.
    fn as_request(&self) -> BusPayload {
        BusPayload::LogQueryRequest {
            bridge_id: self.bridge_id.clone(),
            topic: self.topic.clone(),
            from_ms: Some(self.from_ms),
            to_ms: Some(self.to_ms),
            partition: self.partition.and_then(|p| u32::try_from(p).ok()),
            offset: self.offset.and_then(|o| u64::try_from(o).ok()),
            correlation_id: self.correlation_id.clone(),
            key: self.key.clone(),
            payload_state: self.payload_state.clone(),
            limit: u32::try_from(self.limit).unwrap_or(0),
            direction: if self.newer { "newer" } else { "older" }.to_string(),
            cursor: self.cursor.clone(),
            include_content: self.include_content,
        }
    }

    /// The statement parameters; `topics` are the ones the caller may read,
    /// `key_hash` is the hash of the key, never the key.
    fn query(&self, g: &Gate, topics: Vec<String>, key_hash: Option<Vec<u8>>) -> Query {
        Query {
            source_id: g.instance.as_str().to_string(),
            org_id: g.org_id.clone(),
            topics,
            topic: self.topic.clone(),
            from_ms: self.from_ms,
            to_ms: self.to_ms,
            partition: self.partition,
            offset: self.offset,
            correlation_id: self.correlation_id.clone(),
            key_hash,
            payload_state: self.payload_state.clone(),
            limit: self.limit,
            newer: self.newer,
            cursor: self.cursor.clone(),
            with_payload: self.include_content,
        }
    }

    /// The audit details: the filters, whether a key was given, the node that
    /// relayed the request, nothing of the content and nothing of the key.
    fn audit_details(&self, via: Option<&str>) -> String {
        let text = |t: &Option<String>| t.as_deref().unwrap_or("-").to_string();
        let via = via.map_or(String::new(), |node| format!(" via={node}"));
        format!(
            "topic={} from_ms={} to_ms={} partition={} offset={} correlation_id={} key_given={} payload_state={} limit={} direction={} paged={} content={}{via}",
            text(&self.topic),
            self.from_ms,
            self.to_ms,
            self.partition.map_or("-".to_string(), |p| p.to_string()),
            self.offset.map_or("-".to_string(), |o| o.to_string()),
            text(&self.correlation_id),
            self.key.is_some(),
            text(&self.payload_state),
            self.limit,
            if self.newer { "newer" } else { "older" },
            self.cursor.is_some(),
            self.include_content,
        )
    }
}

// -----------------------------------------------------------------------------
// Rows of this node
// -----------------------------------------------------------------------------

/// The answer of one node.
struct NodeAnswer {
    rows: Vec<BusLogRowWire>,
    /// The node holds more rows in the direction that was asked.
    more: bool,
}

fn label_of(ctx: &HandlerContext, labels: &mut HashMap<String, String>, node: &str) -> String {
    labels
        .entry(node.to_string())
        .or_insert_with(|| {
            let name = crate::dispatch::app_route::node_display_name_in(&ctx.state, node);
            if name.is_empty() {
                node.chars().take(8).collect()
            } else {
                name
            }
        })
        .clone()
}

fn cut_content(bytes: &[u8]) -> (String, bool) {
    if bytes.len() <= MAX_CONTENT_BYTES {
        return (String::from_utf8_lossy(bytes).into_owned(), false);
    }
    let mut end = MAX_CONTENT_BYTES;
    // Do not cut a character in two (at most 3 bytes back).
    while end > 0 && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
        end -= 1;
    }
    (String::from_utf8_lossy(&bytes[..end]).into_owned(), true)
}

/// Turns what a backend returned into rows for the screen: the content only
/// when the caller asked for it AND may read the topic (the read rule of the
/// caller is applied on top of the one the journal wrote under); a row whose
/// content the caller may not see says so.
async fn finish_rows(
    ctx: &HandlerContext,
    g: &Gate,
    fetched: Vec<Fetched>,
    include_content: bool,
) -> Result<Vec<BusLogRowWire>, ProtocolError> {
    let (ctx2, g2) = (ctx.clone(), g.clone());
    run_blocking(move || {
        let bctx: BusCallContext = super::bus_ctx(&g2);
        let mut labels = HashMap::new();
        let mut out = Vec::with_capacity(fetched.len());
        for Fetched {
            mut row,
            has_payload,
            payload,
        } in fetched
        {
            row.node_label = label_of(&ctx2, &mut labels, &row.logged_by);
            row.content = None;
            row.content_hidden = false;
            row.content_cut = false;
            if include_content && has_payload {
                let cut = row.payload_state == "truncated";
                let visible = payload
                    .as_deref()
                    .and_then(|bytes| g2.svc.journal_content_view(&bctx, &row.topic, bytes, cut));
                match visible {
                    Some(bytes) => {
                        let (text, cut) = cut_content(&bytes);
                        row.content = Some(text);
                        row.content_cut = cut;
                    }
                    None => row.content_hidden = true,
                }
            }
            out.push(row);
        }
        Ok(out)
    })
    .await
}

/// The secrets of the bridge this node can open.
async fn local_secrets(
    ctx: &HandlerContext,
    g: &Gate,
    bridge_id: &str,
) -> Result<std::collections::BTreeMap<String, BridgeSecret>, ProtocolError> {
    let (ctx2, g2, id) = (ctx.clone(), g.clone(), bridge_id.to_string());
    run_blocking(move || {
        let mut found = std::collections::BTreeMap::new();
        for name in SECRET_NAMES {
            let secret = store::secret_get(
                &ctx2.state.db,
                &ctx2.state.settings_cipher,
                g2.instance.as_str(),
                &g2.org_id,
                &id,
                name,
            )
            .map_err(store_error)?;
            if let Some(secret) = secret {
                found.insert((*name).to_string(), secret);
            }
        }
        Ok(found)
    })
    .await
}

/// PostgreSQL: this node asks the database when it can open the password.
/// `Ok(None)`: it cannot (another node has to).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn ask_postgres(
    ctx: &HandlerContext,
    g: &Gate,
    config: &BridgeConfig,
    params: &Params,
    query: Query,
) -> Result<Option<NodeAnswer>, ProtocolError> {
    let secrets = local_secrets(ctx, g, &params.bridge_id).await?;
    let browser = match browse::PgBrowser::connect(
        config,
        &secrets,
        g.svc.node_environment(),
        STATEMENT_TIMEOUT,
    )
    .await
    {
        Ok(browser) => browser,
        Err(e) if e.code == "secret_unavailable" => return Ok(None),
        Err(e) => return Err(browse_error(e)),
    };
    let page = browser.query(&query).await.map_err(browse_error)?;
    let rows = finish_rows(ctx, g, page.rows, params.include_content).await?;
    Ok(Some(NodeAnswer {
        rows,
        more: page.more,
    }))
}

#[cfg(any(target_os = "ios", target_os = "android"))]
async fn ask_postgres(
    _ctx: &HandlerContext,
    _g: &Gate,
    _config: &BridgeConfig,
    _params: &Params,
    _query: Query,
) -> Result<Option<NodeAnswer>, ProtocolError> {
    Ok(None)
}

/// SQLite: the file of this node (none yet: nothing was logged here).
async fn ask_file(
    ctx: &HandlerContext,
    g: &Gate,
    data_dir: &Path,
    params: &Params,
    query: Query,
    timeout: Duration,
) -> Result<NodeAnswer, ProtocolError> {
    let Some(path) = journal::sqlite::existing_file(data_dir, &params.bridge_id) else {
        return Ok(NodeAnswer {
            rows: Vec::new(),
            more: false,
        });
    };
    let page = browse::query_file_async(path, query, timeout)
        .await
        .map_err(browse_error)?;
    let rows = finish_rows(ctx, g, page.rows, params.include_content).await?;
    Ok(NodeAnswer {
        rows,
        more: page.more,
    })
}

// -----------------------------------------------------------------------------
// Peers
// -----------------------------------------------------------------------------

/// The other nodes of the instance, each with why it cannot be asked (a node
/// that is no member is not on the list, one whose build lacks the rules of
/// this browser is `unsupported`). `Err` when the membership cannot be read.
async fn peers(ctx: &HandlerContext, g: &Gate) -> Result<Vec<PeerTarget>, &'static str> {
    let (svc, db, org) = (g.svc.clone(), ctx.state.db.clone(), g.org_id.clone());
    tokio::task::spawn_blocking(move || svc.peers_supporting(&db, &org, BUS_FEATURE_JOURNAL_BROWSE))
        .await
        .map_err(|_| "membership_unknown")?
}

/// The same question, answered by `node_id` from its own data.
async fn ask_peer(
    ctx: &HandlerContext,
    instance_id: &str,
    node_id: &str,
    params: &Params,
    wait: Duration,
) -> Result<NodeAnswer, ProtocolError> {
    let body = MessageBody::BusBody(BusEnvelope {
        instance_id: instance_id.to_string(),
        payload: params.as_request(),
    });
    let bytes = tentaflow_protocol::cbor::encode(&body)
        .map_err(|e| ProtocolError::internal(format!("bus.log_encode: {e}")))?;
    let answer = tokio::time::timeout(
        wait,
        crate::dispatch::app_route::forward_to_node(ctx, node_id, bytes),
    )
    .await
    .map_err(|_| {
        ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            format!("{NODE_TIMEOUT}: the node did not answer in time"),
        )
    })??;
    match answer {
        MessageBody::BusBody(BusEnvelope {
            payload:
                BusPayload::LogQueryResponse {
                    rows, older, newer, ..
                },
            ..
        }) => {
            let more = if params.newer {
                newer.is_some()
            } else {
                older.is_some()
            };
            Ok(NodeAnswer { rows, more })
        }
        _ => Err(ProtocolError::internal("bus.log_unexpected_answer")),
    }
}

// -----------------------------------------------------------------------------
// The handler
// -----------------------------------------------------------------------------

fn node_wire(ctx: &HandlerContext, node_id: &str, reason: Option<&str>) -> BusLogNodeWire {
    let mut labels = HashMap::new();
    BusLogNodeWire {
        node_id: node_id.to_string(),
        node_label: label_of(ctx, &mut labels, node_id),
        reason: reason.map(str::to_string),
    }
}

/// Why a node gave no rows, as the answer names it.
fn missing_reason(e: &ProtocolError) -> &'static str {
    if e.message.starts_with(KEY_UNAVAILABLE) {
        "key_unavailable"
    } else if e.message.starts_with(RIGHTS_MISMATCH) {
        "rights_mismatch"
    } else if e.message.starts_with(NODE_TIMEOUT) {
        "no_answer"
    } else if e.message.starts_with("bus.log_") {
        "query_failed"
    } else if matches!(
        e.code,
        ProtocolErrorCode::AppUnavailable
            | ProtocolErrorCode::PolicyDenied
            | ProtocolErrorCode::AuthRequired
    ) {
        "refused"
    } else {
        "unreachable"
    }
}

/// Whether every row of a page is one the caller may read here: of the
/// instance asked, of a topic in `readable`.
fn page_is_readable(rows: &[BusLogRowWire], instance_id: &str, readable: &HashSet<String>) -> bool {
    rows.iter()
        .all(|row| row.source_id == instance_id && readable.contains(&row.topic))
}

/// A page of a peer, refused whole when it holds a row the caller may not read
/// here.
fn vetted(
    answer: Result<NodeAnswer, ProtocolError>,
    instance_id: &str,
    readable: &HashSet<String>,
) -> Result<NodeAnswer, ProtocolError> {
    let answer = answer?;
    if page_is_readable(&answer.rows, instance_id, readable) {
        Ok(answer)
    } else {
        Err(rights_mismatch())
    }
}

/// An explicit forward of a journal browse (`Routing::Forward` of a client)
/// goes only to a node whose build keeps the rules of this one: an older node
/// would answer rows of every topic and leave no audit row. Called by
/// `app_route::forward_to_node` for every forwarded body; anything that is not
/// a browse passes.
pub(crate) async fn check_forward_target(
    node_id: &str,
    body: &MessageBody,
) -> Result<(), ProtocolError> {
    let MessageBody::BusBody(BusEnvelope {
        instance_id,
        payload: BusPayload::LogQueryRequest { .. },
    }) = body
    else {
        return Ok(());
    };
    let instance = bus::instance::BusInstanceId::parse(instance_id)
        .map_err(|_| ProtocolError::bad_request("bus.log_invalid_query: instance"))?;
    let Some(svc) = bus::instance(&instance) else {
        return Err(node_unsupported(node_id));
    };
    let node = node_id.to_string();
    let supported =
        tokio::task::spawn_blocking(move || svc.node_supports(&node, BUS_FEATURE_JOURNAL_BROWSE))
            .await
            .unwrap_or(false);
    if supported {
        Ok(())
    } else {
        Err(node_unsupported(node_id))
    }
}

/// The audit row of a browse; `Err` when it could not be written, and then no
/// page is answered.
async fn audit_browse(
    ctx: &HandlerContext,
    g: &Gate,
    params: &Params,
) -> Result<(), ProtocolError> {
    let via = match &ctx.origin {
        RequestOrigin::Forwarded { origin_node_id } => Some(origin_node_id.as_str()),
        RequestOrigin::Local => None,
    };
    let (ctx2, user, bridge, details) = (
        ctx.clone(),
        g.user_id.clone(),
        params.bridge_id.clone(),
        params.audit_details(via),
    );
    run_blocking(move || {
        repository::log_audit(
            &ctx2.state.db,
            Some(&user),
            None,
            "bus.log.browse",
            Some(&format!("bridge:{bridge}")),
            Some(&details),
            None,
            Some(&ctx2.state.local_node_id),
        )
        .map_err(|e| {
            tracing::error!(error = %e, "tentabus journal browser: the browse could not be audited");
            audit_failed()
        })
    })
    .await
}

pub(super) async fn log_query_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    request: &BusPayload,
) -> Result<BusPayload, ProtocolError> {
    let g = gate_log(ctx, instance_id)?;
    log_query_at(ctx, &g, instance_id, request, &crate::paths::data_dir()).await
}

/// `log_query_v1` with the directory of the journal files named (a test keeps
/// them in a directory of its own).
pub(super) async fn log_query_at(
    ctx: &HandlerContext,
    g: &Gate,
    instance_id: &str,
    request: &BusPayload,
    data_dir: &Path,
) -> Result<BusPayload, ProtocolError> {
    let g = g.clone();
    let params = Params::resolve(request)?;
    // A request that executes on behalf of another node answers from this
    // node's own data only.
    let on_behalf = remote_proxy::current_remote_origin_id().is_some();

    let (ctx2, g2, id) = (ctx.clone(), g.clone(), params.bridge_id.clone());
    let (config, environment) = run_blocking(move || {
        let row = store::get(&ctx2.state.db, g2.instance.as_str(), &g2.org_id, &id)
            .map_err(store_error)?
            .ok_or_else(|| ProtocolError::not_found("bus.bridge_not_found"))?;
        let config = BridgeConfig::from_row(&row).map_err(|e| {
            tracing::warn!(bridge = %row.bridge_id, error = %e, "stored bridge configuration is unreadable");
            ProtocolError::internal("bus.bridge_corrupt")
        })?;
        Ok((config, row.environment))
    })
    .await?;
    if config.kind != BridgeKind::MessageLog {
        return Err(ProtocolError::bad_request(
            "bus.log_not_a_journal: the bridge is not a message journal",
        ));
    }
    // Before anything of the journal is opened: the secret, the file, the
    // connection (the supervisor refuses to run such a bridge the same way).
    let node_environment = g.svc.node_environment();
    if tentaflow_protocol::environment::NodeEnvironment::parse(&environment)
        != Some(node_environment)
    {
        return Err(environment_mismatch(
            &environment,
            node_environment.as_str(),
        ));
    }
    let settings = JournalSettings::parse(&config.endpoint, &config.auth)
        .map_err(|e| ProtocolError::bad_request(format!("bus.log_journal_config: {}", e.code)))?;

    audit_browse(ctx, &g, &params).await?;

    let mut response = LogAnswer {
        backend: match settings.backend {
            Backend::Postgres => "postgres",
            Backend::Sqlite => "sqlite",
        }
        .to_string(),
        ..LogAnswer::default()
    };

    let (svc, bctx) = (g.svc.clone(), super::bus_ctx(&g));
    let readable = run_blocking(move || {
        svc.journal_readable_topics(&bctx)
            .map_err(super::map_bus_error)
    })
    .await?;
    if let Some(topic) = &params.topic {
        if !readable.contains(topic) {
            return Err(topic_denied(topic));
        }
    }
    if readable.is_empty() {
        return Ok(response.finish(&params, Vec::new(), 0, false));
    }
    let allowed: HashSet<String> = readable.iter().cloned().collect();

    // The key is searched by its keyed hash; without the hash key this node has
    // no query of its own to run.
    let query = match &params.key {
        None => Ok(None),
        Some(key) => g
            .svc
            .journal_key_hash(&g.org_id, key.expose().as_bytes())
            .map(|hash| Some(hash.to_vec()))
            .ok_or_else(key_unavailable),
    }
    .map(|key_hash| params.query(&g, readable, key_hash));
    let local = ctx.state.local_node_id.to_string();

    match settings.backend {
        Backend::Postgres => {
            let own = match query {
                Ok(query) => ask_postgres(ctx, &g, &config, &params, query)
                    .await?
                    .ok_or_else(secret_unavailable),
                Err(e) => Err(e),
            };
            let (node, answer) = match own {
                Ok(answer) => (local, answer),
                Err(e) if on_behalf => return Err(e),
                Err(e) => {
                    let nodes = peers(ctx, &g).await.map_err(|reason| {
                        browse_error(BrowseError {
                            code: reason.to_string(),
                            transient: true,
                        })
                    })?;
                    first_answer(
                        askable(nodes).0,
                        |node| {
                            let params = &params;
                            async move {
                                let wait = PEER_TIMEOUT + STATEMENT_TIMEOUT;
                                ask_peer(ctx, instance_id, &node, params, wait).await
                            }
                        },
                        e,
                        g.instance.as_str(),
                        &allowed,
                    )
                    .await?
                }
            };
            response.answered.push(node_wire(ctx, &node, None));
            let more = answer.more;
            Ok(response.finish(&params, answer.rows, 0, more))
        }
        Backend::Sqlite => {
            let own = match query {
                Ok(query) => {
                    let limit = if on_behalf {
                        PEER_FILE_TIMEOUT
                    } else {
                        STATEMENT_TIMEOUT
                    };
                    ask_file(ctx, &g, data_dir, &params, query, limit).await
                }
                Err(e) => Err(e),
            };
            // A request on behalf of another node answers from this file alone,
            // and says to that node why when it cannot.
            if on_behalf {
                let answer = own?;
                response.answered.push(node_wire(ctx, &local, None));
                let more = answer.more;
                return Ok(response.finish(&params, answer.rows, 0, more));
            }
            if let Err(e) = &own {
                tracing::warn!(error = %e.message, "tentabus journal browser: own file failed");
            }
            let (nodes, mut left_out) = match peers(ctx, &g).await {
                Ok(nodes) => askable(nodes),
                Err(reason) => (Vec::new(), vec![(String::new(), reason.to_string())]),
            };
            let gathered = gather(
                (local, own),
                nodes,
                |node| {
                    let params = &params;
                    async move { ask_peer(ctx, instance_id, &node, params, PEER_TIMEOUT).await }
                },
                Page {
                    limit: params.limit,
                    newer: params.newer,
                    instance_id: g.instance.as_str(),
                    readable: &allowed,
                },
            )
            .await;
            left_out.extend(
                gathered
                    .missing
                    .into_iter()
                    .map(|(node, reason)| (node, reason.to_string())),
            );
            if gathered.answered.is_empty() && left_out.iter().any(|(_, r)| r == "key_unavailable")
            {
                return Err(key_unavailable());
            }
            response.answered = gathered
                .answered
                .iter()
                .map(|n| node_wire(ctx, n, None))
                .collect();
            response.missing = left_out
                .iter()
                .map(|(node, reason)| node_wire(ctx, node, Some(reason)))
                .collect();
            Ok(response.finish(
                &params,
                gathered.merged.rows,
                gathered.merged.duplicates,
                gathered.merged.more,
            ))
        }
    }
}

/// The peers to ask, and the ones that cannot be asked with why.
fn askable(peers: Vec<PeerTarget>) -> (Vec<String>, Vec<(String, String)>) {
    let mut ask = Vec::new();
    let mut left_out = Vec::new();
    for peer in peers {
        match peer.unavailable {
            None => ask.push(peer.node_id),
            Some(reason) => left_out.push((peer.node_id, reason)),
        }
    }
    (ask, left_out)
}

/// PostgreSQL: the database is one, so the peers are asked all at once and the
/// first answer the caller may read here wins. `own` is why this node did not
/// answer itself; of the failures, the one of a node that reached the database
/// says the most.
async fn first_answer<F, Fut>(
    peers: Vec<String>,
    ask: F,
    own: ProtocolError,
    instance_id: &str,
    readable: &HashSet<String>,
) -> Result<(String, NodeAnswer), ProtocolError>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<NodeAnswer, ProtocolError>>,
{
    let tells = |e: &ProtocolError| {
        if e.message.starts_with("bus.log_timeout")
            || e.message.starts_with("bus.log_backend_error")
        {
            3
        } else if e.message.starts_with(KEY_UNAVAILABLE)
            || e.message.starts_with(NODE_TIMEOUT)
            || e.message.starts_with(RIGHTS_MISMATCH)
        {
            2
        } else if e.message.starts_with(SECRET_UNAVAILABLE) {
            1
        } else {
            0
        }
    };
    let mut asks: futures::stream::FuturesUnordered<_> = peers
        .into_iter()
        .map(|node| {
            let pending = ask(node.clone());
            async move { (node, pending.await) }
        })
        .collect();
    let mut cause = own;
    while let Some((node, result)) = asks.next().await {
        match vetted(result, instance_id, readable) {
            Ok(answer) => return Ok((node, answer)),
            Err(e) if tells(&e) > tells(&cause) => cause = e,
            Err(_) => {}
        }
    }
    Err(cause)
}

/// The pages of the nodes as one, and which nodes did and did not answer.
struct Gathered {
    merged: browse::Merged,
    answered: Vec<String>,
    missing: Vec<(String, &'static str)>,
}

/// What a merged page is, and what its rows may be.
struct Page<'a> {
    limit: usize,
    newer: bool,
    instance_id: &'a str,
    readable: &'a HashSet<String>,
}

/// SQLite: the page of this node and, in parallel, the page of every peer
/// (`ask`, which carries its own time limit). A node that fails or is too
/// slow is `missing`: the answer is partial and says so. So is a node whose
/// page holds a row the caller may not read here: its page is dropped whole,
/// before anything of it reaches the merge, the cursors or `more`.
async fn gather<F, Fut>(
    own: (String, Result<NodeAnswer, ProtocolError>),
    peers: Vec<String>,
    ask: F,
    page: Page<'_>,
) -> Gathered
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<NodeAnswer, ProtocolError>>,
{
    let mut pages = Vec::new();
    let (mut answered, mut missing) = (Vec::new(), Vec::new());
    let mut take = |node: String, result: Result<NodeAnswer, ProtocolError>| match vetted(
        result,
        page.instance_id,
        page.readable,
    ) {
        Ok(answer) => {
            answered.push(node);
            pages.push(NodePage {
                rows: answer.rows,
                more: answer.more,
            });
        }
        Err(e) => missing.push((node, missing_reason(&e))),
    };
    take(own.0, own.1);
    let asks = peers.into_iter().map(|node| {
        let pending = ask(node.clone());
        async move { (node, pending.await) }
    });
    for (node, result) in futures::future::join_all(asks).await {
        take(node, result);
    }
    Gathered {
        merged: browse::merge(pages, page.limit, page.newer),
        answered,
        missing,
    }
}

/// What the answer is built from.
#[derive(Default)]
struct LogAnswer {
    backend: String,
    answered: Vec<BusLogNodeWire>,
    missing: Vec<BusLogNodeWire>,
}

impl LogAnswer {
    /// The response: the page and the cursors that lead to its neighbours
    /// (`older` when there is more in the older direction, `newer` likewise).
    fn finish(
        self,
        params: &Params,
        rows: Vec<BusLogRowWire>,
        duplicates: u32,
        more: bool,
    ) -> BusPayload {
        let first = rows.first().map(browse::cursor_of);
        let last = rows.last().map(browse::cursor_of);
        // Rows are newest first. Going older from a page: the cursor is its
        // last row; going newer: its first. The side the caller came from
        // always has rows (the cursor itself bounds it). An empty page (the
        // rows were removed meanwhile) hands the request's cursor back on that
        // side, so there is a way back.
        let (older, newer) = match (rows.is_empty(), params.newer) {
            (true, false) => (None, params.cursor.clone()),
            (true, true) => (params.cursor.clone(), None),
            (false, true) => (last, if more { first } else { None }),
            (false, false) => (
                if more { last } else { None },
                if params.cursor.is_some() { first } else { None },
            ),
        };
        BusPayload::LogQueryResponse {
            rows,
            older,
            newer,
            backend: self.backend,
            nodes_answered: self.answered,
            nodes_missing: self.missing,
            duplicates_removed: duplicates,
            from_ms: params.from_ms,
            to_ms: params.to_ms,
        }
    }
}

// -----------------------------------------------------------------------------
// The journals the screens can choose from
// -----------------------------------------------------------------------------

/// Without a topic: for a reader of the journal, who may not list bridges. With
/// a topic: for the settings of that topic, with whether each bridge may keep
/// its content.
pub(super) async fn log_sources_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    topic: Option<&str>,
) -> Result<BusPayload, ProtocolError> {
    let g = match topic {
        Some(_) => gate_bridge(ctx, instance_id)?,
        None => gate_log(ctx, instance_id)?,
    };
    let db = ctx.state.db.clone();
    let topic = topic.map(str::to_string);
    let (svc, bctx) = (g.svc.clone(), super::bus_ctx(&g));
    let (sources, readable_topics, key_search_since_ms) = run_blocking(move || {
        let (instance, org) = (g.instance.as_str(), g.org_id.as_str());
        let readable_topics = match &topic {
            Some(_) => None,
            None => Some(
                svc.journal_readable_topics(&bctx)
                    .map_err(super::map_bus_error)?,
            ),
        };
        // `rotated_at_ms` and not the creation: a row hashed with a replaced
        // key is not found by the current one.
        let key_search_since_ms = svc
            .field_hash_keys()
            .info(org)
            .map_err(super::map_bus_error)?
            .map(|key| key.rotated_at_ms);
        let mut sources = Vec::new();
        for row in store::list(&db, instance, org).map_err(store_error)? {
            // An unreadable configuration is reported by the bridge list; it
            // must not hide the other journals.
            let Ok(config) = BridgeConfig::from_row(&row) else {
                continue;
            };
            if config.kind != BridgeKind::MessageLog {
                continue;
            }
            let Ok(settings) = JournalSettings::parse(&config.endpoint, &config.auth) else {
                continue;
            };
            let content_rule = match &topic {
                Some(topic) => Some(
                    super::bridge::content_rule(&db, instance, org, topic, Some(&row.key_uid))?
                        .as_str()
                        .to_string(),
                ),
                None => None,
            };
            sources.push(BusLogSourceWire {
                bridge_id: row.bridge_id,
                name: row.name,
                backend: match settings.backend {
                    Backend::Postgres => "postgres",
                    Backend::Sqlite => "sqlite",
                }
                .to_string(),
                enabled: row.enabled,
                content_rule,
            });
        }
        Ok((sources, readable_topics, key_search_since_ms))
    })
    .await?;
    Ok(BusPayload::LogSourcesResponse {
        sources,
        readable_topics,
        key_search_since_ms,
    })
}

// -----------------------------------------------------------------------------
// The script for the administrator of the database
// -----------------------------------------------------------------------------

pub(super) async fn log_external_script_v1(
    ctx: &HandlerContext,
    instance_id: &str,
    schema: &str,
    table: &str,
    role: &str,
) -> Result<BusPayload, ProtocolError> {
    let _g = gate_bridge(ctx, instance_id)?;
    let schema = if schema.trim().is_empty() {
        "tentabus"
    } else {
        schema.trim()
    };
    let table = if table.trim().is_empty() {
        "message_log"
    } else {
        table.trim()
    };
    let script = journal::postgres::external_script(
        schema,
        table,
        role.trim(),
        chrono::Utc::now().date_naive(),
    )
    .map_err(|e| {
        ProtocolError::bad_request(format!("bus.bridge_invalid: {} ({})", e.field, e.code))
    })?;
    Ok(BusPayload::LogExternalScriptResponse { script })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::bridge::journal::browse_tests::{query, seed_file, Seed, SOURCE};
    use crate::bus::bridge::journal::sqlite::file_path;

    fn readable(topics: &[&str]) -> HashSet<String> {
        topics.iter().map(|t| t.to_string()).collect()
    }

    fn answer_of(dir: &Path, limit: usize) -> Result<NodeAnswer, ProtocolError> {
        let page = browse::query_file(&file_path(dir, "b1"), &query(limit), STATEMENT_TIMEOUT)
            .map_err(browse_error)?;
        Ok(NodeAnswer {
            rows: page.rows.into_iter().map(|f| f.row).collect(),
            more: page.more,
        })
    }

    /// The files of two nodes hold overlapping records (two leaders of one
    /// partition in turn), a third node does not answer: the page is the merge
    /// with every record once, and the silent node is named.
    #[tokio::test]
    async fn the_files_of_two_nodes_merge_without_duplicates_and_a_silent_node_is_named() {
        let now = crate::bus::now_ms();
        let rows = |from: i64, to: i64, node: &'static str| -> Vec<Seed> {
            (from..to)
                .map(|n| Seed {
                    node,
                    ..Seed::new("orders", 0, n, now - 10_000 + n * 10)
                })
                .collect()
        };
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        seed_file(dir_a.path(), "b1", rows(0, 5, "node-a")).await;
        seed_file(dir_b.path(), "b1", rows(3, 7, "node-b")).await;

        // A page of three: going newer keeps the rows nearest to the cursor
        // (the oldest of the lot), and only the duplicates of the page count.
        let pages = || {
            [dir_a.path(), dir_b.path()]
                .map(|dir| {
                    let answer = answer_of(dir, 25).expect("page");
                    NodePage {
                        rows: answer.rows,
                        more: answer.more,
                    }
                })
                .to_vec()
        };
        let offsets_of = |m: &browse::Merged| m.rows.iter().map(|r| r.offset).collect::<Vec<_>>();
        let newer = browse::merge(pages(), 3, true);
        assert_eq!((offsets_of(&newer), newer.duplicates), (vec![2, 1, 0], 0));
        let older = browse::merge(pages(), 3, false);
        assert_eq!((offsets_of(&older), older.duplicates), (vec![6, 5, 4], 1));

        let own = answer_of(dir_a.path(), 25);
        let dir_b_path = dir_b.path().to_path_buf();
        let orders = readable(&["orders"]);
        let gathered = gather(
            ("node-a".to_string(), own),
            vec!["node-b".to_string(), "node-c".to_string()],
            |node| {
                let dir = dir_b_path.clone();
                async move {
                    if node == "node-b" {
                        answer_of(&dir, 25)
                    } else {
                        Err(ProtocolError::new(
                            ProtocolErrorCode::NotAvailable,
                            NODE_TIMEOUT,
                        ))
                    }
                }
            },
            Page {
                limit: 25,
                newer: false,
                instance_id: SOURCE,
                readable: &orders,
            },
        )
        .await;

        let offsets: Vec<i64> = gathered.merged.rows.iter().map(|r| r.offset).collect();
        assert_eq!(offsets, vec![6, 5, 4, 3, 2, 1, 0]);
        assert_eq!(gathered.merged.duplicates, 2, "offsets 3 and 4 are in both");
        assert!(!gathered.merged.more);
        assert_eq!(gathered.answered, vec!["node-a", "node-b"]);
        assert_eq!(gathered.missing, vec![("node-c".to_string(), "no_answer")]);
    }

    /// A peer whose rights differ from this node's (or of a build before the
    /// topic filter) answers a page whose last row, the one the cursor would
    /// be made of, is of a topic the caller may not read here. Its page is
    /// dropped whole and the node is named, for SQLite and for PostgreSQL.
    #[tokio::test]
    async fn a_peer_page_with_a_row_the_caller_may_not_read_is_dropped_and_named() {
        let now = crate::bus::now_ms();
        let row = |topic: &str, offset: i64| BusLogRowWire {
            published_at_ms: now - 5_000 + offset,
            topic: topic.to_string(),
            generation: 1,
            partition: 0,
            offset,
            source_id: SOURCE.to_string(),
            logged_by: "node-b".to_string(),
            node_label: String::new(),
            key_hash: String::new(),
            size_bytes: 10,
            content_type: None,
            schema_id: None,
            correlation_id: None,
            trace_id: None,
            producer: None,
            headers: None,
            payload_state: "none".to_string(),
            content: None,
            content_hidden: false,
            content_cut: false,
        };
        let dir = tempfile::tempdir().unwrap();
        seed_file(
            dir.path(),
            "b1",
            (0..3)
                .map(|n| Seed::new("orders", 0, n, now - 10_000 + n))
                .collect(),
        )
        .await;
        let orders = readable(&["orders"]);
        // A full page of two with more behind it: the boundary row is secret.
        let peer_page = || {
            Ok(NodeAnswer {
                rows: vec![row("orders", 50), row("secret", 40)],
                more: true,
            })
        };
        let gathered = gather(
            ("node-a".to_string(), answer_of(dir.path(), 2)),
            vec!["node-b".to_string()],
            |_| async move { peer_page() },
            Page {
                limit: 2,
                newer: false,
                instance_id: SOURCE,
                readable: &orders,
            },
        )
        .await;
        assert!(gathered
            .merged
            .rows
            .iter()
            .all(|r| r.topic == "orders" && r.offset < 3));
        assert_eq!(gathered.merged.rows.len(), 2);
        assert_eq!(gathered.answered, vec!["node-a"]);
        assert_eq!(
            gathered.missing,
            vec![("node-b".to_string(), "rights_mismatch")]
        );
        let params = Params::resolve(&BusPayload::LogQueryRequest {
            bridge_id: "b1".to_string(),
            topic: None,
            from_ms: None,
            to_ms: None,
            partition: None,
            offset: None,
            correlation_id: None,
            key: None,
            payload_state: None,
            limit: 2,
            direction: String::new(),
            cursor: None,
            include_content: false,
        })
        .unwrap();
        let BusPayload::LogQueryResponse { older, .. } = LogAnswer::default().finish(
            &params,
            gathered.merged.rows,
            gathered.merged.duplicates,
            gathered.merged.more,
        ) else {
            panic!("a journal answer");
        };
        assert_eq!(older.map(|c| c.topic), Some("orders".to_string()));

        // PostgreSQL: such an answer does not win; the next one does.
        let (node, answer) = first_answer(
            vec!["node-b".to_string(), "node-c".to_string()],
            |node| async move {
                if node == "node-b" {
                    peer_page()
                } else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Ok(NodeAnswer {
                        rows: vec![row("orders", 7)],
                        more: false,
                    })
                }
            },
            secret_unavailable(),
            SOURCE,
            &orders,
        )
        .await
        .expect("the readable answer");
        assert_eq!((node.as_str(), answer.rows.len()), ("node-c", 1));
        let only_secret = first_answer(
            vec!["node-b".to_string()],
            |_| async move { peer_page() },
            secret_unavailable(),
            SOURCE,
            &orders,
        )
        .await
        .err()
        .expect("no readable answer");
        assert!(only_secret.message.starts_with(RIGHTS_MISMATCH));
    }
}
