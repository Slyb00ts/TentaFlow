// =============================================================================
// File: bus/bridge/journal/browse.rs - reading the message journal back (D3)
// =============================================================================
// PLAN-TB05-STATYSTYKI-DZIENNIK section 3.14 ("Podglad w konsoli") and 3.18.
// What the browser of the console needs of the two backends:
//
//   Paging      keyset, newest first: the sort key is the row-value
//               (published_at, topic, generation, partition, offset, source_id)
//               of the last row of the page before, so a new message never
//               moves a page (no OFFSET). One more row than the page is read to
//               know whether there is a next one.
//   Limits      PostgreSQL: `statement_timeout` of the session (5 s) and a page
//               of at most 100 rows. SQLite: the statement is interrupted
//               after the same 5 s.
//   Topics      the statement names the topics the rows may come from (the ones
//               the caller may read), so a row of another topic is never read
//               and a page and its cursors say nothing about it.
//   Key         the caller never sends a key to SQL: it is a keyed hash already
//               (`BusService::journal_key_hash`), compared as bytes.
//   Files       a SQLite file is opened read-only and is never made: a node that
//               never led a partition has no file, which is an empty answer.
//   Merging     a journal in SQLite is spread over the files of the nodes, and a
//               record written by two leaders in turn is in two of them. `merge`
//               turns the pages of the nodes into one (keyset merge, a record
//               that is in two pages once).
// Nothing here knows who may see what: the handler decides what of a row a
// caller gets (`dispatch/bus_log.rs`).
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags};
use tentaflow_protocol::environment::NodeEnvironment;
use tentaflow_protocol::{BusLogCursorWire, BusLogRowWire};

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::bus::bridge::addr_guard;
use crate::bus::bridge::driver::{DriverError, ErrorClass};
use crate::bus::bridge::model::{BridgeConfig, BridgeSecret};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::bus::bridge::tls::{self, TlsSettings};

use super::{JournalSettings, PgLogin};

/// Rows of a page when the caller names none.
pub const DEFAULT_LIMIT: usize = 25;
/// The most rows of a page.
pub const MAX_LIMIT: usize = 100;
/// What one query may take, on the server of PostgreSQL and in a file.
pub const STATEMENT_TIMEOUT: Duration = Duration::from_secs(5);
/// The range of time when the caller names none (the last hour).
pub const DEFAULT_RANGE_MS: i64 = 3_600_000;

/// What a caller asks the journal for. The bridge is named by where the query
/// runs (a file or a connection); `source_id` and `org_id` pin it to one
/// organization of one TentaBus instance, whatever else the table holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub source_id: String,
    pub org_id: String,
    /// The only topics a row may be of (the ones the caller may read).
    pub topics: Vec<String>,
    pub topic: Option<String>,
    /// `published_at` in `[from_ms, to_ms)`, Unix ms.
    pub from_ms: i64,
    pub to_ms: i64,
    pub partition: Option<i32>,
    pub offset: Option<i64>,
    pub correlation_id: Option<String>,
    /// The keyed hash of the key, not the key.
    pub key_hash: Option<Vec<u8>>,
    pub payload_state: Option<String>,
    pub limit: usize,
    /// The next page towards newer rows (otherwise towards older ones).
    pub newer: bool,
    pub cursor: Option<BusLogCursorWire>,
    /// Read the payload (otherwise only whether there is one).
    pub with_payload: bool,
}

/// A row as read from a backend: its wire form (without the content) and what
/// the handler needs to decide about the content.
#[derive(Debug, Clone, PartialEq)]
pub struct Fetched {
    pub row: BusLogRowWire,
    pub has_payload: bool,
    pub payload: Option<Vec<u8>>,
}

/// One page of one backend: the rows newest first, and whether the backend has
/// more in the direction that was asked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub rows: Vec<Fetched>,
    pub more: bool,
}

/// A query that failed; the code is stable, the text carries nothing a server
/// said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseError {
    pub code: String,
    pub transient: bool,
}

impl BrowseError {
    fn new(code: &str, transient: bool) -> Self {
        Self {
            code: code.to_string(),
            transient,
        }
    }
}

