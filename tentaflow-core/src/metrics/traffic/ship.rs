// ===== File: metrics/traffic/ship.rs - moves the node's statistics rows into the shared PostgreSQL history =====
//
// PLAN-TB05-STATYSTYKI-DZIENNIK section 3.18. Runs on every node while
// `stats.storage = postgres`. The file of the node (`store`) stays the first
// place a minute is written to; this loop takes the rows that ended and are not
// in the database yet, in the order of their bucket, whole buckets at a time,
// writes them (`pg::PgHistory::ship`, `ON CONFLICT DO NOTHING`) and only then
// records in the file how far it got (`traffic_stats_ship`). So:
//
//   * a row that is sent twice (the answer was lost, the node restarted between
//     the commit and the mark) is the same row in the database;
//   * while the database is away the rows wait in the file (its minute retention
//     is the 48 hour buffer of `TrafficSettings::file_minute_retention_hours`)
//     and go in order when it is back, so nothing is lost and nothing is
//     reordered;
//   * only a row that can no longer change is sent: a minute the dump loop has
//     sealed (`StatsStore::seal`), an hour that was folded; what is counted for
//     a closed minute later goes to the first open one;
//   * the marks belong to one database: pointed at another, the whole file is
//     sent again (`StatsStore::bind_ship_target`).
//
// The connection of the database is not a setting of the statistics: the
// `stats.pg_bridge` setting names a message journal bridge and the connection
// (hosts, database, role, TLS, the sealed password) is that bridge's
// (`BridgeSource`), so there is no second place to keep a password. As for the
// journal itself, the bridge must be enabled and of the node's environment.
//
// What went wrong is in the status (`ShipStatus`, read by the console later) as an
// alarm with a stable code:
//
//   pg_bridge_not_set       storage is `postgres` and no bridge is chosen
//   pg_bridge_missing       the bridge is not on this node (or was deleted)
//   pg_bridge_unusable      the bridge is not a PostgreSQL journal
//   pg_bridge_disabled      the bridge is switched off
//   pg_bridge_environment_mismatch   the bridge is of another environment than the node
//   pg_secret_missing       the bridge logs in with a password and has none here
//   pg_secret_unreadable    the sealed password cannot be opened on this node
//   address_unresolved / address_not_allowed / tls_invalid   the address or the TLS settings
//   auth_refused            the login was refused
//   timeout, network, ...   the database does not answer (class `transient`)
//   table_missing           `external` schema mode and the script was not run
//   stats_schema_newer      the schema was made by a newer version
//   stats_schema_conflict   the schema is not one this version moves on its own (a
//                           history under both the old and the new names, a partition
//                           named another way); nothing was changed
//   stats_name_taken        a table that is not of the statistics (a message journal of
//                           that name) holds a name they need; nothing was changed
//   partition_missing      `external` mode and tomorrow's partition is missing
//   stats_maintenance_failed  a step of the hourly maintenance failed, or it found a
//                           partition that is not the UTC day its name says
//                           (`partition_mismatch` in the detail; kept, never dropped)
//   buffer_overrun          the database was away longer than the buffer and rows went unshipped
//   late_rows               rows of a closed minute were counted in a later one
//   rows_conflicted         the database already had rows sent for the first time
//                           (two nodes with one node id)

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::sync::Notify;

use crate::bus::bridge::driver::{DriverError, ErrorClass, ResolvedHost};
use crate::bus::bridge::journal::{Backend, JournalSettings, PgLogin};
use crate::bus::bridge::model::{BridgeConfig, BridgeKind, BridgeSecret};
use crate::bus::bridge::tls::{self, TlsSettings};
use crate::bus::bridge::{addr_guard, store as bridge_store, supervisor};
use crate::crypto::SettingsCipher;
use crate::db::repository::bus_bridges::DbBusBridge;
use crate::db::DbPool;

use super::cluster::{bounds_for, HistoryRead};
use super::pg::{self, PgHistory, PgTarget};
use super::query::{HistoryBounds, Retention, HOUR_MS, MINUTE_MS};
use super::settings::{PgBridgeRef, StatsStorage, TrafficSettings};
use super::status::{AlarmSource, ShipStatus};
use super::store::{now_ms, ShipTable, StatsStore};

