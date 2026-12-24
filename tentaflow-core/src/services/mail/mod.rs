// =============================================================================
// File: services/mail/mod.rs - letters sent through the mail server of the house
//
// The administrator names one mail server for all nodes; every node sends its own
// letters through it. The password is a shared secret, encrypted on every node.
// A password never travels without encryption: a server without it is used only
// without signing in.
//
// Whoever sends decides when a letter that did not go is tried again
// (`again_after_ms`): the alerts in `services::alerts`, everything else in `outbox`.
// =============================================================================

pub mod outbox;

use std::time::Duration;

use anyhow::{Context, Result};
use lettre::message::header::{ContentType, Header, HeaderName, HeaderValue};
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::transport::smtp::extension::ClientId;
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde::{Deserialize, Serialize};

use crate::crypto::SettingsCipher;
use crate::db::{repository, DbPool};

/// The server, as JSON; one for all nodes.
pub const SERVER_KEY: &str = "mail.server";
pub const PASSWORD_KEY: &str = "mail.server_password";

const TIMEOUT: Duration = Duration::from_secs(30);
/// Characters of what a mail server answered that are kept.
const ANSWER_MAX: usize = 300;
const SENDER_NAME: &str = "TentaFlow";
const ANY_FILE: &str = "application/octet-stream";
/// A slower line than this to the mail server is as good as none.
const BYTES_PER_SECOND: u64 = 100_000;

const MINUTE_MS: i64 = 60_000;
/// After so many minutes a letter that did not go is tried again; the last holds
/// for every later try.
const AGAIN_AFTER_MIN: [i64; 6] = [1, 2, 5, 15, 30, 60];
/// A letter this old tells nobody anything.
pub const GIVE_UP_MS: i64 = 3 * 24 * 60 * MINUTE_MS;
/// Stands for every address in `Server::flows_to`.
const EVERYBODY: &str = "*";

/// How long to wait after a letter did not go; `tries`: how often it was tried before.
pub fn again_after_ms(tries: i64) -> i64 {
    let last = AGAIN_AFTER_MIN.len() - 1;
    AGAIN_AFTER_MIN[usize::try_from(tries).unwrap_or(last).min(last)] * MINUTE_MS
}

/// How the connection to the server is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protection {
    /// Encrypted from the first byte (port 465).
    Tls,
    /// Encrypted before anything is said (port 587). Without it nothing is sent.
    StartTls,
    None,
}

impl Protection {
    pub fn parse(name: &str) -> Option<Self> {
        serde_json::from_value(name.into()).ok()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tls => "tls",
            Self::StartTls => "start_tls",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub protection: Protection,
    /// Empty for a server that takes letters without signing in.
    pub login: String,
    /// The address the letters come from.
    pub from: String,
    /// The certificate of the authority the server is signed by, when the system
    /// does not know it. PEM, may be empty.
    pub authority: String,
    /// The domains flows, processes and projects may write to, `*` for all of them.
    /// Empty: they send no letters.
    pub flows_to: Vec<String>,
}

/// Why the settings of the server are not taken. The code is for the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Wrong {
    #[error("mail_host")]
    Host,
    #[error("mail_port")]
    Port,
    #[error("mail_from")]
    From,
    #[error("mail_authority")]
    Authority,
    #[error("mail_flows_to")]
    FlowsTo,
    #[error("mail_password_in_clear")]
    PasswordInClear,
    #[error("mail_password_missing")]
    PasswordMissing,
}

/// What stopped a letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// No server is set.
    NoServer,
    /// Nobody answers at the address.
    Unreachable,
    /// The certificate of the server is not trusted.
    Certificate,
    /// The server does not speak the chosen encryption.
    Protection,
    /// The login or the password is wrong.
    SignIn,
    /// The server answered that it does not take the letter.
    Refused,
    /// The program at a web address did not take it.
    Web,
}

impl Trouble {
    pub fn code(self) -> &'static str {
        match self {
            Self::NoServer => "no_server",
            Self::Unreachable => "unreachable",
            Self::Certificate => "certificate",
            Self::Protection => "protection",
            Self::SignIn => "sign_in",
            Self::Refused => "refused",
            Self::Web => "web_refused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotSent {
    pub trouble: Trouble,
    /// What the server or the system said, for whoever looks into it.
    pub said: String,
}

impl NotSent {
    pub fn no_server() -> Self {
        Self::new(Trouble::NoServer, "")
    }

    fn new(trouble: Trouble, said: impl std::fmt::Display) -> Self {
        let said = said.to_string();
        let said = said
            .trim()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c });
        Self {
            trouble,
            said: said.take(ANSWER_MAX).collect(),
        }
    }
}

pub fn is_address(typed: &str) -> bool {
    typed.parse::<Address>().is_ok()
}

fn is_host(typed: &str) -> bool {
    let name = !typed.is_empty()
        && typed.len() <= 253
        && typed.split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        });
    name || typed.parse::<std::net::IpAddr>().is_ok()
}

