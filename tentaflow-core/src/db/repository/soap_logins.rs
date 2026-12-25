// =============================================================================
// File: db/repository/soap_logins.rs - the logins of SOAP services: a user name
//       and a password that let a question in as the API key they belong to,
//       for systems that sign in inside the message (WS-Security UsernameToken)
//       and cannot send the key in a header.
//
//       One login per key. The password is kept encrypted with the cipher of
//       the settings, bound to its user name and key, so a row moved to another
//       key does not open. Deleting the key deletes its login, here and where
//       the delete of the key is replicated to. The logins stay on the node
//       where they were made: they do not travel with the keys.
//
//       `soap_login_nonces` keeps the nonce of every digest that let somebody
//       in until the message could not be taken anyway, so the same message is
//       not taken twice. Old ones go whenever a new one is written.
// =============================================================================

use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use super::{acquire_read, with_writer_tx};
use crate::crypto::SettingsCipher;
use crate::db::DbPool;

pub(crate) const CREATE: &str = "
CREATE TABLE soap_logins (
    username TEXT PRIMARY KEY NOT NULL,
    api_key_uid TEXT NOT NULL UNIQUE,
    password_encrypted TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
) WITHOUT ROWID;
CREATE TABLE soap_login_nonces (
    nonce_key TEXT PRIMARY KEY NOT NULL,
    until_ms INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX idx_soap_login_nonces_until ON soap_login_nonces(until_ms);
";

/// Removes the login of a key (`?1` = its uid); runs with the delete of the key.
pub(crate) const FORGET_KEY: &str = "DELETE FROM soap_logins WHERE api_key_uid = ?1";

const MIN_USERNAME: usize = 3;
const MAX_USERNAME: usize = 128;
/// A password another system keeps, not one a person types every day.
const MIN_PASSWORD: usize = 12;
const MAX_PASSWORD: usize = 256;

/// Why a login cannot be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SoapLoginError {
    #[error(
        "the user name has to have 3 to 128 characters: letters, digits, `.`, `_`, `-` or `@`"
    )]
    Username,
    #[error("the password has to have 12 to 256 characters, none of them a control character")]
    Password,
    #[error("there is no such API key, or it belongs to a bridge and cannot have a login")]
    NoKey,
    #[error("this user name belongs to another API key")]
    Taken,
}

/// A login as an administrator sees it: never the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoapLogin {
    pub username: String,
    pub api_key_uid: String,
    pub created_at: String,
    pub updated_at: String,
}

/// A login with its password still encrypted, to check a question with.
pub struct KeptLogin {
    pub api_key_uid: String,
    password_encrypted: String,
}

impl KeptLogin {
    /// The password, if it was sealed for this user name and this key.
    pub fn password(&self, cipher: &SettingsCipher, username: &str) -> Result<String> {
        let opened = cipher.decrypt_bound(
            &self.password_encrypted,
            &context(username, &self.api_key_uid),
        )?;
        anyhow::ensure!(opened.bound, "a SOAP login password is not bound to its login");
        Ok(opened.value)
    }
}

fn context(username: &str, api_key_uid: &str) -> Vec<u8> {
    format!("soap_login|{username}|{api_key_uid}").into_bytes()
}

fn check(username: &str, password: &str) -> std::result::Result<(), SoapLoginError> {
    let fits = (MIN_USERNAME..=MAX_USERNAME).contains(&username.chars().count())
        && username
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'));
    if !fits {
        return Err(SoapLoginError::Username);
    }
    let fits = (MIN_PASSWORD..=MAX_PASSWORD).contains(&password.chars().count())
        && !password.chars().any(char::is_control);
    if !fits {
        return Err(SoapLoginError::Password);
    }
    Ok(())
}

