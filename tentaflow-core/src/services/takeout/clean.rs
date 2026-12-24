// ===== File: services/takeout/clean.rs - takes secrets out of the values of rows =====
//
// Columns with secrets are left out by name (`tables`). What is caught here
// hides inside other values: a password in the settings of a step, a key among
// the arguments of a program, a sign-in inside an address. Only the secret
// goes: what holds none leaves letter for letter, and a word that merely looks
// like the beginning of one stays.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine;
use regex::{Captures, Match, Regex};
use serde_json::Value;

use crate::code_studio::redact::{self, REDACTED};
use crate::crypto::SettingsCipher;
use crate::services::config_bundle::secrets::{names_a_secret, words};

/// Ends of names written without anything between their words.
const TOGETHER: &[&str] = &[
    "accesskey",
    "apikey",
    "encryptionkey",
    "masterkey",
    "password",
    "pepper",
    "privatekey",
    "pwd",
    "secret",
    "secretkey",
    "signingkey",
    "token",
];

/// Last words of names that say something about a secret and are not one:
/// `token_url`, `credential_id`, `password_policy`.
const ABOUT: &[&str] = &[
    "at", "count", "endpoint", "expires", "expiry", "field", "header", "hint", "id", "ids", "kind",
    "length", "limit", "method", "mode", "name", "policy", "ref", "required", "status", "type",
    "uri", "url", "usage", "version",
];

/// Words before a token that say how it is sent.
const SCHEMES: &[&str] = &["apikey", "basic", "bearer", "digest", "negotiate", "token"];

/// Whether a text kept under `name` is a secret.
pub fn names_secret(name: &str) -> bool {
    if !may_name().is_match(name) {
        return false;
    }
    let words = words(name);
    let Some(last) = words.last().filter(|last| !ABOUT.contains(&last.as_str())) else {
        return false;
    };
    // `OPENAI_KEY` is a variable of a program, `sort_key` a column.
    let variable = name.contains('_') && !name.contains(char::is_lowercase);
    names_a_secret(name)
        || (variable && ["key", "pass", "pat"].contains(&last.as_str()))
        || TOGETHER.iter().any(|end| last.ends_with(end))
}

/// Whether the value kept under `key` in a table of names and values is a
/// secret.
pub fn keeps_secret(key: &str) -> bool {
    SettingsCipher::should_encrypt(key)
        || names_secret(key)
        // Whoever knows the web address of a program can write to it.
        || key == crate::services::alerts::recipients::KEY
}

/// A text without the secrets in it.
pub fn text(value: &str) -> Cow<'_, str> {
    let start = value.trim_start();
    if is_ciphertext(start.trim_end()) {
        return Cow::Borrowed(REDACTED);
    }
    let is_json = start.starts_with(['{', '[']);
    // JSON may write any letter as its number.
    let written_out = is_json && (value.contains("\\u") || value.contains("\\/"));
    if !written_out && !may_hold().is_match(value) {
        return Cow::Borrowed(value);
    }
    if is_json {
        if let Ok(mut json) = serde_json::from_str::<Value>(value) {
            return if json_value(&mut json) {
                Cow::Owned(json.to_string())
            } else {
                Cow::Borrowed(value)
            };
        }
    }
    without(value, spans(value))
}

/// The settings of a git repository, where a name is followed by its value to
/// the end of the line.
pub fn git_settings(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for line in value.split_inclusive('\n') {
        match line.split_once('=') {
            Some((name, held)) if names_secret(name) && !held.trim().is_empty() => {
                out.push_str(name);
                out.push_str("= ");
                out.push_str(REDACTED);
                out.push('\n');
            }
            _ => out.push_str(&without(line, spans(line))),
        }
    }
    out
}

fn without(value: &str, spans: Vec<Range<usize>>) -> Cow<'_, str> {
    if spans.is_empty() {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(redact::splice(value, redact::merge(spans)))
    }
}

