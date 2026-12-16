// ===== File: metrics/traffic/settings.rs - where traffic statistics are kept, and for how long =====
//
// Four rows of the `settings` table, all on the fleet-wide allowlist
// (`repository::SHARED_SETTING_KEYS`), so one edit reaches every node through the
// Sync Ledger and each node's dump loop re-reads them every round. `stats.enabled`
// (the recording switch) is on the same allowlist and is applied by the same loop
// (`service`), so it works on a node that runs no TentaBus instance too.

use crate::db::{repository, DbPool};

/// The recording switch: `on`/`off`, `1`/`0`, `true`/`false`. Absent or
/// unreadable means on: it only ever turns recording off on purpose.
pub const ENABLED_KEY: &str = "stats.enabled";
/// `sqlite` (default) or `postgres`.
pub const STORAGE_KEY: &str = "stats.storage";
/// The PostgreSQL connection of the shared history (`stats.storage` =
/// `postgres`): a reference to a message journal bridge, as JSON
/// (`PgBridgeRef`). The connection itself (hosts, database, role, TLS, the
/// sealed password) is that bridge's: the statistics add no connection settings
/// and no secret of their own.
pub const PG_BRIDGE_KEY: &str = "stats.pg_bridge";
/// Hours the per-minute rows are kept.
pub const MINUTE_RETENTION_KEY: &str = "stats.retention_minute_hours";
/// Days the per-hour rows are kept.
pub const HOUR_RETENTION_KEY: &str = "stats.retention_hour_days";

/// The rows of the statistics settings. They are checked together and written
/// by their own request, never by the generic settings write.
pub const KEYS: [&str; 5] = [
    ENABLED_KEY,
    STORAGE_KEY,
    PG_BRIDGE_KEY,
    MINUTE_RETENTION_KEY,
    HOUR_RETENTION_KEY,
];

pub const MINUTE_RETENTION_HOURS: std::ops::RangeInclusive<u32> = 6..=168;
pub const HOUR_RETENTION_DAYS: std::ops::RangeInclusive<u32> = 7..=400;
pub const DEFAULT_MINUTE_RETENTION_HOURS: u32 = 48;
/// How long the node's file keeps its minute rows while the history goes to
/// PostgreSQL: a buffer for the time the database is away, not the history
/// (that is `stats.retention_minute_hours` in the database).
pub const PG_BUFFER_HOURS: u32 = 48;
pub const DEFAULT_HOUR_RETENTION_DAYS: u32 = 90;

/// Where the history of the statistics lives. Every node writes its own local
/// file either way; `Postgres` adds the shipper (`ship`) that moves the rows to
/// the shared database, and from then on the file is only a buffer
/// ([`PG_BUFFER_HOURS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatsStorage {
    Sqlite,
    Postgres,
}

impl StatsStorage {
    pub fn as_str(self) -> &'static str {
        match self {
            StatsStorage::Sqlite => "sqlite",
            StatsStorage::Postgres => "postgres",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sqlite" => Some(StatsStorage::Sqlite),
            "postgres" => Some(StatsStorage::Postgres),
            _ => None,
        }
    }
}

/// The journal bridge whose PostgreSQL connection carries the shared history.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PgBridgeRef {
    pub instance_id: String,
    pub org_id: String,
    pub bridge_id: String,
}

impl PgBridgeRef {
    /// `None` for an empty or unreadable row: no bridge chosen.
    pub fn parse(raw: &str) -> Option<Self> {
        serde_json::from_str::<Self>(raw.trim()).ok().filter(|r| {
            !r.instance_id.is_empty() && !r.org_id.is_empty() && !r.bridge_id.is_empty()
        })
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("minute retention must be {}-{} hours", MINUTE_RETENTION_HOURS.start(), MINUTE_RETENTION_HOURS.end())]
    MinuteRetention,
    #[error("hour retention must be {}-{} days", HOUR_RETENTION_DAYS.start(), HOUR_RETENTION_DAYS.end())]
    HourRetention,
    #[error(
        "the shared PostgreSQL history needs a message journal bridge to take the connection from"
    )]
    PgBridgeMissing,
    #[error(transparent)]
    Store(#[from] anyhow::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrafficSettings {
    pub storage: StatsStorage,
    pub minute_retention_hours: u32,
    pub hour_retention_days: u32,
    /// The connection of the shared history; read only while `storage` is
    /// `postgres`.
    #[serde(default)]
    pub pg_bridge: Option<PgBridgeRef>,
}

impl Default for TrafficSettings {
    fn default() -> Self {
        Self {
            storage: StatsStorage::Sqlite,
            minute_retention_hours: DEFAULT_MINUTE_RETENTION_HOURS,
            hour_retention_days: DEFAULT_HOUR_RETENTION_DAYS,
            pg_bridge: None,
        }
    }
}

