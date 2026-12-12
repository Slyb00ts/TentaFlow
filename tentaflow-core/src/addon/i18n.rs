// =============================================================================
// File: addon/i18n.rs
// Loads the translation table of an addon instance for a requested locale
// from the package it runs (`packages/<id>/<version>/i18n/<locale>.json`),
// falling back to English, so Core can put it into `PanelShell.i18n`.
// Loaded tables are cached per (instance, installed bundle hash, locale), so
// a shell sent to many tabs reads the package files once.
// Example:
//   let table = addon::i18n::addon_i18n("notes-1a2b3c4d", "pl-PL");
// =============================================================================

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;
use tentaflow_sdk_spec::protocol::ui::panel::{I18nTable, TextTable};

use super::i18n_tables::{self, FALLBACK_LOCALE, MAX_ENTRIES, MAX_TABLE_BYTES};
use crate::db::DbPool;

/// Tables the cache keeps before it starts over. A table is at most
/// [`MAX_TABLE_BYTES`] of text, and a node runs a handful of addons in a
/// handful of locales.
const MAX_CACHED_TABLES: usize = 64;

/// (instance, installed bundle hash, requested locale) -> its table. The
/// hash changes with every approved package content, so an update never
/// serves the old texts.
type TableCache = Mutex<HashMap<(String, String, String), Option<I18nTable>>>;

fn cache() -> &'static TableCache {
    static CACHE: OnceLock<TableCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Table of `addon_id` for `locale`, read through the process-wide database.
/// `None` when the instance is unknown or its package ships no usable table.
pub fn addon_i18n(addon_id: &str, locale: &str) -> Option<I18nTable> {
    addon_i18n_in(&crate::db::global_pool()?, addon_id, locale)
}

/// [`addon_i18n`] against the given database, through the table cache.
pub fn addon_i18n_in(db: &DbPool, addon_id: &str, locale: &str) -> Option<I18nTable> {
    let bundle_hash = match crate::db::repository::get_instance_installed_bundle_hash(db, addon_id)
    {
        Ok(hash) => hash,
        Err(e) => {
            tracing::warn!(addon = %addon_id, error = %e, "i18n: addon lookup failed");
            return None;
        }
    };
    let key = (addon_id.to_owned(), bundle_hash, locale.to_owned());
    if let Some(table) = cache().lock().get(&key) {
        return table.clone();
    }
    let table = load_addon_table(db, addon_id, locale);
    let mut cache = cache().lock();
    if cache.len() >= MAX_CACHED_TABLES {
        cache.clear();
    }
    cache.insert(key, table.clone());
    table
}

/// Reads the table of `addon_id` for `locale` from its package directory.
fn load_addon_table(db: &DbPool, addon_id: &str, locale: &str) -> Option<I18nTable> {
    let addon = match crate::db::repository::get_addon(db, addon_id) {
        Ok(Some(addon)) => addon,
        Ok(None) => return None,
        Err(e) => {
            tracing::warn!(addon = %addon_id, error = %e, "i18n: addon lookup failed");
            return None;
        }
    };
    let package_id = if addon.package_id.is_empty() {
        addon.addon_id.as_str()
    } else {
        addon.package_id.as_str()
    };
    let version = if addon.package_version.is_empty() {
        addon.version.as_str()
    } else {
        addon.package_version.as_str()
    };
    load_table(
        &crate::addon::bundled::package_dir(package_id, version),
        locale,
    )
}

/// Locales to try for a requested tag, most specific first: the tag itself,
/// its language subtag, then English. A tag that is not a valid locale (it
/// also names a file) is skipped, never used as a path.
fn candidates(requested: &str) -> Vec<String> {
    let requested = requested.trim().to_ascii_lowercase().replace('_', "-");
    let mut out: Vec<String> = Vec::with_capacity(3);
    let mut push = |tag: &str| {
        if i18n_tables::is_valid_locale(tag) && !out.iter().any(|t| t == tag) {
            out.push(tag.to_owned());
        }
    };
    push(&requested);
    if let Some((language, _)) = requested.split_once('-') {
        push(language);
    }
    push(FALLBACK_LOCALE);
    out
}

/// Reads and validates one table of a package; an unusable file is logged
/// and treated as absent.
fn read_table(package_dir: &Path, locale: &str) -> Option<Vec<(String, String)>> {
    let path = package_dir
        .join(i18n_tables::I18N_DIR)
        .join(format!("{locale}.json"));
    let bytes = std::fs::read(&path).ok()?;
    match i18n_tables::parse_table(&bytes) {
        Ok(entries) => Some(entries),
        Err(e) => {
            tracing::warn!(path = %path.display(), "i18n table rejected: {e}");
            None
        }
    }
}

