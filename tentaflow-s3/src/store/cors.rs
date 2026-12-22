//! Bucket CORS configuration (plan §7.7): validation and matching of
//! preflight (`OPTIONS`) and actual cross-origin requests. The HTTP side,
//! answering preflights and adding the response headers, is in `server.rs`.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

const MAX_RULES: usize = 100;
const METHODS: &[&str] = &["GET", "PUT", "POST", "DELETE", "HEAD"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorsConfig {
    pub rules: Vec<CorsRule>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorsRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub allowed_origins: Vec<String>,
    pub allowed_methods: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_headers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expose_headers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_secs: Option<i32>,
}

/// `pattern` with at most one `*` standing for any run of characters.
fn wildcard(pattern: &str, value: &str, ignore_case: bool) -> bool {
    let eq = |a: &str, b: &str| {
        if ignore_case {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    match pattern.split_once('*') {
        None => eq(pattern, value),
        Some((head, tail)) => {
            value.len() >= head.len() + tail.len()
                && value.is_char_boundary(head.len())
                && value.is_char_boundary(value.len() - tail.len())
                && eq(&value[..head.len()], head)
                && eq(&value[value.len() - tail.len()..], tail)
        }
    }
}

impl CorsRule {
    fn allows_origin(&self, origin: &str) -> bool {
        self.allowed_origins
            .iter()
            .any(|o| wildcard(o, origin, false))
    }

    fn allows_method(&self, method: &str) -> bool {
        self.allowed_methods.iter().any(|m| m == method)
    }

    fn allows_header(&self, header: &str) -> bool {
        self.allowed_headers
            .iter()
            .any(|h| wildcard(h, header, true))
    }

    /// The rule allows any origin (`*`): the response then says `*` too.
    pub fn any_origin(&self) -> bool {
        self.allowed_origins.iter().any(|o| o == "*")
    }
}

impl CorsConfig {
    pub fn validate(&self) -> Result<()> {
        if self.rules.is_empty() || self.rules.len() > MAX_RULES {
            return Err(Error::MalformedXml(
                "a CORS configuration holds 1 to 100 rules".into(),
            ));
        }
        for r in &self.rules {
            if r.allowed_origins.is_empty() || r.allowed_methods.is_empty() {
                return Err(Error::MalformedXml(
                    "a CORS rule needs AllowedOrigin and AllowedMethod".into(),
                ));
            }
            if let Some(m) = r
                .allowed_methods
                .iter()
                .find(|m| !METHODS.contains(&m.as_str()))
            {
                return Err(Error::InvalidRequest(format!(
                    "Found unsupported HTTP method in CORS config. Unsupported method is {m}"
                )));
            }
            if let Some(o) = r
                .allowed_origins
                .iter()
                .find(|o| o.matches('*').count() > 1)
            {
                return Err(Error::InvalidRequest(format!(
                    "AllowedOrigin \"{o}\" can not have more than one wildcard."
                )));
            }
            if let Some(h) = r
                .allowed_headers
                .iter()
                .find(|h| h.matches('*').count() > 1)
            {
                return Err(Error::InvalidRequest(format!(
                    "AllowedHeader \"{h}\" can not have more than one wildcard."
                )));
            }
            if r.id.as_ref().is_some_and(|id| id.len() > 255) {
                return Err(Error::InvalidArgument(
                    "ID length should not exceed allowed limit of 255".into(),
                ));
            }
        }
        Ok(())
    }

    /// The first rule allowing a preflight: origin, the method asked for and
    /// every header named in `Access-Control-Request-Headers`.
    pub fn preflight(&self, origin: &str, method: &str, headers: &[&str]) -> Option<&CorsRule> {
        self.rules.iter().find(|r| {
            r.allows_origin(origin)
                && r.allows_method(method)
                && headers.iter().all(|h| r.allows_header(h))
        })
    }

    /// The first rule allowing an actual cross-origin request.
    pub fn actual(&self, origin: &str, method: &str) -> Option<&CorsRule> {
        self.rules
            .iter()
            .find(|r| r.allows_origin(origin) && r.allows_method(method))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A preflight needs the origin (one wildcard), the method and every
    /// requested header (case-insensitive) of one rule.
    #[test]
    fn preflight_matches_origin_method_and_headers() {
        let cfg = CorsConfig {
            rules: vec![CorsRule {
                allowed_origins: vec!["https://*.example.com".into()],
                allowed_methods: vec!["GET".into(), "PUT".into()],
                allowed_headers: vec!["x-amz-*".into(), "content-type".into()],
                ..Default::default()
            }],
        };
        cfg.validate().unwrap();
        let ok = |o, m, h: &[&str]| cfg.preflight(o, m, h).is_some();
        assert!(ok(
            "https://app.example.com",
            "PUT",
            &["X-Amz-Date", "content-type"]
        ));
        assert!(!ok("https://example.org", "PUT", &[]));
        assert!(!ok("https://app.example.com", "DELETE", &[]));
        assert!(!ok("https://app.example.com", "GET", &["authorization"]));
        let mut bad = cfg.clone();
        bad.rules[0].allowed_methods.push("PATCH".into());
        assert!(matches!(bad.validate(), Err(Error::InvalidRequest(_))));
    }
}