/// About how many rows go in one round trip (whole buckets, so it can be more).
pub const MAX_BATCH_ROWS: usize = 2_000;
/// How often the shipper looks when nothing woke it.
const IDLE_WAIT: Duration = Duration::from_secs(15);
/// How long a query leaves alone a database that did not answer it.
const HISTORY_RETRY_AFTER: Duration = Duration::from_secs(30);
/// How long a query waits to be connected, and then for the rows.
const HISTORY_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const HISTORY_QUERY_TIMEOUT: Duration = Duration::from_secs(6);
const BACKOFF: [Duration; 5] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(40),
    Duration::from_secs(60),
];

// ---------------------------------------------------------------------------
// Where the connection comes from
// ---------------------------------------------------------------------------

/// Why no connection could be made ready; becomes an alarm.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {detail}")]
pub struct ShipError {
    pub code: String,
    pub class: &'static str,
    pub detail: String,
}

impl ShipError {
    pub(crate) fn local(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            class: "local",
            detail: detail.into(),
        }
    }

    fn config(code: &str, detail: impl Into<String>) -> Self {
        Self {
            class: "config",
            ..Self::local(code, detail)
        }
    }
}

impl From<DriverError> for ShipError {
    fn from(e: DriverError) -> Self {
        Self {
            code: e.code,
            class: match e.class {
                ErrorClass::Transient => "transient",
                ErrorClass::Auth => "auth",
                ErrorClass::Config => "config",
                ErrorClass::Unsupported => "unsupported",
            },
            // What the database said is not repeated (it may quote a value);
            // the driver's own text is a fixed sentence.
            detail: e.message,
        }
    }
}

/// Gives the shipper the connection of the shared history.
#[async_trait]
pub trait TargetSource: Send + Sync {
    /// A short value that changes whenever the connection must be remade (the
    /// bridge was edited, its secret replaced, the node changed environment).
    fn signature(&self, settings: &TrafficSettings) -> Result<String, ShipError>;
    /// The connection, with its addresses resolved and checked now.
    async fn resolve(&self, settings: &TrafficSettings) -> Result<Arc<PgTarget>, ShipError>;
}

/// The connection of a message journal bridge (`stats.pg_bridge`), with the
/// password sealed the way the bridge keeps it (`bus_bridge_secrets`).
pub struct BridgeSource {
    pub pool: DbPool,
    /// `None` on a node that has no settings cipher: a password cannot be opened.
    pub cipher: Option<Arc<SettingsCipher>>,
}

impl BridgeSource {
    fn reference(settings: &TrafficSettings) -> Result<&PgBridgeRef, ShipError> {
        settings.pg_bridge.as_ref().ok_or_else(|| {
            ShipError::local(
                "pg_bridge_not_set",
                "no journal bridge is chosen for the history",
            )
        })
    }
}

#[async_trait]
impl TargetSource for BridgeSource {
    fn signature(&self, settings: &TrafficSettings) -> Result<String, ShipError> {
        let r = Self::reference(settings)?;
        let row = bridge_store::get(&self.pool, &r.instance_id, &r.org_id, &r.bridge_id)
            .map_err(|_| ShipError::local("pg_bridge_missing", "the bridge cannot be read"))?
            .ok_or_else(|| {
                ShipError::local("pg_bridge_missing", "the bridge is not on this node")
            })?;
        let secrets =
            bridge_store::secret_signature(&self.pool, &r.instance_id, &r.org_id, &r.bridge_id)
                .map_err(|_| {
                    ShipError::local("pg_secret_unreadable", "the secrets cannot be read")
                })?;
        let env = node_environment(&self.pool)?;
        Ok(format!(
            "{}:{}:{secrets}:{}:{}:{}",
            row.generation,
            row.updated_at_ms,
            row.environment,
            row.enabled,
            env.as_str()
        ))
    }

