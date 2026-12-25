// =============================================================================
// File: services/mail/outbox.rs - the letters of flows, processes and projects
//
// A flow does not wait for the mail server: it leaves the letter here and goes on.
// Every node sends its own. A letter is gone from the table when the server took
// it or after three days of trying; who got one, and from what, stays in the
// log of events, what it said does not.
//
// A node that stops right after the server took a letter sends it once more: twice
// is better than not at all.
// =============================================================================

use std::time::Duration;

use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use tokio::sync::Notify;

use super::{again_after_ms, File, Letter, NotSent, Trouble, GIVE_UP_MS, MINUTE_MS};
use crate::crypto::SettingsCipher;
use crate::db::{repository, DbPool};

pub const TABLE: &str = "
CREATE TABLE mail_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    recipient TEXT NOT NULL,
    subject TEXT NOT NULL,
    text TEXT NOT NULL,
    -- The flow, process or project it is from, by its name.
    origin TEXT NOT NULL,
    left_at_ms INTEGER NOT NULL,
    next_try_ms INTEGER NOT NULL,
    tries INTEGER NOT NULL DEFAULT 0,
    -- What the mail server said to the last try.
    problem TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_mail_outbox_next ON mail_outbox(next_try_ms);
";

/// The files of the letters, each once for everybody it goes to.
pub const FILES: &str = "
CREATE TABLE mail_outbox_files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    mime TEXT NOT NULL,
    content BLOB NOT NULL
);
ALTER TABLE mail_outbox ADD COLUMN file_id INTEGER REFERENCES mail_outbox_files(id);
";

const TICK: Duration = Duration::from_secs(60);
/// A flow that goes round in circles must not fill the disk, or somebody's box.
const WAITING_MAX: i64 = 1000;
/// The same for the files of all the letters together.
const FILES_MAX: i64 = 500 * 1024 * 1024;
const AT_ONCE: i64 = 100;
/// From here on a letter that did not go is no moment's trouble any more.
const STUCK_MS: i64 = 10 * MINUTE_MS;

/// Somebody left a letter.
static LEFT: Notify = Notify::const_new();

/// The same letter for every address.
pub struct Letters<'a> {
    pub to: &'a [String],
    pub subject: &'a str,
    pub text: &'a str,
    pub origin: &'a str,
    pub file: Option<&'a File>,
}

/// Leaves the letters to be sent; `false`: too many wait already, none was left.
pub fn leave(db: &DbPool, letters: &Letters<'_>, now_ms: i64) -> Result<bool> {
    let is_left = repository::with_writer_tx(db, |tx| {
        let sql = "SELECT COUNT(*) FROM mail_outbox";
        let waiting: i64 = tx.query_row(sql, [], |row| row.get(0))?;
        if waiting + letters.to.len() as i64 > WAITING_MAX {
            return Ok(false);
        }
        let file_id = match letters.file {
            Some(file) => {
                let sql = "SELECT COALESCE(SUM(length(content)), 0) FROM mail_outbox_files";
                let kept: i64 = tx.query_row(sql, [], |row| row.get(0))?;
                if kept + file.content.len() as i64 > FILES_MAX {
                    return Ok(false);
                }
                tx.execute(
                    "INSERT INTO mail_outbox_files(name, mime, content) VALUES (?1, ?2, ?3)",
                    params![file.name, file.mime, file.content],
                )?;
                Some(tx.last_insert_rowid())
            }
            None => None,
        };
        let mut stmt = tx.prepare_cached(
            "INSERT INTO mail_outbox(recipient, subject, text, origin, left_at_ms, next_try_ms, \
             file_id) VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
        )?;
        for to in letters.to {
            stmt.execute(params![
                to,
                letters.subject,
                letters.text,
                letters.origin,
                now_ms,
                file_id
            ])?;
        }
        Ok(true)
    })?;
    if is_left {
        LEFT.notify_one();
    }
    Ok(is_left)
}

struct Waiting {
    id: i64,
    to: String,
    subject: String,
    text: String,
    origin: String,
    left_at_ms: i64,
    tries: i64,
    file_id: Option<i64>,
}

