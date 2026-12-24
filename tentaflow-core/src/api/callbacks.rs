// ===== File: api/callbacks.rs - results other systems send to a one-time address =====
//
// The address of a callback is its only proof, so its token is treated like a
// password: a wrong, a used and an expired one get the same answer, and no log
// line may carry the address (`masked_path`).

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};

use crate::api::bus_rest::{error_response, json_response};
use crate::api::bus_schema_rest::{read_body_capped, BodyError};
use crate::api::openai::server::{with_retry_after, OpenAIBody, V1PeerIp};
use crate::api::rate_limit::{RateLimitResult, RateLimiter};
use crate::external_services::waits::{CALLBACK_PATH, MAX_CALLBACK_BODY};
use crate::external_services::ExternalServices;

const BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// A request path that is safe to write down.
pub fn masked_path(path: &str) -> Cow<'_, str> {
    if path.starts_with(CALLBACK_PATH) {
        Cow::Owned(format!("{CALLBACK_PATH}***"))
    } else {
        Cow::Borrowed(path)
    }
}

/// `every_call` bounds how much work an unknown caller can cause, `misses` how
/// often one may guess.
pub struct CallbackLimits<'a> {
    pub every_call: &'a RateLimiter,
    pub misses: &'a RateLimiter,
}

pub async fn handle_callback<B>(
    req: Request<B>,
    services: Option<Arc<ExternalServices>>,
    limits: CallbackLimits<'_>,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let peer = req
        .extensions()
        .get::<V1PeerIp>()
        .map(|peer| peer.0.clone())
        .unwrap_or_default();
    if let Some(refusal) = throttled(limits.every_call, &peer) {
        return refusal;
    }
    let token = req
        .uri()
        .path()
        .strip_prefix(CALLBACK_PATH)
        .unwrap_or_default()
        .to_string();
    let content_type = req
        .headers()
        .get(hyper::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body =
        match tokio::time::timeout(BODY_TIMEOUT, read_body_capped(req, MAX_CALLBACK_BODY)).await {
            Ok(Ok(body)) => body,
            Ok(Err(BodyError::TooLarge)) => {
                return error_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "request_too_large",
                    format!("the limit for this address is {MAX_CALLBACK_BODY} bytes"),
                );
            }
            Ok(Err(BodyError::Unreadable(_))) | Err(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "the request body could not be read",
                );
            }
        };
    let Some(services) = services else {
        return unavailable();
    };
    // A service that answers in SOAP takes nothing but an envelope or an empty
    // answer, which says that the message was taken.
    let speaks_xml = content_type.to_ascii_lowercase().contains("xml");
    let accepted =
        tokio::task::spawn_blocking(move || services.accept_callback(&token, &body, &content_type))
            .await;
    match accepted {
        Ok(Ok(true)) if speaks_xml => {
            let mut answer = json_response(StatusCode::ACCEPTED, Vec::new());
            answer.headers_mut().remove(hyper::header::CONTENT_TYPE);
            answer
        }
        Ok(Ok(true)) => json_response(StatusCode::OK, br#"{"status":"accepted"}"#.to_vec()),
        Ok(Ok(false)) => throttled(limits.misses, &peer).unwrap_or_else(|| {
            error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                "nothing is waiting for a result at this address",
            )
        }),
        Ok(Err(error)) => {
            tracing::error!(error = %error, "a callback could not be stored");
            unavailable()
        }
        Err(error) => {
            tracing::error!(error = %error, "a callback could not be stored");
            unavailable()
        }
    }
}

fn unavailable() -> Response<OpenAIBody> {
    with_retry_after(
        error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "the result could not be taken now; send it again later",
        ),
        5,
    )
}

fn throttled(limiter: &RateLimiter, peer: &str) -> Option<Response<OpenAIBody>> {
    let secs = match limiter.check(peer) {
        RateLimitResult::Allow => return None,
        RateLimitResult::IpLimit {
            retry_after_secs, ..
        }
        | RateLimitResult::GlobalLimit { retry_after_secs } => retry_after_secs,
    };
    Some(with_retry_after(
        error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_exceeded",
            "too many requests",
        ),
        secs.ceil().max(1.0) as u64,
    ))
}

#[cfg(test)]
mod tests {
    use http_body_util::{BodyExt, Full};

    use super::*;
    use crate::api::rate_limit::RateLimitConfig;
    use crate::external_services::testing;
    use crate::external_services::waits::{open_wait, CallbackToken, NewWait};

    fn limiter(burst: u32) -> RateLimiter {
        RateLimiter::new(RateLimitConfig {
            per_ip_capacity: burst,
            per_ip_refill_per_sec: 0.0001,
            global_capacity: 1000,
            global_refill_per_sec: 1000.0,
        })
    }

    async fn send(
        services: &Arc<ExternalServices>,
        limits: &(RateLimiter, RateLimiter),
        token: &str,
        body: Vec<u8>,
    ) -> (StatusCode, String) {
        let request = Request::builder()
            .method("POST")
            .uri(format!("{CALLBACK_PATH}{token}"))
            .body(Full::new(Bytes::from(body)))
            .unwrap();
        let limits = CallbackLimits {
            every_call: &limits.0,
            misses: &limits.1,
        };
        let response = handle_callback(request, Some(services.clone()), limits).await;
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// Someone who tries addresses must not learn whether one ever existed.
    #[tokio::test]
    async fn a_wrong_a_used_and_an_expired_address_get_the_same_answer() {
        let services = testing::services();
        let limits = (limiter(100), limiter(100));
        let (used, expired) = (CallbackToken::new(), CallbackToken::new());
        let now = crate::bus::now_ms();
        for (id, token, deadline_at_ms) in [
            ("used", &used, now + 60_000),
            ("expired", &expired, now - 1),
        ] {
            let wait = NewWait {
                invocation_id: id,
                job_id: id,
                attempt: 1,
                org_id: testing::ORG,
                service_id: "service",
                callback_token_hash: Some(&token.hash),
                deadline_at_ms,
            };
            open_wait(services.db(), &wait, now - 1000).unwrap();
        }
        let (status, _) = send(&services, &limits, &used.token, b"{\"ok\":true}".to_vec()).await;
        assert_eq!(status, StatusCode::OK);

        let wrong = send(
            &services,
            &limits,
            &CallbackToken::new().token,
            b"{}".to_vec(),
        )
        .await;
        assert_eq!(wrong.0, StatusCode::NOT_FOUND);
        assert_eq!(
            send(&services, &limits, &used.token, b"{}".to_vec()).await,
            wrong
        );
        assert_eq!(
            send(&services, &limits, &expired.token, b"{}".to_vec()).await,
            wrong
        );
    }

    #[tokio::test]
    async fn a_large_body_and_repeated_guesses_are_refused() {
        let services = testing::services();
        let limits = (limiter(100), limiter(2));
        let large = send(&services, &limits, "x", vec![b' '; MAX_CALLBACK_BODY + 1]).await;
        assert_eq!(large.0, StatusCode::PAYLOAD_TOO_LARGE);
        for _ in 0..2 {
            assert_eq!(
                send(&services, &limits, "x", vec![]).await.0,
                StatusCode::NOT_FOUND
            );
        }
        assert_eq!(
            send(&services, &limits, "x", vec![]).await.0,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[test]
    fn a_logged_path_never_holds_the_token() {
        assert_eq!(
            masked_path("/v1/callbacks/secret-token"),
            "/v1/callbacks/***"
        );
        assert_eq!(masked_path("/v1/models"), "/v1/models");
    }
}
