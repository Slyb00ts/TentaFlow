// =============================================================================
// File: audit/repeats.rs - audit entries for events a caller can repeat at will
//
// A wrong password, a refused key or a refused request costs its sender nothing,
// so one entry per event would let anybody fill the database. The first event is
// written at once; the same ones after it are counted and written as one entry
// with their number when the window ends. A window that keeps filling grows from
// a minute to a quarter of an hour, so a long attack leaves a few entries an
// hour. Nothing is dropped: past the limit of different events the rest is
// counted under one entry of its own, and a count that could not be written
// stays until it can be.
// =============================================================================

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Once};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::db::DbPool;

const FIRST_WINDOW: Duration = Duration::from_secs(60);
const LONGEST_WINDOW: Duration = Duration::from_secs(15 * 60);
/// A key in use calls all day: one entry an hour says so.
const USE_WINDOW: Duration = Duration::from_secs(60 * 60);
const TICK: Duration = Duration::from_secs(5);

/// Different events one address, and all addresses together, may have open.
const MAX_PER_ADDRESS: usize = 32;
const MAX_REFUSALS: usize = 256;
const MAX_USES: usize = 4096;
/// Characters of a note.
const MAX_NOTE: usize = 200;

/// What a caller did, without anything only one of the repeats had.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Event {
    pub action: &'static str,
    /// Who it was, when that is proven.
    pub user_id: Option<String>,
    /// What it was about, as `kind:id`.
    pub resource: String,
    /// A code, for the screen to say in words. Empty for a success.
    pub reason: String,
    /// The name to show for `resource`, when it has one.
    pub name: String,
    /// The request, where `resource` is what it was about. Empty elsewhere.
    pub operation: String,
    /// The key or the group it was done with, by name.
    pub by: String,
    pub ip: Option<String>,
}

impl Event {
    /// Events with no reason are uses, not refusals.
    fn is_use(&self) -> bool {
        self.reason.is_empty()
    }

    fn first_window(&self) -> Duration {
        if self.is_use() {
            USE_WINDOW
        } else {
            FIRST_WINDOW
        }
    }
}

type Key = (usize, Event);

struct Counted {
    db: DbPool,
    window_start: Instant,
    window: Duration,
    /// Events no entry has said yet, and when they happened.
    waiting: u64,
    first_at: i64,
    last_at: i64,
    /// What the last one said (`record`).
    note: String,
    /// Whether an entry of this event is already there.
    announced: bool,
}

struct Entry {
    db: DbPool,
    event: Event,
    note: String,
    count: u64,
    first_at: i64,
    last_at: i64,
    repeats: bool,
}

static OPEN: LazyLock<Mutex<HashMap<Key, Counted>>> = LazyLock::new(Default::default);
static TIMER: Once = Once::new();

fn database(db: &DbPool) -> usize {
    Arc::as_ptr(db) as *const () as usize
}

/// The event `event` is counted as: itself, or what stands for all that would
/// open one too many.
fn place(open: &HashMap<Key, Counted>, db: usize, event: Event) -> Event {
    if open.contains_key(&(db, event.clone())) {
        return event;
    }
    let same_kind = |(d, e): &&Key| *d == db && e.is_use() == event.is_use();
    let limit = if event.is_use() {
        MAX_USES
    } else {
        MAX_REFUSALS
    };
    let everywhere = open.keys().filter(same_kind).count() >= limit;
    let here = !event.is_use()
        && open
            .keys()
            .filter(same_kind)
            .filter(|(_, e)| e.ip == event.ip)
            .count()
            >= MAX_PER_ADDRESS;
    if !everywhere && !here {
        return event;
    }
    Event {
        action: event.action,
        user_id: None,
        resource: "many".into(),
        reason: if event.is_use() {
            String::new()
        } else {
            "many_different".into()
        },
        name: String::new(),
        operation: String::new(),
        by: String::new(),
        ip: event.ip.filter(|_| !everywhere),
    }
}

