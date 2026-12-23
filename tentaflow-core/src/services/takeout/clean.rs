// ===== File: services/takeout/clean.rs - takes secrets out of the values of rows =====
//
// Columns with secrets are left out by name (`tables`). What is caught here
// hides inside other values: a password in the settings of a step, a key in a
// list of headers, a sign-in inside an address.

use std::borrow::Cow;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::crypto::SettingsCipher;

/// Names, without separators and in lower case, that end like this hold a
/// secret when their value is a text.
const SECRET_NAMES: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "privatekey",
    "accesskey",
    "secretkey",
    "credential",
    "credentials",
    "authorization",
    "pepper",
    "cookie",
];

fn names_secret(name: &str) -> bool {
    let plain: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    SECRET_NAMES.iter().any(|end| plain.ends_with(end))
}

/// Whether the value kept under `key` in a table of names and values is a
/// secret.
pub fn keeps_secret(key: &str) -> bool {
    SettingsCipher::should_encrypt(key) || names_secret(key)
}

/// `scheme://person:password@host`, up to the password.
fn sign_in() -> &'static Regex {
    static SIGN_IN: OnceLock<Regex> = OnceLock::new();
    SIGN_IN.get_or_init(|| Regex::new(r"(://[^/\s:@]*):[^/\s@]+@").expect("a constant expression"))
}

/// A text without the secrets in it. `None` = the whole text is one.
pub fn text(value: &str) -> Option<Cow<'_, str>> {
    let start = value.trim_start();
    if SettingsCipher::is_encrypted(start)
        || value.contains("PRIVATE KEY-----")
        || start.starts_with("Bearer ")
        || start.starts_with("Basic ")
    {
        return None;
    }
    if start.starts_with(['{', '[']) {
        if let Ok(mut json) = serde_json::from_str::<Value>(value) {
            if json_value(&mut json) {
                return Some(Cow::Owned(json.to_string()));
            }
            return Some(Cow::Borrowed(value));
        }
    }
    if value.contains("://") && value.contains('@') {
        return Some(sign_in().replace_all(value, "$1@"));
    }
    Some(Cow::Borrowed(value))
}

/// Takes the secrets out of `value` and says whether there were any.
fn json_value(value: &mut Value) -> bool {
    match value {
        Value::String(held) => match text(held) {
            None => {
                *value = Value::Null;
                true
            }
            Some(Cow::Owned(clean)) if clean != *held => {
                *held = clean;
                true
            }
            Some(_) => false,
        },
        Value::Array(items) => {
            let mut any = false;
            for item in items {
                any |= json_value(item);
            }
            any
        }
        Value::Object(fields) => {
            // One header or variable written as a name beside its value.
            let named = ["name", "key", "header"]
                .iter()
                .filter_map(|name| fields.get(*name).and_then(Value::as_str))
                .any(names_secret);
            let mut any = false;
            for (name, held) in fields.iter_mut() {
                any |= if names_secret(name) || (named && name == "value") {
                    take_texts(held)
                } else {
                    json_value(held)
                };
            }
            any
        }
        _ => false,
    }
}

/// The value of a secret: its texts go, a structure around them stays.
fn take_texts(value: &mut Value) -> bool {
    match value {
        Value::String(held) if held.is_empty() => false,
        Value::String(_) => {
            *value = Value::Null;
            true
        }
        Value::Array(items) => {
            let mut any = false;
            for item in items {
                any |= take_texts(item);
            }
            any
        }
        other => json_value(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cleaned(value: &str) -> Option<String> {
        text(value).map(Cow::into_owned)
    }

    #[test]
    fn a_secret_inside_a_value_never_goes_out() {
        let step = r#"{"host":"poczta","port":587,"password":"tajne-1","max_tokens":4000,
            "auth":{"user":"a","api_key":"tajne-2"},"scopes":["a"],
            "headers":[{"name":"X-Api-Key","value":"tajne-3"},{"name":"Accept","value":"json"}],
            "tokens":["x"],"clientSecret":["tajne-4"],"call":"{\"token\":\"tajne-5\"}",
            "url":"https://jan:tajne-6@dane.example/plik","proxy":"Bearer tajne-7","old":"enc:tajne-8",
            "bound":"encb:tajne-9"}"#;
        let out = cleaned(step).unwrap();
        assert!(!out.contains("tajne"), "{out}");
        for kept in [
            "poczta",
            "587",
            "4000",
            "\"user\":\"a\"",
            "Accept",
            "json",
            "\"tokens\":[\"x\"]",
            "https://jan@dane.example/plik",
        ] {
            assert!(out.contains(kept), "{kept} is gone from {out}");
        }
        assert_eq!(cleaned("enc:AAAA"), None);
        assert_eq!(cleaned("-----BEGIN RSA PRIVATE KEY-----\nAAAA"), None);
    }

    /// What holds no secret goes out letter for letter, also a JSON text with
    /// its own spacing and order.
    #[test]
    fn a_value_without_a_secret_is_not_touched() {
        for same in [
            "{ \"b\": 1.0,  \"a\": \"Zażółć\" }",
            "[1, 2",
            "Napisz do jan@example.com, strona https://example.com/a:b",
            "",
        ] {
            assert!(
                matches!(text(same), Some(Cow::Borrowed(kept)) if kept == same)
                    || cleaned(same).as_deref() == Some(same)
            );
        }
    }
}
