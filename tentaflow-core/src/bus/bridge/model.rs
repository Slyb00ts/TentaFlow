// =============================================================================
// File: bus/bridge/model.rs - bridge configuration and its validation
// =============================================================================
// What is validated here is what every kind has in common. The shape of
// `endpoint`, `external` and `mapping` is the drivers' business and stays
// opaque JSON. One rule is absolute: no secret is ever part of a configuration.
// A password or a private key is set through the secret API; a configuration
// that carries a key named like one is refused when it is written and again
// when it arrives over the ledger.
// =============================================================================

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zeroize::Zeroizing;

use crate::bus::topics;
use crate::db::repository::bus_bridges::DbBusBridge;

pub const MAX_ROUTES: usize = 64;
pub const MAX_NAME_CHARS: usize = 48;
pub const MAX_JSON_BYTES: usize = 256 * 1024;
pub const MAX_HOSTS: usize = 16;

/// The only secrets a bridge can hold. A fixed list, so a typo cannot create a
/// value nothing reads; a driver that needs another one adds it here.
pub const SECRET_NAMES: &[&str] = &[
    "password",
    "client_key_pem",
    "client_key_password",
    "sasl_password",
];

/// Substrings that mark an object key as a secret.
const SECRET_KEY_MARKERS: &[&str] = &[
    "pass",
    "pwd",
    "jaas",
    "secret",
    "token",
    "private_key",
    "client_key",
    "api_key",
    "credential",
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid bridge: {0}")]
pub struct BridgeModelError(pub String);

fn invalid<T>(message: impl Into<String>) -> Result<T, BridgeModelError> {
    Err(BridgeModelError(message.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BridgeKind {
    Kafka,
    Mqtt,
    Amqp,
}

impl BridgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            BridgeKind::Kafka => "kafka",
            BridgeKind::Mqtt => "mqtt",
            BridgeKind::Amqp => "amqp",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "kafka" => Some(BridgeKind::Kafka),
            "mqtt" => Some(BridgeKind::Mqtt),
            "amqp" => Some(BridgeKind::Amqp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteDirection {
    Out,
    In,
}

fn default_true() -> bool {
    true
}

/// One route: a TentaBus topic and a place in the external system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeRoute {
    pub route_id: String,
    pub direction: RouteDirection,
    pub topic: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub external: Value,
    #[serde(default)]
    pub mapping: Value,
    #[serde(default)]
    pub loop_guard: Value,
    #[serde(default)]
    pub on_reject: Value,
    /// When the route was added (Unix ms, set by the store, never by a
    /// client). An out route's group with no committed offset starts at the
    /// first record from this moment on; a route without it (stored before
    /// the field existed) starts at the end of the topic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<i64>,
}

/// The configuration of a bridge, without identity, key or stamps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeConfig {
    pub name: String,
    pub kind: BridgeKind,
    pub environment: String,
    pub endpoint: Map<String, Value>,
    #[serde(default)]
    pub tls: Map<String, Value>,
    #[serde(default)]
    pub auth: Map<String, Value>,
    #[serde(default)]
    pub limits: Option<Map<String, Value>>,
    #[serde(default)]
    pub routes: Vec<BridgeRoute>,
}

/// `[a-z0-9-]{1,48}`, neither starting nor ending with `-`.
pub fn validate_name(name: &str) -> Result<(), BridgeModelError> {
    let ok = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if ok {
        Ok(())
    } else {
        invalid(format!(
            "name must be 1-{MAX_NAME_CHARS} characters of a-z, 0-9 and '-', not starting or ending with '-'"
        ))
    }
}

pub fn validate_environment(environment: &str) -> Result<(), BridgeModelError> {
    if matches!(environment, "dev" | "test" | "prod") {
        Ok(())
    } else {
        invalid("environment must be 'dev', 'test' or 'prod'")
    }
}

/// Whether `name` is one of the secrets a bridge can hold.
pub fn validate_secret_name(name: &str) -> Result<(), BridgeModelError> {
    if SECRET_NAMES.contains(&name) {
        Ok(())
    } else {
        invalid(format!(
            "secret name must be one of {}",
            SECRET_NAMES.join(", ")
        ))
    }
}

/// Whether `text` holds a URL with credentials in it (`scheme://user:pass@host`).
fn has_url_credentials(text: &str) -> bool {
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let after = &rest[at + 3..];
        let authority = after
            .split(|c| matches!(c, '/' | '?' | '#' | ' '))
            .next()
            .unwrap_or("");
        if let Some((userinfo, _)) = authority.rsplit_once('@') {
            if userinfo.contains(':') {
                return true;
            }
        }
        rest = after;
    }
    false
}

/// Refuses an object key named like a secret, and a string value that carries
/// URL credentials (`://user:pass@`), at any depth. Beyond those two shapes the
/// values are not inspected: only a key can say what a value is.
pub fn reject_secret_like_keys(value: &Value, section: &str) -> Result<(), BridgeModelError> {
    match value {
        Value::String(text) if has_url_credentials(text) => invalid(format!(
            "'{section}' carries a URL with credentials: secrets are set through the \
             secret API, never in the configuration"
        )),
        Value::Object(map) => {
            for (key, inner) in map {
                let lowered = key.to_ascii_lowercase();
                if SECRET_KEY_MARKERS.iter().any(|m| lowered.contains(m)) {
                    return invalid(format!(
                        "'{section}' carries a key named '{key}': secrets are set through the \
                         secret API, never in the configuration"
                    ));
                }
                reject_secret_like_keys(inner, section)?;
            }
            Ok(())
        }
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| reject_secret_like_keys(item, section)),
        _ => Ok(()),
    }
}

fn check_size(label: &str, json: &str) -> Result<(), BridgeModelError> {
    if json.len() > MAX_JSON_BYTES {
        return invalid(format!("'{label}' is larger than {MAX_JSON_BYTES} bytes"));
    }
    Ok(())
}

fn check_hosts(endpoint: &Map<String, Value>) -> Result<(), BridgeModelError> {
    if let Some(hosts) = endpoint.get("hosts") {
        match hosts.as_array() {
            Some(list) if list.len() <= MAX_HOSTS => {
                // `user:secret@broker` has no `://`, so the URL check lets it
                // pass; no host has an `@`. The text is not echoed.
                if list
                    .iter()
                    .any(|h| h.as_str().is_some_and(|t| t.contains('@')))
                {
                    return invalid(
                        "a host holds an '@': credentials belong in the secret API, not in a host",
                    );
                }
            }
            Some(_) => return invalid(format!("at most {MAX_HOSTS} hosts")),
            None => return invalid("'hosts' must be a list"),
        }
    }
    Ok(())
}

fn validate_routes(routes: &[BridgeRoute]) -> Result<(), BridgeModelError> {
    if routes.len() > MAX_ROUTES {
        return invalid(format!("at most {MAX_ROUTES} routes"));
    }
    let mut seen = BTreeSet::new();
    for route in routes {
        let canonical = uuid::Uuid::parse_str(&route.route_id)
            .map(|u| u.to_string() == route.route_id)
            .unwrap_or(false);
        if !canonical {
            return invalid("route_id must be a lowercase UUID");
        }
        if !seen.insert(route.route_id.as_str()) {
            return invalid(format!("route_id {} appears twice", route.route_id));
        }
        topics::validate_user_topic_name(&route.topic)
            .map_err(|e| BridgeModelError(format!("route topic '{}': {e}", route.topic)))?;
    }
    Ok(())
}

impl BridgeConfig {
    pub fn validate(&self) -> Result<(), BridgeModelError> {
        validate_name(&self.name)?;
        validate_environment(&self.environment)?;
        check_hosts(&self.endpoint)?;
        validate_routes(&self.routes)?;
        let sections = self.to_json_parts()?;
        for (label, json) in [
            ("endpoint", &sections.endpoint_json),
            ("tls", &sections.tls_json),
            ("auth", &sections.auth_json),
            ("routes", &sections.routes_json),
        ] {
            check_size(label, json)?;
        }
        if let Some(limits) = &sections.limits_json {
            check_size("limits", limits)?;
        }
        reject_secret_like_keys(&Value::Object(self.endpoint.clone()), "endpoint")?;
        reject_secret_like_keys(&Value::Object(self.tls.clone()), "tls")?;
        reject_secret_like_keys(&Value::Object(self.auth.clone()), "auth")?;
        if let Some(limits) = &self.limits {
            reject_secret_like_keys(&Value::Object(limits.clone()), "limits")?;
        }
        reject_secret_like_keys(
            &serde_json::to_value(&self.routes).map_err(|e| BridgeModelError(e.to_string()))?,
            "routes",
        )?;
        Ok(())
    }

    /// The JSON columns of the stored row.
    pub fn to_json_parts(&self) -> Result<JsonParts, BridgeModelError> {
        let to = |v: &Map<String, Value>| {
            serde_json::to_string(v).map_err(|e| BridgeModelError(e.to_string()))
        };
        Ok(JsonParts {
            endpoint_json: to(&self.endpoint)?,
            tls_json: to(&self.tls)?,
            auth_json: to(&self.auth)?,
            limits_json: self.limits.as_ref().map(to).transpose()?,
            routes_json: serde_json::to_string(&self.routes)
                .map_err(|e| BridgeModelError(e.to_string()))?,
        })
    }

    /// Rebuilds the configuration from a stored row (does not validate).
    pub fn from_row(row: &DbBusBridge) -> Result<Self, BridgeModelError> {
        let object = |label: &str, json: &str| -> Result<Map<String, Value>, BridgeModelError> {
            serde_json::from_str(json)
                .map_err(|e| BridgeModelError(format!("'{label}' is not a JSON object: {e}")))
        };
        Ok(BridgeConfig {
            name: row.name.clone(),
            kind: BridgeKind::parse(&row.kind)
                .ok_or_else(|| BridgeModelError(format!("unknown kind '{}'", row.kind)))?,
            environment: row.environment.clone(),
            endpoint: object("endpoint", &row.endpoint_json)?,
            tls: object("tls", &row.tls_json)?,
            auth: object("auth", &row.auth_json)?,
            limits: row
                .limits_json
                .as_deref()
                .map(|json| object("limits", json))
                .transpose()?,
            routes: serde_json::from_str(&row.routes_json)
                .map_err(|e| BridgeModelError(format!("'routes' is not a route list: {e}")))?,
        })
    }
}

/// Validates a row that arrived over the ledger the way a local write is.
pub fn validate_row(row: &DbBusBridge) -> Result<(), BridgeModelError> {
    BridgeConfig::from_row(row)?.validate()
}

pub struct JsonParts {
    pub endpoint_json: String,
    pub tls_json: String,
    pub auth_json: String,
    pub limits_json: Option<String>,
    pub routes_json: String,
}

/// A secret value. Zeroed on drop; `Debug` and `Display` never show it.
pub struct BridgeSecret(Zeroizing<String>);

impl BridgeSecret {
    pub fn new(value: String) -> Self {
        BridgeSecret(Zeroizing::new(value))
    }

    /// The value, for a driver that is about to use it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for BridgeSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BridgeSecret(<redacted>)")
    }
}

