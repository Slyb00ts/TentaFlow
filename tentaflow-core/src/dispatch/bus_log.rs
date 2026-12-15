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
// Where the rows are:
//   - PostgreSQL: one database for the whole mesh. The node that holds the
//     password secret of the bridge asks it; any other node passes the request
//     to a peer that does (the request travels as an ordinary app-route call,
//     so the executing node rebuilds the rights of the caller from its own
//     database).
//   - SQLite: one file per node. The node asked queries its own file and every
//     trusted peer in parallel, merges the pages (a record the files of two
//     nodes both hold is shown once) and names the nodes that did not answer in
//     time, so the screen can say the answer is partial.
//
// The key of a message is searched by its keyed hash, computed here with the
// key the organization uses on write. The clear key goes to no SQL statement,
// no audit row and no log; it does travel (inside the encrypted mesh channel)
// to a peer that has to run the query, which hashes it itself.
//
// Audit: one `bus.log.browse` row per request, on the node that was asked by
// the person (a request executing on behalf of another node writes none and
// does not fan out again). It carries the filters, never the content and never
// the key.
// =============================================================================

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::time::Duration;

use tentaflow_protocol::{
    BusBridgeSecretValue, BusEnvelope, BusLogCursorWire, BusLogNodeWire, BusLogRowWire, BusPayload,
    MessageBody, ProtocolError, ProtocolErrorCode,
};

use super::{gate, gate_bridge, run_blocking, Gate, HandlerContext};
use crate::bus::bridge::journal::browse::{
    self, BrowseError, Fetched, NodePage, Query, DEFAULT_LIMIT, DEFAULT_RANGE_MS, MAX_LIMIT,
    STATEMENT_TIMEOUT,
};
use crate::bus::bridge::journal::{self, Backend, JournalSettings};
use crate::bus::bridge::model::{BridgeConfig, BridgeKind, BridgeSecret, SECRET_NAMES};
use crate::bus::bridge::store::{self, BridgeStoreError};
use crate::bus::{self, BusCallContext};
use crate::code_studio::remote_proxy;
use crate::db::repository;

/// The permission of the journal screen (matrix of the instance).
pub(crate) const PERM_LOG: &str = "bus.log";

/// How long the answer of a peer is waited for (the banner of the screen says
/// "no data from node X within 3 seconds"). A peer that has to open a
/// PostgreSQL connection is given the statement timeout on top.
const PEER_TIMEOUT: Duration = Duration::from_secs(3);
/// The longest content of one row sent to the screen.
const MAX_CONTENT_BYTES: usize = 64 * 1024;
/// A clock a little ahead of ours must not hide the newest rows.
const CLOCK_SKEW_MS: i64 = 60_000;

