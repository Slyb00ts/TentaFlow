//! s3s `S3Auth`: secrets for SigV4 verification come from the [`Platform`];
//! those of STS session keys are derived from the instance's STS key. Also
//! the STS `AssumeRole` route (plan §7.5, decision P1).

use std::sync::Arc;

use bytes::Bytes;
use s3s::auth::{S3Auth, SecretKey};
use s3s::route::S3Route;
use s3s::{s3_error, Body, S3Request, S3Response, S3Result};

use crate::access::AccessSlot;
use crate::platform::{Platform, STS_MIN_SESSION_SECS};
use crate::policy::{Kind as PolicyKind, Policy};
use crate::sts;

pub struct PlatformAuth {
    platform: Arc<dyn Platform>,
}

impl PlatformAuth {
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self { platform }
    }
}

#[async_trait::async_trait]
impl S3Auth for PlatformAuth {
    async fn get_secret_key(&self, access_key: &str) -> S3Result<SecretKey> {
        if let Some(kid) = sts::key_id_of(access_key) {
            if !self.platform.security().sts_enabled {
                return Err(s3_error!(InvalidAccessKeyId));
            }
            return match self.platform.sts_key(Some(kid)).await {
                Ok(k) => Ok(SecretKey::from(sts::session_secret(&k, access_key))),
                Err(e) => {
                    tracing::debug!("s3: no STS key {kid}: {e}");
                    Err(s3_error!(InvalidAccessKeyId))
                }
            };
        }
        match self.platform.lookup_key(access_key).await {
            Ok(Some(entry)) => Ok(SecretKey::from(entry.secret)),
            Ok(None) => Err(s3_error!(InvalidAccessKeyId)),
            Err(e) => {
                tracing::warn!("s3 key lookup failed: {e}");
                Err(s3_error!(InternalError))
            }
        }
    }
}

/// Largest AssumeRole request body (form fields; the policy is 8 KiB at most).
pub const ASSUME_ROLE_MAX_BODY: u64 = 64 * 1024;

/// STS `AssumeRole` as an s3s route: `POST /` with a form body, signed with
/// SigV4 for the service `sts` by a long-lived key of the instance.
pub struct AssumeRoleRoute {
    platform: Arc<dyn Platform>,
}

impl AssumeRoleRoute {
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self { platform }
    }
}

/// An STS error document (`ErrorResponse`, not the S3 `Error`).
fn sts_error(status: http::StatusCode, code: &str, message: &str) -> S3Response<Body> {
    let mut id = [0u8; 8];
    let _ = getrandom::fill(&mut id);
    let xml = format!(
        "<ErrorResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\"><Error><Type>Sender</Type>\
         <Code>{}</Code><Message>{}</Message></Error><RequestId>{}</RequestId></ErrorResponse>",
        xml_escape(code),
        xml_escape(message),
        hex::encode(id)
    );
    let mut r = S3Response::new(Body::from(xml));
    r.status = Some(status);
    r.headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/xml"),
    );
    r
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn form_fields(body: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(body);
    text.split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let dec = |s: &str| {
                urlencoding::decode(&s.replace('+', " "))
                    .map(|c| c.into_owned())
                    .unwrap_or_default()
            };
            (dec(k), dec(v))
        })
        .collect()
}

