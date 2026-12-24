// =============================================================================
// File: dispatch/request_log.rs - the requests to the API, for the audit screen
//
// The requests of all nodes together, newest first: what the PostgreSQL
// database has, when one is chosen, and what every node has in its own file
// (`api::request_log`). Reading needs the right to read the audit log; for how
// long the requests are kept, and where, is for an administrator. So is the switch
// that stops them, with everything else written about data (`audit::data`).
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::request_log::{
    RequestLogDatabase, RequestLogEntry, RequestLogFilters, RequestLogNode, RequestLogPayload as P,
    RequestLogResult, RequestLogStore, REQUEST_LOG_COUNTED,
};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode};

use super::handlers::{escape_csv, require_user_id};
use super::{app_route, read_rights, HandlerContext};
use crate::api::request_log::plan::{Place, Question, Search};
use crate::api::request_log::settings::Settings;
use crate::api::request_log::{self, Kept, RequestLog, TooLong};
use crate::audit::data;
use crate::auth::ready_roles::right;
use crate::db::{repository, DbPool};
use crate::metrics::traffic::{PgBridgeRef, StatsStorage};

/// The most requests of one page, for a screen and for a node that puts a file
/// together.
const PAGE: usize = 200;
const STRETCH: usize = 5_000;
/// The most requests of one CSV file.
const EXPORTED: usize = 100_000;
const NODE_ANSWER: Duration = Duration::from_secs(10);

fn internal(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("requests to the API: {e}"))
}

fn failed(e: anyhow::Error) -> ProtocolError {
    if e.is::<TooLong>() {
        ProtocolError::bad_request(e.to_string())
    } else {
        internal(format!("{e:#}"))
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, ProtocolError> {
    let work = crate::audit::client::carry(work);
    let done = tokio::task::spawn_blocking(work).await.map_err(internal)?;
    done.map_err(failed)
}

fn log() -> Result<Arc<RequestLog>, ProtocolError> {
    request_log::log().cloned().ok_or_else(|| {
        ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            "requests to the API are not written down on this node",
        )
    })
}

#[handler(variant = "RequestLogListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn request_log_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    read_rights::require(ctx, right::AUDIT_READ)?;
    let MessageBody::RequestLogBody(P::ListRequest {
        filters,
        before,
        limit,
    }) = req
    else {
        return Err(ProtocolError::bad_request("expected ListRequest"));
    };
    // A node that puts a page together asks for one request more.
    let most = if ctx.origin.is_local() {
        PAGE
    } else {
        STRETCH + 1
    };
    let limit = (*limit as usize).clamp(1, most);
    let found = found(ctx, filters, before.as_deref(), limit).await?;
    Ok(MessageBody::RequestLogBody(P::ListResponse {
        requests: found.requests,
        next: found.next,
        total: found.total,
        keep_days: found.keep_days,
        away: found.away,
    }))
}

#[handler(variant = "RequestLogExportRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn request_log_export(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    read_rights::require(ctx, right::AUDIT_READ)?;
    let MessageBody::RequestLogBody(P::ExportRequest { filters }) = req else {
        return Err(ProtocolError::bad_request("expected ExportRequest"));
    };
    let mut csv = String::from("time,person,key,method,path,result,status,duration_ms,ip,node\n");
    let (mut row_count, mut next) = (0, None::<String>);
    let mut away: Vec<RequestLogNode> = Vec::new();
    loop {
        let part = found(ctx, filters, next.as_deref(), STRETCH).await?;
        row_count += part.requests.len();
        part.requests.iter().for_each(|r| csv.push_str(&line(r)));
        for node in part.away {
            if !away.contains(&node) {
                away.push(node);
            }
        }
        next = part.next;
        if next.is_none() || row_count >= EXPORTED {
            break;
        }
    }
    let by = person(ctx)?;
    let (db, node_id) = (ctx.state.db.clone(), ctx.state.local_node_id.clone());
    let details = format!("rows={row_count}");
    let action = "audit.export";
    blocking(move || {
        let (what, details) = (Some("api_requests"), Some(details.as_str()));
        repository::log_audit(
            &db,
            Some(&by),
            None,
            action,
            what,
            details,
            None,
            Some(&node_id),
        )
    })
    .await?;
    Ok(MessageBody::RequestLogBody(P::ExportResponse {
        csv,
        row_count: row_count as u64,
        more: next.is_some(),
        away,
    }))
}