impl From<DriverError> for BrowseError {
    fn from(e: DriverError) -> Self {
        Self {
            transient: e.class == ErrorClass::Transient,
            code: e.code,
        }
    }
}

// ---------------------------------------------------------------------------
// The statement
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Param {
    Text(String),
    Big(i64),
    Int(i32),
    Blob(Vec<u8>),
    Texts(Vec<String>),
}

struct Statement {
    text: String,
    params: Vec<Param>,
}

struct Builder {
    pg: bool,
    params: Vec<Param>,
}

impl Builder {
    /// The placeholder of a new parameter; PostgreSQL needs the type named.
    fn bind(&mut self, param: Param) -> String {
        self.params.push(param);
        let n = self.params.len();
        if !self.pg {
            return format!("?{n}");
        }
        let cast = match self.params.last() {
            Some(Param::Text(_)) => "text",
            Some(Param::Big(_)) => "bigint",
            Some(Param::Int(_)) => "integer",
            Some(Param::Texts(_)) => "text[]",
            _ => "bytea",
        };
        format!("${n}::{cast}")
    }

    /// `column` is one of `texts`, bound as one parameter however many there are.
    fn one_of(&mut self, column: &str, texts: &[String]) -> String {
        let list = self.bind(Param::Texts(texts.to_vec()));
        if self.pg {
            format!("{column} = ANY({list})")
        } else {
            format!("{column} IN (SELECT value FROM json_each({list}))")
        }
    }

    /// A moment (Unix ms) as the column `published_at` holds it.
    fn time(&mut self, ms: i64) -> String {
        let placeholder = self.bind(Param::Big(ms));
        if self.pg {
            format!("(timestamptz 'epoch' + ({placeholder} * interval '1 millisecond'))")
        } else {
            placeholder
        }
    }
}

/// The columns, in the order `fetched_of_*` reads them.
fn columns(pg: bool, with_payload: bool) -> String {
    let published = if pg {
        "(round(extract(epoch from published_at) * 1000))::bigint"
    } else {
        "published_at"
    };
    let headers = if pg { "headers::text" } else { "headers" };
    let payload = if with_payload {
        "payload"
    } else if pg {
        "NULL::bytea"
    } else {
        "NULL"
    };
    format!(
        "source_id, topic, topic_generation, topic_partition, msg_offset, {published}, \
         logged_by, key_hash, size_bytes, content_type, schema_id, correlation_id, trace_id, \
         producer, {headers}, payload_state, (payload IS NOT NULL), {payload}"
    )
}

/// `SELECT` of one page for `table` (`message_log` or the quoted name in
/// PostgreSQL). One row more than the page is asked for.
fn statement(table: &str, pg: bool, q: &Query) -> Statement {
    let mut b = Builder {
        pg,
        params: Vec::new(),
    };
    let mut conditions = Vec::new();
    let p = b.bind(Param::Text(q.org_id.clone()));
    conditions.push(format!("org_id = {p}"));
    let p = b.bind(Param::Text(q.source_id.clone()));
    conditions.push(format!("source_id = {p}"));
    let from = b.time(q.from_ms);
    conditions.push(format!("published_at >= {from}"));
    let to = b.time(q.to_ms);
    conditions.push(format!("published_at < {to}"));
    conditions.push(b.one_of("topic", &q.topics));
    if let Some(topic) = &q.topic {
        let p = b.bind(Param::Text(topic.clone()));
        conditions.push(format!("topic = {p}"));
    }
    if let Some(partition) = q.partition {
        let p = b.bind(Param::Int(partition));
        conditions.push(format!("topic_partition = {p}"));
    }
    if let Some(offset) = q.offset {
        let p = b.bind(Param::Big(offset));
        conditions.push(format!("msg_offset = {p}"));
    }
    if let Some(correlation) = &q.correlation_id {
        let p = b.bind(Param::Text(correlation.clone()));
        conditions.push(format!("correlation_id = {p}"));
    }
    if let Some(hash) = &q.key_hash {
        let p = b.bind(Param::Blob(hash.clone()));
        conditions.push(format!("key_hash = {p}"));
    }
    if let Some(state) = &q.payload_state {
        let p = b.bind(Param::Text(state.clone()));
        conditions.push(format!("payload_state = {p}"));
    }
    if let Some(cursor) = &q.cursor {
        let at = b.time(cursor.published_at_ms);
        let topic = b.bind(Param::Text(cursor.topic.clone()));
        let generation = b.bind(Param::Big(cursor.generation));
        let partition = b.bind(Param::Int(cursor.partition));
        let offset = b.bind(Param::Big(cursor.offset));
        let source = b.bind(Param::Text(cursor.source_id.clone()));
        let op = if q.newer { ">" } else { "<" };
        conditions.push(format!(
            "(published_at, topic, topic_generation, topic_partition, msg_offset, source_id) \
             {op} ({at}, {topic}, {generation}, {partition}, {offset}, {source})"
        ));
    }
    let direction = if q.newer { "ASC" } else { "DESC" };
    let text = format!(
        "SELECT {} FROM {table} WHERE {} ORDER BY published_at {direction}, topic {direction}, \
         topic_generation {direction}, topic_partition {direction}, msg_offset {direction}, \
         source_id {direction} LIMIT {}",
        columns(pg, q.with_payload),
        conditions.join(" AND "),
        q.limit + 1
    );
    Statement {
        text,
        params: b.params,
    }
}

