// =============================================================================
// File: services/alerts/post.rs - sends what the watching left in the queue
//
// What waits for one recipient goes in one letter, so a server that breaks down in
// twenty places does not write twenty times. What did not go stays in the queue
// and is tried again later and later (`store::tried`).
// =============================================================================

use anyhow::Result;
use serde_json::json;

use super::recipients::{self, is_web, Recipient};
use super::store::{self, Line};
use super::words::{self, Clock, Said};
use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::services::mail::{self, NotSent, Trouble};
use crate::tentanas::forward::{self, AddressPolicy};

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The way out of this node.
pub struct Post {
    server: Option<mail::Server>,
    password: Option<String>,
    policy: AddressPolicy,
}

impl Post {
    pub fn of(db: &DbPool, cipher: &SettingsCipher) -> Result<Self> {
        Ok(Self {
            server: mail::server(db)?,
            password: mail::password(db, cipher)?,
            policy: AddressPolicy::load(db),
        })
    }

    async fn letter(&self, to: &str, said: &Said) -> Result<(), NotSent> {
        let Some(server) = &self.server else {
            return Err(NotSent {
                trouble: Trouble::NoServer,
                said: String::new(),
            });
        };
        let letter = mail::Letter {
            to,
            subject: &said.subject,
            text: &said.text,
        };
        mail::send(server, self.password.as_deref(), &letter).await
    }

    async fn web(&self, to: &str, body: &serde_json::Value) -> Result<(), NotSent> {
        forward::post_json(to, body, &self.policy)
            .await
            .map_err(|why| NotSent {
                trouble: Trouble::Web,
                said: why.to_string(),
            })
    }
}

/// Sends everything that is due.
pub async fn deliver(db: &DbPool, cipher: &SettingsCipher, node: &str) -> Result<()> {
    let waiting = store::waiting(db, now_ms())?;
    if waiting.is_empty() {
        return Ok(());
    }
    let list = recipients::list(db)?;
    let post = Post::of(db, cipher)?;
    let clock = Clock::of(db);
    for (address, lines) in waiting {
        let Some(recipient) = list.iter().find(|one| one.address == address) else {
            store::forget_recipient(db, &address)?;
            continue;
        };
        let sent = tell(&post, recipient, node, &lines, clock).await;
        if let Err(e) = &sent {
            let to = recipients::shown(&address);
            tracing::warn!(
                "alerts: {to} was not told ({}): {}",
                e.trouble.code(),
                e.said
            );
        }
        let problem = sent.err().map(|e| e.trouble.code());
        store::tried(db, &address, &lines, problem, now_ms())?;
    }
    Ok(())
}

async fn tell(
    post: &Post,
    to: &Recipient,
    node: &str,
    lines: &[Line],
    clock: Clock,
) -> Result<(), NotSent> {
    if !is_web(&to.address) {
        let said = words::letter(&to.language, node, lines, clock);
        return post.letter(&to.address, &said).await;
    }
    let at = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms)
            .unwrap_or_default()
            .to_rfc3339()
    };
    let alerts: Vec<_> = lines
        .iter()
        .map(|line| {
            let over = line.of_the_end;
            json!({
                "id": line.alert,
                "kind": line.kind.as_str(),
                "about": line.kind.about().as_str(),
                "state": if line.kind.is_event() { "event" } else if over { "ended" } else { "began" },
                "text": words::sentence(&to.language, line.kind, &line.params, over, clock),
                "detail": line.params.get("detail"),
                "began_at": at(line.began_at_ms),
                "ended_at": line.ended_at_ms.map(at),
            })
        })
        .collect();
    let body = json!({ "source": "tentaflow", "node": node, "alerts": alerts });
    post.web(&to.address, &body).await
}

/// A letter that only shows that letters arrive.
pub async fn trial(
    db: &DbPool,
    cipher: &SettingsCipher,
    to: &str,
    language: &str,
) -> Result<Result<(), NotSent>> {
    let post = Post::of(db, cipher)?;
    let said = words::trial(language, &words::node_name());
    if is_web(to) {
        let body = json!({ "source": "tentaflow", "node": words::node_name(), "alerts": [], "text": said.text });
        return Ok(post.web(to, &body).await);
    }
    Ok(post.letter(to, &said).await)
}
