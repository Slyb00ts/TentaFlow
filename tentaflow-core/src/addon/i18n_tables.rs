// =============================================================================
// File: addon/i18n_tables.rs
// Shape rules of the translation tables an addon package ships under
// `i18n/<locale>.json`, and the build check of bundled addons (all dashboard
// locales present, one key set). Shared verbatim with `build.rs` through
// `#[path]`, so it depends on std and serde_json only.
// Example:
//   let entries = i18n_tables::parse_table(&bytes)?;          // Vec<(key, text)>
//   let files = i18n_tables::check_bundled_tables(addon_dir)?; // build.rs
// =============================================================================

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::path::Path;

use serde::de::{Deserializer, MapAccess, Visitor};

/// Directory of the tables inside an addon package.
pub const I18N_DIR: &str = "i18n";

/// Locales of the dashboard (`www/i18n/*.json`). A bundled addon that ships
/// translations ships all of them.
// Used by build.rs's bundle check (and the tests here), not by Core.
#[cfg_attr(not(test), allow(dead_code))]
pub const DASHBOARD_LOCALES: [&str; 5] = ["de", "en", "es", "fr", "pl"];

/// Locale Core falls back to when the requested one has no table, and whose
/// texts fill the keys a partial table lacks.
pub const FALLBACK_LOCALE: &str = "en";

/// Size of one table file. The table travels inside the `PanelShell`, which
/// must fit one binary WebSocket frame (1 MiB) next to the component tree.
pub const MAX_TABLE_BYTES: usize = 256 * 1024;

/// Entries of one table (spec `I18N_MAX_ENTRIES`).
pub const MAX_ENTRIES: usize = 4096;

/// Bytes of one translated text (spec `I18N_MAX_TEXT_BYTES`).
pub const MAX_TEXT_BYTES: usize = 16_384;

/// Bytes of one key (spec `I18N_KEY_MAX_LEN`).
pub const MAX_KEY_BYTES: usize = 128;

/// Bytes of a locale tag (BCP 47 practical maximum).
pub const MAX_LOCALE_BYTES: usize = 35;

/// A key is a dotted identifier: ASCII letters, digits, `_`, `-`, `.`,
/// 1..=128 bytes (the same rule as spec `is_valid_i18n_key`).
pub fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_BYTES
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// A table locale is a lower-case BCP 47 tag (`pl`, `pt-br`): subtags of
/// 1..=8 ASCII lower-case letters or digits joined by single hyphens. Being
/// strict here is what makes the tag safe as a file name.
pub fn is_valid_locale(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= MAX_LOCALE_BYTES
        && tag.split('-').all(|sub| {
            (1..=8).contains(&sub.len())
                && sub
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// The locale a table file is for (`pl.json` -> `pl`), when the name is one.
pub fn locale_of_file(name: &str) -> Option<&str> {
    name.strip_suffix(".json")
        .filter(|tag| is_valid_locale(tag))
}

/// Entries of a table in file order, each key once.
struct Entries(Vec<(String, String)>);

impl<'de> serde::Deserialize<'de> for Entries {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntriesVisitor;
        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = Entries;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a flat JSON object of key -> text strings")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Entries, A::Error> {
                let mut seen = HashSet::new();
                let mut entries = Vec::new();
                while let Some((key, text)) = map.next_entry::<String, String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(serde::de::Error::custom(format!(
                            "key '{key}' appears twice"
                        )));
                    }
                    entries.push((key, text));
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(EntriesVisitor)
    }
}

/// Parses and validates one table: a flat JSON object of string keys to
/// string texts, at most [`MAX_TABLE_BYTES`], [`MAX_ENTRIES`] entries, valid
/// unique keys and texts of at most [`MAX_TEXT_BYTES`].
pub fn parse_table(bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
    if bytes.len() > MAX_TABLE_BYTES {
        return Err(format!(
            "table has {} bytes, the limit is {MAX_TABLE_BYTES}",
            bytes.len()
        ));
    }
    let Entries(entries) =
        serde_json::from_slice(bytes).map_err(|e| format!("not a table of texts: {e}"))?;
    if entries.len() > MAX_ENTRIES {
        return Err(format!(
            "table has {} entries, the limit is {MAX_ENTRIES}",
            entries.len()
        ));
    }
    for (key, text) in &entries {
        if !is_valid_key(key) {
            return Err(format!(
                "key '{key}' is not 1..={MAX_KEY_BYTES} bytes of [A-Za-z0-9_.-]"
            ));
        }
        if text.len() > MAX_TEXT_BYTES {
            return Err(format!(
                "text of '{key}' has {} bytes, the limit is {MAX_TEXT_BYTES}",
                text.len()
            ));
        }
    }
    Ok(entries)
}

/// The tables of a package directory's `i18n/`: `(locale, file name, raw
/// content)` sorted by locale. Every entry must be a valid table file; a
/// missing directory is no tables. The bundle check of `build.rs` and the
/// install of every addon package run this same check.
pub fn read_tables(package_dir: &Path) -> Result<Vec<(String, String, String)>, String> {
    let dir = package_dir.join(I18N_DIR);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let listing = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut tables = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(locale) = locale_of_file(&name) else {
            return Err(format!(
                "{I18N_DIR}/{name}: expected <locale>.json with a lower-case BCP 47 tag"
            ));
        };
        let locale = locale.to_owned();
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            return Err(format!("{I18N_DIR}/{name}: not a regular file"));
        }
        let content =
            std::fs::read_to_string(entry.path()).map_err(|e| format!("{I18N_DIR}/{name}: {e}"))?;
        parse_table(content.as_bytes()).map_err(|e| format!("{I18N_DIR}/{name}: {e}"))?;
        tables.push((locale, name, content));
    }
    tables.sort();
    Ok(tables)
}