/// The rows a backend returned (`limit + 1` at most, in the order asked) as a
/// page: cut to `limit`, newest first, with the flag of a further page.
fn page_of(mut rows: Vec<Fetched>, q: &Query) -> Page {
    let more = rows.len() > q.limit;
    rows.truncate(q.limit);
    if q.newer {
        rows.reverse();
    }
    Page { rows, more }
}

fn hex_of(hash: Option<Vec<u8>>) -> String {
    hash.map(hex::encode).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// SQLite
// ---------------------------------------------------------------------------

fn sqlite_error(e: &rusqlite::Error) -> BrowseError {
    use rusqlite::ErrorCode;
    match e {
        rusqlite::Error::SqliteFailure(f, _) => match f.code {
            ErrorCode::OperationInterrupted => BrowseError::new("timeout", true),
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
                BrowseError::new("file_busy", true)
            }
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => {
                BrowseError::new("file_corrupt", false)
            }
            _ => BrowseError::new("file_error", true),
        },
        _ => BrowseError::new("file_error", true),
    }
}

fn row_of_sqlite(r: &rusqlite::Row<'_>) -> rusqlite::Result<Fetched> {
    let has_payload: i64 = r.get(16)?;
    Ok(Fetched {
        row: BusLogRowWire {
            source_id: r.get(0)?,
            topic: r.get(1)?,
            generation: r.get(2)?,
            partition: r.get(3)?,
            offset: r.get(4)?,
            published_at_ms: r.get(5)?,
            logged_by: r.get(6)?,
            node_label: String::new(),
            key_hash: hex_of(r.get(7)?),
            size_bytes: r.get(8)?,
            content_type: r.get(9)?,
            schema_id: r.get(10)?,
            correlation_id: r.get(11)?,
            trace_id: r.get(12)?,
            producer: r.get(13)?,
            headers: r.get(14)?,
            payload_state: r.get(15)?,
            content: None,
            content_hidden: false,
            content_cut: false,
        },
        has_payload: has_payload != 0,
        payload: r.get(17)?,
    })
}

/// One page of the journal file of a bridge at `path`, read on this thread
/// (blocking). A missing file is an empty page.
pub fn query_file(path: &Path, q: &Query, timeout: Duration) -> Result<Page, BrowseError> {
    if !path.exists() {
        return Ok(Page::default());
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| sqlite_error(&e))?;
    conn.busy_timeout(Duration::from_millis(1_500))
        .map_err(|e| sqlite_error(&e))?;
    let interrupt = conn.get_interrupt_handle();
    // The statement is cut off after `timeout`; the watcher leaves at once when
    // the query is done (its sender is dropped).
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let watcher = std::thread::spawn(move || {
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(timeout) {
            interrupt.interrupt();
        }
    });
    let run = || -> Result<Vec<Fetched>, rusqlite::Error> {
        let sql = statement("message_log", false, q);
        let mut prepared = conn.prepare(&sql.text)?;
        let values: Vec<SqlValue> = sql
            .params
            .iter()
            .map(|p| match p {
                Param::Text(s) => SqlValue::Text(s.clone()),
                Param::Big(n) => SqlValue::Integer(*n),
                Param::Int(n) => SqlValue::Integer(i64::from(*n)),
                Param::Blob(b) => SqlValue::Blob(b.clone()),
                // SQLite has no array parameter: the list goes as JSON text.
                Param::Texts(t) => {
                    SqlValue::Text(serde_json::Value::from(t.as_slice()).to_string())
                }
            })
            .collect();
        let rows = prepared.query_map(rusqlite::params_from_iter(values), row_of_sqlite)?;
        rows.collect()
    };
    let result = run();
    drop(done);
    let _ = watcher.join();
    let rows = result.map_err(|e| sqlite_error(&e))?;
    Ok(page_of(rows, q))
}

