// =============================================================================
// File: auth/sessions.rs - the sign-ins of the console that still stand
//
// A token names a sign-in and opens nothing once that sign-in is over: the
// person signed out, nobody was at the computer for as long as the
// administrator allows, the password was changed, or the account was blocked or
// deleted. What an account loses on one node reaches the others by
// synchronization, and ends its sign-ins there too. Open connections learn of
// it from `over`. API keys and service accounts do not sign in, so nothing here
// is about them.
// =============================================================================

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{bail, Result};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::watch;
use uuid::Uuid;

use crate::api::dashboard::auth::{self, Claims};
use crate::api::request_log;
use crate::db::models::UserAccount;
use crate::db::{repository, DbPool};

/// Minutes without anybody at the computer that end a sign-in; 0 = no limit.
pub const IDLE_KEY: &str = "auth.idle_logout_minutes";
const IDLE_MINUTES: RangeInclusive<i64> = 5..=1440;
/// What a new installation starts with.
const IDLE_MINUTES_AT_FIRST: &str = "30";

/// How often an open connection looks whether its sign-in still stands, when
/// nothing told it to.
const LOOK_EVERY: Duration = Duration::from_secs(15);
/// The answer to the request that ended the sign-in leaves first.
const ANSWER_FIRST: Duration = Duration::from_millis(200);
/// The page warns the person and tells this node when the time is up; until
/// this much later a connection waits for its word.
const PAGE_GOES_FIRST_MS: i64 = 10_000;

static ENDED: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::channel(()).0);
static CONNECTIONS: LazyLock<Mutex<HashMap<u64, Uuid>>> = LazyLock::new(Mutex::default);

/// Why a sign-in is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Nobody was there.
    Idle,
    /// Signed out, or taken from the account.
    Ended,
}

/// How long nobody has been there, and how long nobody may; 0 = no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    pub limit_ms: i64,
    pub idle_ms: i64,
}

/// Migration 262. An installation that already has people keeps them signed in
/// as before; a new one starts with a limit.
pub(crate) fn create(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE login_sessions (
             id TEXT PRIMARY KEY NOT NULL,
             user_id TEXT NOT NULL REFERENCES user_accounts(id) ON DELETE CASCADE,
             started_ms INTEGER NOT NULL,
             seen_ms INTEGER NOT NULL,
             expires_ms INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX idx_login_sessions_user ON login_sessions(user_id);",
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO settings (key, value) \
         SELECT ?1, CASE WHEN EXISTS(SELECT 1 FROM user_accounts) THEN '0' ELSE ?2 END",
        [IDLE_KEY, IDLE_MINUTES_AT_FIRST],
    )?;
    Ok(())
}

/// Refuses a limit no page could keep.
pub fn check_idle_minutes(value: &str) -> Result<()> {
    match value.trim().parse::<i64>() {
        Ok(minutes) if minutes == 0 || IDLE_MINUTES.contains(&minutes) => Ok(()),
        _ => bail!(
            "sign people out after {} to {} minutes, or 0 for never",
            IDLE_MINUTES.start(),
            IDLE_MINUTES.end()
        ),
    }
}

/// Signs the account in and returns the token of the new sign-in.
pub fn open(db: &DbPool, account: &UserAccount, secret: &str, hours: i64) -> Result<String> {
    let id = Uuid::new_v4();
    let token = auth::generate_jwt(
        id,
        &account.id,
        &account.username,
        secret,
        hours,
        account.must_change_password,
    )?;
    let now = now_ms();
    repository::with_writer_tx(db, |tx| {
        tx.execute("DELETE FROM login_sessions WHERE expires_ms <= ?1", [now])?;
        tx.execute(
            "INSERT INTO login_sessions (id, user_id, started_ms, seen_ms, expires_ms) \
             VALUES (?1, ?2, ?3, ?3, ?4)",
            params![id.to_string(), account.id, now, now + hours * 3_600_000],
        )?;
        Ok(())
    })?;
    Ok(token)
}

/// Who a token belongs to, while its sign-in stands. The request it came with is
/// theirs in the log of requests.
pub fn claims(db: &DbPool, token: &str, secret: &str) -> Option<Claims> {
    let claims = auth::validate_jwt(token, secret).ok()?;
    match end_of(db, claims.jti) {
        Ok(None) => {
            request_log::sent_by_person(&claims.user_id);
            Some(claims)
        }
        Ok(Some(_)) => None,
        Err(e) => {
            tracing::warn!("a sign-in was not read: {e:#}");
            None
        }
    }
}

