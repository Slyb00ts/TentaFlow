//! WS-Security 1.1: the user name with a password, and the time of a message.
//!
//! A readable password only ever goes over TLS. The digest is the one the
//! standard defines, with SHA-1; it keeps the password from being read, it does
//! not make the message secret.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use roxmltree::Node;
use sha1::{Digest, Sha1};
use url::Url;

use crate::message::Version;
pub use crate::policy::PasswordForm;
use crate::value::{base64, text};
use crate::xml::Element;

pub const WSSE: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd";
pub const WSU: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd";
const TOKEN_PROFILE: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0";
const BASE64_BINARY: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary";
/// How long a message of ours is good for, and how far apart two clocks may be.
const VALID: Duration = Duration::minutes(5);

pub struct Credentials<'c> {
    pub username: &'c str,
    pub password: &'c str,
    pub form: PasswordForm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecurityError {
    #[error("a readable password may only be sent over https")]
    PlainPassword,
    #[error("the system has no random numbers")]
    Random,
    #[error("the answer is out of date; compare the clocks of both systems")]
    Expired,
    #[error("the answer is signed or encrypted and this cannot be checked")]
    Protected,
}

/// The `Security` header of a request, or `None` when nothing goes into it.
pub(crate) fn header(
    to: &Url,
    version: Version,
    credentials: Option<&Credentials<'_>>,
    timestamp: bool,
    now: DateTime<Utc>,
) -> Result<Option<Element>, SecurityError> {
    if credentials.is_none() && !timestamp {
        return Ok(None);
    }
    let mut header = Element::of(WSSE, "Security").attribute(version.ns(), "mustUnderstand", "1");
    if timestamp {
        let created = Element::of(WSU, "Created").text(instant(now));
        let expires = Element::of(WSU, "Expires").text(instant(now + VALID));
        header = header.with(Element::of(WSU, "Timestamp").with(created).with(expires));
    }
    if let Some(credentials) = credentials {
        if credentials.form == PasswordForm::Text && to.scheme() != "https" {
            return Err(SecurityError::PlainPassword);
        }
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| SecurityError::Random)?;
        header = header.with(username_token(credentials, &nonce, &instant(now)));
    }
    Ok(Some(header))
}

fn username_token(credentials: &Credentials<'_>, nonce: &[u8], created: &str) -> Element {
    let password = Element::of(WSSE, "Password");
    let kind = |name: &str| format!("{TOKEN_PROFILE}#{name}");
    let password = match credentials.form {
        PasswordForm::Text => password
            .attribute("", "Type", kind("PasswordText"))
            .text(credentials.password),
        PasswordForm::Digest => password
            .attribute("", "Type", kind("PasswordDigest"))
            .text(digest(nonce, created, credentials.password)),
    };
    let nonce = Element::of(WSSE, "Nonce")
        .attribute("", "EncodingType", BASE64_BINARY)
        .text(base64(nonce));
    Element::of(WSSE, "UsernameToken")
        .with(Element::of(WSSE, "Username").text(credentials.username))
        .with(password)
        .with(nonce)
        .with(Element::of(WSU, "Created").text(created))
}

/// `Base64(SHA-1(nonce + created + password))`, as the standard defines it.
fn digest(nonce: &[u8], created: &str, password: &str) -> String {
    base64(&digest_bytes(nonce, created, password))
}

fn digest_bytes(nonce: &[u8], created: &str, password: &str) -> [u8; 20] {
    let mut hash = Sha1::new();
    hash.update(nonce);
    hash.update(created.as_bytes());
    hash.update(password.as_bytes());
    hash.finalize().into()
}

fn instant(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Checks the `Security` header of an answer. It may say when the answer was
/// made; a protected part is refused, because nothing here can check it.
pub(crate) fn check_answer(header: Node<'_, '_>, now: DateTime<Utc>) -> Result<(), SecurityError> {
    for part in header.children().filter(Node::is_element) {
        match part.tag_name().name() {
            "Timestamp" => check_time(part, now)?,
            "SignatureConfirmation" => {}
            _ => return Err(SecurityError::Protected),
        }
    }
    Ok(())
}

fn check_time(timestamp: Node<'_, '_>, now: DateTime<Utc>) -> Result<(), SecurityError> {
    let time = |name: &str| {
        let node = timestamp
            .children()
            .find(|node| node.has_tag_name((WSU, name)))?;
        Some(DateTime::parse_from_rfc3339(text(node).trim()).map(|time| time.with_timezone(&Utc)))
    };
    let created = time("Created")
        .transpose()
        .map_err(|_| SecurityError::Expired)?;
    let expires = time("Expires")
        .transpose()
        .map_err(|_| SecurityError::Expired)?;
    let too_new = created.is_some_and(|created| created > now + VALID);
    let too_old = expires.is_some_and(|expires| expires < now - VALID);
    if too_new || too_old {
        return Err(SecurityError::Expired);
    }
    Ok(())
}

// ----- The other side: a login that comes with a question to our service -----

/// The longest user name taken, in characters.
const MAX_USERNAME: usize = 256;
/// The longest password taken, in bytes.
const MAX_PASSWORD: usize = 1024;
/// A shorter nonce does not keep a message from being sent again.
const MIN_NONCE: usize = 8;
const MAX_NONCE: usize = 128;

/// A user name with a password, from the `Security` header of a question.
#[derive(Clone, PartialEq, Eq)]
pub struct Login {
    pub username: String,
    password: Given,
}

/// The password as the asker gave it.
#[derive(Clone, PartialEq, Eq)]
enum Given {
    Text(String),
    /// `SHA-1(nonce + created + password)` with what it was made from.
    Digest {
        digest: Vec<u8>,
        nonce: Vec<u8>,
        created: String,
        at: DateTime<Utc>,
    },
}

/// Never the password, not even its digest.
impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let form = match self.password {
            Given::Text(_) => "text",
            Given::Digest { .. } => "digest",
        };
        f.debug_struct("Login")
            .field("username", &self.username)
            .field("password", &form)
            .finish()
    }
}

