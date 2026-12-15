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
//   * a minute is sent only once it has been over for [`SHIP_LAG_MS`], after the
//     dump of that minute and of any restart that added to it, so a row never
//     changes after it was sent.
//
// The connection of the database is not a setting of the statistics: the
// `stats.pg_bridge` setting names a message journal bridge and the connection
// (hosts, database, role, TLS, the sealed password) is that bridge's
// (`BridgeSource`), so there is no second place to keep a password.
//
// What went wrong is in the status (`ShipStatus`, read by the console later) as an
// alarm with a stable code:
//
//   pg_bridge_not_set       storage is `postgres` and no bridge is chosen
//   pg_bridge_missing       the bridge is not on this node (or was deleted)
//   pg_bridge_unusable      the bridge is not a PostgreSQL journal
//   pg_secret_missing       the bridge logs in with a password and has none here
//   pg_secret_unreadable    the sealed password cannot be opened on this node
//   address_unresolved / address_not_allowed / tls_invalid   the address or the TLS settings
//   auth_refused            the login was refused
//   timeout, network, ...   the database does not answer (class `transient`)
//   table_missing           `external` schema mode and the script was not run
//   stats_schema_newer      the schema was made by a newer version
//   partition_missing       `external` mode and tomorrow's partition is missing
//   stats_maintenance_failed  a step of the hourly maintenance failed
//   buffer_overrun          the database was away longer than the buffer and rows went unshipped

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Notify;

use crate::bus::bridge::driver::{DriverError, ErrorClass, ResolvedHost};
use crate::bus::bridge::journal::{Backend, JournalSettings, PgLogin};
use crate::bus::bridge::model::{BridgeConfig, BridgeKind, BridgeSecret};
use crate::bus::bridge::tls::{self, TlsSettings};
use crate::bus::bridge::{addr_guard, store as bridge_store, supervisor};
use crate::crypto::SettingsCipher;
use crate::db::DbPool;

use super::pg::{self, PgHistory, PgTarget};
use super::query::{HOUR_MS, MINUTE_MS};
use super::settings::{PgBridgeRef, StatsStorage, TrafficSettings};
use super::status::{AlarmSource, ShipStatus};
use super::store::{now_ms, ShipTable, StatsStore};

/// A minute is sent this long after it ended (see the head of the file).
pub const SHIP_LAG_MS: i64 = 5_000;
/// About how many rows go in one round trip (whole buckets, so it can be more).
pub const MAX_BATCH_ROWS: usize = 2_000;
/// How often the shipper looks when nothing woke it.
const IDLE_WAIT: Duration = Duration::from_secs(15);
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
    fn local(code: &str, detail: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            class: "local",
            detail: detail.into(),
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
        let env = crate::services::environment::get_node_environment(&self.pool);
        Ok(format!(
            "{}:{}:{secrets}:{}",
            row.generation,
            row.updated_at_ms,
            env.as_str()
        ))
    }

    async fn resolve(&self, settings: &TrafficSettings) -> Result<Arc<PgTarget>, ShipError> {
        let r = Self::reference(settings)?.clone();
        let env = crate::services::environment::get_node_environment(&self.pool);
        let (pool, cipher) = (self.pool.clone(), self.cipher.clone());
        let read = tokio::task::spawn_blocking(move || read_bridge(&pool, cipher.as_deref(), &r))
            .await
            .map_err(|_| ShipError::local("pg_bridge_unusable", "reading the bridge failed"))??;
        let Bridge {
            config,
            journal,
            password,
            client_key,
        } = read;
        let pg_settings = journal.postgres.ok_or_else(|| {
            ShipError::local(
                "pg_bridge_unusable",
                "the bridge writes to a file, not to PostgreSQL",
            )
        })?;
        let hosts = supervisor::parse_hosts(&config.endpoint).map_err(|_| {
            ShipError::local("pg_bridge_unusable", "the bridge names no usable host")
        })?;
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
        Ok(Arc::new(PgTarget {
            hosts: resolved,
            database: pg_settings.database,
            user: pg_settings.user,
            password,
            tls: built,
            env,
            schema: pg_settings.schema,
            managed: pg_settings.managed,
        }))
    }
}

struct Bridge {
    config: BridgeConfig,
    journal: JournalSettings,
    password: Option<BridgeSecret>,
    client_key: Option<BridgeSecret>,
}