/// Why the sign-in is over; `None` while it stands. The one that finds out that
/// nobody has been there for too long ends it.
fn end_of(db: &DbPool, id: Uuid) -> Result<Option<End>> {
    let now = now_ms();
    let Some((user_id, seen)) = standing(db, id, now)? else {
        return Ok(Some(End::Ended));
    };
    let limit = idle_limit_ms(db)?;
    if limit == 0 || now - seen < limit + PAGE_GOES_FIRST_MS {
        return Ok(None);
    }
    if in_a_meeting(db, &user_id)? {
        mark_seen(db, id, now)?;
        return Ok(None);
    }
    end_idle(db, id, &user_id, limit)?;
    Ok(Some(End::Idle))
}

/// The page tells for how long nobody has touched it. `None` when the sign-in
/// is over already; it is over from now on when the time is up.
pub fn activity(db: &DbPool, id: Uuid, idle_ms: u64) -> Result<Option<Activity>> {
    let now = now_ms();
    let Some((user_id, seen)) = standing(db, id, now)? else {
        return Ok(None);
    };
    let last = if in_a_meeting(db, &user_id)? {
        now
    } else {
        now.saturating_sub(i64::try_from(idle_ms).unwrap_or(i64::MAX))
    };
    if last > seen {
        mark_seen(db, id, last)?;
    }
    let activity = Activity {
        limit_ms: idle_limit_ms(db)?,
        idle_ms: (now - seen.max(last)).max(0),
    };
    if activity.limit_ms > 0 && activity.idle_ms >= activity.limit_ms {
        end_idle(db, id, &user_id, activity.limit_ms)?;
    }
    Ok(Some(activity))
}

/// Ends one sign-in, with every page and connection opened with it.
pub fn end(db: &DbPool, id: Uuid) -> Result<()> {
    repository::with_writer_tx(db, |tx| {
        tx.execute("DELETE FROM login_sessions WHERE id = ?1", [id.to_string()])?;
        Ok(())
    })?;
    changed();
    Ok(())
}

/// Ends the sign-ins of an account but `keep`; whoever commits then calls
/// `changed`.
pub(crate) fn end_all(conn: &Connection, user: &str, keep: Option<Uuid>) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM login_sessions WHERE user_id = ?1 AND id IS NOT ?2",
        params![user, keep.map(|id| id.to_string())],
    )?;
    Ok(())
}

/// Ends the sign-ins an account had at `at_ms`, when another node took them
/// away; whoever commits then calls `changed`.
pub(crate) fn end_older(conn: &Connection, user: &str, at_ms: i64) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM login_sessions WHERE user_id = ?1 AND started_ms <= ?2",
        params![user, at_ms],
    )?;
    Ok(())
}

/// Has every open connection look now whether its sign-in still stands.
pub(crate) fn changed() {
    ENDED.send_replace(());
}

/// Returns once the sign-in is over.
pub async fn over(db: DbPool, id: Uuid) -> End {
    let mut ended = ENDED.subscribe();
    loop {
        match crate::dispatch::run_sync_handler(|| end_of(&db, id)) {
            Ok(Some(end)) => return end,
            Ok(None) => {}
            Err(e) => tracing::warn!("a sign-in was not read, looking again soon: {e:#}"),
        }
        tokio::select! {
            _ = ended.changed() => tokio::time::sleep(ANSWER_FIRST).await,
            () = tokio::time::sleep(LOOK_EVERY) => {}
        }
    }
}

/// Remembers which sign-in opened a connection, until it is dropped.
pub fn connected(connection_id: u64, id: Uuid) -> Connected {
    CONNECTIONS.lock().insert(connection_id, id);
    Connected(connection_id)
}

pub struct Connected(u64);

impl Drop for Connected {
    fn drop(&mut self) {
        CONNECTIONS.lock().remove(&self.0);
    }
}

/// The sign-in behind a connection of this node.
pub fn of_connection(connection_id: u64) -> Option<Uuid> {
    CONNECTIONS.lock().get(&connection_id).copied()
}