    async fn resolve(&self, settings: &TrafficSettings) -> Result<Arc<PgTarget>, ShipError> {
        let r = Self::reference(settings)?.clone();
        let (pool, cipher) = (self.pool.clone(), self.cipher.clone());
        let (read, env) = tokio::task::spawn_blocking(move || {
            let env = node_environment(&pool)?;
            read_bridge(&pool, cipher.as_deref(), &r, env).map(|read| (read, env))
        })
        .await
        .map_err(|_| ShipError::local("pg_bridge_unusable", "reading the bridge failed"))??;
        Ok(Arc::new(target_of(read, env).await?))
    }
}

/// The database a journal bridge points at, with its addresses resolved and
/// checked now.
async fn target_of(bridge: Bridge, env: NodeEnvironment) -> Result<PgTarget, ShipError> {
    let Bridge {
        config,
        journal,
        password,
        client_key,
        allow_unencrypted,
    } = bridge;
    let pg_settings = journal.postgres.ok_or_else(|| {
        ShipError::local(
            "pg_bridge_unusable",
            "the bridge writes to a file, not to PostgreSQL",
        )
    })?;
    let hosts = supervisor::parse_hosts(&config.endpoint)
        .map_err(|_| ShipError::local("pg_bridge_unusable", "the bridge names no usable host"))?;
    let mut resolved = Vec::with_capacity(hosts.len());
    for (host, port) in hosts {
        let addrs = addr_guard::resolve_checked(&host, port, env)
            .await
            .map_err(|e| match e {
                addr_guard::AddrError::Unresolved => {
                    ShipError::local("address_unresolved", format!("host={host}"))
                }
                _ => ShipError::local("address_not_allowed", format!("host={host}")),
            })?;
        resolved.push(ResolvedHost { host, addrs });
    }
    let tls_json = config.tls.clone();
    let built = tokio::task::spawn_blocking(move || {
        TlsSettings::from_json(&tls_json)
            .and_then(|s| tls::build_client_config(&s, client_key.as_ref()))
    })
    .await
    .ok()
    .and_then(Result::ok)
    .ok_or_else(|| {
        ShipError::local(
            "tls_invalid",
            "the TLS settings of the bridge are not usable",
        )
    })?;
    Ok(PgTarget {
        hosts: resolved,
        database: pg_settings.database,
        user: pg_settings.user,
        password,
        tls: built,
        env,
        allow_unencrypted,
        schema: pg_settings.schema,
        managed: pg_settings.managed,
    })
}

/// The database `row` points at, for an erasure: the bridge may be switched off
/// or gone by now, its rows are in that database all the same. `secrets` are the
/// sealed values of the bridge as they were copied with the row.
pub async fn erasure_target(
    row: &DbBusBridge,
    secrets: &[(String, String)],
    cipher: Option<&SettingsCipher>,
    env: NodeEnvironment,
) -> Result<PgTarget, ShipError> {
    let bridge = connection_of(row, env, |name| {
        let Some((_, sealed)) = secrets.iter().find(|(held, _)| held == name) else {
            return Ok(None);
        };
        let unreadable = || ShipError::local("pg_secret_unreadable", format!("secret={name}"));
        let context =
            bridge_store::secret_context(&row.instance_id, &row.org_id, &row.bridge_id, name);
        let opened = cipher
            .ok_or_else(unreadable)?
            .decrypt_bound(sealed, &context)
            .map_err(|_| unreadable())?;
        if !opened.bound {
            return Err(unreadable());
        }
        Ok(Some(BridgeSecret::new(opened.value)))
    })?;
    target_of(bridge, env).await
}

/// Removes the rows of a deleted topic from the shared history, when there is
/// one the node may delete from (`schema_mode = managed`); in a database of the
/// administrator they go with the retention. Call it after the file of the node
/// is cleared: a batch read from the file before that is waited out here.
///
/// `rows` is asked once nothing is on its way: what this node counted for a topic
/// made again before that is known by then, and nothing more is sent until the
/// delete is done. `None` leaves everything.
pub async fn erase_topic<'a>(
    source: &dyn TargetSource,
    store: &StatsStore,
    rows: impl FnOnce() -> Result<Option<super::store::TopicRows<'a>>, ShipError>,
) -> Result<u64, ShipError> {
    let settings = store.settings();
    if settings.storage != StatsStorage::Postgres {
        return Ok(0);
    }
    let target = source.resolve(&settings).await?;
    if !target.managed {
        return Ok(0);
    }
    let _shipping = store.hold_shipping().await;
    let Some(rows) = rows()? else {
        return Ok(0);
    };
    Ok(pg::erase_topic(&target, &rows, store.node_id()).await?)
}