fn line(r: &RequestLogEntry) -> String {
    let result = match r.status {
        0..=399 => "ok",
        401 | 403 | 429 => "refused",
        _ => "failed",
    };
    let time = chrono::DateTime::from_timestamp_millis(r.time_ms).unwrap_or_default();
    let cell = |text: &Option<String>| text.as_deref().map(escape_csv).unwrap_or_default();
    format!(
        "{},{},{},{},{},{result},{},{},{},{}\n",
        time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        cell(&r.who),
        cell(&r.key_name),
        escape_csv(&r.method),
        escape_csv(&r.path),
        r.status,
        r.duration_ms,
        cell(&r.from),
        escape_csv(&r.node_name),
    )
}

fn person(ctx: &HandlerContext) -> Result<String, ProtocolError> {
    require_user_id(ctx).map(|id| uuid::Uuid::from_bytes(id).to_string())
}

// ---- finding ------------------------------------------------------------------

struct Found {
    requests: Vec<RequestLogEntry>,
    next: Option<String>,
    total: u64,
    keep_days: u32,
    away: Vec<RequestLogNode>,
}

/// The place of a request as the page sends it back.
fn mark(entry: &RequestLogEntry) -> String {
    format!("{}:{}", entry.time_ms, entry.id)
}

fn place(mark: &str) -> Result<Place, ProtocolError> {
    mark.split_once(':')
        .and_then(|(time_ms, id)| {
            Some(Place {
                time_ms: time_ms.parse().ok()?,
                id: id.to_string(),
            })
        })
        .ok_or_else(|| ProtocolError::bad_request("that is no place in the log"))
}

async fn found(
    ctx: &HandlerContext,
    filters: &RequestLogFilters,
    before: Option<&str>,
    limit: usize,
) -> Result<Found, ProtocolError> {
    let log = log()?;
    let place = before.map(place).transpose()?;
    let db = ctx.state.db.clone();
    let asked = filters.clone();
    let (settings, names, question) = blocking(move || {
        let names = Names::read(&db)?;
        let question = names.question(asked);
        Ok((Settings::load(&db)?, names, question))
    })
    .await?;

    // One more than the page: whether something is left.
    let here = from_file(ctx, &log, &question, place.clone(), limit + 1);
    let question_of_all = P::ListRequest {
        filters: filters.clone(),
        before: before.map(str::to_string),
        limit: limit as u32 + 1,
    };
    // The node that was asked puts the answers together.
    let local = ctx.origin.is_local();
    let database = async {
        if local {
            from_database(ctx, &log, &settings, &question, place.clone(), limit + 1).await
        } else {
            Ok((Vec::new(), 0, None))
        }
    };
    let others = async {
        if local {
            ask_others(ctx, question_of_all).await
        } else {
            Ok(Answers::default())
        }
    };
    let (here, database, others) = futures::join!(here, database, others);
    let (mut rows, mut total) = here?;
    let (of_database, counted, silent) = database?;
    let mut away = Vec::from_iter(silent);
    rows.extend(of_database);
    total += counted;
    let mut requests = names.entries(ctx, rows);
    let others = others?;
    for answer in others.told {
        if let P::ListResponse {
            requests: theirs,
            total: counted,
            ..
        } = answer
        {
            requests.extend(theirs);
            total += counted;
        }
    }
    away.extend(others.silent);

    requests.sort_by(|a, b| (b.time_ms, &b.id).cmp(&(a.time_ms, &a.id)));
    // One that was being moved to the database may be in both places.
    requests.dedup_by(|a, b| a.id == b.id);
    let more = requests.len() > limit;
    requests.truncate(limit);
    Ok(Found {
        next: requests.last().filter(|_| more).map(mark),
        requests,
        total,
        keep_days: settings.keep_days,
        away,
    })
}