fn due(db: &DbPool, now_ms: i64) -> Result<Vec<Waiting>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare_cached(
        "SELECT id, recipient, subject, text, origin, left_at_ms, tries, file_id \
         FROM mail_outbox WHERE next_try_ms <= ?1 ORDER BY next_try_ms, id LIMIT ?2",
    )?;
    let due = stmt.query_map([now_ms, AT_ONCE], |row| {
        Ok(Waiting {
            id: row.get(0)?,
            to: row.get(1)?,
            subject: row.get(2)?,
            text: row.get(3)?,
            origin: row.get(4)?,
            left_at_ms: row.get(5)?,
            tries: row.get(6)?,
            file_id: row.get(7)?,
        })
    })?;
    Ok(due.collect::<rusqlite::Result<_>>()?)
}

fn file(db: &DbPool, id: i64) -> Result<File> {
    let sql = "SELECT name, mime, content FROM mail_outbox_files WHERE id = ?1";
    Ok(db.read()?.query_row(sql, [id], |row| {
        Ok(File {
            name: row.get(0)?,
            mime: row.get(1)?,
            content: row.get(2)?,
        })
    })?)
}

/// What became of a letter.
enum End<'a> {
    Sent,
    NotYet(&'a NotSent),
    /// The administrator does not let the flows write there any more.
    Forbidden,
}

fn note(db: &DbPool, letters: &[Waiting], end: &End<'_>, node_id: &str, now_ms: i64) -> Result<()> {
    repository::with_writer_tx(db, |tx| {
        for letter in letters {
            let (action, problem) = match end {
                End::Sent => ("mail.sent", None),
                End::Forbidden => ("mail.given_up", Some("not_allowed")),
                End::NotYet(why) if now_ms - letter.left_at_ms > GIVE_UP_MS => {
                    ("mail.given_up", Some(why.trouble.code()))
                }
                End::NotYet(why) => {
                    tx.execute(
                        "UPDATE mail_outbox SET tries = tries + 1, next_try_ms = ?2, problem = ?3 \
                         WHERE id = ?1",
                        params![letter.id, now_ms + again_after_ms(letter.tries), why.said],
                    )?;
                    continue;
                }
            };
            tx.execute("DELETE FROM mail_outbox WHERE id = ?1", [letter.id])?;
            if let Some(file_id) = letter.file_id {
                tx.execute(
                    "DELETE FROM mail_outbox_files WHERE id = ?1 \
                     AND NOT EXISTS (SELECT 1 FROM mail_outbox WHERE file_id = ?1)",
                    [file_id],
                )?;
            }
            let details = serde_json::json!({ "from": letter.origin, "problem": problem });
            repository::log_audit_tx(
                tx,
                None,
                None,
                action,
                Some(&format!("mail:{}", letter.to)),
                Some(&details.to_string()),
                None,
                Some(node_id),
            )?;
        }
        Ok(())
    })
}

/// Sends everything that is due.
pub async fn deliver(db: &DbPool, cipher: &SettingsCipher, node_id: &str) -> Result<()> {
    loop {
        let now = || chrono::Utc::now().timestamp_millis();
        let due = due(db, now())?;
        if due.is_empty() {
            return Ok(());
        }
        let server = super::server(db)?;
        let password = super::password(db, cipher)?;
        // The letters of one file stand one after the other.
        let mut read: Option<(i64, File)> = None;
        for (at, letter) in due.iter().enumerate() {
            let sent = match &server {
                Some(server) if !server.may_flows_write_to(&letter.to) => {
                    note(db, &due[at..=at], &End::Forbidden, node_id, now())?;
                    continue;
                }
                Some(server) => {
                    match letter.file_id {
                        Some(id) if read.as_ref().is_none_or(|(known, _)| *known != id) => {
                            read = Some((id, file(db, id)?));
                        }
                        Some(_) => {}
                        None => read = None,
                    }
                    let letter = Letter {
                        to: &letter.to,
                        subject: &letter.subject,
                        text: &letter.text,
                        file: read.as_ref().map(|(_, file)| file),
                    };
                    super::send(server, password.as_deref(), &letter).await
                }
                None => Err(NotSent::no_server()),
            };
            match sent {
                Ok(()) => note(db, &due[at..=at], &End::Sent, node_id, now())?,
                Err(why) if why.trouble == Trouble::Refused => {
                    note(db, &due[at..=at], &End::NotYet(&why), node_id, now())?;
                }
                // The trouble is with the server itself, so the rest would only
                // wait for the same answer.
                Err(why) => {
                    tracing::warn!(
                        "mail: {} letters wait ({}): {}",
                        due.len() - at,
                        why.trouble.code(),
                        why.said
                    );
                    return note(db, &due[at..], &End::NotYet(&why), node_id, now());
                }
            }
        }
    }
}