/// The node's environment, read from the database: blocking. A setting that
/// cannot be read is an error, not `prod`: the connection would be checked
/// against an environment nobody chose.
fn node_environment(pool: &DbPool) -> Result<NodeEnvironment, ShipError> {
    crate::services::environment::try_node_environment(pool).map_err(|_| {
        ShipError::local(
            "environment_unreadable",
            "the environment of the node cannot be read",
        )
    })
}

struct Bridge {
    config: BridgeConfig,
    journal: JournalSettings,
    password: Option<BridgeSecret>,
    client_key: Option<BridgeSecret>,
    /// The bridge's settings allow a connection without TLS
    /// (`endpoint.allow_unencrypted`); without it the statistics reach the
    /// database over TLS only, like the journal itself.
    allow_unencrypted: bool,
}

/// The PostgreSQL journal a bridge row describes, when it can carry the shared
/// history: of the node's environment, a message journal, on PostgreSQL. What
/// is checked before a bridge is chosen is what is checked before every use.
pub fn pg_journal(
    row: &DbBusBridge,
    env: NodeEnvironment,
) -> Result<(BridgeConfig, JournalSettings), ShipError> {
    if NodeEnvironment::parse(&row.environment) != Some(env) {
        return Err(ShipError::config(
            "pg_bridge_environment_mismatch",
            format!("bridge={} node={}", row.environment, env.as_str()),
        ));
    }
    let config = BridgeConfig::from_row(row)
        .map_err(|_| ShipError::local("pg_bridge_unusable", "the bridge row is not readable"))?;
    if config.kind != BridgeKind::MessageLog {
        return Err(ShipError::local(
            "pg_bridge_unusable",
            "the bridge is not a message journal",
        ));
    }
    let journal = JournalSettings::parse(&config.endpoint, &config.auth)
        .map_err(|e| ShipError::local("pg_bridge_unusable", format!("field={}", e.field)))?;
    if journal.backend != Backend::Postgres {
        return Err(ShipError::local(
            "pg_bridge_unusable",
            "the bridge writes to a file, not to PostgreSQL",
        ));
    }
    Ok((config, journal))
}

/// Blocking: the bridge row and its secrets, refused as the journal would refuse
/// it: a bridge that is off, or of another environment than the node.
fn read_bridge(
    pool: &DbPool,
    cipher: Option<&SettingsCipher>,
    r: &PgBridgeRef,
    env: NodeEnvironment,
) -> Result<Bridge, ShipError> {
    let row = bridge_store::get(pool, &r.instance_id, &r.org_id, &r.bridge_id)
        .map_err(|_| ShipError::local("pg_bridge_missing", "the bridge cannot be read"))?
        .ok_or_else(|| ShipError::local("pg_bridge_missing", "the bridge is not on this node"))?;
    if !row.enabled {
        return Err(ShipError::config(
            "pg_bridge_disabled",
            "the bridge is switched off",
        ));
    }
    connection_of(&row, env, |name| match cipher {
        Some(cipher) => {
            bridge_store::secret_get(pool, cipher, &r.instance_id, &r.org_id, &r.bridge_id, name)
                .map_err(|_| ShipError::local("pg_secret_unreadable", format!("secret={name}")))
        }
        None if name == "password" => {
            Err(ShipError::local("pg_secret_unreadable", "secret=password"))
        }
        None => Ok(None),
    })
}