/// Takes the secrets out of `value` and says whether there were any.
fn json_value(value: &mut Value) -> bool {
    match value {
        Value::String(held) => match text(held) {
            Cow::Owned(clean) => {
                *held = clean;
                true
            }
            Cow::Borrowed(REDACTED) if held != REDACTED => {
                *held = REDACTED.to_string();
                true
            }
            Cow::Borrowed(_) => false,
        },
        Value::Array(items) => {
            let mut any = false;
            let mut option = false;
            for item in items {
                // `["--api-key", "abc"]`: one says what the next one is.
                let next = item.as_str().is_some_and(is_secret_option);
                any |= if option && !next {
                    take_texts(item)
                } else {
                    json_value(item)
                };
                option = next;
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
        Value::String(held) if is_nothing(held) => false,
        Value::String(held) => {
            *held = REDACTED.to_string();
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

/// What stands where a secret would and gives nothing away: a place filled
/// while the program runs (`Bearer {{vars.key}}`, `$KEY`).
fn is_nothing(held: &str) -> bool {
    let held = held.trim();
    let filled = match held.split_once(' ') {
        Some((scheme, rest)) if SCHEMES.contains(&scheme.to_lowercase().as_str()) => rest.trim(),
        _ => held,
    };
    let is_name = |name: &str| {
        name.bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    };
    held.is_empty()
        || held == REDACTED
        || (filled.starts_with("{{") && filled.ends_with("}}"))
        || filled
            .strip_prefix('$')
            .is_some_and(|name| is_name(name.trim_start_matches('{').trim_end_matches('}')))
}

/// `--api-key` without a value of its own.
fn is_secret_option(argument: &str) -> bool {
    let name = argument.trim_start_matches('-');
    name.len() < argument.len() && !name.contains(['=', ' ']) && names_secret_option(name)
}

fn names_secret_option(name: &str) -> bool {
    names_secret(name) || name.ends_with("-key")
}

fn is_ciphertext(value: &str) -> bool {
    // A number used once, 12 bytes, and a seal of 16.
    SettingsCipher::is_encrypted(value)
        && value
            .split_once(':')
            .and_then(|(_, sealed)| STANDARD.decode(sealed).ok())
            .is_some_and(|sealed| sealed.len() >= 28)
}

/// One word long enough for a token, with what words of a language do not have:
/// digits, or capitals inside.
fn is_like_a_token(word: &str) -> bool {
    let inside = word.get(1..).unwrap_or_default();
    word.len() >= 16
        && word.is_ascii()
        && (word.contains(|c: char| c.is_ascii_digit())
            || inside.contains(|c: char| c.is_ascii_uppercase()))
}

/// `person:password` the way it is sent after `Basic`.
fn is_sign_in(word: &str) -> bool {
    STANDARD_NO_PAD
        .decode(word.trim_end_matches('='))
        .ok()
        .and_then(|held| String::from_utf8(held).ok())
        .is_some_and(|held| held.contains(':'))
}

macro_rules! expression {
    ($name:ident, $text:expr) => {
        fn $name() -> &'static Regex {
            static HELD: OnceLock<Regex> = OnceLock::new();
            HELD.get_or_init(|| Regex::new($text).expect("a constant expression"))
        }
    };
}

// A quick look before any other work: most values have nothing of this. Without
// `\b`, which is slow in a text with letters outside ASCII.
expression!(
    may_name,
    r"(?i)pass|secret|token|credential|authoriz|cookie|key|has[łl]o|kennwort|contrase|pepper|pwd|_pat$"
);
expression!(
    may_hold,
    r"(?i)pass|secret|token|credential|authoriz|cookie|key|has[łl]o|kennwort|contrase|pepper|pwd|_pat|bearer |basic |://|enc[bB]?:|gh[pousr]_|github_|glpat-|xox[a-z]-|sk-|akia|eyj"
);
expression!(
    header,
    r#"(?i)\b(authorization["']?\s*[:=]\s*["']?)?(bearer|basic|token|digest|negotiate|apikey)\s+([^\s"',;]+)"#
);
expression!(
    bare_header,
    r#"(?i)\bauthorization["']?\s*[:=]\s*["']?([^\s"',;]+)"#
);
expression!(
    private_key,
    r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?s:.*?)-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----(?:(?:\s|\\[rn])+[A-Za-z0-9+/=]{16,})+"
);
expression!(address, r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s"'<>\\]+"#);
expression!(
    option,
    r#"(?:^|[\s"',;])--?([A-Za-z][A-Za-z0-9._-]*)(?:[ \t]+|=)["']?([^\s"'-][^\s"']*)"#
);
expression!(
    variable,
    r#"(?:^|[\s"';&|])([A-Za-z_][\w.-]*)=["']?([^\s"';]+)"#
);
expression!(
    quoted,
    r#"([\w.-]+)["']?[ \t]*[:=][ \t]*(?:"([^"\n]+)"|'([^'\n]+)')"#
);

/// The name and the value an expression found.
fn two<'h>(found: &Captures<'h>) -> (Option<Match<'h>>, Option<Match<'h>>) {
    (found.get(1), found.get(2))
}

/// Where the secrets of a text stand.
fn spans(value: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    redact::collect_token_shape_spans(value, &mut spans);
    let keys = private_key().find_iter(value);
    spans.extend(keys.map(|key| key.range()));
    for found in address().find_iter(value) {
        of_address(found.as_str(), found.start(), &mut spans);
    }
    let mut take = |found: Match<'_>, hides: bool| {
        if hides && !is_nothing(found.as_str()) {
            spans.push(found.range());
        }
    };
    for found in header().captures_iter(value) {
        let (Some(scheme), Some(word)) = (found.get(2), found.get(3)) else {
            continue;
        };
        let basic = scheme.as_str().eq_ignore_ascii_case("basic");
        let hides = found.get(1).is_some()
            || (basic && is_sign_in(word.as_str()))
            || is_like_a_token(word.as_str());
        take(word, hides);
    }
    for found in bare_header().captures_iter(value) {
        if let Some(word) = found.get(1) {
            take(word, is_like_a_token(word.as_str()));
        }
    }
    for found in option().captures_iter(value) {
        if let (Some(name), Some(held)) = two(&found) {
            take(held, names_secret_option(name.as_str()));
        }
    }
    for found in variable().captures_iter(value) {
        if let (Some(name), Some(held)) = two(&found) {
            // `connect(password=password)` is a program, not a password.
            let code = held
                .as_str()
                .contains(['(', ')', '[', ']', '{', '}', '<', ','])
                || held.as_str().starts_with('=')
                || held.as_str() == name.as_str();
            take(held, names_secret(name.as_str()) && !code);
        }
    }
    for found in quoted().captures_iter(value) {
        if let (Some(name), Some(held)) = (found.get(1), found.get(2).or(found.get(3))) {
            take(held, names_secret(name.as_str()));
        }
    }
    spans
}

/// `scheme://person:password@host/path?token=...`
fn of_address(found: &str, base: usize, spans: &mut Vec<Range<usize>>) {
    let start = found.find("://").map_or(0, |at| at + 3);
    let end = found[start..]
        .find(['/', '?', '#'])
        .map_or(found.len(), |at| start + at);
    if let Some(at) = found[start..end].rfind('@') {
        let (person, password) = match found[start..start + at].split_once(':') {
            Some((person, password)) => (person, Some(password)),
            None => (&found[start..start + at], None),
        };
        // Services of code take a token for the name.
        if redact::looks_secret(person) {
            spans.push(base + start..base + start + person.len());
        }
        if password.is_some_and(|password| !is_nothing(password)) {
            spans.push(base + start + person.len() + 1..base + start + at);
        }
    }
    let Some(query) = found[end..].find('?') else {
        return;
    };
    let mut at = end + query + 1;
    for pair in found[at..].split(['&', '#']) {
        if let Some((name, held)) = pair.split_once('=') {
            let last = name.rsplit(['-', '_']).next().unwrap_or_default();
            let signature = ["sig", "signature"].contains(&last.to_lowercase().as_str());
            let key = name.eq_ignore_ascii_case("key") && redact::looks_secret(held);
            if (signature || key || names_secret(name)) && !is_nothing(held) {
                spans.push(base + at + name.len() + 1..base + at + pair.len());
            }
        }
        at += pair.len() + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_inside_a_value_never_goes_out() {
        let step = r#"{"host":"poczta","port":587,"password":"tajne-1","max_tokens":4000,
            "auth":{"user":"a","api_key":"tajne-2"},"scopes":["a"],"hasło":"tajne-3",
            "headers":[{"name":"X-Api-Key","value":"tajne-4"},{"name":"Accept","value":"json"}],
            "tokens":["x"],"clientSecret":["tajne-5"],"call":"{\"token\":\"tajne-6\"}",
            "url":"https://jan:tajne-7@dane.example/plik","proxy":"Bearer tajne-8-0123456789",
            "env":{"OPENAI_KEY":"tajne-9","SIGNING_KEY":"tajne-10"},"set":["HF_TOKEN=tajne-11"],
            "args":["--api-key","tajne-12","--model","Qwen/Qwen3-235B-A22B-Instruct-2507"],
            "more":["--hf-token=tajne-13"],"line":"run --port 8000 --password tajne-14 --fast"}"#;
        let out = text(step);
        assert!(!out.contains("tajne"), "{out}");
        for kept in [
            "poczta",
            "587",
            "4000",
            r#""user":"a""#,
            "Accept",
            "json",
            r#""tokens":["x"]"#,
            "https://jan:[redacted]@dane.example/plik",
            r#""--model","Qwen/Qwen3-235B-A22B-Instruct-2507""#,
            "run --port 8000 --password [redacted] --fast",
        ] {
            assert!(out.contains(kept), "{kept} is gone from {out}");
        }
    }

    #[test]
    fn a_secret_inside_a_text_goes_and_the_text_stays() {
        let sealed = STANDARD.encode([7u8; 40]);
        assert_eq!(text(&format!("enc:{sealed}")), REDACTED);
        assert_eq!(text(&format!("encb:{sealed}\n")), REDACTED);
        let key = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC";
        for (held, left) in [
            (
                format!("Klucz:\n-----BEGIN RSA PRIVATE KEY-----\n{key}\n{key}\n-----END RSA PRIVATE KEY-----\nWgrać jutro."),
                "Klucz:\n[redacted]\nWgrać jutro.",
            ),
            (
                format!("-----BEGIN PRIVATE KEY-----\n{key}\ni reszta"),
                "[redacted]\ni reszta",
            ),
            (
                "curl -H 'Authorization: Basic amFuOnRham5l' https://dane.example".to_string(),
                "curl -H 'Authorization: Basic [redacted]' https://dane.example",
            ),
            (
                "Basic amFuOnRham5l".to_string(),
                "Basic [redacted]",
            ),
            (
                "https://ghp_0123456789abcdefABCD@github.com/a/b?ref=main&access_token=tajne".to_string(),
                "https://[redacted]@github.com/a/b?ref=main&access_token=[redacted]",
            ),
            (
                "export DB_PASSWORD=tajne; host=baza password=tajne user=jan".to_string(),
                "export DB_PASSWORD=[redacted]; host=baza password=[redacted] user=jan",
            ),
            (
                "client = Client(api_key='tajne', url=url)".to_string(),
                "client = Client(api_key='[redacted]', url=url)",
            ),
        ] {
            assert_eq!(text(&held), left);
        }
    }

    /// What holds no secret goes out letter for letter, also a JSON text with
    /// its own spacing and order.
    #[test]
    fn a_value_without_a_secret_is_not_touched() {
        for same in [
            "",
            "{ \"b\": 1.0,  \"a\": \"Zażółć\" }",
            "[1, 2",
            "Basic research plan",
            "Bearer",
            "Bearer certificates and basic instrumentation",
            "enc: skrót od encyklopedia",
            "Plik zaczyna się od -----BEGIN PRIVATE KEY----- i ma kilka linii",
            "Napisz do jan@example.com, strona https://example.com/a:b?path=/dane&author=jan",
            "https://dane.example/przeplyw?id=550e8400-e29b-41d4-a716-446655440000&page=2",
            "Hasło: co najmniej 12 znaków. Authorization: required",
            "client = Client(token=token, password=read_password())",
            "Authorization: Bearer {{vars.key}}",
            "docker run --env TOKEN=$TOKEN --sort-by key",
            r#"{ "token_url": "https://a.example/token", "sort_key": "date", "key": "wynik" }"#,
            r#"{ "headers": { "Authorization": "Bearer {{vars.key}}" }, "max_tokens": 4000 }"#,
        ] {
            assert!(
                matches!(text(same), Cow::Borrowed(kept) if kept == same),
                "{} from {same}",
                text(same)
            );
        }
    }

    #[test]
    fn settings_of_git_keep_all_but_the_sign_in() {
        let held = "[remote \"origin\"]\n\turl = https://jan:tajne@kod.example/a.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n\
            [http \"https://kod.example/\"]\n\textraheader = AUTHORIZATION: basic dGFqbmU6dGFqbmU=\n\
            [credential]\n\tusername = jan\n\tpassword = tajne haslo\n";
        assert_eq!(
            git_settings(held),
            "[remote \"origin\"]\n\turl = https://jan:[redacted]@kod.example/a.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n\
            [http \"https://kod.example/\"]\n\textraheader = AUTHORIZATION: basic [redacted]\n\
            [credential]\n\tusername = jan\n\tpassword = [redacted]\n"
        );
    }
}
