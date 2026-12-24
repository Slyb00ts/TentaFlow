// =============================================================================
// File: api/addresses.rs - the network addresses the API may be used from
//
// An administrator says which addresses or networks may use the API and which
// may not, for every API key or for one of them. The list starts empty and then
// a key works from anywhere. A forbidden address stays forbidden whatever else
// the list says. A key with allowed addresses of its own works from them only;
// the others work from the addresses allowed to every key, once there are any.
// It is the address of the connection: a forwarded header is not trusted.
// The S3 storage has a list of its own at each of its keys.
// =============================================================================

use std::net::IpAddr;

use anyhow::Result;
use ipnet::IpNet;
use rusqlite::{OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use crate::db::{repository, DbPool};

/// The list, as JSON; one for all nodes.
pub const KEY: &str = "api.allowed_addresses";
const MOST: usize = 500;
const NOTE_MAX_CHARS: usize = 200;
/// What a program reads when its address is not let in, with status 403.
pub const REFUSAL: &str = r#"{"error":{"type":"permission_error","message":"Z tego adresu sieciowego nie wolno używać API","code":"address_not_allowed"}}"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub network: IpNet,
    /// The uid of the API key it is about; `None` for every key.
    pub key: Option<String>,
    pub allowed: bool,
    /// Whose address it is.
    pub note: String,
    pub added_at: i64,
    /// The id of the account.
    pub added_by: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AddressError {
    #[error("this is not a network address: write it like 10.20.30.40 or 10.20.0.0/16")]
    NotAnAddress,
    #[error("the description of an address may have at most {NOTE_MAX_CHARS} characters")]
    LongNote,
    #[error("there is no such API key")]
    NoSuchKey,
    #[error("the list is full: remove an address that is no longer needed")]
    TooMany,
}

/// An address or a network, without the part that says nothing: `10.20.30.40/16` is `10.20.0.0/16`.
fn network_of(typed: &str) -> Option<IpNet> {
    let typed = typed.trim();
    let network = match typed.parse::<IpNet>() {
        Ok(network) => network,
        Err(_) => IpNet::from(typed.parse::<IpAddr>().ok()?.to_canonical()),
    };
    Some(network.trunc())
}

/// How people write it: a single address without `/32`.
pub fn shown(network: &IpNet) -> String {
    if network.prefix_len() == network.max_prefix_len() {
        network.addr().to_string()
    } else {
        network.to_string()
    }
}

pub fn list(db: &DbPool) -> Result<Vec<Entry>> {
    read(repository::get_setting(db, KEY)?)
}

fn read(stored: Option<String>) -> Result<Vec<Entry>> {
    match stored.filter(|text| !text.is_empty()) {
        Some(text) => Ok(serde_json::from_str(&text)?),
        None => Ok(Vec::new()),
    }
}

/// What the list says about `ip`. `key` is `None` while the key is not known yet: then an address
/// is let through when some key could work from it.
fn admits(entries: &[Entry], ip: IpAddr, key: Option<&str>) -> bool {
    let ip = ip.to_canonical();
    let own = |entry: &&Entry| key.is_some() && entry.key.as_deref() == key;
    let general = |entry: &&Entry| entry.key.is_none();
    let here = |entry: &Entry| entry.network.contains(&ip);
    let forbidden = entries.iter().filter(|entry| !entry.allowed);
    if forbidden.filter(|e| general(e) || own(e)).any(here) {
        return false;
    }
    let allowed = || entries.iter().filter(|entry| entry.allowed);
    if allowed().any(|entry| own(&entry)) {
        return allowed().filter(own).any(here);
    }
    if !allowed().any(|entry| general(&entry)) {
        return true;
    }
    allowed().filter(|e| general(e) || key.is_none()).any(here)
}

/// Whether the request being served may use the API from where it comes, with this key when it is
/// known already. A list that cannot be read lets nobody in.
pub fn may_use(db: &DbPool, key: Option<&str>) -> bool {
    match list(db) {
        Ok(entries) if entries.is_empty() => true,
        Ok(entries) => crate::audit::client::ip()
            .and_then(|ip| ip.parse().ok())
            .is_some_and(|ip| admits(&entries, ip, key)),
        Err(e) => {
            tracing::warn!("the addresses that may use the API were not read: {e:#}");
            false
        }
    }
}

/// What the list is to say about an address.
pub struct Said<'a> {
    pub allowed: bool,
    /// Whose address it is.
    pub note: &'a str,
}