/// What a connection of the bridge `row` needs; `secret` opens one of its
/// secrets by name.
fn connection_of(
    row: &DbBusBridge,
    env: NodeEnvironment,
    secret: impl Fn(&str) -> Result<Option<BridgeSecret>, ShipError>,
) -> Result<Bridge, ShipError> {
    let (config, journal) = pg_journal(row, env)?;
    let login = journal.postgres.as_ref().map(|p| p.login);
    let password = if login == Some(PgLogin::Scram) {
        Some(
            secret("password")?
                .ok_or_else(|| ShipError::local("pg_secret_missing", "secret=password"))?,
        )
    } else {
        None
    };
    // As the journal itself connects: without TLS only when the settings of
    // the bridge allow it (an allowance that is audited when it is given).
    let allow_unencrypted = journal
        .postgres
        .as_ref()
        .is_some_and(|pg| pg.allow_unencrypted);
    Ok(Bridge {
        config,
        journal,
        password,
        client_key: secret("client_key_pem")?,
        allow_unencrypted,
    })
}

// ---------------------------------------------------------------------------
// The shipper
// ---------------------------------------------------------------------------

/// What one round did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShipRound {
    pub sent: u64,
    pub inserted: u64,
}

/// Reads the shared history for the cluster query (`cluster::History`). It keeps
/// its own connection, apart from the shipper's, so a query never waits for a
/// round of shipping and the other way round; the connection is remade when the
/// bridge it comes from changes or when it was closed. A database that did not
/// answer is left alone for a while, so a console that refreshes does not wait
/// for it again each time.
pub struct SharedHistory {
    store: Arc<StatsStore>,
    source: Arc<dyn TargetSource>,
    connection: tokio::sync::Mutex<Option<(String, Arc<PgHistory>)>>,
    failed: parking_lot::Mutex<Option<(Instant, String)>>,
}

impl SharedHistory {
    pub fn new(store: Arc<StatsStore>, source: Arc<dyn TargetSource>) -> Self {
        Self {
            store,
            source,
            connection: tokio::sync::Mutex::new(None),
            failed: parking_lot::Mutex::new(None),
        }
    }

    async fn connected(&self) -> Result<Arc<PgHistory>, ShipError> {
        let settings = self.store.settings();
        let signature = signature_of(&self.source, &settings).await?;
        let mut held = self.connection.lock().await;
        if let Some((held_signature, history)) = held.as_ref() {
            if *held_signature == signature && !history.is_closed() {
                return Ok(history.clone());
            }
        }
        *held = None;
        let target = self.source.resolve(&settings).await?;
        let history = Arc::new(PgHistory::open(target).await?);
        *held = Some((signature, history.clone()));
        Ok(history)
    }

    fn give_up(&self, code: String) -> String {
        // A broken or busy connection is not kept for the next question.
        if let Ok(mut held) = self.connection.try_lock() {
            *held = None;
        }
        *self.failed.lock() = Some((Instant::now(), code.clone()));
        code
    }
}

/// The signature reads the database of the node: off the async thread.
async fn signature_of(
    source: &Arc<dyn TargetSource>,
    settings: &TrafficSettings,
) -> Result<String, ShipError> {
    let (source, settings) = (source.clone(), settings.clone());
    tokio::task::spawn_blocking(move || source.signature(&settings))
        .await
        .map_err(|_| ShipError::local("pg_bridge_unusable", "reading the bridge failed"))?
}

#[async_trait]
impl super::cluster::History for SharedHistory {
    fn unavailable(&self) -> Option<String> {
        self.failed
            .lock()
            .as_ref()
            .filter(|(at, _)| at.elapsed() < HISTORY_RETRY_AFTER)
            .map(|(_, code)| code.clone())
    }

