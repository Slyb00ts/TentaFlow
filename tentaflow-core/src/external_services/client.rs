// ===== File: external_services/client.rs - one checked HTTP exchange with an external service =====
//
// The administrator's entry decides where a request may go, never the flow:
//   * the target is the base address of the entry plus a path below it;
//   * the host is resolved once per hop, every address is checked and the
//     connection is pinned to the checked ones, so a DNS answer that changes
//     between the check and the connect changes nothing;
//   * a redirect is followed only for a read, only below the same base
//     address, and is checked like the first request;
//   * the system proxy is not used: it would resolve the name again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE, LOCATION, RETRY_AFTER,
};
use reqwest::{Certificate, Method, StatusCode};
use serde_json::Value;
use tentaflow_protocol::environment::NodeEnvironment;
use tentaflow_protocol::ExternalServiceLogin;
use url::{Host, Url};
use zeroize::Zeroizing;

use super::model::{is_transport_header, max_response_bytes, FormError, Secret};
use super::oauth::Tokens;
use super::Service;
use crate::bus::bridge::addr_guard::{resolve_checked, AddrError};
use crate::web_research::security::is_public_ip;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECTS: usize = 3;
/// A secret shorter than this is not searched for in an answer: it would hide
/// ordinary words.
const MIN_CONCEALED: usize = 6;

/// Why a service gave no usable answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The host name does not resolve.
    Name,
    /// The address is outside what the entry allows.
    Address,
    Network,
    Certificate,
    Login,
    Timeout,
    Redirect,
    TooLarge,
    /// The service broke the HTTP exchange.
    Protocol,
    /// The path or a value in it leaves the base address.
    Path,
}

impl Fault {
    pub fn code(self) -> &'static str {
        match self {
            Fault::Name => "name",
            Fault::Address => "address",
            Fault::Network => "network",
            Fault::Certificate => "certificate",
            Fault::Login => "login",
            Fault::Timeout => "timeout",
            Fault::Redirect => "redirect",
            Fault::TooLarge => "too_large",
            Fault::Protocol => "protocol",
            Fault::Path => "path",
        }
    }

    /// For a person: what happened and where to look. Never quotes the message
    /// or the answer.
    pub fn explain(self) -> &'static str {
        match self {
            Fault::Name => "the server name of the service was not found; check the address in the service settings",
            Fault::Address => "the service address points to a place this service entry does not allow; an administrator can allow the internal network in the service settings",
            Fault::Network => "the service did not accept the connection; check that it is running and reachable from this server",
            Fault::Certificate => "the certificate of the service is not trusted; add the certificate of its authority in the service settings",
            Fault::Login => "the service refused the login; check the login data in the service settings",
            Fault::Timeout => "the service did not answer within the time limit",
            Fault::Redirect => "the service sent the request to another address, which is not allowed",
            Fault::TooLarge => "the answer of the service is larger than the limit in the service settings",
            Fault::Protocol => "the service broke the connection before the whole answer arrived",
            Fault::Path => "the path of the call is not valid; every value in it must be filled in",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallError {
    pub fault: Fault,
    /// The request may have reached the service, so what it asked for may have
    /// been done.
    pub sent: bool,
}

impl From<Fault> for CallError {
    fn from(fault: Fault) -> Self {
        CallError { fault, sent: false }
    }
}

pub struct Call {
    pub method: Method,
    pub url: Url,
    pub headers: HeaderMap,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
}

pub struct Answer {
    pub status: StatusCode,
    pub content_type: String,
    pub body: Vec<u8>,
    pub retry_after: Option<Duration>,
    pub duration: Duration,
}

/// The address of a call: the template with its `{name}` parts filled in, below
/// the base address. A value is encoded whole, so it stays one part of the path.
pub fn join(base: &str, template: &str, values: &[(String, String)]) -> Result<Url, Fault> {
    let base = Url::parse(base).map_err(|_| Fault::Path)?;
    if template.is_empty() {
        return Ok(base);
    }
    let path = expand(template, values)?;
    let wanted = format!("{}{path}", base.path().trim_end_matches('/'));
    let mut url = base.clone();
    url.set_path(&wanted);
    // `..`, plain or encoded, would have been resolved here into another path.
    if url.path() != wanted || !below(&url, &base) {
        return Err(Fault::Path);
    }
    Ok(url)
}

/// The encoding a content type names.
pub(super) fn charset(content_type: &str) -> Option<&str> {
    let (_, after) = content_type.split_once("charset=")?;
    let name = after.split(';').next()?.trim().trim_matches(['"', '\'']);
    (!name.is_empty()).then_some(name)
}

/// Names of the `{name}` parts of a path.
pub fn path_names(template: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = template;
    while let Some((_, after)) = rest.split_once('{') {
        let Some((name, tail)) = after.split_once('}') else {
            break;
        };
        names.push(name.to_string());
        rest = tail;
    }
    names
}

fn expand(template: &str, values: &[(String, String)]) -> Result<String, Fault> {
    if !(template.is_empty() || template.starts_with('/')) || template.contains(['?', '#', '\\']) {
        return Err(Fault::Path);
    }
    let mut path = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        let (name, tail) = after.split_once('}').ok_or(Fault::Path)?;
        let value = values
            .iter()
            .find(|(key, _)| key == name)
            .ok_or(Fault::Path)?;
        // An empty part would ask for something else: the whole list instead
        // of one item.
        if value.1.is_empty() {
            return Err(Fault::Path);
        }
        path.push_str(&literal(before)?);
        path.push_str(&urlencoding::encode(&value.1));
        rest = tail;
    }
    path.push_str(&literal(rest)?);
    Ok(path)
}

