// =============================================================================
// File: services/alerts/store.rs - the alerts of this node and the letters about them
//
// An alert is one row from the moment something begins until it is over. A letter
// is one row for every recipient, for the beginning and for the end; rows of one
// recipient that wait together travel in one letter. Both belong to the node and
// are not replicated: each node tells of itself.
// =============================================================================

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};

use super::recipients::Recipient;
use super::{Found, Kind, MINUTE_MS};
use crate::db::{repository, DbPool};

pub const TABLES: &str = "
CREATE TABLE system_alerts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key TEXT NOT NULL,
    kind TEXT NOT NULL,
    params TEXT NOT NULL CHECK(json_valid(params)),
    began_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER
);
CREATE UNIQUE INDEX idx_system_alerts_open ON system_alerts(key) WHERE ended_at_ms IS NULL;
CREATE INDEX idx_system_alerts_key ON system_alerts(key, id);
CREATE TABLE system_alert_letters (
    alert_id INTEGER NOT NULL REFERENCES system_alerts(id) ON DELETE CASCADE,
    recipient TEXT NOT NULL,
    of_the_end INTEGER NOT NULL CHECK(of_the_end IN (0, 1)),
    next_try_ms INTEGER NOT NULL,
    tries INTEGER NOT NULL DEFAULT 0,
    sent_at_ms INTEGER,
    given_up INTEGER NOT NULL DEFAULT 0 CHECK(given_up IN (0, 1)),
    problem TEXT NOT NULL DEFAULT '',
    PRIMARY KEY(alert_id, recipient, of_the_end)
) WITHOUT ROWID;
CREATE INDEX idx_system_alert_letters_waiting ON system_alert_letters(next_try_ms)
    WHERE sent_at_ms IS NULL AND given_up = 0;
-- How far the log of events was read. What is in it already is nobody's news.
CREATE TABLE system_alert_watch (
    one INTEGER PRIMARY KEY CHECK(one = 1),
    audit_seen INTEGER NOT NULL
);
INSERT INTO system_alert_watch(one, audit_seen)
    SELECT 1, COALESCE(MAX(id), 0) FROM audit_log;
";

/// The same trouble that comes back is told of at most this often.
const QUIET_MS: i64 = 60 * MINUTE_MS;
const KEEP_MS: i64 = 90 * 24 * 60 * MINUTE_MS;
/// After so many minutes a letter that did not go is tried again; the last holds
/// for every later try.
const AGAIN_AFTER_MIN: [i64; 6] = [1, 2, 5, 15, 30, 60];
/// A letter this old tells nobody anything.
const GIVE_UP_MS: i64 = 3 * 24 * 60 * MINUTE_MS;

/// What a look at the node brought.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub begins: Vec<Begins>,
    /// The keys of what is over.
    pub ends: Vec<String>,
    /// How far the log of events was read, when it was.
    pub audit_seen: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Begins {
    pub found: Found,
    pub at_ms: i64,
}

pub fn open_keys(db: &DbPool) -> Result<Vec<String>> {
    let conn = db.read()?;
    let mut stmt =
        conn.prepare_cached("SELECT key FROM system_alerts WHERE ended_at_ms IS NULL")?;
    let keys = stmt.query_map([], |row| row.get(0))?;
    Ok(keys.collect::<rusqlite::Result<_>>()?)
}

pub fn audit_seen(db: &DbPool) -> Result<i64> {
    let sql = "SELECT audit_seen FROM system_alert_watch";
    Ok(db.read()?.query_row(sql, [], |row| row.get(0))?)
}

pub fn write(db: &DbPool, changes: &Changes, recipients: &[Recipient], now_ms: i64) -> Result<()> {
    if *changes == Changes::default() {
        return Ok(());
    }
    repository::with_writer_tx(db, |tx| {
        for begins in &changes.begins {
            begin(tx, begins, recipients, now_ms)?;
        }
        for key in &changes.ends {
            end(tx, key, now_ms)?;
        }
        if let Some(seen) = changes.audit_seen {
            let sql = "UPDATE system_alert_watch SET audit_seen = ?1 WHERE audit_seen < ?1";
            tx.execute(sql, [seen])?;
        }
        Ok(())
    })
}

