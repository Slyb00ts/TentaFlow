// =============================================================================
// File: addons/tentavision/src/i18n.rs
// Translatable panel texts. A `Txt` is either a key of the package tables in
// `i18n/<locale>.json` (sent to the browser as `BindRef::I18n`, resolved there)
// or a data value shown verbatim. Sinks that only take a plain string (table
// cells, i18n arguments) resolve a key here, in the panel's locale.
// Example: `heading(2, tx!("tv.add_camera_step_of", step = 1, total = 4))`.
// =============================================================================

use alloc::borrow::ToOwned;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tentaflow_sdk_spec::protocol::ui::bind::BindRef;
use tentaflow_sdk_spec::protocol::ui::inline::I18nArg;
use tentaflow_sdk_spec::Value;

/// A key of the package i18n tables. `const`-constructible, so catalogs of
/// labels stay plain statics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tk(pub &'static str);

/// A user-visible text: a translation key with its arguments, or data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Txt {
    Key {
        key: String,
        args: Vec<(String, TxtArg)>,
    },
    Data(String),
}

/// An i18n argument. Numbers stay numbers so plural forms can select on them.
/// A translated argument stays a key until the text is bound or resolved, so
/// a job (which has no panel locale) can build one for the completion to show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TxtArg {
    Text(String),
    Num(i64),
    Txt(alloc::boxed::Box<Txt>),
}

/// Builds a keyed text with named arguments.
#[macro_export]
macro_rules! tx {
    ($key:expr $(, $name:ident = $val:expr)* $(,)?) => {
        $crate::i18n::Txt::Key {
            key: ::alloc::string::String::from($key),
            args: ::alloc::vec![
                $((
                    ::alloc::string::String::from(stringify!($name)),
                    $crate::i18n::IntoTxtArg::into_txt_arg(&$val),
                )),*
            ],
        }
    };
}

impl Txt {
    /// The wire form: a key becomes an i18n reference with literal arguments.
    pub fn bind(&self) -> BindRef {
        match self {
            Txt::Data(s) => BindRef::Literal(Value::Text(s.clone())),
            Txt::Key { key, args } => BindRef::I18n {
                key: key.clone(),
                args: args
                    .iter()
                    .map(|(name, value)| I18nArg {
                        name: name.clone(),
                        value: BindRef::Literal(match value {
                            TxtArg::Text(s) => Value::Text(s.clone()),
                            TxtArg::Num(n) => Value::I64(*n),
                            TxtArg::Txt(t) => Value::Text(t.text()),
                        }),
                    })
                    .collect(),
            },
        }
    }

    /// True for an empty data value; a key always renders something.
    pub fn is_empty(&self) -> bool {
        matches!(self, Txt::Data(s) if s.is_empty())
    }

    /// Resolves the text in the current panel locale.
    pub fn text(&self) -> String {
        match self {
            Txt::Data(s) => s.clone(),
            Txt::Key { key, args } => {
                let locale = current_locale();
                let template = lookup(&locale, key);
                format_text(&template, args, &locale)
            }
        }
    }
}

impl Tk {
    pub fn text(self) -> String {
        Txt::from(self).text()
    }
}

impl core::fmt::Display for Txt {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.text())
    }
}

impl core::fmt::Display for Tk {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.text())
    }
}

impl From<Tk> for Txt {
    fn from(k: Tk) -> Self {
        Txt::Key {
            key: k.0.to_owned(),
            args: Vec::new(),
        }
    }
}

impl From<&Tk> for Txt {
    fn from(k: &Tk) -> Self {
        Txt::from(*k)
    }
}

impl From<&Txt> for Txt {
    fn from(t: &Txt) -> Self {
        t.clone()
    }
}

impl From<&str> for Txt {
    fn from(s: &str) -> Self {
        Txt::Data(s.to_owned())
    }
}

impl From<&&str> for Txt {
    fn from(s: &&str) -> Self {
        Txt::Data((*s).to_owned())
    }
}

impl From<String> for Txt {
    fn from(s: String) -> Self {
        Txt::Data(s)
    }
}

impl From<&String> for Txt {
    fn from(s: &String) -> Self {
        Txt::Data(s.clone())
    }
}