/// The nonce of a right login: until `until` it must not come again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Once {
    /// Made from the user name and the nonce; says nothing of the password.
    pub key: String,
    pub until: DateTime<Utc>,
}

/// Why a login does not let the asker in. Each is a fault of WS-Security.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    #[error(
        "the message carries no login; send a user name and password in the WS-Security header, \
         or the API key in the Authorization header"
    )]
    Missing,
    #[error("the message carries a login and the request an API key; send only one of them")]
    Twice,
    #[error("a login is taken only over an encrypted connection (https)")]
    NotEncrypted,
    #[error(
        "this service takes only a user name with a password (UsernameToken), \
         without a signature or encryption"
    )]
    Unsupported,
    #[error("the login in the message cannot be read")]
    Malformed,
    #[error(
        "the login is out of date or comes from the future; compare the clocks of both systems"
    )]
    Expired,
    #[error("the user name or the password is wrong")]
    Failed,
    #[error("this login was used already; every message needs a Nonce of its own")]
    Replayed,
}

impl LoginError {
    /// The fault code of WS-Security 1.1, in the namespace [`WSSE`].
    pub fn code(self) -> &'static str {
        match self {
            LoginError::Missing | LoginError::Twice | LoginError::NotEncrypted => "InvalidSecurity",
            LoginError::Unsupported => "UnsupportedSecurityToken",
            LoginError::Malformed => "InvalidSecurityToken",
            LoginError::Expired => "MessageExpired",
            LoginError::Failed | LoginError::Replayed => "FailedAuthentication",
        }
    }
}

/// Reads the login of the `Security` header of a question. A time the header
/// gives is checked here, the password by [`Login::check`].
pub(crate) fn login(security: Node<'_, '_>, now: DateTime<Utc>) -> Result<Login, LoginError> {
    let mut token = None;
    for part in security.children().filter(Node::is_element) {
        if part.has_tag_name((WSSE, "UsernameToken")) && token.is_none() {
            token = Some(part);
        } else if part.has_tag_name((WSU, "Timestamp")) {
            check_time(part, now).map_err(|_| LoginError::Expired)?;
        } else {
            return Err(LoginError::Unsupported);
        }
    }
    let token = token.ok_or(LoginError::Missing)?;
    let (mut username, mut password, mut nonce, mut created) = (None, None, None, None);
    for part in token.children().filter(Node::is_element) {
        let name = part.tag_name();
        let slot = match (name.namespace(), name.name()) {
            (Some(WSSE), "Username") => &mut username,
            (Some(WSSE), "Password") => &mut password,
            (Some(WSSE), "Nonce") => &mut nonce,
            (Some(WSU), "Created") => &mut created,
            _ => return Err(LoginError::Unsupported),
        };
        if slot.replace(part).is_some() {
            return Err(LoginError::Malformed);
        }
    }
    let username = username
        .map(|node| text(node).trim().to_string())
        .filter(|name| {
            !name.is_empty()
                && name.chars().count() <= MAX_USERNAME
                && !name.chars().any(char::is_control)
        })
        .ok_or(LoginError::Malformed)?;
    let password = password.ok_or(LoginError::Malformed)?;
    let given = text(password);
    if given.len() > MAX_PASSWORD {
        return Err(LoginError::Malformed);
    }
    let kind = password.attribute("Type").map(str::trim);
    let password = match kind.and_then(|kind| kind.strip_prefix(TOKEN_PROFILE)) {
        None if kind.is_none() => Given::Text(given),
        Some("#PasswordText") => Given::Text(given),
        Some("#PasswordDigest") => {
            let digest = unbase64(&given)
                .filter(|digest| digest.len() == 20)
                .ok_or(LoginError::Malformed)?;
            let nonce = nonce.ok_or(LoginError::Malformed)?;
            if !matches!(
                nonce.attribute("EncodingType").map(str::trim),
                None | Some(BASE64_BINARY)
            ) {
                return Err(LoginError::Unsupported);
            }
            let nonce = unbase64(&text(nonce))
                .filter(|nonce| (MIN_NONCE..=MAX_NONCE).contains(&nonce.len()))
                .ok_or(LoginError::Malformed)?;
            let created = created
                .map(|node| text(node).trim().to_string())
                .ok_or(LoginError::Malformed)?;
            let at = DateTime::parse_from_rfc3339(&created)
                .map_err(|_| LoginError::Malformed)?
                .with_timezone(&Utc);
            Given::Digest {
                digest,
                nonce,
                created,
                at,
            }
        }
        _ => return Err(LoginError::Unsupported),
    };
    Ok(Login { username, password })
}

