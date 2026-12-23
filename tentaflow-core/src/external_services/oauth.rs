// ===== File: external_services/oauth.rs - OAuth2 client credentials tokens, kept in memory only =====

use std::sync::Arc;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use reqwest::header::ACCEPT;
use serde::Deserialize;
use tentaflow_protocol::ExternalServiceLogin;
use tokio::sync::Mutex;
use url::Url;

use super::client::{client_for, fault_of, CallError, Fault};
use super::model::Secret;
use super::Service;

/// A token server answers with a few hundred bytes.
const MAX_ANSWER: usize = 64 * 1024;
/// Used when the server does not say how long the token lives (RFC 6749 only
/// recommends that it does).
const DEFAULT_LIFETIME: Duration = Duration::from_secs(300);
/// However long a token is said to live, a new one is fetched at least this often.
const MAX_LIFETIME: Duration = Duration::from_secs(24 * 3600);
/// A token is replaced this long before it ends, so it does not end on the way.
const RENEW_BEFORE: Duration = Duration::from_secs(30);

struct Held {
    token: Secret,
    /// The configuration the token was fetched with.
    stamp: i64,
    renew_at: Instant,
}

/// One slot for each service. Its lock is held during a fetch, so many calls at
/// once ask for one token.
#[derive(Default)]
pub struct Tokens {
    slots: DashMap<String, Arc<Mutex<Option<Held>>>>,
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    #[serde(default)]
    token_type: Option<String>,
    /// A number of seconds; some servers send it as text.
    #[serde(default)]
    expires_in: serde_json::Value,
}

impl TokenAnswer {
    fn lifetime(&self) -> Duration {
        let text = || self.expires_in.as_str()?.trim().parse().ok();
        match self.expires_in.as_f64().or_else(text) {
            Some(secs) if secs >= 0.0 => {
                Duration::from_secs_f64(secs.min(MAX_LIFETIME.as_secs_f64()))
            }
            _ => DEFAULT_LIFETIME,
        }
    }
}

impl Tokens {
    fn slot(&self, service_id: &str) -> Arc<Mutex<Option<Held>>> {
        self.slots
            .entry(service_id.to_string())
            .or_default()
            .clone()
    }

    pub async fn token(&self, service: &Service) -> Result<Secret, CallError> {
        let slot = self.slot(&service.id);
        let mut held = slot.lock().await;
        if let Some(held) = held.as_ref() {
            if held.stamp == service.stamp && Instant::now() < held.renew_at {
                return Ok(held.token.clone());
            }
        }
        let (token, lifetime) = fetch(service).await?;
        // A token shorter than the margin is renewed at half of its life.
        let use_for = lifetime.checked_sub(RENEW_BEFORE).unwrap_or(lifetime / 2);
        *held = Some(Held {
            token: token.clone(),
            stamp: service.stamp,
            renew_at: Instant::now() + use_for,
        });
        Ok(token)
    }

    /// Drops a token the service refused, unless another call already replaced it.
    pub async fn forget(&self, service_id: &str, refused: &Secret) {
        let slot = self.slot(service_id);
        let mut held = slot.lock().await;
        if held
            .as_ref()
            .is_some_and(|held| held.token.expose() == refused.expose())
        {
            *held = None;
        }
    }
}

async fn fetch(service: &Service) -> Result<(Secret, Duration), CallError> {
    let ExternalServiceLogin::ClientCredentials {
        token_url,
        client_id,
        scope,
        secret_in_form,
    } = &service.form.login
    else {
        return Err(Fault::Login.into());
    };
    let secret = service.secret.as_ref().ok_or(Fault::Login)?;
    let url = Url::parse(token_url).map_err(|_| Fault::Login)?;
    let client = client_for(service, &url).await?;
    let mut form = vec![("grant_type", "client_credentials")];
    if !scope.is_empty() {
        form.push(("scope", scope));
    }
    let mut request = client.post(url).header(ACCEPT, "application/json");
    if *secret_in_form {
        form.push(("client_id", client_id));
        form.push(("client_secret", secret.expose()));
    } else {
        // Both parts are form-encoded before they are joined (RFC 6749, 2.3.1).
        let encoded =
            |text: &str| url::form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>();
        request = request.basic_auth(encoded(client_id), Some(encoded(secret.expose())));
    }
    // Nothing was asked of the service itself yet, so a failure here never
    // leaves it unclear whether the call was made.
    let not_sent = |error: reqwest::Error| CallError {
        sent: false,
        ..fault_of(&error)
    };
    let mut response = request.form(&form).send().await.map_err(not_sent)?;
    let status = response.status();
    if !status.is_success() {
        tracing::warn!(service = %service.id, status = status.as_u16(), "external service: the token server refused the login");
        let fault = if status.is_server_error() {
            Fault::Network
        } else {
            Fault::Login
        };
        return Err(fault.into());
    }
    let mut body = zeroize::Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(not_sent)? {
        if body.len() + chunk.len() > MAX_ANSWER {
            return Err(Fault::Login.into());
        }
        body.extend_from_slice(&chunk);
    }
    let answer: TokenAnswer = serde_json::from_slice(&body).map_err(|_| Fault::Login)?;
    let bearer = answer
        .token_type
        .as_deref()
        .is_none_or(|kind| kind.eq_ignore_ascii_case("bearer"));
    if answer.access_token.is_empty() || !bearer {
        return Err(Fault::Login.into());
    }
    let lifetime = answer.lifetime();
    Ok((Secret::new(answer.access_token), lifetime))
}