fn begin(
    tx: &Transaction<'_>,
    begins: &Begins,
    recipients: &[Recipient],
    now_ms: i64,
) -> Result<()> {
    let (found, key) = (&begins.found, begins.found.key());
    // Only the last letter about the same thing is needed, so its row is asked first.
    let told_ms: Option<i64> = tx.query_row(
        "SELECT MAX(l.sent_at_ms) FROM system_alerts a \
         JOIN system_alert_letters l ON l.alert_id = a.id \
         WHERE a.key = ?1 AND l.of_the_end = 0 AND l.sent_at_ms > ?2",
        params![key, now_ms - QUIET_MS],
        |row| row.get(0),
    )?;
    let ended = found.kind.is_event().then_some(begins.at_ms);
    let added = tx.execute(
        "INSERT OR IGNORE INTO system_alerts(key, kind, params, began_at_ms, ended_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            key,
            found.kind.as_str(),
            serde_json::to_string(&found.params)?,
            begins.at_ms,
            ended
        ],
    )?;
    if added == 0 {
        return Ok(());
    }
    let alert = tx.last_insert_rowid();
    let first_try = told_ms.map_or(now_ms, |told| told + QUIET_MS);
    for recipient in recipients.iter().filter(|r| r.wants(found.kind.about())) {
        tx.execute(
            "INSERT INTO system_alert_letters(alert_id, recipient, of_the_end, next_try_ms) \
             VALUES (?1, ?2, 0, ?3)",
            params![alert, recipient.address, first_try],
        )?;
    }
    Ok(())
}

/// Whoever was told that it began, or is still waiting for that letter, is told
/// that it is over. A letter that nobody tried to send yet is not needed any more.
fn end(tx: &Transaction<'_>, key: &str, now_ms: i64) -> Result<()> {
    let alert: Option<i64> = tx
        .query_row(
            "UPDATE system_alerts SET ended_at_ms = ?2 WHERE key = ?1 AND ended_at_ms IS NULL \
             RETURNING id",
            params![key, now_ms],
            |row| row.get(0),
        )
        .optional()?;
    let Some(alert) = alert else {
        return Ok(());
    };
    tx.execute(
        "DELETE FROM system_alert_letters \
         WHERE alert_id = ?1 AND of_the_end = 0 AND tries = 0 AND sent_at_ms IS NULL",
        [alert],
    )?;
    tx.execute(
        "INSERT INTO system_alert_letters(alert_id, recipient, of_the_end, next_try_ms) \
         SELECT alert_id, recipient, 1, ?2 FROM system_alert_letters \
         WHERE alert_id = ?1 AND of_the_end = 0 AND given_up = 0",
        params![alert, now_ms],
    )?;
    Ok(())
}

pub fn forget_old(db: &DbPool, now_ms: i64) -> Result<()> {
    let old = now_ms - KEEP_MS;
    let sql = "SELECT EXISTS(SELECT 1 FROM system_alerts WHERE ended_at_ms < ?1)";
    if db.read()?.query_row(sql, [old], |row| row.get(0))? {
        repository::with_writer_tx(db, |tx| {
            tx.execute("DELETE FROM system_alerts WHERE ended_at_ms < ?1", [old])?;
            Ok(())
        })?;
    }
    Ok(())
}

/// One thing to tell in a letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub alert: i64,
    pub of_the_end: bool,
    pub kind: Kind,
    pub params: BTreeMap<String, String>,
    pub began_at_ms: i64,
    pub ended_at_ms: Option<i64>,
}

fn params_of(text: &str) -> BTreeMap<String, String> {
    serde_json::from_str(text).unwrap_or_default()
}

/// What waits to be sent now, by recipient, the oldest first.
pub fn waiting(db: &DbPool, now_ms: i64) -> Result<BTreeMap<String, Vec<Line>>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare_cached(
        "SELECT l.recipient, l.alert_id, l.of_the_end, a.kind, a.params, a.began_at_ms, \
                a.ended_at_ms \
         FROM system_alert_letters l JOIN system_alerts a ON a.id = l.alert_id \
         WHERE l.sent_at_ms IS NULL AND l.given_up = 0 AND l.next_try_ms <= ?1 \
         ORDER BY l.alert_id, l.of_the_end",
    )?;
    let mut rows = stmt.query([now_ms])?;
    let mut waiting: BTreeMap<String, Vec<Line>> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let kind: String = row.get(3)?;
        // Left by a newer version of the program: nothing here can say it.
        let Some(kind) = Kind::parse(&kind) else {
            continue;
        };
        waiting.entry(row.get(0)?).or_default().push(Line {
            alert: row.get(1)?,
            of_the_end: row.get(2)?,
            kind,
            params: params_of(&row.get::<_, String>(4)?),
            began_at_ms: row.get(5)?,
            ended_at_ms: row.get(6)?,
        });
    }
    Ok(waiting)
}