const PAYLOAD_STATES: &[&str] = &[
    "none",
    "masked",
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

fn is_secret_unavailable(e: &ProtocolError) -> bool {
    e.message.starts_with(SECRET_UNAVAILABLE)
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

    /// The statement parameters; `key_hash` is the hash of the key, never the
    /// key.
    fn query(&self, g: &Gate, key_hash: Option<Vec<u8>>) -> Query {
        Query {
            source_id: g.instance.as_str().to_string(),
            org_id: g.org_id.clone(),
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

    /// The audit details: the filters, whether a key was given, nothing of the
    /// content and nothing of the key.
    fn audit_details(&self) -> String {
        let text = |t: &Option<String>| t.as_deref().unwrap_or("-").to_string();
        format!(
            "topic={} from_ms={} to_ms={} partition={} offset={} correlation_id={} key_given={} payload_state={} limit={} direction={} paged={} content={}",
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
                let visible = payload
                    .as_deref()
                    .and_then(|bytes| g2.svc.journal_content_view(&bctx, &row.topic, bytes));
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
) -> Result<NodeAnswer, ProtocolError> {
    let Some(path) = journal::sqlite::existing_file(data_dir, &params.bridge_id) else {
        return Ok(NodeAnswer {
            rows: Vec::new(),
            more: false,
        });
    };
    let page = browse::query_file_async(path, query)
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

async fn peers(ctx: &HandlerContext) -> Vec<String> {
    let db = ctx.state.db.clone();
    let local = ctx.state.local_node_id.to_string();
    tokio::task::spawn_blocking(move || repository::list_trusted_nodes(&db))
        .await
        .ok()
        .and_then(Result::ok)
        .map(|nodes| {
            nodes
                .into_iter()
                .map(|n| n.node_id)
                .filter(|id| *id != local)
                .collect()
        })
        .unwrap_or_default()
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
            "bus.log_node_timeout: the node did not answer in time",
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

fn node_wire(ctx: &HandlerContext, node_id: &str) -> BusLogNodeWire {
    let mut labels = HashMap::new();
    BusLogNodeWire {
        node_id: node_id.to_string(),
        node_label: label_of(ctx, &mut labels, node_id),
    }
}

async fn audit_browse(ctx: &HandlerContext, g: &Gate, params: &Params) {
    let (ctx2, user, bridge, details) = (
        ctx.clone(),
        g.user_id.clone(),
        params.bridge_id.clone(),
        params.audit_details(),
    );
    let _ = run_blocking(move || {
        let _ = repository::log_audit(
            &ctx2.state.db,
            Some(&user),
            None,
            "bus.log.browse",
            Some(&format!("bridge:{bridge}")),
            Some(&details),
            None,
            Some(&ctx2.state.local_node_id),
        );
        Ok(())
    })
    .await;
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
    // node's own data only: no fan-out again, no second audit row.
    let on_behalf = remote_proxy::current_remote_origin_id().is_some();

    let (ctx2, g2, id) = (ctx.clone(), g.clone(), params.bridge_id.clone());
    let config = run_blocking(move || {
        let row = store::get(&ctx2.state.db, g2.instance.as_str(), &g2.org_id, &id)
            .map_err(store_error)?
            .ok_or_else(|| ProtocolError::not_found("bus.bridge_not_found"))?;
        BridgeConfig::from_row(&row).map_err(|e| {
            tracing::warn!(bridge = %row.bridge_id, error = %e, "stored bridge configuration is unreadable");
            ProtocolError::internal("bus.bridge_corrupt")
        })
    })
    .await?;
    if config.kind != BridgeKind::MessageLog {
        return Err(ProtocolError::bad_request(
            "bus.log_not_a_journal: the bridge is not a message journal",
        ));
    }
    let settings = JournalSettings::parse(&config.endpoint, &config.auth)
        .map_err(|e| ProtocolError::bad_request(format!("bus.log_journal_config: {}", e.code)))?;

    if !on_behalf {
        audit_browse(ctx, &g, &params).await;
    }

    let mut response = LogAnswer {
        backend: match settings.backend {
            Backend::Postgres => "postgres",
            Backend::Sqlite => "sqlite",
        }
        .to_string(),
        ..LogAnswer::default()
    };
    let local = ctx.state.local_node_id.to_string();

    // The key is searched by its keyed hash. An organization without a hash
    // key has no hashed key in the journal: nothing can match.
    let key_hash = match &params.key {
        None => None,
        Some(key) => match g.svc.journal_key_hash(&g.org_id, key.expose().as_bytes()) {
            Some(hash) => Some(hash.to_vec()),
            None => {
                return Ok(response.finish(&params, Vec::new(), 0, false));
            }
        },
    };
    let query = params.query(&g, key_hash);

    match settings.backend {
        Backend::Postgres => {
            let answer = match ask_postgres(ctx, &g, &config, &params, query).await? {
                Some(answer) => {
                    response.answered.push(node_wire(ctx, &local));
                    answer
                }
                None if on_behalf => return Err(secret_unavailable()),
                None => {
                    let mut found = None;
                    let mut last: Option<ProtocolError> = None;
                    for node in peers(ctx).await {
                        let wait = PEER_TIMEOUT + STATEMENT_TIMEOUT;
                        match ask_peer(ctx, instance_id, &node, &params, wait).await {
                            Ok(answer) => {
                                response.answered.push(node_wire(ctx, &node));
                                found = Some(answer);
                                break;
                            }
                            Err(e) if is_secret_unavailable(&e) => continue,
                            Err(e) => last = Some(e),
                        }
                    }
                    match (found, last) {
                        (Some(answer), _) => answer,
                        (None, Some(e)) => return Err(e),
                        (None, None) => return Err(secret_unavailable()),
                    }
                }
            };
            let more = answer.more;
            Ok(response.finish(&params, answer.rows, 0, more))
        }
        Backend::Sqlite => {
            let own = ask_file(ctx, &g, data_dir, &params, query).await;
            if let Err(e) = &own {
                tracing::warn!(error = %e.message, "tentabus journal browser: own file failed");
            }
            // A request on behalf of another node answers from this file alone.
            let nodes = if on_behalf {
                Vec::new()
            } else {
                peers(ctx).await
            };
            let gathered = gather(
                (local.clone(), own),
                nodes,
                |node| {
                    let params = &params;
                    async move { ask_peer(ctx, instance_id, &node, params, PEER_TIMEOUT).await }
                },
                params.limit,
                params.newer,
            )
            .await;
            response.answered = gathered
                .answered
                .iter()
                .map(|n| node_wire(ctx, n))
                .collect();
            response.missing = gathered.missing.iter().map(|n| node_wire(ctx, n)).collect();
            Ok(response.finish(
                &params,
                gathered.merged.rows,
                gathered.merged.duplicates,
                gathered.merged.more,
            ))
        }
    }
}

/// The pages of the nodes as one, and which nodes did and did not answer.
struct Gathered {
    merged: browse::Merged,
    answered: Vec<String>,
    missing: Vec<String>,
}

/// SQLite: the page of this node and, in parallel, the page of every peer
/// (`ask`, which carries its own time limit). A node that fails or is too
/// slow is `missing`: the answer is partial and says so.
async fn gather<F, Fut>(
    own: (String, Result<NodeAnswer, ProtocolError>),
    peers: Vec<String>,
    ask: F,
    limit: usize,
    newer: bool,
) -> Gathered
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<NodeAnswer, ProtocolError>>,
{
    let mut pages = Vec::new();
    let (mut answered, mut missing) = (Vec::new(), Vec::new());
    let mut take = |node: String, result: Result<NodeAnswer, ProtocolError>| match result {
        Ok(answer) => {
            answered.push(node);
            pages.push(NodePage {
                rows: answer.rows,
                more: answer.more,
            });
        }
        Err(_) => missing.push(node),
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
        merged: browse::merge(pages, limit, newer),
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
        // always has rows (the cursor itself bounds it).
        let (older, newer) = if params.newer {
            (last, if more { first } else { None })
        } else {
            (
                if more { last } else { None },
                if params.cursor.is_some() { first } else { None },
            )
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
    use crate::bus::bridge::journal::browse_tests::{query, seed_file, Seed};
    use crate::bus::bridge::journal::sqlite::file_path;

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

        let own = answer_of(dir_a.path(), 25);
        let dir_b_path = dir_b.path().to_path_buf();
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
                            "bus.log_node_timeout",
                        ))
                    }
                }
            },
            25,
            false,
        )
        .await;

        let offsets: Vec<i64> = gathered.merged.rows.iter().map(|r| r.offset).collect();
        assert_eq!(offsets, vec![6, 5, 4, 3, 2, 1, 0]);
        assert_eq!(gathered.merged.duplicates, 2, "offsets 3 and 4 are in both");
        assert!(!gathered.merged.more);
        assert_eq!(gathered.answered, vec!["node-a", "node-b"]);
        assert_eq!(gathered.missing, vec!["node-c"]);
    }
}