async fn from_file(
    ctx: &HandlerContext,
    log: &Arc<RequestLog>,
    question: &Question,
    before: Option<Place>,
    limit: usize,
) -> Result<(Vec<Kept>, u64), ProtocolError> {
    let (log, question) = (log.clone(), question.clone());
    let node_id = ctx.state.local_node_id.to_string();
    blocking(move || {
        log.file.flush();
        let rows = log.file.page(&question.page("", before.as_ref(), limit))?;
        let total = log.file.count(&question.count(REQUEST_LOG_COUNTED + 1))?;
        let kept = rows.into_iter().map(|row| Kept {
            row,
            node_id: node_id.clone(),
        });
        Ok((kept.collect(), total))
    })
    .await
}

/// What the database has, or its name when it does not answer.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn from_database(
    ctx: &HandlerContext,
    log: &Arc<RequestLog>,
    settings: &Settings,
    question: &Question,
    before: Option<Place>,
    limit: usize,
) -> Result<(Vec<Kept>, u64, Option<RequestLogNode>), ProtocolError> {
    let nothing = (Vec::new(), 0, None);
    let Some(bridge) = &settings.database else {
        return Ok(nothing);
    };
    let (db, of) = (ctx.state.db.clone(), bridge.clone());
    let name = blocking(move || request_log::pg::name_of(&db, &of)).await?;
    // The way to a database that is not used any more was taken away.
    if name.is_none() && settings.goes_to().is_none() {
        return Ok(nothing);
    }
    let ask = async {
        let page = question.page(", node_id", before.as_ref(), limit);
        let rows = log.database.page(bridge, &page).await?;
        let count = question.count(REQUEST_LOG_COUNTED + 1);
        anyhow::Ok((rows, log.database.count(bridge, &count).await?))
    };
    match ask.await {
        Ok((rows, total)) => Ok((rows, total, None)),
        Err(e) if e.is::<TooLong>() => Err(failed(e)),
        Err(e) => {
            tracing::warn!("the database of the requests to the API: {e:#}");
            let away = RequestLogNode {
                node_id: String::new(),
                name: name.unwrap_or_else(|| "PostgreSQL".to_string()),
            };
            Ok((Vec::new(), 0, Some(away)))
        }
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
async fn from_database(
    _: &HandlerContext,
    _: &Arc<RequestLog>,
    _: &Settings,
    _: &Question,
    _: Option<Place>,
    _: usize,
) -> Result<(Vec<Kept>, u64, Option<RequestLogNode>), ProtocolError> {
    Ok((Vec::new(), 0, None))
}

/// The names behind the ids a request was written with.
struct Names {
    people: BTreeMap<String, String>,
    keys: BTreeSet<String>,
}

impl Names {
    fn read(db: &DbPool) -> anyhow::Result<Self> {
        let people = repository::list_user_accounts(db)?;
        let keys = repository::list_api_keys(db)?;
        Ok(Self {
            people: people.into_iter().map(|u| (u.id, u.username)).collect(),
            keys: keys.into_iter().map(|key| key.name).collect(),
        })
    }

    fn question(&self, filters: RequestLogFilters) -> Question {
        let text = filters.search.unwrap_or_default().trim().to_string();
        let wanted = text.to_lowercase();
        let holds = |name: &str| name.to_lowercase().contains(&wanted);
        let people = self.people.iter().filter(|(_, name)| holds(name));
        let search = Search {
            people: people.map(|(id, _)| id.clone()).collect(),
            keys: self
                .keys
                .iter()
                .filter(|name| holds(name))
                .cloned()
                .collect(),
            routes: filters.routes,
            text,
        };
        Question {
            search: Some(search).filter(|search| !search.text.is_empty()),
            result: filters.result,
            from_ms: filters.from_ms,
            to_ms: filters.to_ms,
        }
    }

    fn entries(&self, ctx: &HandlerContext, rows: Vec<Kept>) -> Vec<RequestLogEntry> {
        let mut nodes: BTreeMap<String, String> = BTreeMap::new();
        let mut entries = Vec::with_capacity(rows.len());
        for Kept { row, node_id } in rows {
            let node_name = nodes
                .entry(node_id.clone())
                .or_insert_with(|| app_route::node_display_name(ctx, &node_id))
                .clone();
            // An account that is gone has no name any more; its request was
            // still not sent by nobody.
            let who = row
                .user_id
                .map(|id| self.people.get(&id).cloned().unwrap_or(id));
            entries.push(RequestLogEntry {
                id: row.id,
                time_ms: row.time_ms,
                method: row.method,
                route: row.route,
                path: row.path,
                status: row.status,
                duration_ms: row.duration_ms.max(0) as u64,
                from: row.ip,
                who,
                key_name: row.key_name,
                node_id,
                node_name,
            });
        }
        entries
    }
}

// ---- the other nodes ----------------------------------------------------------

#[derive(Default)]
struct Answers {
    told: Vec<P>,
    silent: Vec<RequestLogNode>,
}

async fn ask_others(ctx: &HandlerContext, question: P) -> Result<Answers, ProtocolError> {
    let state = ctx.state.clone();
    let nodes =
        blocking(move || super::organizations::other_nodes(&state, &state.local_node_id)).await?;
    let question = tentaflow_protocol::cbor::encode(&MessageBody::RequestLogBody(question))
        .map_err(internal)?;
    let asked = nodes.into_iter().map(|(node_id, name, _)| {
        let question = question.clone();
        async move {
            let connected = match ctx.state.quic_mesh.as_ref() {
                Some(mesh) => mesh.is_connected(&node_id).await,
                None => false,
            };
            let answer = if connected {
                let ask = app_route::forward_to_node(ctx, &node_id, question);
                tokio::time::timeout(NODE_ANSWER, ask).await.ok()
            } else {
                None
            };
            if let Some(Err(e)) = &answer {
                tracing::info!(node = %node_id, "requests to the API: no answer: {}", e.message);
            }
            match answer {
                Some(Ok(MessageBody::RequestLogBody(answer))) => Ok(answer),
                _ => Err(RequestLogNode { node_id, name }),
            }
        }
    });
    let mut answers = Answers::default();
    for answer in futures::future::join_all(asked).await {
        match answer {
            Ok(told) => answers.told.push(told),
            Err(silent) => answers.silent.push(silent),
        }
    }
    Ok(answers)
}

// ---- keeping ------------------------------------------------------------------

#[handler(variant = "RequestLogStoreRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn request_log_store(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    read_rights::require(ctx, right::AUDIT_READ)?;
    let store = store(ctx).await?;
    Ok(MessageBody::RequestLogBody(P::StoreResponse { store }))
}

#[handler(variant = "RequestLogStoreSetRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn request_log_store_set(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::RequestLogBody(P::StoreSetRequest {
        keep_days,
        storage,
        pg_bridge_id,
    }) = req
    else {
        return Err(ProtocolError::bad_request("expected StoreSetRequest"));
    };
    let storage = StatsStorage::parse(storage)
        .ok_or_else(|| ProtocolError::bad_request("requests are kept in sqlite or postgres"))?;
    let by = person(ctx)?;
    let db = ctx.state.db.clone();
    let before = blocking(move || Settings::load(&db)).await?;
    let database = match storage {
        StatsStorage::Sqlite => before.database.clone(),
        StatsStorage::Postgres => pg_bridge_id.as_deref().and_then(PgBridgeRef::parse),
    };
    let wanted = Settings {
        keep_days: *keep_days,
        storage,
        database,
    };
    wanted
        .check()
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?;
    if wanted.goes_to() != before.goes_to() {
        try_out(ctx, &wanted).await?;
    }
    let (db, node_id) = (ctx.state.db.clone(), ctx.state.local_node_id.clone());
    blocking(move || wanted.save(&db, &by, &node_id)).await?;
    let store = store(ctx).await?;
    Ok(MessageBody::RequestLogBody(P::StoreResponse { store }))
}