/// Puts the address on the list. One that is there for the same key takes the new answer.
pub fn set(
    db: &DbPool,
    typed: &str,
    key: Option<&str>,
    said: Said<'_>,
    by: &str,
    node_id: &str,
) -> Result<Vec<Entry>> {
    let network = network_of(typed).ok_or(AddressError::NotAnAddress)?;
    let (allowed, note) = (said.allowed, said.note.trim());
    if note.chars().count() > NOTE_MAX_CHARS {
        return Err(AddressError::LongNote.into());
    }
    if let Some(key) = key {
        repository::get_api_key_by_uid(db, key)?.ok_or(AddressError::NoSuchKey)?;
    }
    let action = if allowed {
        "api.address.allow"
    } else {
        "api.address.forbid"
    };
    change(db, action, &network, key, by, node_id, |entries| {
        let same = |entry: &Entry| entry.network == network && entry.key.as_deref() == key;
        let known = entries.iter().find(|entry| same(entry));
        if known.is_some_and(|entry| entry.allowed == allowed && entry.note == note) {
            return Ok(false);
        }
        entries.retain(|entry| !same(entry));
        if entries.len() >= MOST {
            return Err(AddressError::TooMany.into());
        }
        entries.push(Entry {
            network,
            key: key.map(str::to_string),
            allowed,
            note: note.to_string(),
            added_at: chrono::Utc::now().timestamp_millis(),
            added_by: by.to_string(),
        });
        entries.sort_by(|a, b| (&a.key, a.network).cmp(&(&b.key, b.network)));
        Ok(true)
    })
}

pub fn remove(
    db: &DbPool,
    typed: &str,
    key: Option<&str>,
    by: &str,
    node_id: &str,
) -> Result<Vec<Entry>> {
    let network = network_of(typed).ok_or(AddressError::NotAnAddress)?;
    change(
        db,
        "api.address.remove",
        &network,
        key,
        by,
        node_id,
        |entries| {
            let before = entries.len();
            entries.retain(|entry| entry.network != network || entry.key.as_deref() != key);
            Ok(entries.len() != before)
        },
    )
}

/// The list and the entry in the audit log change together, and only when `edit` says that
/// something changed.
fn change(
    db: &DbPool,
    action: &str,
    network: &IpNet,
    key: Option<&str>,
    by: &str,
    node_id: &str,
    edit: impl FnOnce(&mut Vec<Entry>) -> Result<bool>,
) -> Result<Vec<Entry>> {
    repository::with_writer_tx(db, |tx| {
        let mut entries = read(stored(tx)?)?;
        if edit(&mut entries)? {
            repository::set_setting_tx(tx, KEY, &serde_json::to_string(&entries)?)?;
            let resource = format!("address:{}", shown(network));
            let details = match key {
                Some(key) => Some(serde_json::json!({ "name": key_name(tx, key)? }).to_string()),
                None => None,
            };
            let ip = crate::audit::client::ip();
            repository::log_audit_tx(
                tx,
                Some(by),
                None,
                action,
                Some(&resource),
                details.as_deref(),
                ip.as_deref(),
                Some(node_id),
            )?;
        }
        Ok(entries)
    })
}

fn stored(tx: &Transaction<'_>) -> Result<Option<String>> {
    let sql = "SELECT value FROM settings WHERE key = ?1";
    Ok(tx.query_row(sql, [KEY], |row| row.get(0)).optional()?)
}