/// The account of a sign-in that stands but for its idle time, and when
/// somebody was last there.
fn standing(db: &DbPool, id: Uuid, now: i64) -> Result<Option<(String, i64)>> {
    let conn = db.read()?;
    Ok(conn
        .query_row(
            "SELECT s.user_id, s.seen_ms FROM login_sessions s \
             JOIN user_accounts a ON a.id = s.user_id \
             WHERE s.id = ?1 AND s.expires_ms > ?2 AND a.is_active = 1",
            params![id.to_string(), now],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

fn mark_seen(db: &DbPool, id: Uuid, at: i64) -> Result<()> {
    repository::with_writer_tx(db, |tx| {
        tx.execute(
            "UPDATE login_sessions SET seen_ms = max(seen_ms, ?2) WHERE id = ?1",
            params![id.to_string(), at],
        )?;
        Ok(())
    })
}

/// Several pages of one sign-in may find it over at once; it ends once.
fn end_idle(db: &DbPool, id: Uuid, user_id: &str, limit_ms: i64) -> Result<()> {
    let ended = repository::with_writer_tx(db, |tx| {
        let ended = tx.execute("DELETE FROM login_sessions WHERE id = ?1", [id.to_string()])? > 0;
        if ended {
            let details = serde_json::json!({ "minutes": limit_ms / 60_000 }).to_string();
            repository::log_audit_tx(
                tx,
                Some(user_id),
                None,
                "user.logout_idle",
                Some("auth"),
                Some(&details),
                None,
                None,
            )?;
        }
        Ok(ended)
    })?;
    if ended {
        changed();
    }
    Ok(())
}

/// A value that no page could keep, set by another build, means no limit.
fn idle_limit_ms(db: &DbPool) -> Result<i64> {
    let minutes = repository::get_setting(db, IDLE_KEY)?
        .filter(|value| check_idle_minutes(value).is_ok())
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0);
    Ok(minutes * 60_000)
}

/// Somebody whose meeting is running is there, though they touch nothing.
fn in_a_meeting(db: &DbPool, user_id: &str) -> Result<bool> {
    Ok(repository::transcripts::active_session_for_user(db, user_id)?.is_some())
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "sessions-test-secret";

    struct Node {
        db: DbPool,
        ewa: UserAccount,
    }

    impl Node {
        fn new(minutes: &str) -> Self {
            let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
            repository::set_setting(&db, IDLE_KEY, minutes).unwrap();
            let id = repository::create_user_account(&db, "ewa", "hash", "Ewa", "").unwrap();
            let ewa = repository::get_user_account_by_id(&db, &id)
                .unwrap()
                .unwrap();
            Self { db, ewa }
        }

        fn sign_in(&self) -> (String, Uuid) {
            let token = open(&self.db, &self.ewa, SECRET, 24).unwrap();
            let id = auth::validate_jwt(&token, SECRET).unwrap().jti;
            (token, id)
        }

        fn stands(&self, token: &str) -> bool {
            claims(&self.db, token, SECRET).is_some()
        }

        /// Nobody was there for this long, and the page did not say so.
        fn left_alone(&self, id: Uuid, minutes: i64) {
            let conn = self.db.write().unwrap();
            conn.execute(
                "UPDATE login_sessions SET seen_ms = seen_ms - ?2 WHERE id = ?1",
                params![id.to_string(), minutes * 60_000],
            )
            .unwrap();
        }

        fn logged(&self, action: &str) -> i64 {
            let conn = self.db.read().unwrap();
            conn.query_row(
                "SELECT count(*) FROM audit_log WHERE action = ?1 AND user_id = ?2",
                [action, &self.ewa.id],
                |row| row.get(0),
            )
            .unwrap()
        }
    }

    #[test]
    fn a_token_opens_nothing_once_its_sign_in_is_over() {
        let node = Node::new("0");
        let (here, id) = node.sign_in();
        let (elsewhere, _) = node.sign_in();
        assert!(node.stands(&here));
        end(&node.db, id).unwrap();
        assert!(!node.stands(&here), "signed out");
        assert!(node.stands(&elsewhere), "another browser goes on");

        // A new password ends all, but the one it was changed from.
        let (own, own_id) = node.sign_in();
        let new = |hash, keep| {
            repository::update_user_account_password(&node.db, &node.ewa.id, hash, keep).unwrap()
        };
        new("new", Some(own_id));
        assert!(node.stands(&own));
        assert!(!node.stands(&elsewhere));
        new("reset", None);
        assert!(!node.stands(&own));

        // Blocked and let in again: the old sign-in does not come back.
        let (blocked, _) = node.sign_in();
        for active in [false, true] {
            repository::update_user_account(&node.db, &node.ewa.id, "Ewa", "", active).unwrap();
            assert!(!node.stands(&blocked));
        }

        let (deleted, _) = node.sign_in();
        repository::delete_user_account(&node.db, &node.ewa.id, None).unwrap();
        assert!(!node.stands(&deleted));
    }

    #[test]
    fn nobody_at_the_computer_ends_the_sign_in_and_the_log_says_so() {
        let node = Node::new("30");
        let (token, id) = node.sign_in();
        node.left_alone(id, 29);
        assert!(node.stands(&token));

        // Work in one tab counts for all of them; an older word takes nothing back.
        let minute = 60_000;
        let told = |idle: i64| activity(&node.db, id, idle as u64).unwrap();
        assert!(told(2 * minute).unwrap().idle_ms < 3 * minute);
        let said = told(20 * minute).unwrap();
        assert_eq!(said.limit_ms, 30 * minute);
        assert!(said.idle_ms < 3 * minute);

        // The page closed without a word.
        node.left_alone(id, 40);
        assert!(!node.stands(&token));
        assert_eq!(told(0), None, "it does not come back");

        // The page says that the time is up.
        let (token, id) = node.sign_in();
        node.left_alone(id, 31);
        let said = activity(&node.db, id, 31 * 60_000).unwrap().unwrap();
        assert!(said.idle_ms >= said.limit_ms);
        assert!(!node.stands(&token));
        assert_eq!(node.logged("user.logout_idle"), 2, "each ended once");
    }

    #[test]
    fn a_running_meeting_and_a_limit_turned_off_keep_the_person_signed_in() {
        let node = Node::new("30");
        let (token, id) = node.sign_in();
        let meeting = |status: &str| {
            let conn = node.db.write().unwrap();
            conn.execute("DELETE FROM meeting_sessions", []).unwrap();
            conn.execute(
                "INSERT INTO meeting_sessions (meeting_key, owner_user_id, status) \
                 VALUES ('k', ?1, ?2)",
                [&node.ewa.id, status],
            )
            .unwrap();
        };
        meeting("active");
        node.left_alone(id, 90);
        assert!(node.stands(&token));
        meeting("ended");
        node.left_alone(id, 90);
        repository::set_setting(&node.db, IDLE_KEY, "0").unwrap();
        assert!(node.stands(&token));
        repository::set_setting(&node.db, IDLE_KEY, "30").unwrap();
        assert!(!node.stands(&token));
    }

    #[test]
    fn only_a_new_installation_starts_with_a_limit() {
        let first = |people: &str| -> String {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(&format!(
                "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);
                 CREATE TABLE user_accounts (id TEXT PRIMARY KEY); {people}"
            ))
            .unwrap();
            create(&conn).unwrap();
            let sql = "SELECT value FROM settings WHERE key = ?1";
            conn.query_row(sql, [IDLE_KEY], |row| row.get(0)).unwrap()
        };
        assert_eq!(first(""), "30");
        assert_eq!(first("INSERT INTO user_accounts VALUES ('ewa');"), "0");
        for (value, fits) in [
            ("0", true),
            ("5", true),
            ("4", false),
            ("1441", false),
            ("", false),
        ] {
            assert_eq!(check_idle_minutes(value).is_ok(), fits, "{value}");
        }
    }

    #[tokio::test]
    async fn an_open_connection_hears_at_once_that_its_sign_in_ended() {
        let node = Node::new("0");
        let (_, id) = node.sign_in();
        let _open = connected(u64::MAX, id);
        assert_eq!(of_connection(u64::MAX), Some(id));
        let waiting = tokio::spawn(over(node.db.clone(), id));
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        end(&node.db, id).unwrap();
        let heard = tokio::time::timeout(LOOK_EVERY / 3, waiting).await;
        assert_eq!(heard.unwrap().unwrap(), End::Ended);
    }
}