impl TrafficSettings {
    /// Reads the stored rows. A missing or unreadable row means its default and
    /// an out-of-range number is clamped: a value that arrived by replication
    /// from another build must never stop the dump loop.
    pub fn from_raw(
        storage: Option<&str>,
        minute: Option<&str>,
        hour: Option<&str>,
        pg_bridge: Option<&str>,
    ) -> Self {
        let defaults = Self::default();
        let number = |raw: Option<&str>, range: &std::ops::RangeInclusive<u32>, default: u32| {
            raw.and_then(|v| v.trim().parse::<u32>().ok())
                .map_or(default, |v| v.clamp(*range.start(), *range.end()))
        };
        Self {
            storage: storage
                .and_then(StatsStorage::parse)
                .unwrap_or(defaults.storage),
            minute_retention_hours: number(
                minute,
                &MINUTE_RETENTION_HOURS,
                defaults.minute_retention_hours,
            ),
            hour_retention_days: number(hour, &HOUR_RETENTION_DAYS, defaults.hour_retention_days),
            pg_bridge: pg_bridge.and_then(PgBridgeRef::parse),
        }
    }

    /// How long the rows of the history are kept, as the settings say.
    pub fn retention(&self) -> super::query::Retention {
        super::query::Retention {
            minute_hours: self.minute_retention_hours,
            hour_days: self.hour_retention_days,
        }
    }

    /// The minute retention of the node's file: what the setting says, or, while
    /// the history goes to PostgreSQL, the fixed buffer (the setting then rules
    /// the database).
    pub fn file_minute_retention_hours(&self) -> u32 {
        match self.storage {
            StatsStorage::Sqlite => self.minute_retention_hours,
            StatsStorage::Postgres => PG_BUFFER_HOURS,
        }
    }

    /// How long the node's file keeps its rows: [`Self::retention`] with the
    /// minutes of [`Self::file_minute_retention_hours`]. What a read of node
    /// files alone is planned with.
    pub fn file_retention(&self) -> super::query::Retention {
        super::query::Retention {
            minute_hours: self.file_minute_retention_hours(),
            hour_days: self.hour_retention_days,
        }
    }

    /// The recording switch as stored: `None` when the row is absent or not a
    /// switch, which leaves recording on.
    pub fn enabled_from_raw(raw: Option<&str>) -> Option<bool> {
        match raw?.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "on" => Some(true),
            "0" | "false" | "off" => Some(false),
            _ => None,
        }
    }

    /// Reads the recording switch. An unreadable table keeps what is set.
    pub fn load_enabled(pool: &DbPool) -> Option<bool> {
        match repository::get_setting(pool, ENABLED_KEY) {
            Ok(raw) => Some(Self::enabled_from_raw(raw.as_deref()).unwrap_or(true)),
            Err(_) => None,
        }
    }

    pub fn load(pool: &DbPool) -> Self {
        let read = |key: &str| repository::get_setting(pool, key).ok().flatten();
        Self::from_raw(
            read(STORAGE_KEY).as_deref(),
            read(MINUTE_RETENTION_KEY).as_deref(),
            read(HOUR_RETENTION_KEY).as_deref(),
            read(PG_BRIDGE_KEY).as_deref(),
        )
    }

    /// Strict check for a value somebody is about to save.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if !MINUTE_RETENTION_HOURS.contains(&self.minute_retention_hours) {
            return Err(SettingsError::MinuteRetention);
        }
        if !HOUR_RETENTION_DAYS.contains(&self.hour_retention_days) {
            return Err(SettingsError::HourRetention);
        }
        if self.storage == StatsStorage::Postgres && self.pg_bridge.is_none() {
            return Err(SettingsError::PgBridgeMissing);
        }
        Ok(())
    }

    /// Validates, then writes the four rows, the recording switch and what
    /// `also` adds (the audit entry) in one transaction: all of it or none.
    /// The rows replicate to the other nodes.
    pub fn save(
        &self,
        pool: &DbPool,
        enabled: bool,
        also: impl FnOnce(&rusqlite::Transaction<'_>) -> anyhow::Result<()>,
    ) -> Result<(), SettingsError> {
        self.validate()?;
        let pg_bridge = self
            .pg_bridge
            .as_ref()
            .map(PgBridgeRef::to_json)
            .unwrap_or_default();
        let conn = pool.write().map_err(anyhow::Error::from)?;
        let tx = conn.unchecked_transaction().map_err(anyhow::Error::from)?;
        for (key, value) in [
            (STORAGE_KEY, self.storage.as_str()),
            (
                MINUTE_RETENTION_KEY,
                self.minute_retention_hours.to_string().as_str(),
            ),
            (
                HOUR_RETENTION_KEY,
                self.hour_retention_days.to_string().as_str(),
            ),
            (PG_BRIDGE_KEY, pg_bridge.as_str()),
            (ENABLED_KEY, if enabled { "on" } else { "off" }),
        ] {
            repository::set_setting_tx(&tx, key, value)?;
        }
        also(&tx)?;
        tx.commit().map_err(anyhow::Error::from)?;
        Ok(())
    }
}