/// `query_file` off the async runtime.
pub async fn query_file_async(
    path: PathBuf,
    q: Query,
    timeout: Duration,
) -> Result<Page, BrowseError> {
    tokio::task::spawn_blocking(move || query_file(&path, &q, timeout))
        .await
        .map_err(|_| BrowseError::new("file_error", true))?
}

// ---------------------------------------------------------------------------
// PostgreSQL
// ---------------------------------------------------------------------------

/// A read connection to the database of a PostgreSQL journal: its own session
/// (never the one the pump writes through) with the statement timeout.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub struct PgBrowser {
    conn: crate::pg::PgConnection,
    table: String,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl PgBrowser {
    /// Connects as the bridge does: addresses checked by `addr_guard`, TLS of
    /// the bridge, the role and password of the bridge. `secrets` are the ones
    /// this node holds; without the password of a password login the answer is
    /// `secret_unavailable`, which tells the caller to ask another node.
    pub async fn connect(
        config: &BridgeConfig,
        secrets: &BTreeMap<String, BridgeSecret>,
        env: NodeEnvironment,
        timeout: Duration,
    ) -> Result<Self, BrowseError> {
        let settings = JournalSettings::parse(&config.endpoint, &config.auth)
            .map_err(|_| BrowseError::new("config_invalid", false))?;
        let pg = settings
            .postgres
            .ok_or_else(|| BrowseError::new("config_invalid", false))?;
        let password = match pg.login {
            PgLogin::Scram => Some(
                secrets
                    .get("password")
                    .map(|s| BridgeSecret::new(s.expose().to_string()))
                    .ok_or_else(|| BrowseError::new("secret_unavailable", false))?,
            ),
            PgLogin::Certificate => None,
        };
        let hosts = crate::bus::bridge::supervisor::parse_hosts(&config.endpoint)
            .map_err(|_| BrowseError::new("config_invalid", false))?;
        let mut resolved = Vec::with_capacity(hosts.len());
        for (host, port) in &hosts {
            let addrs = tokio::time::timeout(
                Duration::from_secs(3),
                addr_guard::resolve_checked(host, *port, env),
            )
            .await
            .map_err(|_| BrowseError::new("address_unresolved", true))?
            .map_err(|_| BrowseError::new("address_not_allowed", false))?;
            resolved.push(crate::bus::bridge::driver::ResolvedHost {
                host: host.clone(),
                addrs,
            });
        }
        let tls_settings = TlsSettings::from_json(&config.tls)
            .map_err(|_| BrowseError::new("tls_invalid", false))?;
        let built = tls::build_client_config(&tls_settings, secrets.get("client_key_pem"))
            .map_err(|_| BrowseError::new("tls_invalid", false))?;
        let mut options = crate::pg::PgConnectOptions::new(resolved, pg.database, pg.user, env);
        options.password = password;
        options.tls = built;
        options.allow_unencrypted = config.confirmed_unencrypted();
        // The role of the bridge may write; this session never does.
        options.read_only = true;
        options.application_name = "tentaflow-bus-log-browser".to_string();
        options.query_timeout = timeout;
        let conn = crate::pg::connect(&options).await?;
        Ok(Self {
            conn,
            table: super::postgres::quoted(&pg.schema, &pg.table),
        })
    }

    /// One page. The statement runs under the `statement_timeout` of the
    /// session; a timeout is `timeout` (transient).
    pub async fn query(&self, q: &Query) -> Result<Page, BrowseError> {
        let sql = statement(&self.table, true, q);
        let params: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> = sql
            .params
            .iter()
            .map(|p| match p {
                Param::Text(s) => s as &(dyn tokio_postgres::types::ToSql + Sync),
                Param::Big(n) => n,
                Param::Int(n) => n,
                Param::Blob(b) => b,
                Param::Texts(t) => t,
            })
            .collect();
        let rows = self
            .conn
            .timed(self.conn.client().query(&sql.text, &params))
            .await?;
        let fetched = rows
            .iter()
            .map(|r| Fetched {
                row: BusLogRowWire {
                    source_id: r.get(0),
                    topic: r.get(1),
                    generation: r.get(2),
                    partition: r.get(3),
                    offset: r.get(4),
                    published_at_ms: r.get(5),
                    logged_by: r.get(6),
                    node_label: String::new(),
                    key_hash: hex_of(r.get(7)),
                    size_bytes: r.get(8),
                    content_type: r.get(9),
                    schema_id: r.get(10),
                    correlation_id: r.get(11),
                    trace_id: r.get(12),
                    producer: r.get(13),
                    headers: r.get(14),
                    payload_state: r.get(15),
                    content: None,
                    content_hidden: false,
                    content_cut: false,
                },
                has_payload: r.get(16),
                payload: r.get(17),
            })
            .collect();
        Ok(page_of(fetched, q))
    }

    /// The session, for the test of the limits it is opened with.
    #[doc(hidden)]
    pub fn connection(&self) -> &crate::pg::PgConnection {
        &self.conn
    }
}