impl Server {
    /// `password`: whether there is one.
    pub fn check(&self, password: bool) -> Result<(), Wrong> {
        if !is_host(&self.host) {
            return Err(Wrong::Host);
        }
        if self.port == 0 {
            return Err(Wrong::Port);
        }
        if !is_address(&self.from) {
            return Err(Wrong::From);
        }
        if !self.authority.is_empty() && self.authorities().is_err() {
            return Err(Wrong::Authority);
        }
        let is_domain = |typed: &String| typed == EVERYBODY || is_host(typed);
        if !self.flows_to.iter().all(is_domain) {
            return Err(Wrong::FlowsTo);
        }
        if self.login.is_empty() {
            return Ok(());
        }
        match (self.protection, password) {
            (Protection::None, _) => Err(Wrong::PasswordInClear),
            (_, false) => Err(Wrong::PasswordMissing),
            (_, true) => Ok(()),
        }
    }

    /// Whether the administrator lets anything but the alerts write to this address.
    pub fn may_flows_write_to(&self, address: &str) -> bool {
        let domain = address.rsplit('@').next().unwrap_or_default();
        self.flows_to
            .iter()
            .any(|one| one == EVERYBODY || one.eq_ignore_ascii_case(domain))
    }

    fn authorities(&self) -> Result<Vec<Certificate>> {
        let mut certificates = Vec::new();
        for der in rustls_pemfile::certs(&mut self.authority.as_bytes()) {
            let der = der?;
            x509_parser::parse_x509_certificate(&der).context("not a certificate")?;
            certificates.push(Certificate::from_der(der.to_vec())?);
        }
        anyhow::ensure!(!certificates.is_empty(), "no certificate");
        Ok(certificates)
    }
}

pub fn server(db: &DbPool) -> Result<Option<Server>> {
    match repository::get_setting(db, SERVER_KEY)?.filter(|text| !text.is_empty()) {
        Some(text) => Ok(Some(serde_json::from_str(&text)?)),
        None => Ok(None),
    }
}

pub fn password(db: &DbPool, cipher: &SettingsCipher) -> Result<Option<String>> {
    let stored = repository::get_setting(db, PASSWORD_KEY)?.unwrap_or_default();
    if stored.is_empty() {
        return Ok(None);
    }
    let password = cipher
        .decrypt(&stored)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Some(password).filter(|password| !password.is_empty()))
}

/// Sets the server, `None` for no letters at all. `typed`: the password, when a
/// new one was given. Says whether what is kept as the password changed.
///
/// A password goes only where it was given for: with another server or login it
/// has to be typed again.
pub fn put(
    db: &DbPool,
    cipher: &SettingsCipher,
    server: Option<Server>,
    typed: Option<&str>,
    by: &str,
    node_id: &str,
) -> Result<bool> {
    let before = self::server(db)?;
    let held = password(db, cipher)?;
    let same_place = |new: &Server| {
        before
            .as_ref()
            .is_some_and(|old| old.host == new.host && old.login == new.login)
    };
    let password = match &server {
        Some(new) if !new.login.is_empty() => typed
            .filter(|typed| !typed.is_empty())
            .map(str::to_string)
            .or_else(|| held.clone().filter(|_| same_place(new))),
        _ => None,
    };
    if let Some(new) = &server {
        new.check(password.is_some())?;
    }
    let changed = password != held;
    if changed {
        let password = password.unwrap_or_default();
        repository::set_shared_secret_setting_secure(db, PASSWORD_KEY, &password, cipher)?;
    }
    if server == before && !changed {
        return Ok(false);
    }
    let (action, about) = match server.as_ref().or(before.as_ref()) {
        Some(about) if server.is_some() => ("mail.server.set", about),
        Some(about) => ("mail.server.remove", about),
        None => return Ok(changed),
    };
    let text = server.as_ref().map(serde_json::to_string).transpose()?;
    let details = server
        .as_ref()
        .map(|new| serde_json::json!({ "from": new.from, "flows_to": new.flows_to }).to_string());
    repository::with_writer_tx(db, |tx| {
        repository::set_setting_tx(tx, SERVER_KEY, text.as_deref().unwrap_or_default())?;
        let ip = crate::audit::client::ip();
        repository::log_audit_tx(
            tx,
            Some(by),
            None,
            action,
            Some(&format!("mail_server:{}:{}", about.host, about.port)),
            details.as_deref(),
            ip.as_deref(),
            Some(node_id),
        )
    })?;
    Ok(changed)
}

/// Says that no person wrote the letter, so nobody's absence reply answers it.
#[derive(Clone)]
struct Automatic;

impl Header for Automatic {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str("Auto-Submitted")
    }

    fn parse(_: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self)
    }

    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), "auto-generated".into())
    }
}

/// A file that goes with a letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub mime: String,
    pub content: Vec<u8>,
}

