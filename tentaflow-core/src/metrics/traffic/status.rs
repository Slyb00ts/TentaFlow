// ===== File: metrics/traffic/status.rs - what the console shows about the shared history of this node =====
//
// The state of the shipper (`ship`): is the history going to PostgreSQL, how far
// it got, what waits in the file, and what is wrong, as alarms with stable codes
// (listed in the head of `ship.rs`). Plain data, so a node without a PostgreSQL
// client (a mobile build) has it too, and always empty.

use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// Where an alarm comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlarmSource {
    /// Taking the rows into the database.
    Ship,
    /// The hourly maintenance of the database schema.
    Maintenance,
    /// Rows that went before they were shipped.
    Buffer,
}

/// Something that is wrong with the shared history. `detail` holds facts only,
/// never what the database said or a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipAlarm {
    pub source: AlarmSource,
    pub code: String,
    /// `transient`, `auth`, `config`, `unsupported` or `local`.
    pub class: String,
    pub detail: String,
    /// When it first appeared (ms since the epoch); kept while the code stays.
    pub since_ms: i64,
    /// How many rounds in a row ended with it.
    pub failures: u64,
}

/// What the console shows about the shared history of this node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipState {
    /// `false` while the history is only in the file.
    pub active: bool,
    pub alarms: Vec<ShipAlarm>,
    /// The last round that put rows into the database or found nothing to send.
    pub last_ok_ms: Option<i64>,
    /// The newest bucket of each table that is in the database.
    pub shipped_through_minute_ms: Option<i64>,
    pub shipped_through_hour_ms: Option<i64>,
    /// Rows that ended and wait in the file.
    pub backlog_minute_rows: u64,
    pub backlog_hour_rows: u64,
    pub rows_sent_total: u64,
    pub rows_inserted_total: u64,
    /// Minute rows the retention removed before they were shipped.
    pub rows_lost_total: u64,
    pub last_maintenance_ms: Option<i64>,
}

/// The shared, readable state of a shipper.
#[derive(Clone, Default)]
pub struct ShipStatus(Arc<Mutex<ShipState>>);

impl ShipStatus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> ShipState {
        self.0.lock().clone()
    }

    pub(super) fn update(&self, f: impl FnOnce(&mut ShipState)) {
        f(&mut self.0.lock());
    }

    pub(super) fn raise(
        &self,
        source: AlarmSource,
        code: &str,
        class: &str,
        detail: String,
        now: i64,
    ) {
        self.update(
            |state| match state.alarms.iter_mut().find(|a| a.source == source) {
                Some(alarm) if alarm.code == code => {
                    alarm.failures += 1;
                    alarm.class = class.to_string();
                    alarm.detail = detail;
                }
                Some(alarm) => {
                    *alarm = ShipAlarm {
                        source,
                        code: code.to_string(),
                        class: class.to_string(),
                        detail,
                        since_ms: now,
                        failures: 1,
                    };
                }
                None => state.alarms.push(ShipAlarm {
                    source,
                    code: code.to_string(),
                    class: class.to_string(),
                    detail,
                    since_ms: now,
                    failures: 1,
                }),
            },
        );
    }

    pub(super) fn clear(&self, source: AlarmSource) {
        self.update(|state| state.alarms.retain(|a| a.source != source));
    }

    /// The retention removed `rows` minute rows that were not shipped.
    pub fn note_rows_lost(&self, rows: u64, now: i64) {
        if rows == 0 {
            return;
        }
        self.update(|state| state.rows_lost_total += rows);
        self.raise(
            AlarmSource::Buffer,
            "buffer_overrun",
            "local",
            format!("rows={rows}"),
            now,
        );
    }
}

/// The status of this process, for the console. The dump loop and the shipper
/// of the process share it.
pub fn status() -> &'static ShipStatus {
    static STATUS: OnceLock<ShipStatus> = OnceLock::new();
    STATUS.get_or_init(ShipStatus::new)
}