    async fn query(
        &self,
        query: &super::query::TrafficQuery,
        retention: Retention,
        now_ms: i64,
        bounds: &BTreeMap<String, HistoryBounds>,
    ) -> Result<HistoryRead, String> {
        let history = match tokio::time::timeout(HISTORY_CONNECT_TIMEOUT, self.connected()).await {
            Ok(Ok(history)) => history,
            Ok(Err(e)) => return Err(self.give_up(e.code)),
            Err(_) => return Err(self.give_up("timeout".to_string())),
        };
        // The bounds of a node hold for the database its marks were made for;
        // this is the one actually read.
        let database = history.target().identity();
        let (bounds, foreign) = bounds_for(&database, bounds);
        let answer = history.query(query, retention, now_ms, &bounds);
        match tokio::time::timeout(HISTORY_QUERY_TIMEOUT, answer).await {
            Ok(Ok(result)) => {
                *self.failed.lock() = None;
                Ok(HistoryRead {
                    result,
                    foreign,
                    database,
                })
            }
            Ok(Err(e)) => Err(self.give_up(e.code)),
            // The database answers, the question takes too long: another thing
            // than a database that is away.
            Err(_) => Err(self.give_up("history_slow".to_string())),
        }
    }
}

pub struct Shipper {
    store: Arc<StatsStore>,
    source: Arc<dyn TargetSource>,
    status: ShipStatus,
    history: Option<Arc<PgHistory>>,
    signature: Option<String>,
    last_maintenance_ms: Option<i64>,
}

impl Shipper {
    pub fn new(store: Arc<StatsStore>, source: Arc<dyn TargetSource>, status: ShipStatus) -> Self {
        Self {
            store,
            source,
            status,
            history: None,
            signature: None,
            last_maintenance_ms: None,
        }
    }

    pub fn status(&self) -> &ShipStatus {
        &self.status
    }

    fn drop_connection(&mut self) {
        self.history = None;
        self.signature = None;
    }

    /// One round: connect if needed, maintain the schema when it is time, ship
    /// what is waiting. An error is also in the status as an alarm; the caller
    /// backs off.
    pub async fn ship_once(&mut self, now: i64) -> Result<ShipRound, ShipError> {
        let settings = self.store.settings();
        if settings.storage != StatsStorage::Postgres {
            self.drop_connection();
            self.status.update(|s| {
                s.active = false;
                s.alarms
                    .retain(|a| matches!(a.source, AlarmSource::Buffer | AlarmSource::Late));
            });
            return Ok(ShipRound::default());
        }
        self.status.update(|s| s.active = true);
        match self.round(&settings, now).await {
            Ok(round) => {
                self.status.clear(AlarmSource::Ship);
                self.status.update(|s| s.last_ok_ms = Some(now));
                Ok(round)
            }
            Err(e) => {
                self.status
                    .raise(AlarmSource::Ship, &e.code, e.class, e.detail.clone(), now);
                self.refresh_progress(now).await;
                Err(e)
            }
        }
    }

    async fn round(
        &mut self,
        settings: &TrafficSettings,
        now: i64,
    ) -> Result<ShipRound, ShipError> {
        let signature = signature_of(&self.source, settings).await?;
        if self.signature.as_deref() != Some(signature.as_str())
            || self.history.as_ref().is_none_or(|h| h.is_closed())
        {
            self.drop_connection();
            let target = self.source.resolve(settings).await?;
            let identity = target.identity();
            let history = PgHistory::open(target).await?;
            let store = self.store.clone();
            if file(move || store.bind_ship_target(&identity)).await? {
                tracing::warn!(
                    "traffic statistics: the shared history moved to another database, sending the whole file again"
                );
            }
            self.history = Some(Arc::new(history));
            self.signature = Some(signature);
            // A new connection starts with a look at the schema.
            self.last_maintenance_ms = None;
        }
        let history = self.history.clone().expect("connected above");
        if self
            .last_maintenance_ms
            .is_none_or(|last| now - last >= pg::MAINTENANCE_EVERY.as_millis() as i64)
        {
            self.maintain(&history, settings, now).await;
        }
        let mut round = ShipRound::default();
        for table in [ShipTable::Minute, ShipTable::Hour] {
            let before = self.ship_before(table, now).await?;
            loop {
                // From the read of the batch to its mark (`StatsStore::shipping`).
                let holder = self.store.clone();
                let _shipping = holder.hold_shipping().await;
                let store = self.store.clone();
                let batch =
                    file(move || store.next_ship_batch(table, before, MAX_BATCH_ROWS)).await?;
                let Some(batch) = batch else { break };
                let store = self.store.clone();
                let through = batch.through_ms;
                let tried = file(move || store.note_ship_attempt(table, through)).await?;
                let first_time = sent_first_time(tried, &batch);
                let shipped = match history.ship(&batch).await {
                    Ok(shipped) => shipped,
                    Err(e) => {
                        self.drop_connection();
                        return Err(e.into());
                    }
                };
                let store = self.store.clone();
                file(move || store.mark_shipped(table, through)).await?;
                round.sent += shipped.sent;
                round.inserted += shipped.inserted;
                self.status.update(|s| {
                    s.rows_sent_total += shipped.sent;
                    s.rows_inserted_total += shipped.inserted;
                });
                if first_time {
                    let conflicting = shipped.sent.saturating_sub(shipped.inserted);
                    if conflicting == 0 {
                        self.status.clear(AlarmSource::Conflict);
                    } else {
                        self.status.raise(
                            AlarmSource::Conflict,
                            "rows_conflicted",
                            "config",
                            format!("rows={conflicting}"),
                            now,
                        );
                    }
                }
            }
        }
        self.refresh_progress(now).await;
        Ok(round)
    }