/// Build check of a bundled addon's tables: none at all, or one for every
/// dashboard locale, all valid and all with the same key set. Returns the
/// `(file name, content)` pairs to bundle.
// Used by build.rs's bundle check (and the tests here), not by Core.
#[cfg_attr(not(test), allow(dead_code))]
pub fn check_bundled_tables(addon_dir: &Path) -> Result<Vec<(String, String)>, String> {
    let tables = read_tables(addon_dir)?;
    if tables.is_empty() {
        return Ok(Vec::new());
    }
    let missing: Vec<&str> = DASHBOARD_LOCALES
        .iter()
        .copied()
        .filter(|locale| !tables.iter().any(|(l, _, _)| l == locale))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "a bundled addon that ships translations ships all of {}; missing: {}",
            DASHBOARD_LOCALES.join(", "),
            missing.join(", ")
        ));
    }
    let key_set = |content: &str| -> BTreeSet<String> {
        parse_table(content.as_bytes())
            .map(|entries| entries.into_iter().map(|(key, _)| key).collect())
            .unwrap_or_default()
    };
    let (_, _, reference) = tables
        .iter()
        .find(|(locale, _, _)| locale == FALLBACK_LOCALE)
        .ok_or_else(|| format!("missing {FALLBACK_LOCALE}.json"))?;
    let reference = key_set(reference);
    let mut problems = Vec::new();
    for (locale, _, content) in &tables {
        let keys = key_set(content);
        let lacking: Vec<&str> = reference.difference(&keys).map(String::as_str).collect();
        let extra: Vec<&str> = keys.difference(&reference).map(String::as_str).collect();
        if !lacking.is_empty() {
            problems.push(format!("{locale}.json lacks {}", lacking.join(", ")));
        }
        if !extra.is_empty() {
            problems.push(format!(
                "{locale}.json has keys {FALLBACK_LOCALE}.json lacks: {}",
                extra.join(", ")
            ));
        }
    }
    if !problems.is_empty() {
        return Err(format!("translation keys differ: {}", problems.join("; ")));
    }
    Ok(tables
        .into_iter()
        .map(|(_, name, content)| (name, content))
        .collect())
}