/// Gives the key `api_key_uid` this login, in place of the one it had.
/// Errors that are the asker's are a [`SoapLoginError`] inside.
pub fn set(
    pool: &DbPool,
    cipher: &SettingsCipher,
    api_key_uid: &str,
    username: &str,
    password: &str,
) -> Result<()> {
    check(username, password)?;
    let sealed = cipher.encrypt_bound(password, &context(username, api_key_uid))?;
    with_writer_tx(pool, |tx| {
        let is_key: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM api_keys \
             WHERE uid = ?1 AND key_verifier NOT LIKE 'no-token:%')",
            params![api_key_uid],
            |row| row.get(0),
        )?;
        if !is_key {
            return Err(SoapLoginError::NoKey.into());
        }
        let owner: Option<String> = tx
            .query_row(
                "SELECT api_key_uid FROM soap_logins WHERE username = ?1",
                params![username],
                |row| row.get(0),
            )
            .optional()?;
        if owner.is_some_and(|owner| owner != api_key_uid) {
            return Err(SoapLoginError::Taken.into());
        }
        tx.execute(
            "INSERT INTO soap_logins (username, api_key_uid, password_encrypted) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(api_key_uid) DO UPDATE SET username = excluded.username, \
             password_encrypted = excluded.password_encrypted, updated_at = datetime('now')",
            params![username, api_key_uid, sealed],
        )?;
        Ok(())
    })
}

/// The login of a key.
pub fn of_key(pool: &DbPool, api_key_uid: &str) -> Result<Option<SoapLogin>> {
    let conn = acquire_read(pool)?;
    let login = conn
        .query_row(
            "SELECT username, api_key_uid, created_at, updated_at FROM soap_logins \
             WHERE api_key_uid = ?1",
            params![api_key_uid],
            |row| {
                Ok(SoapLogin {
                    username: row.get(0)?,
                    api_key_uid: row.get(1)?,
                    created_at: row.get(2)?,
                    updated_at: row.get(3)?,
                })
            },
        )
        .optional()?;
    Ok(login)
}

/// The login a question names.
pub fn find(pool: &DbPool, username: &str) -> Result<Option<KeptLogin>> {
    let conn = acquire_read(pool)?;
    let login = conn
        .query_row(
            "SELECT api_key_uid, password_encrypted FROM soap_logins WHERE username = ?1",
            params![username],
            |row| {
                Ok(KeptLogin {
                    api_key_uid: row.get(0)?,
                    password_encrypted: row.get(1)?,
                })
            },
        )
        .optional()?;
    Ok(login)
}

/// Takes the login away from a key; `false` when it had none.
pub fn remove(pool: &DbPool, api_key_uid: &str) -> Result<bool> {
    with_writer_tx(pool, |tx| Ok(tx.execute(FORGET_KEY, params![api_key_uid])? > 0))
}