/// The fixed part of a path: what a path may hold stays, the rest is encoded.
fn literal(text: &str) -> Result<String, Fault> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '}' => return Err(Fault::Path),
            c if c.is_ascii_alphanumeric() || "/-._~%:@!$&'()*+,;=".contains(c) => out.push(c),
            c => out.push_str(&urlencoding::encode(c.encode_utf8(&mut [0; 4]))),
        }
    }
    Ok(out)
}

fn below(url: &Url, base: &Url) -> bool {
    let root = base.path().trim_end_matches('/');
    url.origin() == base.origin()
        && url.username().is_empty()
        && url.password().is_none()
        && (url.path() == root || url.path().starts_with(&format!("{root}/")))
}

/// A header a message may set for this service.
pub fn message_header(
    login: &ExternalServiceLogin,
    name: &str,
    value: &str,
) -> Result<(HeaderName, HeaderValue), &'static str> {
    let name = HeaderName::try_from(name.trim()).map_err(|_| "the header name is not valid")?;
    let own_key = matches!(login, ExternalServiceLogin::HeaderKey { header } if header.eq_ignore_ascii_case(name.as_str()));
    if own_key || name.as_str() == "authorization" || is_transport_header(name.as_str()) {
        return Err("the header belongs to the service settings and cannot be set by a flow");
    }
    let value = HeaderValue::from_str(value).map_err(|_| "the header value is not valid")?;
    Ok((name, value))
}

/// The certificate authorities of the entry.
pub fn authorities(pem: &str) -> Result<Vec<Certificate>, FormError> {
    let bad = FormError("ca_pem");
    let certificates = Certificate::from_pem_bundle(pem.as_bytes()).map_err(|_| bad)?;
    if certificates.is_empty() {
        return Err(bad);
    }
    // The bytes of a certificate are read only when a client is built.
    reqwest::Client::builder()
        .tls_certs_only(certificates.clone())
        .build()
        .map_err(|_| bad)?;
    Ok(certificates)
}

/// Resolves the host of `url` and refuses an address the entry does not allow.
async fn allowed_addresses(
    url: &Url,
    internal: bool,
    env: NodeEnvironment,
) -> Result<Vec<std::net::SocketAddr>, Fault> {
    let host = match url.host() {
        Some(Host::Domain(name)) => name.to_string(),
        Some(Host::Ipv4(ip)) => ip.to_string(),
        Some(Host::Ipv6(ip)) => ip.to_string(),
        None => return Err(Fault::Address),
    };
    let port = url.port_or_known_default().ok_or(Fault::Address)?;
    let addresses = resolve_checked(&host, port, env)
        .await
        .map_err(|error| match error {
            AddrError::Unresolved => Fault::Name,
            AddrError::Forbidden(_) | AddrError::ForbiddenName => Fault::Address,
        })?;
    if !internal && addresses.iter().any(|address| !is_public_ip(address.ip())) {
        return Err(Fault::Address);
    }
    Ok(addresses)
}

/// A client that can only reach the checked addresses of `url`.
pub(super) async fn client_for(service: &Service, url: &Url) -> Result<reqwest::Client, Fault> {
    let addresses =
        allowed_addresses(url, service.form.internal_network, service.environment).await?;
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent("TentaFlow");
    if let Some(Host::Domain(name)) = url.host() {
        builder = builder.resolve_to_addrs(name, &addresses);
    }
    if !service.form.ca_pem.is_empty() {
        let own = authorities(&service.form.ca_pem).map_err(|_| Fault::Certificate)?;
        builder = builder.tls_certs_merge(own);
    }
    builder.build().map_err(|_| Fault::Certificate)
}