    /// The buckets of `table` before this cannot change any more.
    async fn ship_before(&self, table: ShipTable, now: i64) -> Result<i64, ShipError> {
        Ok(match table {
            ShipTable::Minute => {
                let store = self.store.clone();
                file(move || store.sealed_through())
                    .await?
                    .map_or(i64::MIN, |sealed| sealed + MINUTE_MS)
            }
            // An hour row is written once, when the hour is over.
            ShipTable::Hour => now.div_euclid(HOUR_MS) * HOUR_MS,
        })
    }

    async fn maintain(&mut self, history: &PgHistory, settings: &TrafficSettings, now: i64) {
        let report = history
            .maintain(
                now,
                settings.minute_retention_hours,
                settings.hour_retention_days,
            )
            .await;
        if report.skipped {
            // Another node does the work: look again at the next run.
            self.last_maintenance_ms = Some(now);
            return;
        }
        self.last_maintenance_ms = Some(now);
        self.status.update(|s| s.last_maintenance_ms = Some(now));
        match report.failed.last() {
            None => self.status.clear(AlarmSource::Maintenance),
            Some(last) => {
                let external = !history.target().managed;
                let alarm_code = if external
                    && (last.code == "partition_missing" || last.code == "table_missing")
                {
                    last.code.clone()
                } else {
                    "stats_maintenance_failed".to_string()
                };
                // One step the administrator has to look at outweighs the ones
                // that will pass by themselves.
                let class = report
                    .failed
                    .iter()
                    .map(|f| f.class)
                    .find(|class| *class != "transient")
                    .unwrap_or("transient");
                let steps: Vec<String> = report
                    .failed
                    .iter()
                    .map(|f| format!("{}:{}", f.step, f.code))
                    .collect();
                self.status.raise(
                    AlarmSource::Maintenance,
                    &alarm_code,
                    class,
                    format!("steps={}", steps.join(",")),
                    now,
                );
            }
        }
    }

    /// The marks and the backlog, for the status.
    async fn refresh_progress(&self, now: i64) {
        let Ok(minute_before) = self.ship_before(ShipTable::Minute, now).await else {
            return;
        };
        let store = self.store.clone();
        let progress = file(move || {
            let hour_before = now.div_euclid(HOUR_MS) * HOUR_MS;
            Ok((
                store.ship_mark(ShipTable::Minute)?,
                store.ship_mark(ShipTable::Hour)?,
                store.ship_backlog(ShipTable::Minute, minute_before)?,
                store.ship_backlog(ShipTable::Hour, hour_before)?,
            ))
        })
        .await;
        if let Ok((minute, hour, backlog_minute, backlog_hour)) = progress {
            self.status.update(|s| {
                s.shipped_through_minute_ms = minute;
                s.shipped_through_hour_ms = hour;
                s.backlog_minute_rows = backlog_minute;
                s.backlog_hour_rows = backlog_hour;
            });
        }
    }

