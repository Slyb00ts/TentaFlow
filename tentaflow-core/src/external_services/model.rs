// ===== File: external_services/model.rs - rules of the external service configuration =====

use reqwest::header::HeaderName;
use tentaflow_protocol::{ExternalServiceForm, ExternalServiceLogin};
use url::Url;
use zeroize::Zeroizing;

pub const KIND_REST: &str = "rest";
pub const KIND_SOAP: &str = "soap";

const MAX_NAME: usize = 100;
const MAX_DESCRIPTION: usize = 1_000;
const MAX_ADDRESS: usize = 2_000;
const MAX_CA_PEM: usize = 64 * 1024;
pub const MAX_SECRET: usize = 8 * 1024;
const DEFAULT_RESPONSE_KIB: u32 = 1_024;
pub(super) const MAX_RESPONSE_KIB: u32 = 16 * 1_024;

/// Why a configuration is refused. `code` is stable: the console says it in the
/// user's language and names the field it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("external_service.{0}")]
pub struct FormError(pub &'static str);

/// A secret value. Zeroed on drop; `Debug` never shows it.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Secret(Zeroizing::new(value))
    }

    /// The value, for the request that is about to carry it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Name of the stored secret the login method needs.
pub fn secret_name(login: &ExternalServiceLogin) -> Option<&'static str> {
    match login {
        ExternalServiceLogin::None => None,
        ExternalServiceLogin::HeaderKey { .. } => Some("key"),
        ExternalServiceLogin::Password { .. } => Some("password"),
        ExternalServiceLogin::MessagePassword { .. } => Some("message_password"),
        ExternalServiceLogin::Bearer => Some("token"),
        ExternalServiceLogin::ClientCredentials { .. } => Some("client_secret"),
    }
}

/// Which secret a form needs and the only place it may be sent to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretBinding {
    pub name: &'static str,
    pub place: String,
}

/// A form that sends the secret elsewhere, or in another way, needs it typed
/// again: whoever edits the address must not be able to read a password they do
/// not know by pointing it at a server of their own.
pub fn secret_binding(form: &ExternalServiceForm) -> Option<SecretBinding> {
    let name = secret_name(&form.login)?;
    let origin = |address: &str| {
        Url::parse(address)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default()
    };
    let place = match &form.login {
        ExternalServiceLogin::ClientCredentials { token_url, .. } => {
            format!("{} {}", origin(&form.base_url), origin(token_url))
        }
        _ => origin(&form.base_url),
    };
    Some(SecretBinding { name, place })
}

pub fn max_response_bytes(form: &ExternalServiceForm) -> usize {
    let kib = match form.max_response_kib {
        0 => DEFAULT_RESPONSE_KIB,
        kib => kib.min(MAX_RESPONSE_KIB),
    };
    kib as usize * 1024
}

/// Trims the form and checks it. What passes here can be called.
pub fn check(mut form: ExternalServiceForm) -> Result<ExternalServiceForm, FormError> {
    form.name = form.name.trim().to_string();
    form.description = form.description.trim().to_string();
    if form.name.is_empty() || form.name.chars().count() > MAX_NAME {
        return Err(FormError("name"));
    }
    if form.description.chars().count() > MAX_DESCRIPTION {
        return Err(FormError("description"));
    }
    let closed = form.soap.is_some() && form.base_url.trim().ends_with('/');
    form.base_url = address(&form.base_url, form.internal_network)?;
    if closed {
        // A SOAP service is called at the address itself, and some servers
        // know it only with the slash.
        form.base_url.push('/');
    }
    form.callback_base_url = form.callback_base_url.trim().to_string();
    if !form.callback_base_url.is_empty() {
        form.callback_base_url =
            address(&form.callback_base_url, true).map_err(|_| FormError("callback_address"))?;
    }
    form.openapi_url = form.openapi_url.trim().to_string();
    if !form.openapi_url.is_empty() {
        description_address(&form.openapi_url, form.internal_network)
            .map_err(|_| FormError("openapi_address"))?;
    }
    soap(&mut form)?;
    form.check_path = form.check_path.trim().to_string();
    if !form.check_path.is_empty() {
        if !form.check_path.starts_with('/') {
            form.check_path.insert(0, '/');
        }
        super::client::join(&form.base_url, &form.check_path, &[])
            .map_err(|_| FormError("check_path"))?;
    }
    if form.max_response_kib > MAX_RESPONSE_KIB {
        return Err(FormError("max_response"));
    }
    form.ca_pem = form.ca_pem.trim().to_string();
    if !form.ca_pem.is_empty() {
        if form.ca_pem.len() > MAX_CA_PEM {
            return Err(FormError("ca_pem"));
        }
        super::client::authorities(&form.ca_pem)?;
    }
    login(&mut form)?;
    Ok(form)
}

fn soap(form: &mut ExternalServiceForm) -> Result<(), FormError> {
    let Some(soap) = &mut form.soap else {
        return Ok(());
    };
    soap.wsdl_url = soap.wsdl_url.trim().to_string();
    if !soap.wsdl_url.is_empty() {
        description_address(&soap.wsdl_url, form.internal_network)
            .map_err(|_| FormError("wsdl_address"))?;
    }
    if soap.description.is_empty() || soap.port.is_empty() {
        return Err(FormError("soap_description"));
    }
    form.openapi_url.clear();
    Ok(())
}

