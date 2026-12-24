// =============================================================================
// File: audit/data.rs - whether what people and programs do with data is written down
//
// An administrator turns it off and on for all nodes at once. Off, three logs get
// nothing new: the files of the S3 store (`s3::access_log`), the requests to the
// API (`api::request_log`) and the entries of the audit log about data (`ACTIONS`).
//
// Logins, refusals, changes of accounts and rights, taking data out of the program
// and this switch itself are always written down. So is what the law on personal
// data and AI wants kept: calls of models have records of their own.
// =============================================================================

use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::db::{repository, DbPool};

pub const KEY: &str = "audit.data_actions";
const REASON_MAX: usize = 500;

/// Entries of the audit log about data, as `GLOB` patterns.
const ACTIONS: [&str; 40] = [
    "bus.consume.close",
    "bus.consume.commit",
    "bus.consume.next",
    "bus.consume.open",
    "bus.log.browse",
    "bus.messages.browse",
    "bus.publish",
    "bus.rest.*",
    "camera.frame_url",
    "camera.metadata.*",
    "camera.snapshot",
    "camera.stream_subscribe",
    "collab.apply",
    "collab.open",
    "collab.transcribe",
    "directory.*",
    "document.*",
    "event.*",
    "file.archive",
    "file.commit",
    "file.delete",
    "file.put",
    "file.read",
    "file.stat",
    "file.write",
    "ingest.*",
    "knowledge.federate",
    "knowledge.graph",
    "knowledge.read",
    "knowledge.write",
    "lidar.*",
    "recording.*",
    "s3.object.describe",
    "sensor.*",
    "sql.*",
    "state.*",
    "storage.*",
    "stream.*",
    "stt.*",
    "vector.*",
];

/// Every writer of the audit log is stopped in one place, whichever way it writes.
pub fn create(conn: &rusqlite::Connection) -> Result<()> {
    let about_data: Vec<_> = ACTIONS
        .iter()
        .map(|pattern| format!("NEW.action GLOB '{pattern}'"))
        .collect();
    conn.execute_batch(&format!(
        "DROP TRIGGER IF EXISTS audit_log_data_off; \
         CREATE TRIGGER audit_log_data_off BEFORE INSERT ON audit_log \
         WHEN ({}) AND NEW.result IS NOT 'denied' AND EXISTS (SELECT 1 FROM settings WHERE key = '{KEY}' \
             AND CASE WHEN json_valid(value) THEN json_extract(value, '$.on') END = 0) \
         BEGIN SELECT RAISE(IGNORE); END;",
        about_data.join(" OR ")
    ))?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub on: bool,
    /// Who turned it, by the id of the account; empty while nobody has.
    pub by: String,
    pub at_ms: i64,
    pub reason: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            on: true,
            by: String::new(),
            at_ms: 0,
            reason: String::new(),
        }
    }
}