/// Counts one event, and writes it when it is the first of its kind. `note` is
/// what was said of this one; the entry carries the last.
pub fn record(db: &DbPool, event: Event, note: &str) {
    TIMER.call_once(|| {
        std::thread::Builder::new()
            .name("audit-repeats".into())
            .spawn(|| loop {
                std::thread::sleep(TICK);
                write_all(take(|counted, now| {
                    now.duration_since(counted.window_start) >= counted.window
                }));
            })
            .map(|_| ())
            .unwrap_or_else(|e| tracing::error!("audit repeats: no timer thread: {e}"));
    });
    let now_ms = chrono::Utc::now().timestamp_millis();
    let note: String = note.chars().take(MAX_NOTE).collect();
    let first = {
        let mut open = OPEN.lock();
        let event = place(&open, database(db), event);
        let window = event.first_window();
        let counted = open
            .entry((database(db), event.clone()))
            .or_insert_with(|| Counted {
                db: db.clone(),
                window_start: Instant::now(),
                window,
                waiting: 0,
                first_at: now_ms,
                last_at: now_ms,
                note: String::new(),
                announced: false,
            });
        if counted.announced {
            if counted.waiting == 0 {
                counted.first_at = now_ms;
            }
            counted.waiting += 1;
            counted.last_at = now_ms;
            counted.note = note;
            None
        } else {
            counted.announced = true;
            Some(Entry {
                db: db.clone(),
                event,
                note,
                count: 1,
                first_at: now_ms,
                last_at: now_ms,
                repeats: false,
            })
        }
    };
    write_all(first.into_iter().collect());
}

/// Writes what is only counted so far, for the node that is stopping.
pub fn flush() {
    write_all(take(|_, _| true));
}

/// The counted events whose window is over, each starting a new window. One
/// that was quiet for a quarter of an hour is forgotten; until then it holds
/// its place, or ever new events would write an entry each again.
fn take(due: impl Fn(&Counted, Instant) -> bool) -> Vec<Entry> {
    let now = Instant::now();
    let quiet_since = chrono::Utc::now().timestamp_millis() - LONGEST_WINDOW.as_millis() as i64;
    let mut entries = Vec::new();
    OPEN.lock().retain(|(_, event), counted| {
        if !due(counted, now) {
            return true;
        }
        if counted.waiting == 0 {
            return counted.last_at > quiet_since;
        }
        entries.push(Entry {
            db: counted.db.clone(),
            event: event.clone(),
            note: counted.note.clone(),
            count: std::mem::take(&mut counted.waiting),
            first_at: counted.first_at,
            last_at: counted.last_at,
            repeats: true,
        });
        counted.window_start = now;
        if !event.is_use() {
            counted.window = (counted.window * 2).min(LONGEST_WINDOW);
        }
        true
    });
    entries
}

fn write_all(entries: Vec<Entry>) {
    for entry in entries {
        if let Err(e) = write(&entry) {
            tracing::warn!(action = entry.event.action, error = %e, "audit repeats: not written, kept");
            put_back(entry);
        }
    }
}

fn write(entry: &Entry) -> anyhow::Result<()> {
    let event = &entry.event;
    let mut details = serde_json::Map::new();
    if !event.name.is_empty() {
        details.insert("name".into(), event.name.clone().into());
    }
    if !event.operation.is_empty() {
        details.insert("operation".into(), event.operation.clone().into());
    }
    if !event.by.is_empty() {
        details.insert("by".into(), event.by.clone().into());
    }
    if !event.reason.is_empty() {
        details.insert("reason".into(), event.reason.clone().into());
    }
    if !entry.note.is_empty() {
        details.insert("message".into(), entry.note.clone().into());
    }
    details.insert("count".into(), entry.count.into());
    if entry.repeats {
        details.insert("first_at".into(), at(entry.first_at).into());
        details.insert("last_at".into(), at(entry.last_at).into());
    }
    let (severity, result) = if event.is_use() {
        ("info", "ok")
    } else {
        ("warning", "denied")
    };
    let (kind, id) = event
        .resource
        .split_once(':')
        .unwrap_or((event.resource.as_str(), ""));
    crate::db::repository::log_audit_full(
        &entry.db,
        event.user_id.as_deref(),
        None,
        event.action,
        Some(kind),
        Some(id).filter(|id| !id.is_empty()),
        Some(&serde_json::Value::Object(details).to_string()),
        severity,
        "A",
        Some(result),
        None,
        event.ip.as_deref(),
        crate::sync::runtime::local_node_id().as_deref(),
    )
}