fn login(form: &mut ExternalServiceForm) -> Result<(), FormError> {
    let internal = form.internal_network;
    let is_soap = form.soap.is_some();
    match &mut form.login {
        ExternalServiceLogin::None | ExternalServiceLogin::Bearer => {}
        ExternalServiceLogin::HeaderKey { header } => {
            *header = header.trim().to_string();
            let name =
                HeaderName::try_from(header.as_str()).map_err(|_| FormError("key_header"))?;
            if is_transport_header(name.as_str()) || name.as_str() == "authorization" {
                return Err(FormError("key_header"));
            }
        }
        ExternalServiceLogin::Password { username } => {
            // The user name ends at the first colon (RFC 7617).
            if username.is_empty() || username.contains(':') || has_control(username) {
                return Err(FormError("username"));
            }
        }
        ExternalServiceLogin::MessagePassword { username, digest } => {
            if !is_soap {
                return Err(FormError("login"));
            }
            if username.trim().is_empty() || has_control(username) {
                return Err(FormError("username"));
            }
            if !*digest && !form.base_url.starts_with("https:") {
                return Err(FormError("password_https"));
            }
        }
        ExternalServiceLogin::ClientCredentials {
            token_url,
            client_id,
            scope,
            ..
        } => {
            *token_url = address(token_url, internal).map_err(|_| FormError("token_address"))?;
            *client_id = client_id.trim().to_string();
            *scope = scope.trim().to_string();
            if client_id.is_empty() || has_control(client_id) {
                return Err(FormError("client_id"));
            }
            if has_control(scope) {
                return Err(FormError("scope"));
            }
        }
    }
    Ok(())
}

pub fn check_secret(value: &str) -> Result<(), FormError> {
    if value.is_empty() || value.len() > MAX_SECRET || has_control(value) {
        return Err(FormError("secret"));
    }
    Ok(())
}

fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// Headers that belong to the connection. Neither a message nor a key header
/// may set them: they would redirect or split the request.
pub fn is_transport_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "keep-alive"
            | "upgrade"
            | "te"
            | "trailer"
            | "expect"
            | "cookie"
    ) || name.starts_with("proxy-")
}

/// Address of a description. Only here may an address carry a query: some
/// systems choose the format of the description with it.
pub(super) fn description_address(text: &str, internal: bool) -> Result<Url, FormError> {
    let bad = FormError("address");
    let plain = text.split_once('?').map_or(text, |(plain, _)| plain);
    address(plain, internal)?;
    let url = Url::parse(text).map_err(|_| bad)?;
    if text.contains('#') {
        return Err(bad);
    }
    Ok(url)
}

/// An address without credentials, query or fragment, and without the closing
/// slash. Outside the organization's network only `https`: the login and the
/// data would otherwise cross the internet readable.
fn address(text: &str, internal: bool) -> Result<String, FormError> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_ADDRESS {
        return Err(FormError("address"));
    }
    let url = Url::parse(text).map_err(|_| FormError("address"))?;
    match url.scheme() {
        "https" => {}
        "http" if internal => {}
        "http" => return Err(FormError("address_https")),
        _ => return Err(FormError("address")),
    }
    if url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(FormError("address"));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::ExternalServiceSoap;

    fn form(base_url: &str) -> ExternalServiceForm {
        ExternalServiceForm {
            name: "Rejestr".into(),
            base_url: base_url.into(),
            ..Default::default()
        }
    }

    #[test]
    fn plain_http_needs_the_consent_for_the_internal_network() {
        assert_eq!(
            check(form("http://rejestr.example/api")),
            Err(FormError("address_https"))
        );
        let mut internal = form("http://rejestr.example/api/");
        internal.internal_network = true;
        assert_eq!(
            check(internal).unwrap().base_url,
            "http://rejestr.example/api"
        );
    }

    #[test]
    fn an_address_carries_no_password_and_no_query() {
        for address in [
            "https://jan:haslo@rejestr.example",
            "https://rejestr.example/api?key=1",
            "ftp://rejestr.example",
            "rejestr.example",
        ] {
            assert_eq!(check(form(address)), Err(FormError("address")), "{address}");
        }
    }

    #[test]
    fn a_key_header_cannot_take_over_the_connection() {
        for header in ["Host", "Authorization", "Content-Length", "Proxy-X", "a b"] {
            let mut form = form("https://rejestr.example");
            form.login = ExternalServiceLogin::HeaderKey {
                header: header.into(),
            };
            assert_eq!(check(form), Err(FormError("key_header")), "{header}");
        }
    }

    #[test]
    fn a_password_inside_the_message_is_readable_only_over_tls() {
        let soap = |address: &str, digest| {
            let mut form = form(address);
            form.internal_network = true;
            form.login = ExternalServiceLogin::MessagePassword {
                username: "rejestracja".into(),
                digest,
            };
            form.soap = Some(ExternalServiceSoap {
                description: "d".into(),
                port: "p".into(),
                ..Default::default()
            });
            form
        };
        let refused = |form| check(form).unwrap_err().0;
        assert_eq!(
            refused(soap("http://rejestr.example", false)),
            "password_https"
        );
        check(soap("http://rejestr.example", true)).unwrap();
        check(soap("https://rejestr.example", false)).unwrap();
        // A service without messages of its own has no place for it.
        let mut rest = soap("https://rejestr.example", false);
        rest.soap = None;
        assert_eq!(refused(rest), "login");
    }

    #[test]
    fn a_stored_secret_belongs_to_the_place_it_is_sent_to() {
        let mut one = form("https://a.example/v1");
        one.login = ExternalServiceLogin::Bearer;
        let mut other_path = one.clone();
        other_path.base_url = "https://a.example/v2".into();
        assert_eq!(secret_binding(&one), secret_binding(&other_path));
        let mut other_host = one.clone();
        other_host.base_url = "https://b.example/v1".into();
        assert_ne!(secret_binding(&one), secret_binding(&other_host));
        let mut other_login = one.clone();
        other_login.login = ExternalServiceLogin::Password {
            username: "jan".into(),
        };
        assert_ne!(secret_binding(&one), secret_binding(&other_login));
    }
}
