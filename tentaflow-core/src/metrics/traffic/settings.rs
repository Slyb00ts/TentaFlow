// ===== File: metrics/traffic/settings.rs - where traffic statistics are kept, and for how long =====
//
// Three rows of the `settings` table, all on the fleet-wide allowlist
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
/// Hours the per-minute rows are kept.
pub const MINUTE_RETENTION_KEY: &str = "stats.retention_minute_hours";
/// Days the per-hour rows are kept.
pub const HOUR_RETENTION_KEY: &str = "stats.retention_hour_days";

pub const MINUTE_RETENTION_HOURS: std::ops::RangeInclusive<u32> = 6..=168;
pub const HOUR_RETENTION_DAYS: std::ops::RangeInclusive<u32> = 7..=400;
pub const DEFAULT_MINUTE_RETENTION_HOURS: u32 = 48;
pub const DEFAULT_HOUR_RETENTION_DAYS: u32 = 90;

/// Where the history of the statistics lives. Every node writes its own local
/// file either way; `Postgres` only adds the shipper (phase S2p) that moves the
/// rows to the shared database, so the value is stored and validated here and
/// nothing more.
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

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("minute retention must be {}-{} hours", MINUTE_RETENTION_HOURS.start(), MINUTE_RETENTION_HOURS.end())]
    MinuteRetention,
    #[error("hour retention must be {}-{} days", HOUR_RETENTION_DAYS.start(), HOUR_RETENTION_DAYS.end())]
    HourRetention,
    #[error(transparent)]
    Store(#[from] anyhow::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrafficSettings {
    pub storage: StatsStorage,
    pub minute_retention_hours: u32,
    pub hour_retention_days: u32,
}

impl Default for TrafficSettings {
    fn default() -> Self {
        Self {
            storage: StatsStorage::Sqlite,
            minute_retention_hours: DEFAULT_MINUTE_RETENTION_HOURS,
            hour_retention_days: DEFAULT_HOUR_RETENTION_DAYS,
        }
    }
}

impl TrafficSettings {
    /// Reads the stored rows. A missing or unreadable row means its default and
    /// an out-of-range number is clamped: a value that arrived by replication
    /// from another build must never stop the dump loop.
    pub fn from_raw(storage: Option<&str>, minute: Option<&str>, hour: Option<&str>) -> Self {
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
        Ok(())
    }

    /// Validates and writes the three rows; they replicate to the other nodes.
    pub fn save(&self, pool: &DbPool) -> Result<(), SettingsError> {
        self.validate()?;
        repository::set_setting(pool, STORAGE_KEY, self.storage.as_str())?;
        repository::set_setting(
            pool,
            MINUTE_RETENTION_KEY,
            &self.minute_retention_hours.to_string(),
        )?;
        repository::set_setting(
            pool,
            HOUR_RETENTION_KEY,
            &self.hour_retention_days.to_string(),
        )?;
        Ok(())
    }
}