// ---------------------------------------------------------------------------
// Merging the pages of the nodes
// ---------------------------------------------------------------------------

/// The cursor that stands for `row`.
pub fn cursor_of(row: &BusLogRowWire) -> BusLogCursorWire {
    BusLogCursorWire {
        published_at_ms: row.published_at_ms,
        topic: row.topic.clone(),
        generation: row.generation,
        partition: row.partition,
        offset: row.offset,
        source_id: row.source_id.clone(),
    }
}

/// The page of one node: its rows newest first, and whether it holds more in
/// the direction that was asked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodePage {
    pub rows: Vec<BusLogRowWire>,
    pub more: bool,
}

/// The pages of the nodes as one page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Merged {
    pub rows: Vec<BusLogRowWire>,
    /// There are rows beyond this page, in the direction that was asked.
    pub more: bool,
    /// Extra copies of the rows of this page: a record that more than one node
    /// sent is one row.
    pub duplicates: u32,
}

fn sort_key(row: &BusLogRowWire) -> (i64, &str, i64, i32, i64, &str) {
    (
        row.published_at_ms,
        row.topic.as_str(),
        row.generation,
        row.partition,
        row.offset,
        row.source_id.as_str(),
    )
}

/// Keyset merge of the pages of the nodes. Every node answered with the
/// `limit` rows nearest to the cursor, so the `limit` nearest of all of them are
/// the page (a row a node did not send is further away than the last it sent,
/// which is no nearer than the last of the page). A record is the same one when
/// its topic, generation, partition and offset are: it was written by two
/// leaders in turn, and is shown once. `newer`: the page is the `limit` rows
/// just after the cursor (the ones nearest to it, so the oldest of the lot).
pub fn merge(pages: Vec<NodePage>, limit: usize, newer: bool) -> Merged {
    let any_more = pages.iter().any(|p| p.more);
    let mut rows: Vec<BusLogRowWire> = pages.into_iter().flat_map(|p| p.rows).collect();
    rows.sort_by(|a, b| sort_key(b).cmp(&sort_key(a)));
    let record = |r: &BusLogRowWire| (r.topic.clone(), r.generation, r.partition, r.offset);
    let mut copies: HashMap<(String, i64, i32, i64), u32> = HashMap::new();
    rows.retain(|r| {
        let count = copies.entry(record(r)).or_insert(0);
        *count += 1;
        *count == 1
    });
    let more = any_more || rows.len() > limit;
    if rows.len() > limit {
        if newer {
            rows = rows.split_off(rows.len() - limit);
        } else {
            rows.truncate(limit);
        }
    }
    let duplicates = rows.iter().map(|r| copies[&record(r)] - 1).sum();
    Merged {
        rows,
        more,
        duplicates,
    }
}