/// Conversion of a `tx!` argument. An i18n argument cannot be another i18n
/// reference on the wire, so a translated argument is resolved when bound.
pub trait IntoTxtArg {
    fn into_txt_arg(self) -> TxtArg;
}

macro_rules! num_arg {
    ($($t:ty),*) => {$(
        impl IntoTxtArg for $t {
            fn into_txt_arg(self) -> TxtArg {
                TxtArg::Num(i64::try_from(self).unwrap_or(i64::MAX))
            }
        }
    )*};
}
num_arg!(i32, i64, u32, u64, usize, u8, u16);

impl IntoTxtArg for f64 {
    fn into_txt_arg(self) -> TxtArg {
        TxtArg::Text(self.to_string())
    }
}

impl IntoTxtArg for &str {
    fn into_txt_arg(self) -> TxtArg {
        TxtArg::Text(self.to_owned())
    }
}

impl IntoTxtArg for String {
    fn into_txt_arg(self) -> TxtArg {
        TxtArg::Text(self)
    }
}

impl IntoTxtArg for Tk {
    fn into_txt_arg(self) -> TxtArg {
        TxtArg::Txt(alloc::boxed::Box::new(self.into()))
    }
}

impl IntoTxtArg for Txt {
    fn into_txt_arg(self) -> TxtArg {
        match self {
            Txt::Data(s) => TxtArg::Text(s),
            key => TxtArg::Txt(alloc::boxed::Box::new(key)),
        }
    }
}

impl<T: IntoTxtArg + Clone> IntoTxtArg for &T {
    fn into_txt_arg(self) -> TxtArg {
        self.clone().into_txt_arg()
    }
}

impl Txt {
    /// Carries the text through a job result, which is JSON.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }

    /// Reads a text written by [`Txt::to_json`]; a plain string is data.
    pub fn from_json(v: &serde_json::Value) -> Option<Txt> {
        match v {
            serde_json::Value::String(s) => Some(Txt::Data(s.clone())),
            other => serde_json::from_value(other.clone()).ok(),
        }
    }
}

// -----------------------------------------------------------------------------
// Server-side resolution
// -----------------------------------------------------------------------------

/// Locales shipped in `i18n/`; the first is the fallback, like Core's.
const TABLES: [(&str, &str); 5] = [
    ("en", include_str!("../i18n/en.json")),
    ("pl", include_str!("../i18n/pl.json")),
    ("de", include_str!("../i18n/de.json")),
    ("es", include_str!("../i18n/es.json")),
    ("fr", include_str!("../i18n/fr.json")),
];

static CALL_LOCALE: Mutex<String> = Mutex::new(String::new());

/// Tests that set the call locale hold this, since the locale is process-wide.
#[cfg(test)]
pub static LOCALE_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Sets the locale of the panel the current call serves.
pub fn set_call_locale(locale: &str) {
    let mut guard = CALL_LOCALE.lock().unwrap_or_else(|p| p.into_inner());
    guard.clear();
    guard.push_str(locale);
}

fn current_locale() -> String {
    CALL_LOCALE
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|p| p.into_inner().clone())
}

/// Picks the shipped table for a BCP 47 tag the way Core does: exact tag,
/// then the language subtag, then English.
pub fn table_language(locale: &str) -> &'static str {
    let lower = locale.to_ascii_lowercase();
    let lang = lower.split(['-', '_']).next().unwrap_or("");
    TABLES
        .iter()
        .map(|(l, _)| *l)
        .find(|l| *l == lower || *l == lang)
        .unwrap_or("en")
}

fn table(lang: &'static str) -> &'static BTreeMap<String, String> {
    static PARSED: [OnceLock<BTreeMap<String, String>>; 5] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let idx = TABLES.iter().position(|(l, _)| *l == lang).unwrap_or(0);
    PARSED[idx].get_or_init(|| serde_json::from_str(TABLES[idx].1).unwrap_or_default())
}

fn lookup(locale: &str, key: &str) -> String {
    let lang = table_language(locale);
    table(lang)
        .get(key)
        .or_else(|| table("en").get(key))
        .cloned()
        .unwrap_or_else(|| key.to_owned())
}

/// Index of the plural form for `n`, in CLDR category order, matching the
/// browser resolver for the shipped languages.
fn plural_index(lang: &str, n: i64) -> usize {
    let n = n.unsigned_abs();
    match lang {
        "pl" => {
            if n == 1 {
                0
            } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
                1
            } else {
                2
            }
        }
        "fr" => usize::from(n > 1),
        _ => usize::from(n != 1),
    }
}

