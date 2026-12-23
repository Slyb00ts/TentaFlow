// =============================================================================
// File: api/request_log/settings.rs - for how long the requests are kept, and
//       where; one answer for all nodes
// =============================================================================

use std::ops::RangeInclusive;

use anyhow::{bail, Result};

use crate::db::{repository, DbPool};
use crate::metrics::traffic::{PgBridgeRef, StatsStorage};

pub const KEEP_DAYS_KEY: &str = "api.requests.keep_days";
/// `sqlite`: a file on every node; `postgres`: one database for all of them.
pub const STORAGE_KEY: &str = "api.requests.storage";
/// The message journal bridge of TentaBus whose connection leads to the
/// database, so there is no second place to keep a password.
pub const PG_BRIDGE_KEY: &str = "api.requests.pg_bridge";

/// Checked together and saved by their own request, never by the generic
/// settings write.
pub const KEYS: [&str; 3] = [KEEP_DAYS_KEY, STORAGE_KEY, PG_BRIDGE_KEY];

const KEEP_DAYS: RangeInclusive<u32> = 1..=3650;
const DEFAULT_KEEP_DAYS: u32 = 90;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub keep_days: u32,
    pub storage: StatsStorage,
    /// Remembered also after a change back to files: what the database has is
    /// shown and deleted in time until nothing is left of it.
    pub database: Option<PgBridgeRef>,
}

impl Settings {
    /// A value that cannot be read, set by another build, means the default.
    pub fn load(db: &DbPool) -> Result<Self> {
        let of = |key| repository::get_setting(db, key);
        let days = of(KEEP_DAYS_KEY)?.and_then(|text| text.trim().parse().ok());
        Ok(Self {
            keep_days: days
                .filter(|days| KEEP_DAYS.contains(days))
                .unwrap_or(DEFAULT_KEEP_DAYS),
            storage: of(STORAGE_KEY)?
                .and_then(|text| StatsStorage::parse(&text))
                .unwrap_or(StatsStorage::Sqlite),
            database: of(PG_BRIDGE_KEY)?.and_then(|text| PgBridgeRef::parse(&text)),
        })
    }

    /// The database new requests go to; `None` = they stay in the file.
    pub fn goes_to(&self) -> Option<&PgBridgeRef> {
        self.database
            .as_ref()
            .filter(|_| self.storage == StatsStorage::Postgres)
    }

    /// Requests older than this are deleted.
    pub fn cutoff_ms(&self, now_ms: i64) -> i64 {
        now_ms - i64::from(self.keep_days) * 86_400_000
    }

    /// Refuses settings nothing could be kept with.
    pub fn check(&self) -> Result<()> {
        if !KEEP_DAYS.contains(&self.keep_days) {
            bail!(
                "requests are kept for {} to {} days",
                KEEP_DAYS.start(),
                KEEP_DAYS.end()
            );
        }
        if self.storage == StatsStorage::Postgres && self.database.is_none() {
            bail!("choose the PostgreSQL database the requests are kept in");
        }
        Ok(())
    }

    /// Saves the settings and says so in the audit log; the same settings
    /// again change nothing.
    pub fn save(&self, db: &DbPool, by: &str, node_id: &str) -> Result<()> {
        self.check()?;
        if *self == Self::load(db)? {
            return Ok(());
        }
        repository::with_writer_tx(db, |tx| {
            self.write(tx)?;
            let details = serde_json::json!({
                "keep_days": self.keep_days,
                "storage": self.storage.as_str(),
            });
            repository::log_audit_tx(
                tx,
                Some(by),
                None,
                "api.requests.keep",
                Some("api_requests"),
                Some(&details.to_string()),
                None,
                Some(node_id),
            )
        })
    }

    fn write(&self, tx: &rusqlite::Transaction<'_>) -> Result<()> {
        let database = self.database.as_ref().map(PgBridgeRef::to_json);
        for (key, value) in [
            (KEEP_DAYS_KEY, self.keep_days.to_string()),
            (STORAGE_KEY, self.storage.as_str().to_string()),
            (PG_BRIDGE_KEY, database.unwrap_or_default()),
        ] {
            repository::set_setting_tx(tx, key, &value)?;
        }
        Ok(())
    }
}