impl State {
    /// What cannot be read, set by another build, does not turn anything off.
    pub fn load(db: &DbPool) -> Result<Self> {
        let kept = repository::get_setting(db, KEY)?;
        Ok(kept
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    pub fn check(&self) -> Result<()> {
        if !self.on && self.reason.trim().is_empty() {
            bail!("say why this is turned off");
        }
        if self.reason.chars().count() > REASON_MAX {
            bail!("the reason is longer than {REASON_MAX} characters");
        }
        Ok(())
    }

    /// Saves the switch and says so in the audit log; the same position again
    /// changes nothing.
    pub fn save(&self, db: &DbPool, node_id: &str) -> Result<()> {
        self.check()?;
        if self.on == Self::load(db)?.on {
            return Ok(());
        }
        let (text, action) = (
            serde_json::to_string(self)?,
            match self.on {
                true => "audit.data_actions.on",
                false => "audit.data_actions.off",
            },
        );
        let details = serde_json::json!({ "reason": self.reason });
        repository::with_writer_tx(db, |tx| {
            repository::set_setting_tx(tx, KEY, &text)?;
            repository::log_audit_tx(
                tx,
                Some(&self.by),
                None,
                action,
                Some("data_actions"),
                Some(&details.to_string()),
                None,
                Some(node_id),
            )
        })
    }
}

/// The switch as a log that writes all the time sees it: read again every now
/// and then, not for every line.
pub struct Switch {
    db: DbPool,
    seen: Mutex<Option<(Instant, bool)>>,
}

const SEEN_FOR: Duration = Duration::from_secs(2);

impl Switch {
    pub fn new(db: DbPool) -> Self {
        Self {
            db,
            seen: Mutex::new(None),
        }
    }

    pub fn is_on(&self) -> bool {
        let mut seen = self.seen.lock();
        if let Some((at, on)) = *seen {
            if at.elapsed() < SEEN_FOR {
                return on;
            }
        }
        // Nothing is lost because the database was busy for a moment.
        let on = State::load(&self.db).map_or(true, |state| state.on);
        *seen = Some((Instant::now(), on));
        on
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn turned(on: bool, reason: &str) -> State {
        State {
            on,
            by: "u1".into(),
            at_ms: 1,
            reason: reason.into(),
        }
    }

    fn actions(db: &DbPool) -> Vec<String> {
        let conn = db.read().unwrap();
        let sql = "SELECT action FROM audit_log ORDER BY id";
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    #[test]
    fn off_stops_the_entries_about_data_and_nothing_else() {
        let db = crate::db::init(Path::new(":memory:")).unwrap();
        db.write()
            .unwrap()
            .execute("DELETE FROM audit_log", [])
            .unwrap();
        let log = |action: &str| {
            repository::log_audit(&db, None, None, action, None, None, None, None).unwrap()
        };
        let full = |action: &str| {
            let (info, class) = ("info", "unclassified");
            repository::log_audit_full(
                &db, None, None, action, None, None, None, info, class, None, None, None, None,
            )
            .unwrap()
        };
        log("document.get");
        assert!(turned(false, " ").save(&db, "n1").is_err());
        turned(false, "Prace serwisowe").save(&db, "n1").unwrap();
        turned(false, "Jeszcze raz").save(&db, "n1").unwrap();
        assert_eq!(State::load(&db).unwrap().reason, "Prace serwisowe");
        for action in ["document.get", "sql.exec", "bus.rest.publish"] {
            log(action);
            full(action);
        }
        log("user.login");
        full("access.denied");
        turned(true, "").save(&db, "n1").unwrap();
        log("document.put");
        assert_eq!(
            actions(&db),
            [
                "document.get",
                "audit.data_actions.off",
                "user.login",
                "access.denied",
                "audit.data_actions.on",
                "document.put"
            ]
        );
        // What was left out leaves no hole in the chain.
        let conn = db.read().unwrap();
        assert!(crate::audit::verify::verify_chain(&conn)
            .unwrap()
            .is_clean());
    }

    /// Somebody who tries what they may not is written down also when it is about data.
    #[test]
    fn a_refusal_is_written_down_also_when_the_log_of_data_is_off() {
        let db = crate::db::init(Path::new(":memory:")).unwrap();
        turned(false, "Prace serwisowe").save(&db, "n1").unwrap();
        let before = actions(&db).len();
        for result in ["ok", "error", "denied"] {
            let sql = "INSERT INTO audit_log (action, result) VALUES ('sql.exec', ?1)";
            db.write().unwrap().execute(sql, [result]).unwrap();
        }
        assert_eq!(actions(&db).len(), before + 1);
    }

    #[test]
    fn a_value_nobody_understands_turns_nothing_off() {
        let db = crate::db::init(Path::new(":memory:")).unwrap();
        for value in ["", "off", "{\"on\":", "[]"] {
            repository::set_setting(&db, KEY, value).unwrap();
            assert!(State::load(&db).unwrap().on, "{value}");
            assert!(Switch::new(db.clone()).is_on());
            let before = actions(&db).len();
            repository::log_audit(&db, None, None, "sql.exec", None, None, None, None).unwrap();
            assert_eq!(actions(&db).len(), before + 1, "{value}");
        }
    }
}