/// Refuses a database the requests could not be kept in.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn try_out(ctx: &HandlerContext, wanted: &Settings) -> Result<(), ProtocolError> {
    let Some(bridge) = wanted.goes_to() else {
        return Ok(());
    };
    let usable = databases(ctx).await?;
    if !usable.iter().any(|(known, _)| known == bridge) {
        return Err(ProtocolError::bad_request(
            "this database cannot be used: choose a message journal bridge of TentaBus that is on",
        ));
    }
    let tried = tokio::time::timeout(NODE_ANSWER, log()?.database.try_out(bridge)).await;
    let why = match tried {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(e)) => format!("{e:#}"),
        Err(_) => "it does not answer".to_string(),
    };
    Err(ProtocolError::bad_request(format!(
        "nothing was changed, the database cannot be used now: {why}"
    )))
}

#[cfg(any(target_os = "ios", target_os = "android"))]
async fn try_out(_: &HandlerContext, wanted: &Settings) -> Result<(), ProtocolError> {
    match wanted.goes_to() {
        None => Ok(()),
        Some(_) => Err(ProtocolError::bad_request(
            "a phone does not reach a PostgreSQL database: change this on another node",
        )),
    }
}

/// The databases the caller may choose from.
async fn databases(ctx: &HandlerContext) -> Result<Vec<(PgBridgeRef, String)>, ProtocolError> {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if let Some(org) = ctx.org_context.as_ref() {
        let (db, org_id) = (ctx.state.db.clone(), org.org_id.clone());
        return blocking(move || request_log::pg::choices(&db, &org_id)).await;
    }
    let _ = ctx;
    Ok(Vec::new())
}