    /// Runs until `shutdown` turns `true`. `wake` is poked after every dump so
    /// the minute it sealed goes out at once; after a failure the
    /// backoff rules, not the poke.
    pub async fn run(
        mut self,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
        wake: Arc<Notify>,
    ) {
        let mut failures = 0usize;
        loop {
            let waited = async {
                if failures == 0 {
                    tokio::select! {
                        _ = wake.notified() => {}
                        _ = tokio::time::sleep(IDLE_WAIT) => {}
                    }
                } else {
                    tokio::time::sleep(BACKOFF[(failures - 1).min(BACKOFF.len() - 1)]).await;
                }
            };
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                    continue;
                }
                _ = waited => {}
            }
            match self.ship_once(now_ms()).await {
                Ok(_) => failures = 0,
                Err(e) => {
                    failures += 1;
                    tracing::warn!(code = %e.code, class = e.class, "traffic statistics: shipping to PostgreSQL failed");
                }
            }
        }
    }
}

/// Whether no shipment of `batch` was tried before: then the database cannot
/// hold its rows yet, and a row it already has is another node's (two nodes
/// with one node id). `tried` is how far one was tried before; `None` for a
/// file that never tried (a file bound to a database it may have written to
/// before has a mark of the attempt, `StatsStore::bind_ship_target`).
fn sent_first_time(tried: Option<i64>, batch: &super::store::ShipBatch) -> bool {
    batch
        .rows
        .first()
        .is_some_and(|row| tried.is_none_or(|tried| row.bucket_ms > tried))
}

/// A read or a write of the node's statistics file, off the async thread.
async fn file<T: Send + 'static>(
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, ShipError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ShipError::local("file_error", "the statistics file did not answer"))?
        .map_err(|_| ShipError::local("file_error", "the statistics file cannot be used"))
}

#[cfg(test)]
mod tests {
    use super::super::settings::PgBridgeRef;
    use super::super::store::{ShipBatch, ShipRow};
    use super::*;

    fn batch(first_bucket_ms: i64) -> ShipBatch {
        ShipBatch {
            table: ShipTable::Minute,
            rows: vec![ShipRow {
                org_id: "org".to_string(),
                instance_id: "inst".to_string(),
                kind: "publish".to_string(),
                subject: "t".to_string(),
                node_id: "node-1".to_string(),
                bucket_ms: first_bucket_ms,
                calls: 1,
                records: 1,
                errors: 0,
                bytes: 1,
                size_max: 1,
                dur_sum_us: 0,
                dur_max_us: 0,
                size_hist: Vec::new(),
                dur_hist: Vec::new(),
                hist_version: 1,
            }],
            through_ms: first_bucket_ms,
        }
    }

    /// The first batch of a file that never tried a shipment is sent for the
    /// first time: a row the database already has then raises the conflict
    /// alarm. A batch tried before is not.
    #[test]
    fn the_first_batch_of_a_fresh_file_is_sent_for_the_first_time() {
        assert!(sent_first_time(None, &batch(10 * MINUTE_MS)));
        assert!(sent_first_time(Some(9 * MINUTE_MS), &batch(10 * MINUTE_MS)));
        assert!(!sent_first_time(
            Some(10 * MINUTE_MS),
            &batch(10 * MINUTE_MS)
        ));
    }

    /// An environment setting that cannot be read is an error of its own, not
    /// `prod`, and it is read with the bridge, off the async thread.
    #[tokio::test]
    async fn a_node_environment_that_cannot_be_read_is_no_environment() {
        let pool = crate::db::init(std::path::Path::new(":memory:")).expect("db");
        pool.write()
            .expect("db")
            .execute_batch("DROP TABLE settings;")
            .expect("drop settings");
        let source = BridgeSource { pool, cipher: None };
        let settings = TrafficSettings {
            storage: StatsStorage::Postgres,
            pg_bridge: Some(PgBridgeRef {
                instance_id: "inst".to_string(),
                org_id: "org".to_string(),
                bridge_id: "bridge".to_string(),
            }),
            ..TrafficSettings::default()
        };
        let refused = source
            .resolve(&settings)
            .await
            .err()
            .expect("no environment");
        assert_eq!(refused.code, "environment_unreadable");
    }
}