/// What went wrong in the exchange, and whether the request may have arrived.
pub(super) fn fault_of(error: &reqwest::Error) -> CallError {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    let mut certificate = false;
    while let Some(current) = cause {
        certificate |= matches!(
            current.downcast_ref(),
            Some(rustls::Error::InvalidCertificate(_))
        );
        // `source` of an I/O error leaves out the error it wraps, and the TLS
        // layer wraps its own twice.
        let wrapped = current
            .downcast_ref::<std::io::Error>()
            .and_then(|error| error.get_ref());
        cause = match wrapped {
            Some(wrapped) => Some(wrapped),
            None => current.source(),
        };
    }
    let fault = if certificate {
        Fault::Certificate
    } else if error.is_timeout() {
        Fault::Timeout
    } else if error.is_connect() {
        Fault::Network
    } else {
        Fault::Protocol
    };
    CallError {
        fault,
        sent: !(certificate || error.is_connect()),
    }
}

/// Makes the call: login, redirects, size limit and the time limit of the whole
/// exchange.
pub async fn exchange(
    service: &Service,
    tokens: &Tokens,
    call: &Call,
) -> Result<Answer, CallError> {
    let started = Instant::now();
    let sent = AtomicBool::new(false);
    match tokio::time::timeout(call.timeout, follow(service, tokens, call, &sent, started)).await {
        Ok(result) => result,
        Err(_) => Err(CallError {
            fault: Fault::Timeout,
            sent: sent.load(Ordering::Acquire),
        }),
    }
}

async fn follow(
    service: &Service,
    tokens: &Tokens,
    call: &Call,
    sent: &AtomicBool,
    started: Instant,
) -> Result<Answer, CallError> {
    let base = Url::parse(&service.form.base_url).map_err(|_| Fault::Path)?;
    let reads = matches!(call.method, Method::GET | Method::HEAD);
    let oauth = matches!(
        service.form.login,
        ExternalServiceLogin::ClientCredentials { .. }
    );
    let mut url = call.url.clone();
    let mut hops = 0;
    let mut renewed = false;
    loop {
        if !below(&url, &base) {
            return Err(Fault::Redirect.into());
        }
        let client = client_for(service, &url).await?;
        let mut request = client.request(call.method.clone(), url.clone());
        if !call.headers.contains_key(ACCEPT) {
            request = request.header(ACCEPT, "application/json, */*;q=0.5");
        }
        request = request.headers(call.headers.clone());
        if let Some(body) = &call.body {
            request = request.body(body.clone());
        }
        let (request, login) = sign(service, tokens, request).await?;
        sent.store(true, Ordering::Release);
        let response = request.send().await.map_err(|error| fault_of(&error))?;
        let status = response.status();
        // The service refused the login before it did anything, so asking once
        // more with a new token repeats nothing.
        if status == StatusCode::UNAUTHORIZED && oauth && !renewed {
            if let Some(refused) = &login {
                tokens.forget(&service.id, refused).await;
            }
            renewed = true;
            continue;
        }
        if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
            hops += 1;
            let next = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|target| url.join(target).ok());
            let (true, true, Some(next)) = (reads, hops <= MAX_REDIRECTS, next) else {
                return Err(CallError {
                    fault: Fault::Redirect,
                    sent: true,
                });
            };
            url = next;
            continue;
        }
        return read(service, response, login.as_ref(), started).await;
    }
}

/// Adds the login of the service. Returns the secret the request carries, so an
/// answer that repeats it can be cleaned.
async fn sign(
    service: &Service,
    tokens: &Tokens,
    request: reqwest::RequestBuilder,
) -> Result<(reqwest::RequestBuilder, Option<Secret>), CallError> {
    // A password inside a SOAP message is put there with the message.
    if matches!(
        service.form.login,
        ExternalServiceLogin::None | ExternalServiceLogin::MessagePassword { .. }
    ) {
        return Ok((request, None));
    }
    let secret = service.secret.as_ref().ok_or(Fault::Login)?;
    let signed = match &service.form.login {
        ExternalServiceLogin::None | ExternalServiceLogin::MessagePassword { .. } => request,
        ExternalServiceLogin::HeaderKey { header } => {
            let mut value = HeaderValue::from_str(secret.expose()).map_err(|_| Fault::Login)?;
            value.set_sensitive(true);
            request.header(header.as_str(), value)
        }
        ExternalServiceLogin::Password { username } => {
            request.basic_auth(username, Some(secret.expose()))
        }
        ExternalServiceLogin::Bearer => request.bearer_auth(secret.expose()),
        ExternalServiceLogin::ClientCredentials { .. } => {
            let token = tokens.token(service).await?;
            return Ok((request.bearer_auth(token.expose()), Some(token)));
        }
    };
    Ok((signed, Some(secret.clone())))
}