/// What there is on all nodes that answer, and in the database.
async fn store(ctx: &HandlerContext) -> Result<RequestLogStore, ProtocolError> {
    let log = log()?;
    let (settings, here) = {
        let log = log.clone();
        blocking(move || {
            log.file.flush();
            Ok((log.settings()?, log.file.totals()?))
        })
        .await?
    };
    let mut store = RequestLogStore {
        keep_days: settings.keep_days,
        storage: settings.storage.as_str().to_string(),
        pg_bridge_id: settings.goes_to().map(PgBridgeRef::to_json),
        pg_bridges: Vec::new(),
        rows: here.rows,
        bytes: here.bytes,
        lost: here.lost,
        lost_since_ms: here.lost_since_ms,
    };
    if !ctx.origin.is_local() {
        return Ok(store);
    }
    let database = |bridge: &PgBridgeRef, name: String| RequestLogDatabase {
        id: bridge.to_json(),
        name,
    };
    let usable = databases(ctx).await?;
    store.pg_bridges = usable
        .iter()
        .map(|(b, name)| database(b, name.clone()))
        .collect();
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if let Some(bridge) = &settings.database {
        // The one in use is on the list also when it could not be chosen now.
        if settings.goes_to().is_some() && !usable.iter().any(|(known, _)| known == bridge) {
            let (db, of) = (ctx.state.db.clone(), bridge.clone());
            let name = blocking(move || request_log::pg::name_of(&db, &of)).await?;
            let name = name.unwrap_or_else(|| "PostgreSQL".to_string());
            store.pg_bridges.push(database(bridge, name));
        }
        match log.database.size(bridge).await {
            Ok((rows, bytes)) => {
                store.rows += rows;
                store.bytes += bytes;
            }
            Err(e) => tracing::warn!("the database of the requests to the API: {e:#}"),
        }
    }
    for answer in ask_others(ctx, P::StoreRequest {}).await?.told {
        if let P::StoreResponse { store: theirs } = answer {
            store.rows += theirs.rows;
            store.bytes += theirs.bytes;
            store.lost += theirs.lost;
            store.lost_since_ms = match (store.lost_since_ms, theirs.lost_since_ms) {
                (Some(ours), Some(theirs)) => Some(ours.min(theirs)),
                (ours, theirs) => ours.or(theirs),
            };
        }
    }
    Ok(store)
}