fn iso8601(ms: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

#[async_trait::async_trait]
impl S3Route for AssumeRoleRoute {
    fn is_match(
        &self,
        method: &http::Method,
        uri: &http::Uri,
        headers: &http::HeaderMap,
        _extensions: &mut http::Extensions,
    ) -> bool {
        method == http::Method::POST
            && uri.path() == "/"
            && headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with("application/x-www-form-urlencoded"))
    }

    /// Answered in `call`, so a refusal is an STS error document.
    async fn check_access(&self, _req: &mut S3Request<Body>) -> S3Result<()> {
        Ok(())
    }

    async fn call(&self, mut req: S3Request<Body>) -> S3Result<S3Response<Body>> {
        use http::StatusCode as S;
        if let Some(slot) = req.extensions.get::<Arc<AccessSlot>>() {
            slot.set_target("AssumeRole", None);
        }
        let Some(cred) = req.credentials.clone() else {
            return Ok(sts_error(
                S::FORBIDDEN,
                "AccessDenied",
                "AssumeRole needs a signed request.",
            ));
        };
        let security = self.platform.security();
        if !security.sts_enabled {
            return Ok(sts_error(
                S::FORBIDDEN,
                "AccessDenied",
                "STS is disabled on this instance.",
            ));
        }
        if sts::is_session_key(&cred.access_key) {
            return Ok(sts_error(
                S::FORBIDDEN,
                "AccessDenied",
                "Session credentials cannot assume a role (no role chaining).",
            ));
        }
        let parent = match self.platform.lookup_key(&cred.access_key).await {
            Ok(Some(e)) => e.principal,
            Ok(None) => {
                return Ok(sts_error(
                    S::FORBIDDEN,
                    "InvalidClientTokenId",
                    "The security token included in the request is invalid.",
                ))
            }
            Err(e) => {
                tracing::warn!("s3 key lookup failed: {e}");
                return Ok(sts_error(
                    S::INTERNAL_SERVER_ERROR,
                    "InternalFailure",
                    "Internal error.",
                ));
            }
        };
        if let Some(slot) = req.extensions.get::<Arc<AccessSlot>>() {
            slot.set_access_key(cred.access_key.clone());
        }
        let body: Bytes = match req
            .input
            .store_all_limited(ASSUME_ROLE_MAX_BODY as usize)
            .await
        {
            Ok(b) => b,
            Err(_) => {
                return Ok(sts_error(
                    S::BAD_REQUEST,
                    "ValidationError",
                    "The request body is too large.",
                ))
            }
        };
        let fields = form_fields(&body);
        let get = |name: &str| {
            fields
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        match get("Action").as_deref() {
            Some("AssumeRole") => {}
            Some(other) => {
                return Ok(sts_error(
                    S::BAD_REQUEST,
                    "InvalidAction",
                    &format!("Could not find operation {other} (only AssumeRole is supported)."),
                ))
            }
            None => {
                return Ok(sts_error(
                    S::BAD_REQUEST,
                    "MissingAction",
                    "The request must name an Action.",
                ))
            }
        }
        // RoleArn is echoed, never used: the session acts for its parent key.
        // MinIO-style clients (Lakekeeper with the `s3-compat` flavor) leave
        // it out, so it is optional (decision S3-6).
        let role_arn = get("RoleArn").filter(|a| !a.is_empty());
        let Some(session_name) = get("RoleSessionName") else {
            return Ok(sts_error(
                S::BAD_REQUEST,
                "ValidationError",
                "RoleSessionName is required.",
            ));
        };
        if session_name.len() < 2
            || session_name.len() > 64
            || !session_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "=,.@-_".contains(c))
        {
            return Ok(sts_error(
                S::BAD_REQUEST,
                "ValidationError",
                "RoleSessionName must be 2 to 64 characters of [\\w+=,.@-].",
            ));
        }
        let duration = match get("DurationSeconds") {
            None => 3600,
            Some(d) => match d.parse::<u32>() {
                Ok(d) if d >= STS_MIN_SESSION_SECS => d,
                _ => {
                    return Ok(sts_error(
                        S::BAD_REQUEST,
                        "ValidationError",
                        &format!("DurationSeconds must be at least {STS_MIN_SESSION_SECS}."),
                    ))
                }
            },
        }
        // Longer than the instance allows: shortened (decision S3-6).
        .min(security.sts_max_session_secs);
        let policy = get("Policy").filter(|p| !p.trim().is_empty());
        if let Some(p) = &policy {
            if let Err(m) = Policy::parse(p, PolicyKind::Session) {
                return Ok(sts_error(
                    S::BAD_REQUEST,
                    "MalformedPolicyDocument",
                    &format!("The session policy is not valid: {m}"),
                ));
            }
        }
        let key = match self.platform.sts_key(None).await {
            Ok(k) => k,
            Err(e) => {
                tracing::error!("s3: no STS key: {e}");
                return Ok(sts_error(
                    S::INTERNAL_SERVER_ERROR,
                    "InternalFailure",
                    "Internal error.",
                ));
            }
        };
        let now = crate::store::volume::now_ms();
        let packed = policy.as_ref().map_or(0, |p| p.len());
        let issued = match sts::issue(
            &key,
            &parent.access_key,
            duration,
            policy,
            role_arn.clone(),
            Some(session_name.clone()),
            now,
        ) {
            Ok(i) => i,
            Err(e) => {
                tracing::error!("s3: STS session not issued: {e}");
                return Ok(sts_error(
                    S::INTERNAL_SERVER_ERROR,
                    "InternalFailure",
                    "Internal error.",
                ));
            }
        };
        let role_name = role_arn
            .as_deref()
            .and_then(|a| a.rsplit('/').next())
            .unwrap_or("session");
        let mut id = [0u8; 8];
        let _ = getrandom::fill(&mut id);
        let xml = format!(
            "<AssumeRoleResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\"><AssumeRoleResult>\
             <Credentials><AccessKeyId>{ak}</AccessKeyId><SecretAccessKey>{sk}</SecretAccessKey>\
             <SessionToken>{tok}</SessionToken><Expiration>{exp}</Expiration></Credentials>\
             <AssumedRoleUser><AssumedRoleId>{ak}:{sn}</AssumedRoleId>\
             <Arn>arn:aws:sts::{owner}:assumed-role/{role}/{sn}</Arn></AssumedRoleUser>\
             <PackedPolicySize>{packed}</PackedPolicySize></AssumeRoleResult>\
             <ResponseMetadata><RequestId>{rid}</RequestId></ResponseMetadata></AssumeRoleResponse>",
            ak = issued.access_key,
            sk = xml_escape(&issued.secret),
            tok = issued.token,
            exp = iso8601(issued.expires_ms),
            sn = xml_escape(&session_name),
            owner = xml_escape(&parent.owner_id),
            role = xml_escape(role_name),
            packed = (packed * 100).div_ceil(crate::policy::MAX_SESSION_POLICY),
            rid = hex::encode(id),
        );
        tracing::info!(
            parent = %parent.access_key,
            session = %issued.access_key,
            duration,
            "s3 STS session issued"
        );
        let mut r = S3Response::new(Body::from(xml));
        r.headers.insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("text/xml"),
        );
        Ok(r)
    }
}
