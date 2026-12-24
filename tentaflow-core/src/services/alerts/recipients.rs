// =============================================================================
// File: services/alerts/recipients.rs - who is told when something goes wrong
//
// One list for all nodes. A recipient is a person's e-mail address or the web
// address of a program (a webhook), and each says which parts of the program it
// wants to hear of. A web address follows the rules of `tentanas::forward`: https,
// and inside the network only what an administrator let in there.
// =============================================================================

use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use super::About;
use crate::db::{repository, DbPool};
use crate::services::mail;
use crate::tentanas::forward;

/// The list, as JSON.
pub const KEY: &str = "alerts.recipients";
const MOST: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipient {
    /// `anna@example.org`, or `https://…` of a program.
    pub address: String,
    pub about: Vec<About>,
    /// The language of the letters.
    pub language: String,
}

/// Why a recipient is not taken. The code is for the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Wrong {
    #[error("alerts_address")]
    Address,
    /// A web address nothing is sent to: not https, or inside the network.
    #[error("alerts_web_address")]
    WebAddress,
    #[error("alerts_nothing_chosen")]
    NothingChosen,
    #[error("alerts_too_many")]
    TooMany,
}

pub fn is_web(address: &str) -> bool {
    address.contains("://")
}

/// As people may see it: what follows the name of the server is often a secret.
pub fn shown(address: &str) -> String {
    if is_web(address) {
        forward::mask_webhook(address)
    } else {
        address.to_string()
    }
}

impl Recipient {
    pub fn wants(&self, about: About) -> bool {
        self.about.contains(&about)
    }

    fn check(&self, db: &DbPool) -> Result<(), Wrong> {
        if is_web(&self.address) {
            let policy = forward::AddressPolicy::load(db);
            forward::validate_webhook_url(&self.address, &policy).map_err(|_| Wrong::WebAddress)?;
        } else if !mail::is_address(&self.address) {
            return Err(Wrong::Address);
        }
        if self.about.is_empty() {
            return Err(Wrong::NothingChosen);
        }
        Ok(())
    }
}

pub fn list(db: &DbPool) -> Result<Vec<Recipient>> {
    read(repository::get_setting(db, KEY)?)
}

fn read(stored: Option<String>) -> Result<Vec<Recipient>> {
    match stored.filter(|text| !text.is_empty()) {
        Some(text) => Ok(serde_json::from_str(&text)?),
        None => Ok(Vec::new()),
    }
}

/// Puts a recipient on the list. `instead_of` is the address it had, as `shown`,
/// when it is changed; an address left as it was `shown` stays what it is.
pub fn put(
    db: &DbPool,
    mut recipient: Recipient,
    instead_of: Option<&str>,
    by: &str,
    node_id: &str,
) -> Result<()> {
    recipient.address = recipient.address.trim().to_string();
    recipient.about.sort_unstable();
    recipient.about.dedup();
    if !repository::SUPPORTED_USER_LANGUAGES.contains(&recipient.language.as_str()) {
        recipient.language = "en".into();
    }
    let before = list(db)?;
    let known = instead_of.and_then(|old| before.iter().find(|one| shown(&one.address) == old));
    if let Some(known) = known.filter(|known| shown(&known.address) == recipient.address) {
        recipient.address = known.address.clone();
    }
    recipient.check(db)?;
    change(
        db,
        "alerts.recipient.set",
        &recipient.address,
        by,
        node_id,
        |list| {
            list.retain(|one| {
                one.address != recipient.address && Some(shown(&one.address).as_str()) != instead_of
            });
            if list.len() >= MOST {
                return Err(Wrong::TooMany.into());
            }
            list.push(recipient.clone());
            list.sort_by(|a, b| a.address.cmp(&b.address));
            Ok(())
        },
    )
}

/// `address`: as `shown`.
pub fn remove(db: &DbPool, address: &str, by: &str, node_id: &str) -> Result<()> {
    change(
        db,
        "alerts.recipient.remove",
        address,
        by,
        node_id,
        |list| {
            list.retain(|one| shown(&one.address) != address);
            Ok(())
        },
    )
}

fn change(
    db: &DbPool,
    action: &str,
    address: &str,
    by: &str,
    node_id: &str,
    edit: impl FnOnce(&mut Vec<Recipient>) -> Result<()>,
) -> Result<()> {
    repository::with_writer_tx(db, |tx| {
        let sql = "SELECT value FROM settings WHERE key = ?1";
        let stored = tx.query_row(sql, [KEY], |row| row.get(0)).optional()?;
        let before = read(stored)?;
        let mut list = before.clone();
        edit(&mut list)?;
        if list == before {
            return Ok(());
        }
        repository::set_setting_tx(tx, KEY, &serde_json::to_string(&list)?)?;
        let ip = crate::audit::client::ip();
        repository::log_audit_tx(
            tx,
            Some(by),
            None,
            action,
            Some(&format!("address:{}", shown(address))),
            None,
            ip.as_deref(),
            Some(node_id),
        )
    })
}