// ---- whether what is done with data is written down ---------------------------

async fn data_actions(ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let db = ctx.state.db.clone();
    let (state, by) = blocking(move || {
        let state = data::State::load(&db)?;
        let by = match repository::get_user_account_by_id(&db, &state.by)? {
            Some(account) => account.username,
            None => state.by.clone(),
        };
        Ok((state, by))
    })
    .await?;
    Ok(MessageBody::RequestLogBody(P::DataActionsResponse {
        on: state.on,
        by,
        at_ms: state.at_ms,
        reason: state.reason,
    }))
}

#[handler(variant = "RequestLogDataActionsRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn request_log_data_actions(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    read_rights::require(ctx, right::AUDIT_READ)?;
    data_actions(ctx).await
}

#[handler(variant = "RequestLogDataActionsSetRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn request_log_data_actions_set(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::RequestLogBody(P::DataActionsSetRequest { on, reason }) = req else {
        return Err(ProtocolError::bad_request("expected DataActionsSetRequest"));
    };
    let state = data::State {
        on: *on,
        by: person(ctx)?,
        at_ms: chrono::Utc::now().timestamp_millis(),
        reason: reason.trim().to_string(),
    };
    state
        .check()
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?;
    let (db, node_id) = (ctx.state.db.clone(), ctx.state.local_node_id.clone());
    blocking(move || state.save(&db, &node_id)).await?;
    data_actions(ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_the_csv_names_who_sent_the_request_and_how_it_ended() {
        let mut request = RequestLogEntry {
            id: "r1".into(),
            time_ms: 1_798_000_000_123,
            method: "POST".into(),
            route: "/v1/chat/completions".into(),
            path: "/v1/chat/completions".into(),
            status: 200,
            duration_ms: 840,
            from: Some("10.0.0.7".into()),
            who: Some("ewa".into()),
            key_name: Some("=1+1".into()),
            node_id: "n1".into(),
            node_name: "main, hall 2".into(),
        };
        let chat = "POST,/v1/chat/completions";
        assert_eq!(
            line(&request),
            format!(
                "2026-12-23T04:26:40.123Z,ewa,'=1+1,{chat},ok,200,840,10.0.0.7,\"main, hall 2\"\n"
            )
        );
        for (status, result) in [(403, "refused"), (500, "failed"), (499, "failed")] {
            request.status = status;
            assert!(line(&request).contains(&format!(",{result},{status},")));
        }
    }

    #[test]
    fn a_search_knows_people_and_keys_by_their_names() {
        let names = Names {
            people: [("u1", "ewa"), ("u2", "Żaneta")]
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .into(),
            keys: ["Portal".to_string(), "Żuraw".to_string()].into(),
        };
        let asked = |text: &str| {
            let search = Some(text.to_string());
            let filters = RequestLogFilters {
                search,
                ..Default::default()
            };
            names.question(filters).search
        };
        let found = asked(" ż").unwrap();
        assert_eq!(
            (found.people, found.keys),
            (vec!["u2".into()], vec!["Żuraw".into()])
        );
        assert!(asked("  ").is_none());
    }
}