/// Records a nonce that let somebody in, to keep until `until_ms`; `false`
/// when it is there already, so the message came before. Nonces whose time
/// is over go first.
pub fn spend_once(pool: &DbPool, key: &str, until_ms: i64, now_ms: i64) -> Result<bool> {
    with_writer_tx(pool, |tx| {
        tx.execute(
            "DELETE FROM soap_login_nonces WHERE until_ms < ?1",
            params![now_ms],
        )?;
        let added = tx.execute(
            "INSERT OR IGNORE INTO soap_login_nonces (nonce_key, until_ms) VALUES (?1, ?2)",
            params![key, until_ms],
        )?;
        Ok(added == 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository;

    const PASSWORD: &str = "haslo-izby-2026";

    fn place() -> (DbPool, SettingsCipher, String) {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (_, uid) = key(&db, "ab");
        (db, SettingsCipher::new(&[7; 32]), uid)
    }

    fn key(db: &DbPool, hex: &str) -> (i64, String) {
        repository::create_api_key(db, &hex.repeat(32), "sk-zmy", "Izba", "general", None, 0)
            .unwrap()
    }

    fn refused(error: anyhow::Error) -> SoapLoginError {
        *error.downcast_ref::<SoapLoginError>().expect("a refusal")
    }

    #[test]
    fn a_login_keeps_its_password_sealed_for_its_name_and_key() {
        let (db, cipher, uid) = place();
        set(&db, &cipher, &uid, "izba", PASSWORD).unwrap();
        let kept = find(&db, "izba").unwrap().unwrap();
        assert_eq!(kept.api_key_uid, uid);
        assert_eq!(kept.password(&cipher, "izba").unwrap(), PASSWORD);
        assert!(!kept.password_encrypted.contains(PASSWORD));
        assert!(kept.password(&cipher, "inna-izba").is_err());
        assert!(find(&db, "nikt").unwrap().is_none());

        // A row moved to another key does not open there.
        let (_, other) = key(&db, "cd");
        db.write()
            .unwrap()
            .execute(
                "UPDATE soap_logins SET api_key_uid = ?1 WHERE username = 'izba'",
                params![other],
            )
            .unwrap();
        let moved = find(&db, "izba").unwrap().unwrap();
        assert!(moved.password(&cipher, "izba").is_err());
    }

    #[test]
    fn a_key_has_one_login_and_a_name_one_key() {
        let (db, cipher, uid) = place();
        set(&db, &cipher, &uid, "izba", PASSWORD).unwrap();
        set(&db, &cipher, &uid, "izba-2", "nowe-haslo-izby").unwrap();
        assert!(find(&db, "izba").unwrap().is_none());
        let login = of_key(&db, &uid).unwrap().unwrap();
        assert_eq!(login.username, "izba-2");
        let kept = find(&db, "izba-2").unwrap().unwrap();
        assert_eq!(kept.password(&cipher, "izba-2").unwrap(), "nowe-haslo-izby");

        let (_, other) = key(&db, "cd");
        let taken = set(&db, &cipher, &other, "izba-2", PASSWORD).unwrap_err();
        assert_eq!(refused(taken), SoapLoginError::Taken);
        let none = set(&db, &cipher, "nie-ma-klucza", "izba-3", PASSWORD).unwrap_err();
        assert_eq!(refused(none), SoapLoginError::NoKey);
        for (username, password, error) in [
            ("iz", PASSWORD, SoapLoginError::Username),
            ("izba 3", PASSWORD, SoapLoginError::Username),
            ("izba-3", "krotkie", SoapLoginError::Password),
            ("izba-3", "haslo-z\nnowa-linia", SoapLoginError::Password),
        ] {
            let error_found = set(&db, &cipher, &other, username, password).unwrap_err();
            assert_eq!(refused(error_found), error, "{username}");
        }

        assert!(remove(&db, &uid).unwrap());
        assert!(!remove(&db, &uid).unwrap());
        assert!(of_key(&db, &uid).unwrap().is_none());
    }

    #[test]
    fn deleting_a_key_deletes_its_login() {
        let (db, cipher, uid) = place();
        set(&db, &cipher, &uid, "izba", PASSWORD).unwrap();
        let (deleted, _) = repository::delete_api_key_by_uid(&db, &uid).unwrap();
        assert_eq!(deleted, 1);
        assert!(find(&db, "izba").unwrap().is_none());
    }

    #[test]
    fn a_nonce_is_taken_once_and_forgotten_when_its_time_is_over() {
        let (db, _, _) = place();
        assert!(spend_once(&db, "n1", 1_000, 0).unwrap());
        assert!(!spend_once(&db, "n1", 1_000, 10).unwrap());
        assert!(spend_once(&db, "n2", 2_000, 500).unwrap());
        // Writing after the time of `n1` takes it away.
        assert!(spend_once(&db, "n3", 3_000, 1_500).unwrap());
        let left: Vec<String> = db
            .read()
            .unwrap()
            .prepare("SELECT nonce_key FROM soap_login_nonces ORDER BY nonce_key")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(left, ["n2", "n3"]);
    }
}