async fn read(
    service: &Service,
    mut response: reqwest::Response,
    login: Option<&Secret>,
    started: Instant,
) -> Result<Answer, CallError> {
    let limit = max_response_bytes(&service.form);
    let too_large = CallError {
        fault: Fault::TooLarge,
        sent: true,
    };
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(too_large);
    }
    let status = response.status();
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|value: &HeaderValue| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    let content_type = header(CONTENT_TYPE);
    let retry_after = header(RETRY_AFTER)
        .trim()
        .parse()
        .ok()
        .map(Duration::from_secs);
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| CallError {
        sent: true,
        ..fault_of(&error)
    })? {
        if body.len() + chunk.len() > limit {
            return Err(too_large);
        }
        body.extend_from_slice(&chunk);
    }
    for text in login_texts(service, login) {
        body = conceal(body, &text);
    }
    Ok(Answer {
        status,
        content_type,
        body,
        retry_after,
        duration: started.elapsed(),
    })
}

/// How the login of a request may stand in the answer: as it is, inside a JSON
/// text or an XML one and as the user name and password of a header.
fn login_texts(service: &Service, login: Option<&Secret>) -> Vec<Zeroizing<String>> {
    let mut texts = Vec::new();
    for secret in login.into_iter().chain(service.secret.as_ref()) {
        let secret = secret.expose();
        let quoted = Zeroizing::new(Value::from(secret).to_string());
        texts.push(Zeroizing::new(quoted[1..quoted.len() - 1].to_string()));
        texts.push(Zeroizing::new(
            quick_xml::escape::escape(secret).into_owned(),
        ));
        texts.push(Zeroizing::new(secret.to_string()));
        if let ExternalServiceLogin::Password { username } = &service.form.login {
            let pair = Zeroizing::new(format!("{username}:{secret}"));
            texts.push(Zeroizing::new(BASE64.encode(pair.as_bytes())));
        }
    }
    texts
}

/// Blanks a secret the service sent back: an echo of the request would carry it
/// into the flow, its preview and its log.
fn conceal(body: Vec<u8>, secret: &str) -> Vec<u8> {
    if secret.len() < MIN_CONCEALED {
        return body;
    }
    match std::str::from_utf8(&body) {
        Ok(text) if text.contains(secret) => text.replace(secret, "***").into_bytes(),
        _ => body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_value_stays_one_part_of_the_path() {
        let join = |template: &str, pairs: &[(&str, &str)]| {
            join("https://a.example/api/v1", template, &values(pairs)).map(|url| url.to_string())
        };
        assert_eq!(
            join("/pacjenci/{id}/wyniki", &[("id", "12/../7?x=1#a b")]).unwrap(),
            "https://a.example/api/v1/pacjenci/12%2F..%2F7%3Fx%3D1%23a%20b/wyniki"
        );
        assert_eq!(join("", &[]).unwrap(), "https://a.example/api/v1");
        for (template, pairs) in [
            ("/pacjenci/{id}", &[("id", "..")][..]),
            ("/pacjenci/{id}", &[("id", "")]),
            ("/pacjenci/{id}", &[]),
            ("/../admin", &[]),
            ("/%2e%2e/admin", &[]),
            ("/a?b=1", &[]),
            ("//b.example/x", &[]),
            ("bez-ukosnika", &[]),
        ] {
            // A doubled slash stays below the base address, which is all that matters.
            if template == "//b.example/x" {
                assert!(join(template, pairs)
                    .unwrap()
                    .starts_with("https://a.example/api/v1//"));
                continue;
            }
            assert_eq!(join(template, pairs), Err(Fault::Path), "{template}");
        }
    }

    #[test]
    fn a_message_cannot_set_the_headers_of_the_connection_or_of_the_login() {
        let login = ExternalServiceLogin::HeaderKey {
            header: "X-Api-Key".into(),
        };
        for name in [
            "Host",
            "authorization",
            "x-api-key",
            "Cookie",
            "Proxy-Authorization",
        ] {
            assert!(message_header(&login, name, "x").is_err(), "{name}");
        }
        assert!(message_header(&login, "X-Request-Id", "7").is_ok());
        assert!(message_header(&login, "X-Request-Id", "7\r\nHost: b").is_err());
    }
}