fn at(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

fn put_back(entry: Entry) {
    let mut open = OPEN.lock();
    let window = entry.event.first_window();
    let counted = open
        .entry((database(&entry.db), entry.event))
        .or_insert_with(|| Counted {
            db: entry.db,
            window_start: Instant::now(),
            window,
            waiting: 0,
            first_at: entry.first_at,
            last_at: entry.last_at,
            note: String::new(),
            announced: true,
        });
    counted.first_at = if counted.waiting == 0 {
        entry.first_at
    } else {
        counted.first_at.min(entry.first_at)
    };
    counted.last_at = counted.last_at.max(entry.last_at);
    counted.waiting += entry.count;
    if counted.note.is_empty() {
        counted.note = entry.note;
    }
}

#[cfg(test)]
pub(crate) fn flush_for(db: &DbPool) {
    let id = database(db);
    write_all(take(|counted, _| database(&counted.db) == id));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(resource: &str, ip: &str) -> Event {
        Event {
            action: "user.login_failed",
            user_id: None,
            resource: resource.into(),
            reason: "wrong_password".into(),
            name: String::new(),
            operation: String::new(),
            by: String::new(),
            ip: Some(ip.into()),
        }
    }

    fn entries(db: &DbPool) -> Vec<(String, u64)> {
        crate::db::repository::list_audit_logs(db, &Default::default(), 0, 100_000)
            .unwrap()
            .into_iter()
            .map(|e| {
                let details: serde_json::Value =
                    serde_json::from_str(e.details.as_deref().unwrap()).unwrap();
                (e.resource.unwrap(), details["count"].as_u64().unwrap())
            })
            .collect()
    }

    fn test_db() -> DbPool {
        crate::dispatch::state::AppState::for_test().db.clone()
    }

    #[test]
    fn repeats_become_one_entry_with_their_number() {
        let db = test_db();
        for _ in 0..500 {
            record(&db, event("user:a", "10.0.0.1"), "");
        }
        assert_eq!(entries(&db), [("user:a".to_string(), 1)]);
        flush_for(&db);
        assert_eq!(
            entries(&db),
            [("user:a".to_string(), 499), ("user:a".to_string(), 1)]
        );
        // Nothing new happened, so nothing new is written.
        flush_for(&db);
        assert_eq!(entries(&db).len(), 2);
        // The same soon after is still a repeat, not a new first one.
        record(&db, event("user:a", "10.0.0.1"), "");
        assert_eq!(entries(&db).len(), 2);
        flush_for(&db);
        assert_eq!(entries(&db)[0], ("user:a".to_string(), 1));
    }

    #[test]
    fn a_flood_of_different_events_fills_nothing_and_loses_nothing() {
        let db = test_db();
        for i in 0..20_000 {
            record(&db, event(&format!("login:{i}"), "10.0.0.1"), "");
        }
        for i in 0..20_000 {
            record(
                &db,
                event("user:a", &format!("10.1.{}.{}", i / 256, i % 256)),
                "",
            );
        }
        flush_for(&db);
        let written = entries(&db);
        assert_eq!(written.iter().map(|(_, n)| n).sum::<u64>(), 40_000);
        assert!(written.len() <= 2 * MAX_REFUSALS + 8, "{}", written.len());
    }

    #[test]
    fn an_entry_that_could_not_be_written_is_written_later() {
        let db = test_db();
        let break_log = |sql: &str| db.write().unwrap().execute_batch(sql).unwrap();
        break_log("ALTER TABLE audit_log RENAME TO audit_log_away");
        record(&db, event("user:a", "10.0.0.1"), "");
        record(&db, event("user:a", "10.0.0.1"), "");
        flush_for(&db);
        break_log("ALTER TABLE audit_log_away RENAME TO audit_log");
        flush_for(&db);
        assert_eq!(entries(&db).iter().map(|(_, n)| n).sum::<u64>(), 2);
    }
}