/// Everything that waits is tried again at once: the settings changed.
pub fn try_again(db: &DbPool, now_ms: i64) -> Result<()> {
    repository::with_writer_tx(db, |tx| {
        let sql = "UPDATE mail_outbox SET next_try_ms = ?1 WHERE tries > 0";
        tx.execute(sql, [now_ms])?;
        Ok(())
    })?;
    LEFT.notify_one();
    Ok(())
}

/// How many letters do not go for longer than a moment, and what the mail server
/// said to the last of them.
pub fn stuck(db: &DbPool, now_ms: i64) -> Result<Option<(i64, String)>> {
    let conn = db.read()?;
    let since = now_ms - STUCK_MS;
    let sql = "SELECT COUNT(*) OVER (), problem FROM mail_outbox \
               WHERE tries > 0 AND left_at_ms <= ?1 ORDER BY id DESC LIMIT 1";
    let found = conn.query_row(sql, [since], |row| Ok((row.get(0)?, row.get(1)?)));
    Ok(found.optional()?)
}

/// Sends until the node stops.
pub fn spawn(
    db: DbPool,
    cipher: std::sync::Arc<SettingsCipher>,
    node_id: String,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = LEFT.notified() => {}
                _ = shutdown.changed() => return,
            }
            tokio::select! {
                sent = deliver(&db, &cipher, &node_id) => {
                    if let Err(e) = sent {
                        tracing::warn!("mail: the letters in the queue were not sent: {e:#}");
                    }
                }
                _ = shutdown.changed() => return,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::tests::{MailHouse, Rules};
    use super::super::{Server, SERVER_KEY};
    use super::*;

    const NOW: fn() -> i64 = || chrono::Utc::now().timestamp_millis();

    fn node() -> (DbPool, SettingsCipher) {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        (db, SettingsCipher::new(&[7; 32]))
    }

    fn through(db: &DbPool, server: &Server) {
        let text = serde_json::to_string(server).unwrap();
        repository::set_setting(db, SERVER_KEY, &text).unwrap();
    }

    fn letter_to(db: &DbPool, to: &[&str]) -> bool {
        let to: Vec<String> = to.iter().map(|one| one.to_string()).collect();
        let letters = Letters {
            to: &to,
            subject: "Analiza gotowa",
            text: "Opis badania 7 jest gotowy.",
            origin: "Opisy badań",
            file: None,
        };
        leave(db, &letters, NOW()).unwrap()
    }

    fn files(db: &DbPool) -> i64 {
        let sql = "SELECT COUNT(*) FROM mail_outbox_files";
        db.read()
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn waiting(db: &DbPool) -> Vec<(String, i64)> {
        let conn = db.read().unwrap();
        let sql = "SELECT recipient, tries FROM mail_outbox ORDER BY id";
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)));
        rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }

    fn logged(db: &DbPool) -> Vec<(String, String, String)> {
        let conn = db.read().unwrap();
        let sql = "SELECT action, resource, details FROM audit_log \
                   WHERE action LIKE 'mail.%' ORDER BY id";
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)));
        rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }

    #[tokio::test]
    async fn everybody_gets_a_letter_of_their_own_and_the_log_keeps_only_who() {
        let (db, cipher) = node();
        let house = MailHouse::open(Rules {
            refuses: Some("nikt@szpital.pl"),
            ..Rules::default()
        })
        .await;
        through(&db, &house.server());
        assert!(letter_to(
            &db,
            &["nikt@szpital.pl", "anna@szpital.pl", "jan@szpital.pl"]
        ));
        deliver(&db, &cipher, "node").await.unwrap();

        let got: Vec<_> = house.letters().into_iter().map(|got| got.to).collect();
        assert_eq!(got, ["anna@szpital.pl", "jan@szpital.pl"]);
        // One refused address holds nobody else up, and is tried again later.
        assert_eq!(waiting(&db), [("nikt@szpital.pl".into(), 1)]);
        let log = logged(&db);
        assert_eq!(log.len(), 2);
        assert_eq!(
            (log[0].0.as_str(), log[0].1.as_str()),
            ("mail.sent", "mail:anna@szpital.pl")
        );
        assert!(log[0].2.contains("Opisy badań"), "{}", log[0].2);
        assert!(!log[0].2.contains("badania 7"), "{}", log[0].2);
    }

    #[tokio::test]
    async fn a_file_goes_to_everybody_and_stays_until_the_last_letter_went() {
        let (db, cipher) = node();
        let house = MailHouse::open(Rules {
            refuses: Some("nikt@szpital.pl"),
            ..Rules::default()
        })
        .await;
        through(&db, &house.server());
        let file = File {
            name: "../Raport żółty.csv".into(),
            mime: "text/csv; charset=utf-8".into(),
            content: "numer;wynik\r\n7;zły\r\n".into(),
        };
        let to = ["nikt@szpital.pl", "anna@szpital.pl", "jan@szpital.pl"].map(String::from);
        let letters = Letters {
            to: &to,
            subject: "Raport",
            text: "W załączniku.",
            origin: "Nocne wyniki",
            file: Some(&file),
        };
        assert!(leave(&db, &letters, NOW()).unwrap());
        assert_eq!(files(&db), 1);
        deliver(&db, &cipher, "node").await.unwrap();

        let got = house.letters();
        assert_eq!(got.len(), 2);
        for letter in got {
            assert_eq!(
                letter.files,
                [(".._Raport żółty.csv".into(), file.content.clone())]
            );
            assert_eq!(letter.text.trim_end(), "W załączniku.");
        }
        assert_eq!(files(&db), 1, "one letter still waits with it");
        let sql = "UPDATE mail_outbox SET left_at_ms = 0, next_try_ms = 0";
        db.write().unwrap().execute(sql, []).unwrap();
        deliver(&db, &cipher, "node").await.unwrap();
        assert!(waiting(&db).is_empty());
        assert_eq!(files(&db), 0);
    }

    #[tokio::test]
    async fn letters_wait_for_a_server_that_is_away_and_go_when_it_is_back() {
        let (db, cipher) = node();
        assert!(letter_to(&db, &["anna@szpital.pl", "jan@szpital.pl"]));
        deliver(&db, &cipher, "node").await.unwrap();
        assert_eq!(
            waiting(&db),
            [("anna@szpital.pl".into(), 1), ("jan@szpital.pl".into(), 1)]
        );
        assert_eq!(stuck(&db, NOW()).unwrap(), None);
        let later = NOW() + STUCK_MS;
        assert_eq!(stuck(&db, later).unwrap(), Some((2, String::new())));

        let house = MailHouse::open(Rules::default()).await;
        through(&db, &house.server());
        deliver(&db, &cipher, "node").await.unwrap();
        assert!(house.letters().is_empty(), "it is not time yet");
        try_again(&db, NOW()).unwrap();
        deliver(&db, &cipher, "node").await.unwrap();
        assert_eq!(house.letters().len(), 2);
        assert!(waiting(&db).is_empty());
        assert_eq!(stuck(&db, later).unwrap(), None);
    }

    #[tokio::test]
    async fn after_three_days_or_when_it_is_forbidden_a_letter_is_given_up() {
        let (db, cipher) = node();
        let house = MailHouse::open(Rules::default()).await;
        let mut elsewhere = house.server();
        elsewhere.flows_to = vec!["inny.pl".into()];
        through(&db, &elsewhere);
        assert!(letter_to(&db, &["anna@szpital.pl"]));
        deliver(&db, &cipher, "node").await.unwrap();

        repository::set_setting(&db, SERVER_KEY, "").unwrap();
        assert!(letter_to(&db, &["jan@szpital.pl"]));
        let sql = "UPDATE mail_outbox SET left_at_ms = left_at_ms - ?1";
        let conn = db.write().unwrap();
        conn.execute(sql, [GIVE_UP_MS + MINUTE_MS]).unwrap();
        drop(conn);
        deliver(&db, &cipher, "node").await.unwrap();

        assert!(house.letters().is_empty() && waiting(&db).is_empty());
        let log = logged(&db);
        assert!(log.iter().all(|(action, ..)| action == "mail.given_up"));
        assert!(log[0].2.contains("not_allowed"), "{}", log[0].2);
        assert!(log[1].2.contains("no_server"), "{}", log[1].2);
    }

    #[test]
    fn a_flow_that_goes_round_in_circles_is_stopped() {
        let (db, _) = node();
        let many: Vec<_> = (0..WAITING_MAX)
            .map(|at| format!("a{at}@szpital.pl"))
            .collect();
        let many: Vec<_> = many.iter().map(String::as_str).collect();
        assert!(letter_to(&db, &many));
        assert!(!letter_to(&db, &["anna@szpital.pl"]));
        assert_eq!(waiting(&db).len(), many.len());
    }
}