fn format_text(template: &str, args: &[(String, TxtArg)], locale: &str) -> String {
    let lang = table_language(locale);
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let inner = &after[..close];
        let (name, forms) = match inner.split_once('|') {
            Some((n, f)) => (n, Some(f)),
            None => (inner, None),
        };
        match args.iter().find(|(n, _)| n == name) {
            Some((_, value)) => match forms {
                Some(forms) => {
                    let forms: Vec<&str> = forms.split('|').collect();
                    let idx = match value {
                        TxtArg::Num(n) => plural_index(lang, *n),
                        TxtArg::Text(_) | TxtArg::Txt(_) => forms.len() - 1,
                    };
                    out.push_str(forms[idx.min(forms.len() - 1)]);
                }
                None => match value {
                    TxtArg::Text(s) => out.push_str(s),
                    TxtArg::Num(n) => out.push_str(&n.to_string()),
                    TxtArg::Txt(t) => out.push_str(&t.text()),
                },
            },
            None => out.push_str(&rest[open..open + close + 2]),
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(locale: &str, t: Txt) -> String {
        let _guard = LOCALE_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        set_call_locale(locale);
        t.text()
    }

    #[test]
    fn polish_plurals_follow_cldr() {
        let t = |n: i64| resolved("pl", crate::tx!("tv.saved_detection", count = n));
        assert_eq!(t(1), "Zapisano 1 strefę detekcji.");
        assert_eq!(t(3), "Zapisano 3 strefy detekcji.");
        assert_eq!(t(5), "Zapisano 5 stref detekcji.");
        assert_eq!(t(12), "Zapisano 12 stref detekcji.");
        assert_eq!(t(22), "Zapisano 22 strefy detekcji.");
    }

    #[test]
    fn locale_falls_back_to_language_then_english() {
        assert_eq!(table_language("de-AT"), "de");
        assert_eq!(table_language("pl_PL"), "pl");
        assert_eq!(table_language("ja"), "en");
        assert_eq!(resolved("ja", Tk("tv.cancel").into()), "Cancel");
        assert_eq!(resolved("fr-CA", Tk("tv.cancel").into()), "Annuler");
    }

    #[test]
    fn keys_bind_as_i18n_and_data_as_literal() {
        let b = crate::tx!("tv.stage", index = 2usize, stage = "detect").bind();
        match b {
            BindRef::I18n { key, args } => {
                assert_eq!(key, "tv.stage");
                assert_eq!(args.len(), 2);
                assert_eq!(args[0].value, BindRef::Literal(Value::I64(2)));
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            Txt::from("cam-1").bind(),
            BindRef::Literal(Value::Text("cam-1".into()))
        );
    }

    #[test]
    fn locale_tables_share_one_key_set() {
        let en: Vec<&String> = table("en").keys().collect();
        assert!(!en.is_empty());
        for (lang, _) in TABLES {
            let keys: Vec<&String> = table(lang).keys().collect();
            assert_eq!(keys, en, "{lang} key set differs from en");
        }
    }

    /// Every key the code names exists in the tables, and every table key is
    /// used, so the tables cannot drift from the panel.
    #[test]
    fn code_and_tables_agree_on_keys() {
        let mut used = std::collections::BTreeSet::new();
        for src in [include_str!("lib.rs")] {
            let mut rest = src;
            while let Some(i) = rest.find("\"tv.") {
                let tail = &rest[i + 1..];
                let end = tail.find('"').unwrap_or(tail.len());
                used.insert(tail[..end].to_owned());
                rest = &tail[end..];
            }
        }
        let en = table("en");
        for key in &used {
            assert!(en.contains_key(key), "missing in en.json: {key}");
        }
        for key in en.keys() {
            assert!(used.contains(key), "unused table key: {key}");
        }
    }
}