impl std::fmt::Display for BridgeSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn route(topic: &str) -> BridgeRoute {
        BridgeRoute {
            route_id: uuid::Uuid::new_v4().to_string(),
            direction: RouteDirection::Out,
            topic: topic.to_string(),
            enabled: true,
            external: Value::Null,
            mapping: Value::Null,
            loop_guard: Value::Null,
            on_reject: Value::Null,
            created_at_ms: None,
        }
    }

    pub(crate) fn config() -> BridgeConfig {
        BridgeConfig {
            name: "plant-mqtt".to_string(),
            kind: BridgeKind::Mqtt,
            environment: "dev".to_string(),
            endpoint: json!({"hosts": ["broker.example"], "port": 8883})
                .as_object()
                .unwrap()
                .clone(),
            tls: json!({"mode": "server"}).as_object().unwrap().clone(),
            auth: json!({"mechanism": "plain", "username": "svc"})
                .as_object()
                .unwrap()
                .clone(),
            limits: None,
            routes: vec![route("orders.created")],
        }
    }

    #[test]
    fn a_plain_configuration_is_valid() {
        config().validate().unwrap();
    }

    #[test]
    fn names_follow_the_slug_rule() {
        for ok in ["a", "plant-mqtt", "x1-y2"] {
            validate_name(ok).unwrap();
        }
        for bad in ["", "-a", "a-", "A", "a_b", "a b", &"a".repeat(49)] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn at_most_sixty_four_routes_with_unique_ids() {
        let mut c = config();
        c.routes = (0..64).map(|_| route("t.a")).collect();
        c.validate().unwrap();
        c.routes.push(route("t.a"));
        assert!(c.validate().is_err());
        let mut dup = config();
        dup.routes.push(dup.routes[0].clone());
        assert!(dup.validate().is_err());
        let mut not_uuid = config();
        not_uuid.routes[0].route_id = "route-1".to_string();
        assert!(not_uuid.validate().is_err());
    }

    #[test]
    fn a_reserved_topic_is_refused() {
        let mut c = config();
        c.routes[0].topic = "__dlq.orders".to_string();
        assert!(c.validate().is_err());
    }

    #[test]
    fn a_secret_like_key_is_refused_at_any_depth_in_every_section() {
        for (section, mutate) in [
            ("endpoint", 0),
            ("tls", 1),
            ("auth", 2),
            ("limits", 3),
            ("routes", 4),
        ] {
            let mut c = config();
            let nested = json!({"outer": [{"Password": "x"}]});
            match mutate {
                0 => c.endpoint.insert("x".into(), nested),
                1 => c.tls.insert("x".into(), nested),
                2 => c.auth.insert("x".into(), nested),
                3 => {
                    c.limits = Some(json!({"x": nested}).as_object().unwrap().clone());
                    None
                }
                _ => {
                    c.routes[0].external = nested;
                    None
                }
            };
            let err = c.validate().unwrap_err();
            assert!(err.0.contains(section), "{section}: {}", err.0);
        }
        let mut pem = config();
        pem.tls.insert("client_key_pem".into(), json!("-----BEGIN"));
        assert!(pem.validate().is_err());
        let mut public = config();
        public
            .tls
            .insert("client_cert_pem".into(), json!("-----BEGIN"));
        public.validate().unwrap();
    }

    #[test]
    fn the_markers_cover_pass_pwd_and_jaas_keys() {
        for key in [
            "pass",
            "db_pwd",
            "sasl.jaas.config",
            "Passwd",
            "passphrase",
            "bypass_x",
        ] {
            let mut c = config();
            c.auth.insert(key.into(), json!("x"));
            assert!(c.validate().is_err(), "{key} must be refused");
        }
        let mut ok = config();
        ok.auth.insert("mechanism".into(), json!("scram"));
        ok.endpoint.insert("keepalive_s".into(), json!(30));
        ok.validate().unwrap();
    }

    #[test]
    fn a_url_with_credentials_is_refused_in_any_string_value() {
        for url in [
            "mqtt://user:pw@broker.example:1883",
            "https://u:p@host/path",
            "amqps://svc:s3cret@mq.example/vhost?x=1",
            "see kafka://a:b@h and more",
        ] {
            let mut c = config();
            c.endpoint.insert("hosts".into(), json!([url]));
            assert!(c.validate().is_err(), "{url} must be refused");
            let mut c = config();
            c.routes[0].external = json!({"deep": [{"u": url}]});
            assert!(c.validate().is_err(), "{url} must be refused in a route");
        }
        // Not credentials (no password in the userinfo). Carried in a route's
        // free-form value: in a HOST any `@` is refused on its own (below).
        for value in [
            "mqtt://broker.example:1883",
            "mqtt://user@broker.example",
            "https://host/path?mail=a:b@c",
            "no scheme user:pw@host",
        ] {
            let mut c = config();
            c.routes[0].external = json!({ "note": value });
            c.validate().unwrap_or_else(|e| panic!("{value}: {}", e.0));
        }
    }

    #[test]
    fn a_host_with_an_at_sign_is_refused_without_echoing_it() {
        let mut c = config();
        c.endpoint
            .insert("hosts".into(), json!(["svc:s3cret-pw@broker.example"]));
        let err = c.validate().unwrap_err().to_string();
        assert!(!err.contains("s3cret-pw"), "{err}");
    }

    #[test]
    fn size_and_host_limits_hold() {
        let mut big = config();
        big.endpoint
            .insert("note".into(), json!("x".repeat(MAX_JSON_BYTES)));
        assert!(big.validate().is_err());
        let mut hosts = config();
        hosts.endpoint.insert(
            "hosts".into(),
            json!((0..17).map(|i| format!("h{i}")).collect::<Vec<_>>()),
        );
        assert!(hosts.validate().is_err());
    }

    #[test]
    fn secret_names_are_a_fixed_list() {
        for name in SECRET_NAMES {
            validate_secret_name(name).unwrap();
        }
        assert!(validate_secret_name("passwrod").is_err());
    }

    #[test]
    fn a_secret_never_shows_in_debug_or_display() {
        let secret = BridgeSecret::new("hunter2-very-secret".to_string());
        assert!(!format!("{secret:?}").contains("hunter2"));
        assert!(!format!("{secret}").contains("hunter2"));
        assert_eq!(secret.expose(), "hunter2-very-secret");
    }
}