/// Blocking: the bridge row and its secrets.
fn read_bridge(
    pool: &DbPool,
    cipher: Option<&SettingsCipher>,
    r: &PgBridgeRef,
) -> Result<Bridge, ShipError> {
    let row = bridge_store::get(pool, &r.instance_id, &r.org_id, &r.bridge_id)
        .map_err(|_| ShipError::local("pg_bridge_missing", "the bridge cannot be read"))?
        .ok_or_else(|| ShipError::local("pg_bridge_missing", "the bridge is not on this node"))?;
    let config = BridgeConfig::from_row(&row)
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
    let secret = |name: &str| -> Result<Option<BridgeSecret>, ShipError> {
        let Some(cipher) = cipher else {
            return Ok(None);
        };
        bridge_store::secret_get(pool, cipher, &r.instance_id, &r.org_id, &r.bridge_id, name)
            .map_err(|_| ShipError::local("pg_secret_unreadable", format!("secret={name}")))
    };
    let login = journal.postgres.as_ref().map(|p| p.login);
    let password = if login == Some(PgLogin::Scram) {
        if cipher.is_none() {
            return Err(ShipError::local("pg_secret_unreadable", "secret=password"));
        }
        Some(
            secret("password")?
                .ok_or_else(|| ShipError::local("pg_secret_missing", "secret=password"))?,
        )
    } else {
        None
    };
    Ok(Bridge {
        config,
        journal,
        password,
        client_key: secret("client_key_pem")?,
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
    /// The history is in PostgreSQL and the round ran; `false` for a node that
    /// keeps its history in the file.
    pub active: bool,
}

/// Reads the shared history for the cluster query (`cluster::History`). It keeps
/// its own connection, apart from the shipper's, so a query never waits for a
/// round of shipping and the other way round; the connection is remade when the
/// bridge it comes from changes or when it was closed.
pub struct SharedHistory {
    store: Arc<StatsStore>,
    source: Arc<dyn TargetSource>,
    connection: tokio::sync::Mutex<Option<(String, Arc<PgHistory>)>>,
}

impl SharedHistory {
    pub fn new(store: Arc<StatsStore>, source: Arc<dyn TargetSource>) -> Self {
        Self {
            store,
            source,
            connection: tokio::sync::Mutex::new(None),
        }
    }

    async fn connected(&self) -> Result<Arc<PgHistory>, ShipError> {
        let settings = self.store.settings();
        let signature = self.source.signature(&settings)?;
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
}

#[async_trait]
impl super::cluster::History for SharedHistory {
    async fn query(
        &self,
        query: &super::query::TrafficQuery,
        minute_retention_hours: u32,
        now_ms: i64,
    ) -> Result<super::query::TrafficResult, String> {
        let history = self.connected().await.map_err(|e| e.code)?;
        history
            .query(query, minute_retention_hours, now_ms)
            .await
            .map_err(|e| {
                // A broken connection is not kept for the next question.
                if let Ok(mut held) = self.connection.try_lock() {
                    *held = None;
                }
                e.code
            })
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
                s.alarms.retain(|a| a.source == AlarmSource::Buffer);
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
        let signature = self.source.signature(settings)?;
        if self.signature.as_deref() != Some(signature.as_str())
            || self.history.as_ref().is_none_or(|h| h.is_closed())
        {
            self.drop_connection();
            let target = self.source.resolve(settings).await?;
            let history = PgHistory::open(target).await?;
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
        let mut round = ShipRound {
            active: true,
            ..ShipRound::default()
        };
        for table in [ShipTable::Minute, ShipTable::Hour] {
            let before = (now - SHIP_LAG_MS).div_euclid(table.step_ms()) * table.step_ms();
            loop {
                let store = self.store.clone();
                let batch = tokio::task::spawn_blocking(move || {
                    store.next_ship_batch(table, before, MAX_BATCH_ROWS)
                })
                .await
                .map_err(|_| ShipError::local("file_error", "the statistics file did not answer"))?
                .map_err(|_| {
                    ShipError::local("file_error", "the statistics file cannot be read")
                })?;
                let Some(batch) = batch else { break };
                let shipped = match history.ship(&batch).await {
                    Ok(shipped) => shipped,
                    Err(e) => {
                        self.drop_connection();
                        return Err(e.into());
                    }
                };
                let store = self.store.clone();
                let through = batch.through_ms;
                tokio::task::spawn_blocking(move || store.mark_shipped(table, through))
                    .await
                    .map_err(|_| {
                        ShipError::local("file_error", "the statistics file did not answer")
                    })?
                    .map_err(|_| {
                        ShipError::local("file_error", "the statistics file cannot be written")
                    })?;
                round.sent += shipped.sent;
                round.inserted += shipped.inserted;
                self.status.update(|s| {
                    s.rows_sent_total += shipped.sent;
                    s.rows_inserted_total += shipped.inserted;
                });
            }
        }
        self.refresh_progress(now).await;
        Ok(round)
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
            Some((step, code)) => {
                let external = !history.target().managed;
                let alarm_code =
                    if external && (code == "partition_missing" || code == "table_missing") {
                        code.clone()
                    } else {
                        "stats_maintenance_failed".to_string()
                    };
                self.status.raise(
                    AlarmSource::Maintenance,
                    &alarm_code,
                    "config",
                    format!("failed={} step={step} error={code}", report.failed.len()),
                    now,
                );
            }
        }
    }

    /// The marks and the backlog, for the status.
    async fn refresh_progress(&self, now: i64) {
        let store = self.store.clone();
        let progress = tokio::task::spawn_blocking(move || {
            let minute_before = (now - SHIP_LAG_MS).div_euclid(MINUTE_MS) * MINUTE_MS;
            let hour_before = (now - SHIP_LAG_MS).div_euclid(HOUR_MS) * HOUR_MS;
            Some((
                store.ship_mark(ShipTable::Minute).ok()?,
                store.ship_mark(ShipTable::Hour).ok()?,
                store.ship_backlog(ShipTable::Minute, minute_before).ok()?,
                store.ship_backlog(ShipTable::Hour, hour_before).ok()?,
            ))
        })
        .await
        .ok()
        .flatten();
        if let Some((minute, hour, backlog_minute, backlog_hour)) = progress {
            self.status.update(|s| {
                s.shipped_through_minute_ms = minute;
                s.shipped_through_hour_ms = hour;
                s.backlog_minute_rows = backlog_minute;
                s.backlog_hour_rows = backlog_hour;
            });
        }
    }

    /// Runs until `shutdown` turns `true`. `wake` is poked after every dump so
    /// the minute that just ended goes out within seconds; after a failure the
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