impl File {
    fn part(&self) -> SinglePart {
        let kind = ContentType::parse(&self.mime)
            .unwrap_or_else(|_| ContentType::parse(ANY_FILE).expect("a constant type"));
        // A name with a path in it would tell the program that saves it where to.
        let name: String = self
            .name
            .chars()
            .map(|c| {
                if c.is_control() || "/\\:".contains(c) {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        Attachment::new(name).body(self.content.clone(), kind)
    }
}

pub struct Letter<'a> {
    pub to: &'a str,
    pub subject: &'a str,
    pub text: &'a str,
    pub file: Option<&'a File>,
}

impl Letter<'_> {
    fn message(&self, from: &str) -> Result<Message> {
        let from: Address = from.parse()?;
        let domain = from.domain().to_string();
        let from = Mailbox::new(Some(SENDER_NAME.into()), from);
        let subject: String = self
            .subject
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let message = Message::builder()
            .from(from)
            .to(Mailbox::new(None, self.to.parse()?))
            .subject(subject)
            .message_id(Some(format!("<{}@{domain}>", uuid::Uuid::new_v4())))
            .header(Automatic);
        Ok(match self.file {
            Some(file) => {
                let text = SinglePart::plain(self.text.to_string());
                let parts = MultiPart::mixed().singlepart(text);
                message.multipart(parts.singlepart(file.part()))?
            }
            None => message
                .header(ContentType::TEXT_PLAIN)
                .body(self.text.to_string())?,
        })
    }
}

/// How this node introduces itself to the server.
fn introduction() -> ClientId {
    let host = crate::mesh::node_info_collector::local_hostname();
    let host = if is_host(&host) {
        host
    } else {
        "tentaflow".into()
    };
    ClientId::Domain(host)
}

pub async fn send(
    server: &Server,
    password: Option<&str>,
    letter: &Letter<'_>,
) -> Result<(), NotSent> {
    let refused = |e: anyhow::Error| NotSent::new(Trouble::Refused, e);
    let message = letter.message(&server.from).map_err(refused)?;
    // The certificates of the system are read from the disk.
    let of_tls = server.clone();
    let tls = tokio::task::spawn_blocking(move || tls_of(&of_tls))
        .await
        .map_err(|e| refused(e.into()))?
        .map_err(|e| NotSent::new(Trouble::Certificate, format!("{e:#}")))?;
    let mut transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&server.host)
        .port(server.port)
        .tls(tls)
        .timeout(Some(TIMEOUT))
        .hello_name(introduction());
    if let Some(password) = password.filter(|_| !server.login.is_empty()) {
        if server.protection == Protection::None {
            return Err(NotSent::new(Trouble::Protection, Wrong::PasswordInClear));
        }
        let credentials = Credentials::new(server.login.clone(), password.to_string());
        transport = transport.credentials(credentials);
    }
    // The timeout of the transport is for one answer; a server that answers a
    // word at a time must not hold the letters of the others.
    let sending = transport.build::<Tokio1Executor>();
    let size = letter.file.map_or(0, |file| file.content.len() as u64);
    let most = TIMEOUT * 2 + Duration::from_secs(size / BYTES_PER_SECOND);
    match tokio::time::timeout(most, sending.send(message)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(not_sent(&e)),
        Err(_) => Err(NotSent::new(Trouble::Unreachable, "timeout")),
    }
}

fn tls_of(server: &Server) -> Result<Tls> {
    if server.protection == Protection::None {
        return Ok(Tls::None);
    }
    let mut parameters = TlsParameters::builder(server.host.clone());
    if !server.authority.is_empty() {
        for authority in server.authorities()? {
            parameters = parameters.add_root_certificate(authority);
        }
    }
    let parameters = parameters.build()?;
    Ok(match server.protection {
        Protection::StartTls => Tls::Required(parameters),
        _ => Tls::Wrapper(parameters),
    })
}

fn not_sent(e: &lettre::transport::smtp::Error) -> NotSent {
    let mut said = e.to_string();
    let mut source = std::error::Error::source(e);
    let mut trouble = match e.status().map(|code| code.to_string()) {
        Some(code) if ["530", "534", "535"].contains(&code.as_str()) => Trouble::SignIn,
        Some(_) => Trouble::Refused,
        // It offers no encryption, or no way to sign in that is known here.
        None if e.is_client() => Trouble::Protection,
        None if e.is_response() => Trouble::Protection,
        None => Trouble::Unreachable,
    };
    while let Some(cause) = source {
        let wrapped = cause
            .downcast_ref::<std::io::Error>()
            .and_then(|io| io.get_ref());
        let tls = cause
            .downcast_ref::<rustls::Error>()
            .or_else(|| wrapped.and_then(|inner| inner.downcast_ref()));
        match tls {
            Some(rustls::Error::InvalidCertificate(_)) => trouble = Trouble::Certificate,
            Some(_) => trouble = Trouble::Protection,
            None => {}
        }
        let text = cause.to_string();
        if !said.contains(&text) {
            said = format!("{said}: {text}");
        }
        source = cause.source();
    }
    NotSent::new(trouble, said)
}

#[cfg(test)]
pub(crate) mod tests;