fn key_name(tx: &Transaction<'_>, uid: &str) -> Result<String> {
    let sql = "SELECT name FROM api_keys WHERE uid = ?1";
    let name: Option<String> = tx.query_row(sql, [uid], |row| row.get(0)).optional()?;
    Ok(name.unwrap_or_else(|| uid.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> (DbPool, String) {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let who = repository::create_user_account(&db, "szefowa", "h", "Szefowa", "").unwrap();
        (db, who)
    }

    fn key(db: &DbPool, name: &str) -> String {
        repository::create_api_key(db, name, "sk-...1", name, "general", None, 60)
            .unwrap()
            .1
    }

    const ALLOW: Said<'static> = Said {
        allowed: true,
        note: "",
    };
    const FORBID: Said<'static> = Said {
        allowed: false,
        note: "",
    };

    #[tokio::test]
    async fn a_key_works_only_from_where_the_list_lets_it() {
        let (db, who) = node();
        let (abm, lis) = (key(&db, "abm"), key(&db, "lis"));
        let from = |ip: &'static str, key: Option<&str>| {
            crate::audit::client::with_ip(ip.into(), {
                let answer = (db.clone(), key.map(str::to_string));
                async move { may_use(&answer.0, answer.1.as_deref()) }
            })
        };
        let say =
            |typed: &str, key: Option<&str>, said| set(&db, typed, key, said, &who, "").unwrap();

        // Nothing is said, so nobody is stopped.
        assert!(from("203.0.113.9", Some(&abm)).await);

        // A key with an address of its own: the other keys are not touched.
        say("10.20.0.0/16", Some(&abm), ALLOW);
        assert!(from("10.20.7.1", Some(&abm)).await);
        assert!(
            from("::ffff:10.20.7.1", Some(&abm)).await,
            "a mapped address"
        );
        assert!(!from("10.21.7.1", Some(&abm)).await);
        assert!(from("10.21.7.1", Some(&lis)).await);

        // Addresses for every key; a key with its own keeps to its own.
        say("192.168.5.0/24", None, ALLOW);
        assert!(from("192.168.5.77", Some(&lis)).await);
        assert!(!from("10.20.7.1", Some(&lis)).await);
        assert!(!from("192.168.5.77", Some(&abm)).await);
        assert!(from("10.20.7.1", Some(&abm)).await);

        // Before the key is known only an address no key could use is turned away.
        assert!(from("10.20.7.1", None).await);
        assert!(from("192.168.5.77", None).await);
        assert!(!from("203.0.113.9", None).await);
        assert!(!from("", None).await, "an address nobody knows");

        // A forbidden address stays forbidden, inside of an allowed network too.
        say("10.20.7.1", None, FORBID);
        assert!(!from("10.20.7.1", Some(&abm)).await);
        assert!(!from("10.20.7.1", None).await);
        assert!(from("10.20.7.2", Some(&abm)).await);
        say("192.168.5.80", Some(&lis), FORBID);
        assert!(!from("192.168.5.80", Some(&lis)).await);
        assert!(
            from("192.168.5.80", None).await,
            "another key may work from it"
        );

        repository::set_setting(&db, KEY, "not a list").unwrap();
        assert!(!from("192.168.5.77", Some(&lis)).await);
    }

    #[test]
    fn the_list_takes_addresses_and_networks_and_the_log_says_who_changed_it() {
        let (db, who) = node();
        let abm = key(&db, "abm");
        let refused = |typed: &str, key: Option<&str>| {
            let wrong = set(&db, typed, key, ALLOW, &who, "").unwrap_err();
            assert!(wrong.is::<AddressError>(), "{typed}: {wrong}");
        };
        for wrong in [
            "",
            "*",
            "10.20",
            "10.20.30.40/33",
            "portal.example.org",
            "10.0.0.1-10.0.0.9",
        ] {
            refused(wrong, None);
        }
        refused("10.20.30.40", Some("no-such-key"));

        let entries = set(&db, " 10.20.30.40/16 ", Some(&abm), ALLOW, &who, "").unwrap();
        assert_eq!(shown(&entries[0].network), "10.20.0.0/16");
        assert_eq!(
            set(&db, "10.20.0.0/16", Some(&abm), ALLOW, &who, "").unwrap(),
            entries,
            "once"
        );
        let entries = set(&db, "10.20.0.0/16", Some(&abm), FORBID, &who, "").unwrap();
        assert_eq!(
            (entries.len(), entries[0].allowed),
            (1, false),
            "the new answer"
        );
        let entries = set(&db, "::ffff:10.1.2.3", None, ALLOW, &who, "").unwrap();
        assert_eq!(shown(&entries[0].network), "10.1.2.3");
        assert_eq!(
            remove(&db, "10.20.0.0/16", None, &who, "").unwrap().len(),
            2,
            "another key"
        );
        assert_eq!(
            remove(&db, "10.20.0.0/16", Some(&abm), &who, "")
                .unwrap()
                .len(),
            1
        );

        let conn = db.read().unwrap();
        let mut written = conn
            .prepare("SELECT action, resource, COALESCE(details, '') FROM audit_log WHERE action LIKE 'api.address.%'")
            .unwrap();
        let written: Vec<(String, String, String)> = written
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let entry = |action: &str, address: &str, details: &str| {
            (
                format!("api.address.{action}"),
                format!("address:{address}"),
                details.to_string(),
            )
        };
        let of_abm = r#"{"name":"abm"}"#;
        assert_eq!(
            written,
            [
                entry("allow", "10.20.0.0/16", of_abm),
                entry("forbid", "10.20.0.0/16", of_abm),
                entry("allow", "10.1.2.3", ""),
                entry("remove", "10.20.0.0/16", of_abm),
            ]
        );
    }
}