/// How sending the lines ended. `problem`: why they did not go.
pub fn tried(
    db: &DbPool,
    recipient: &str,
    lines: &[Line],
    problem: Option<&str>,
    now_ms: i64,
) -> Result<()> {
    repository::with_writer_tx(db, |tx| {
        for line in lines {
            let of = params![line.alert, recipient, line.of_the_end];
            let Some(problem) = problem else {
                tx.execute(
                    "UPDATE system_alert_letters SET sent_at_ms = ?4, tries = tries + 1, \
                     problem = '' WHERE alert_id = ?1 AND recipient = ?2 AND of_the_end = ?3",
                    params![line.alert, recipient, line.of_the_end, now_ms],
                )?;
                continue;
            };
            let tries: i64 = tx.query_row(
                "SELECT tries FROM system_alert_letters \
                 WHERE alert_id = ?1 AND recipient = ?2 AND of_the_end = ?3",
                of,
                |row| row.get(0),
            )?;
            let last = AGAIN_AFTER_MIN.len() - 1;
            let after = AGAIN_AFTER_MIN[usize::try_from(tries).unwrap_or(last).min(last)];
            let happened = line.ended_at_ms.filter(|_| line.of_the_end);
            let too_old = now_ms - happened.unwrap_or(line.began_at_ms) > GIVE_UP_MS;
            tx.execute(
                "UPDATE system_alert_letters SET tries = tries + 1, next_try_ms = ?4, \
                 problem = ?5, given_up = ?6 \
                 WHERE alert_id = ?1 AND recipient = ?2 AND of_the_end = ?3",
                params![
                    line.alert,
                    recipient,
                    line.of_the_end,
                    now_ms + after * MINUTE_MS,
                    problem,
                    too_old
                ],
            )?;
        }
        Ok(())
    })
}

/// Everything that waits is tried again at once: the settings changed.
pub fn try_again(db: &DbPool, now_ms: i64) -> Result<()> {
    repository::with_writer_tx(db, |tx| {
        tx.execute(
            "UPDATE system_alert_letters SET next_try_ms = ?1 \
             WHERE sent_at_ms IS NULL AND given_up = 0 AND tries > 0",
            [now_ms],
        )?;
        Ok(())
    })
}

/// Nobody on the list has this address any more, so nothing is sent to it.
pub fn forget_recipient(db: &DbPool, recipient: &str) -> Result<()> {
    repository::with_writer_tx(db, |tx| {
        tx.execute(
            "DELETE FROM system_alert_letters WHERE recipient = ?1 AND sent_at_ms IS NULL",
            [recipient],
        )?;
        Ok(())
    })
}

/// An alert and what became of the letters about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub id: i64,
    pub kind: Kind,
    pub params: BTreeMap<String, String>,
    pub began_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    /// Who was told.
    pub sent_to: Vec<String>,
    /// Who was not, and why.
    pub not_sent_to: Vec<(String, String)>,
}

/// What lasts first, then the last that ended; at most `most`.
pub fn history(db: &DbPool, most: u32) -> Result<Vec<Told>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare_cached(
        "SELECT id, kind, params, began_at_ms, ended_at_ms FROM system_alerts \
         ORDER BY ended_at_ms IS NOT NULL, id DESC LIMIT ?1",
    )?;
    let mut letters = conn.prepare_cached(
        "SELECT recipient, MAX(sent_at_ms) IS NOT NULL, MAX(problem) FROM system_alert_letters \
         WHERE alert_id = ?1 AND (sent_at_ms IS NOT NULL OR problem <> '') \
         GROUP BY recipient ORDER BY recipient",
    )?;
    let mut rows = stmt.query([most])?;
    let mut history = Vec::new();
    while let Some(row) = rows.next()? {
        let kind: String = row.get(1)?;
        let Some(kind) = Kind::parse(&kind) else {
            continue;
        };
        let mut told = Told {
            id: row.get(0)?,
            kind,
            params: params_of(&row.get::<_, String>(2)?),
            began_at_ms: row.get(3)?,
            ended_at_ms: row.get(4)?,
            sent_to: Vec::new(),
            not_sent_to: Vec::new(),
        };
        let mut about = letters.query([told.id])?;
        while let Some(letter) = about.next()? {
            let (recipient, sent, problem) = (letter.get(0)?, letter.get(1)?, letter.get(2)?);
            if sent {
                told.sent_to.push(recipient);
            } else {
                told.not_sent_to.push((recipient, problem));
            }
        }
        history.push(told);
    }
    Ok(history)
}