impl Login {
    /// Checks the password against the one kept for this user name;
    /// `encrypted` says the question came over TLS. A right digest leaves its
    /// nonce, which has to be kept until [`Once::until`] and refused before.
    pub fn check(
        &self,
        kept: &str,
        encrypted: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Once>, LoginError> {
        if !encrypted {
            return Err(LoginError::NotEncrypted);
        }
        match &self.password {
            Given::Text(given) => {
                // Digests of both, so the comparison takes as long whatever
                // the length of either.
                let given: [u8; 20] = Sha1::digest(given.as_bytes()).into();
                let kept: [u8; 20] = Sha1::digest(kept.as_bytes()).into();
                same(&given, &kept)
                    .then_some(None)
                    .ok_or(LoginError::Failed)
            }
            Given::Digest {
                digest,
                nonce,
                created,
                at,
            } => {
                if *at > now + VALID || *at < now - VALID {
                    return Err(LoginError::Expired);
                }
                if !same(digest, &digest_bytes(nonce, created, kept)) {
                    return Err(LoginError::Failed);
                }
                Ok(Some(Once {
                    key: once_key(&self.username, nonce),
                    until: *at + VALID,
                }))
            }
        }
    }
}

/// Compares in a time that does not depend on where the bytes differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn once_key(username: &str, nonce: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(username.as_bytes());
    hash.update([0]);
    hash.update(nonce);
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let text: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-12-23T10:00:00.5Z".parse().unwrap()
    }

    fn credentials(form: PasswordForm) -> Credentials<'static> {
        Credentials {
            username: "rejestracja",
            password: "zmyślone & hasło",
            form,
        }
    }

    #[test]
    fn a_digest_is_the_one_of_the_standard() {
        // Computed with `openssl dgst -sha1 -binary | base64` over the same bytes.
        let nonce = b"0123456789abcdef";
        assert_eq!(
            digest(nonce, "2026-12-23T10:00:00.500Z", "haslo"),
            "oBszYIwzvX3hHoVWd+DwOZCMQEQ="
        );
        let token = username_token(&credentials(PasswordForm::Digest), nonce, &instant(now()));
        assert!(!token.document().contains("hasło"));
    }

    #[test]
    fn a_readable_password_goes_only_over_tls() {
        let plain = Url::parse("http://10.0.0.7/usluga").unwrap();
        let safe = Url::parse("https://szpital.example/usluga").unwrap();
        let header = |to: &Url, form| {
            header(to, Version::Soap11, Some(&credentials(form)), false, now())
                .map(|header| header.unwrap().document())
        };
        assert_eq!(
            header(&plain, PasswordForm::Text),
            Err(SecurityError::PlainPassword)
        );
        assert!(header(&plain, PasswordForm::Digest).is_ok());
        let sent = header(&safe, PasswordForm::Text).unwrap();
        assert!(sent.contains("zmyślone &amp; hasło"), "{sent}");
        assert!(sent.contains("soap:mustUnderstand=\"1\""), "{sent}");
    }

    #[test]
    fn two_messages_never_share_a_nonce() {
        let to = Url::parse("https://szpital.example/usluga").unwrap();
        let nonce = || {
            let header = header(
                &to,
                Version::Soap12,
                Some(&credentials(PasswordForm::Digest)),
                true,
                now(),
            );
            let document = header.unwrap().unwrap().document();
            let after = document.split_once("Nonce ").unwrap().1.to_string();
            after.split_once("</").unwrap().0.to_string()
        };
        assert_ne!(nonce(), nonce());
    }

    #[test]
    fn an_answer_may_say_its_time_and_nothing_that_needs_checking() {
        let check = |inside: &str| {
            let text = format!("<s xmlns:u=\"{WSU}\" xmlns:d=\"urn:d\">{inside}</s>");
            let document = roxmltree::Document::parse(&text).unwrap();
            check_answer(document.root_element(), now())
        };
        let time = |created: &str, expires: &str| {
            format!("<u:Timestamp><u:Created>{created}</u:Created><u:Expires>{expires}</u:Expires></u:Timestamp>")
        };
        assert_eq!(
            check(&time("2026-12-23T10:00:01Z", "2026-12-23T10:05:01Z")),
            Ok(())
        );
        for (created, expires) in [
            ("2026-12-23T09:40:00Z", "2026-12-23T09:45:00Z"),
            ("2026-12-23T10:30:00Z", "2026-12-23T10:35:00Z"),
            ("wczoraj", "2026-12-23T10:05:00Z"),
        ] {
            assert_eq!(
                check(&time(created, expires)),
                Err(SecurityError::Expired),
                "{created}"
            );
        }
        assert_eq!(check("<d:Signature/>"), Err(SecurityError::Protected));
    }
}