/// The table for `locale` of the package in `package_dir`: the first locale
/// of [`candidates`] that has a valid table, with keys it lacks taken from
/// the English table. Each file is within the table limits, but the two
/// together need not be: the English keys are added only while the merged
/// table stays within [`MAX_ENTRIES`] (the spec decoder refuses a larger
/// `TextTable`, so the whole shell would be undecodable) and
/// [`MAX_TABLE_BYTES`] of keys and texts. The requested locale's own texts
/// always come first.
fn load_table(package_dir: &Path, locale: &str) -> Option<I18nTable> {
    let (chosen, mut entries) = candidates(locale)
        .into_iter()
        .find_map(|tag| read_table(package_dir, &tag).map(|entries| (tag, entries)))?;
    if chosen != FALLBACK_LOCALE {
        if let Some(fallback) = read_table(package_dir, FALLBACK_LOCALE) {
            let present: std::collections::HashSet<String> =
                entries.iter().map(|(key, _)| key.clone()).collect();
            let mut bytes: usize = entries.iter().map(|(k, t)| k.len() + t.len()).sum();
            let mut dropped = 0usize;
            for (key, text) in fallback {
                if present.contains(&key) {
                    continue;
                }
                let size = key.len() + text.len();
                if entries.len() >= MAX_ENTRIES || bytes + size > MAX_TABLE_BYTES {
                    dropped += 1;
                    continue;
                }
                bytes += size;
                entries.push((key, text));
            }
            if dropped > 0 {
                tracing::warn!(
                    package = %package_dir.display(),
                    locale = %chosen,
                    dropped,
                    "i18n: fallback texts left out to keep the merged table within its limits"
                );
            }
        }
    }
    Some(I18nTable {
        locale: chosen,
        texts: TextTable(entries),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(tables: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("i18n")).unwrap();
        for (name, content) in tables {
            std::fs::write(dir.path().join("i18n").join(name), content).unwrap();
        }
        dir
    }

    #[test]
    fn the_requested_locale_wins_and_lacking_keys_come_from_english() {
        let dir = package(&[
            ("en.json", r#"{"a.title": "Notes", "a.empty": "No notes"}"#),
            ("pl.json", r#"{"a.title": "Notatki"}"#),
        ]);
        let table = load_table(dir.path(), "pl-PL").unwrap();
        assert_eq!(table.locale, "pl");
        assert_eq!(table.texts.get("a.title"), Some("Notatki"));
        assert_eq!(table.texts.get("a.empty"), Some("No notes"));
    }

    #[test]
    fn a_locale_without_a_table_falls_back_to_english() {
        let dir = package(&[("en.json", r#"{"a.title": "Notes"}"#)]);
        let table = load_table(dir.path(), "de").unwrap();
        assert_eq!(table.locale, "en");
        assert_eq!(table.texts.get("a.title"), Some("Notes"));
        let none = tempfile::tempdir().unwrap();
        assert!(load_table(none.path(), "de").is_none());
    }

    #[test]
    fn an_invalid_table_is_skipped_for_the_next_candidate() {
        let dir = package(&[
            ("en.json", r#"{"a.title": "Notes"}"#),
            ("pl.json", r#"{"a.title": ["not", "a", "text"]}"#),
        ]);
        assert_eq!(load_table(dir.path(), "pl").unwrap().locale, "en");
    }

    /// Each file is within the limits but the merged table would not be:
    /// it is capped at the spec's entry limit and byte budget, keeping the
    /// requested locale's own texts, and it still decodes as a `TextTable`.
    #[test]
    fn the_merged_table_stays_within_the_spec_limits() {
        let table = |prefix: &str, n: usize, text: &str| -> String {
            let entries: Vec<String> = (0..n)
                .map(|i| format!(r#""{prefix}{i}": "{text}""#))
                .collect();
            format!("{{{}}}", entries.join(","))
        };
        let dir = package(&[
            ("en.json", table("en.", MAX_ENTRIES, "x").as_str()),
            ("pl.json", table("pl.", MAX_ENTRIES - 10, "y").as_str()),
        ]);
        let merged = load_table(dir.path(), "pl").unwrap();
        assert_eq!(merged.texts.0.len(), MAX_ENTRIES);
        assert_eq!(merged.texts.get("pl.0"), Some("y"));
        assert_eq!(merged.texts.get("en.9"), Some("x"));
        assert_eq!(merged.texts.get("en.10"), None);
        let bytes = minicbor::to_vec(&merged).unwrap();
        let back: I18nTable = minicbor::decode(&bytes).expect("decodable");
        assert_eq!(back.texts.0.len(), MAX_ENTRIES);

        // Few keys, long texts: the byte budget is what stops the merge.
        let long = "z".repeat(16_000);
        let dir = package(&[
            ("en.json", table("en.", 15, &long).as_str()),
            ("pl.json", table("pl.", 15, &long).as_str()),
        ]);
        let merged = load_table(dir.path(), "pl").unwrap();
        let size: usize = merged.texts.0.iter().map(|(k, t)| k.len() + t.len()).sum();
        assert!(size <= MAX_TABLE_BYTES, "{size}");
        assert_eq!(
            merged.texts.0.len(),
            16,
            "fifteen own texts and one fallback"
        );
    }

    #[test]
    fn a_requested_locale_never_becomes_a_path() {
        assert_eq!(candidates("../../etc/passwd"), vec!["en".to_owned()]);
        assert_eq!(
            candidates("pl_PL"),
            vec!["pl-pl".to_owned(), "pl".into(), "en".into()]
        );
        assert_eq!(candidates(""), vec!["en".to_owned()]);
    }

    #[test]
    fn the_table_rules_match_the_spec() {
        use tentaflow_sdk_spec::protocol::ui::bind::{is_valid_i18n_key, I18N_KEY_MAX_LEN};
        use tentaflow_sdk_spec::protocol::ui::panel::{I18N_MAX_ENTRIES, I18N_MAX_TEXT_BYTES};
        assert_eq!(i18n_tables::MAX_ENTRIES, I18N_MAX_ENTRIES);
        assert_eq!(i18n_tables::MAX_TEXT_BYTES, I18N_MAX_TEXT_BYTES);
        assert_eq!(i18n_tables::MAX_KEY_BYTES, I18N_KEY_MAX_LEN);
        let long = "k".repeat(129);
        for key in [
            "notes.list.empty",
            "A-b_9.x",
            "",
            "with space",
            "ąę",
            long.as_str(),
            "a/b",
        ] {
            assert_eq!(
                i18n_tables::is_valid_key(key),
                is_valid_i18n_key(key),
                "{key}"
            );
        }
    }

    #[test]
    fn table_shape_and_limits_are_enforced() {
        assert!(i18n_tables::parse_table(br#"{"a": "b"}"#).is_ok());
        assert!(
            i18n_tables::parse_table(br#"{"a": {"b": "c"}}"#).is_err(),
            "nested"
        );
        assert!(
            i18n_tables::parse_table(br#"["a"]"#).is_err(),
            "not an object"
        );
        assert!(
            i18n_tables::parse_table(br#"{"a": "b", "a": "c"}"#).is_err(),
            "duplicate"
        );
        assert!(i18n_tables::parse_table(br#"{"bad key": "b"}"#).is_err());
        let long_text = format!(
            r#"{{"a": "{}"}}"#,
            "x".repeat(i18n_tables::MAX_TEXT_BYTES + 1)
        );
        assert!(i18n_tables::parse_table(long_text.as_bytes()).is_err());
        let too_big = vec![b' '; i18n_tables::MAX_TABLE_BYTES + 1];
        assert!(i18n_tables::parse_table(&too_big)
            .unwrap_err()
            .contains("limit"));
        let many: Vec<String> = (0..=i18n_tables::MAX_ENTRIES)
            .map(|i| format!(r#""k{i}": "v""#))
            .collect();
        let many = format!("{{{}}}", many.join(","));
        assert!(i18n_tables::parse_table(many.as_bytes())
            .unwrap_err()
            .contains("entries"));
    }

    #[test]
    fn a_bundled_addon_missing_a_locale_fails_the_build_check() {
        let five: Vec<(String, &str)> = i18n_tables::DASHBOARD_LOCALES
            .iter()
            .map(|l| (format!("{l}.json"), r#"{"a.title": "x", "a.empty": "y"}"#))
            .collect();
        let as_refs = |tables: &[(String, &str)]| -> Vec<(String, String)> {
            tables
                .iter()
                .map(|(n, c)| (n.clone(), c.to_string()))
                .collect()
        };
        let write = |tables: Vec<(String, String)>| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("i18n")).unwrap();
            for (name, content) in tables {
                std::fs::write(dir.path().join("i18n").join(name), content).unwrap();
            }
            dir
        };

        let complete = write(as_refs(&five));
        assert_eq!(
            i18n_tables::check_bundled_tables(complete.path())
                .unwrap()
                .len(),
            5
        );

        let without_fr = write(
            as_refs(&five)
                .into_iter()
                .filter(|(n, _)| n != "fr.json")
                .collect(),
        );
        let err = i18n_tables::check_bundled_tables(without_fr.path()).unwrap_err();
        assert!(err.contains("missing: fr"), "{err}");

        let mut drifted = as_refs(&five);
        drifted[0].1 = r#"{"a.title": "x"}"#.into();
        let err = i18n_tables::check_bundled_tables(write(drifted).path()).unwrap_err();
        assert!(err.contains("de.json lacks a.empty"), "{err}");

        let mut stray = as_refs(&five);
        stray.push(("README.md".into(), "x".into()));
        assert!(i18n_tables::check_bundled_tables(write(stray).path()).is_err());

        let none = tempfile::tempdir().unwrap();
        assert!(i18n_tables::check_bundled_tables(none.path())
            .unwrap()
            .is_empty());
    }
}
