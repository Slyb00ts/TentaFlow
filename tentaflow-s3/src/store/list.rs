//! Listing with prefix, delimiter and marker over the `current` table (plan §6.4).
//!
//! Semantics shared by ListObjects V1 (`marker`) and V2 (`start-after`,
//! continuation token): the listing is the ordered sequence of entries, where
//! a key without the delimiter after the prefix is an entry of its own and all
//! keys sharing `prefix + part + delimiter` collapse into one common-prefix
//! entry sorted at that prefix. A page returns the first `max_keys` entries
//! whose sort key is greater than the marker, so the last returned sort key is
//! a complete resume point for keys and common prefixes alike.
//!
//! Cost: after a common prefix the scan jumps to the successor of that prefix
//! with one indexed query, so a page costs O(entries x log n), not O(keys
//! below the prefix).

use rusqlite::{params, Connection};

use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentRow {
    pub key: String,
    pub size: u64,
    pub etag: String,
    pub last_modified_ms: i64,
    pub storage_class: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListEntry {
    Object(CurrentRow),
    CommonPrefix(String),
}

impl ListEntry {
    pub fn sort_key(&self) -> &str {
        match self {
            Self::Object(r) => &r.key,
            Self::CommonPrefix(p) => p,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ListPage {
    pub entries: Vec<ListEntry>,
    pub truncated: bool,
    /// Sort key of the last entry when `truncated`.
    pub next_marker: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ListParams {
    pub prefix: String,
    pub delimiter: Option<String>,
    /// Exclusive resume point (V1 marker, V2 start-after or token).
    pub marker: Option<String>,
    pub max_keys: usize,
}

/// Smallest string greater than every string starting with `s`, in UTF-8
/// byte order (= code point order). `None` when no such string exists.
pub fn successor(s: &str) -> Option<String> {
    let mut chars: Vec<char> = s.chars().collect();
    while let Some(c) = chars.pop() {
        let mut u = c as u32 + 1;
        if u == 0xD800 {
            u = 0xE000; // surrogates are not scalar values
        }
        if let Some(n) = char::from_u32(u) {
            chars.push(n);
            return Some(chars.into_iter().collect());
        }
    }
    None
}

enum Cursor {
    Incl(String),
    Excl(String),
    End,
}

const FETCH_CAP: usize = 1000;
/// Rows stepped inside one common-prefix group before re-seeking past it.
const SKIP_BEFORE_SEEK: usize = 16;

pub fn list_current(conn: &Connection, p: &ListParams) -> Result<ListPage> {
    let mut page = ListPage::default();
    if p.max_keys == 0 {
        return Ok(page);
    }
    let upper = if p.prefix.is_empty() {
        None
    } else {
        successor(&p.prefix)
    };
    let delim = p.delimiter.as_deref().filter(|d| !d.is_empty());
    let mut cursor = match &p.marker {
        Some(m) if m.as_str() >= p.prefix.as_str() => Cursor::Excl(m.clone()),
        _ => Cursor::Incl(p.prefix.clone()),
    };

    // Separate statements per bound shape keep both bounds usable by the index.
    const COLS: &str = "SELECT key, size, etag, last_modified_ms, storage_class FROM current";
    let (incl_sql, excl_sql) = match &upper {
        Some(_) => (
            format!("{COLS} WHERE key >= ?1 AND key < ?2 ORDER BY key LIMIT ?3"),
            format!("{COLS} WHERE key > ?1 AND key < ?2 ORDER BY key LIMIT ?3"),
        ),
        None => (
            format!("{COLS} WHERE key >= ?1 AND ?2 IS NULL ORDER BY key LIMIT ?3"),
            format!("{COLS} WHERE key > ?1 AND ?2 IS NULL ORDER BY key LIMIT ?3"),
        ),
    };
    let mut st_incl = conn.prepare_cached(&incl_sql)?;
    let mut st_excl = conn.prepare_cached(&excl_sql)?;

    // Inside a common-prefix group the scan first steps over a few rows (cheap
    // for small groups) and re-seeks past the group once that budget is spent
    // (one indexed query instead of reading a large group).
    let mut active: Option<String> = None;
    'outer: loop {
        let want = match delim {
            Some(_) => FETCH_CAP,
            None => (p.max_keys - page.entries.len() + 1).min(FETCH_CAP),
        };
        let (st, from) = match &cursor {
            Cursor::Incl(k) => (&mut st_incl, k.clone()),
            Cursor::Excl(k) => (&mut st_excl, k.clone()),
            Cursor::End => break,
        };
        let mut rows = st.query(params![from, upper, want as i64])?;
        let mut fetched = 0usize;
        let mut skipped_in_group = 0usize;
        while let Some(r) = rows.next()? {
            fetched += 1;
            let key: String = r.get(0)?;
            if let Some(cp) = &active {
                if key.starts_with(cp.as_str()) {
                    skipped_in_group += 1;
                    if skipped_in_group >= SKIP_BEFORE_SEEK {
                        active = None;
                        continue 'outer; // cursor already points past the group
                    }
                    continue;
                }
                active = None;
            }
            let group = delim.and_then(|d| {
                key[p.prefix.len()..]
                    .find(d)
                    .map(|pos| key[..p.prefix.len() + pos + d.len()].to_string())
            });
            match group {
                Some(cp) => {
                    let by_marker = p.marker.as_deref().is_some_and(|m| cp.as_str() <= m);
                    if !by_marker {
                        if page.entries.len() == p.max_keys {
                            page.truncated = true;
                            break 'outer;
                        }
                        page.entries.push(ListEntry::CommonPrefix(cp.clone()));
                    }
                    cursor = match successor(&cp) {
                        Some(j) => Cursor::Incl(j),
                        None => Cursor::End,
                    };
                    skipped_in_group = 0;
                    active = Some(cp);
                }
                None => {
                    if page.entries.len() == p.max_keys {
                        page.truncated = true;
                        break 'outer;
                    }
                    let row = CurrentRow {
                        key,
                        size: r.get::<_, i64>(1)? as u64,
                        etag: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        last_modified_ms: r.get(3)?,
                        storage_class: r.get(4)?,
                    };
                    cursor = Cursor::Excl(row.key.clone());
                    page.entries.push(ListEntry::Object(row));
                }
            }
        }
        if fetched < want {
            break;
        }
        active = None;
    }
    if page.truncated {
        page.next_marker = page.entries.last().map(|e| e.sort_key().to_string());
    }
    Ok(page)
}

/// One row of a ListObjectVersions page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRow {
    pub key: String,
    pub seq: i64,
    pub version_id: String,
    pub is_latest: bool,
    pub is_delete_marker: bool,
    pub size: u64,
    pub etag: String,
    pub last_modified_ms: i64,
    pub storage_class: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionEntry {
    Version(VersionRow),
    CommonPrefix(String),
}

#[derive(Debug, Clone, Default)]
pub struct VersionParams {
    pub prefix: String,
    pub delimiter: Option<String>,
    /// `key-marker`: without `after_seq` every version of it is skipped.
    pub key_marker: Option<String>,
    /// From `version-id-marker`: resume with the versions of `key_marker`
    /// older than this sequence number.
    pub after_seq: Option<i64>,
    pub max_keys: usize,
}

#[derive(Debug, Clone, Default)]
pub struct VersionPage {
    pub entries: Vec<VersionEntry>,
    pub truncated: bool,
    pub next_key_marker: Option<String>,
    pub next_version_id_marker: Option<String>,
}

enum VCursor {
    Incl(String),
    Excl(String),
    /// Versions of this key older than the sequence number, then `Excl(key)`.
    Within(String, i64),
    End,
}

/// ListObjectVersions over `versions`: keys ascending, versions of a key
/// newest first; delete markers and versions alike count against
/// `max_keys`, a common prefix counts once. Same prefix, delimiter and
/// marker rules as [`list_current`], with the version marker inside a key.
pub fn list_versions(conn: &Connection, p: &VersionParams) -> Result<VersionPage> {
    let mut page = VersionPage::default();
    if p.max_keys == 0 {
        return Ok(page);
    }
    let upper = if p.prefix.is_empty() {
        None
    } else {
        successor(&p.prefix)
    };
    let delim = p.delimiter.as_deref().filter(|d| !d.is_empty());
    let mut cursor = match (&p.key_marker, p.after_seq) {
        (Some(m), Some(s)) if m.starts_with(p.prefix.as_str()) => VCursor::Within(m.clone(), s),
        (Some(m), _) if m.as_str() >= p.prefix.as_str() => VCursor::Excl(m.clone()),
        _ => VCursor::Incl(p.prefix.clone()),
    };
    const COLS: &str = "SELECT key, seq, version_id, is_latest, is_delete_marker, size, etag, \
                        last_modified_ms, storage_class FROM versions";
    let range = if upper.is_some() {
        "key < ?2"
    } else {
        "?2 IS NULL"
    };
    let mut st_incl = conn.prepare_cached(&format!(
        "{COLS} WHERE key >= ?1 AND {range} ORDER BY key, seq DESC LIMIT ?3"
    ))?;
    let mut st_excl = conn.prepare_cached(&format!(
        "{COLS} WHERE key > ?1 AND {range} ORDER BY key, seq DESC LIMIT ?3"
    ))?;
    let mut st_within = conn.prepare_cached(&format!(
        "{COLS} WHERE key = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT ?3"
    ))?;
    'outer: loop {
        let (mut rows, within_key) = match &cursor {
            VCursor::Incl(k) => (st_incl.query(params![k, upper, FETCH_CAP as i64])?, None),
            VCursor::Excl(k) => (st_excl.query(params![k, upper, FETCH_CAP as i64])?, None),
            VCursor::Within(k, s) => (
                st_within.query(params![k, s, FETCH_CAP as i64])?,
                Some(k.clone()),
            ),
            VCursor::End => break,
        };
        let mut fetched = 0usize;
        while let Some(r) = rows.next()? {
            fetched += 1;
            let key: String = r.get(0)?;
            let group = delim.and_then(|d| {
                key.get(p.prefix.len()..)
                    .and_then(|rest| rest.find(d))
                    .map(|pos| key[..p.prefix.len() + pos + d.len()].to_string())
            });
            if let Some(cp) = group {
                let by_marker = p.key_marker.as_deref().is_some_and(|m| cp.as_str() <= m);
                if !by_marker {
                    if page.entries.len() == p.max_keys {
                        page.truncated = true;
                        break 'outer;
                    }
                    page.entries.push(VersionEntry::CommonPrefix(cp.clone()));
                }
                cursor = match successor(&cp) {
                    Some(j) => VCursor::Incl(j),
                    None => VCursor::End,
                };
                continue 'outer;
            }
            if page.entries.len() == p.max_keys {
                page.truncated = true;
                break 'outer;
            }
            let row = VersionRow {
                key,
                seq: r.get(1)?,
                version_id: r.get(2)?,
                is_latest: r.get::<_, i64>(3)? != 0,
                is_delete_marker: r.get::<_, i64>(4)? != 0,
                size: r.get::<_, i64>(5)? as u64,
                etag: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                last_modified_ms: r.get(7)?,
                storage_class: r.get(8)?,
            };
            cursor = VCursor::Within(row.key.clone(), row.seq);
            page.entries.push(VersionEntry::Version(row));
        }
        if fetched < FETCH_CAP {
            // The key (or the range) is exhausted.
            cursor = match (cursor, within_key) {
                (VCursor::Within(_, _), Some(k)) | (VCursor::Within(k, _), None) => {
                    VCursor::Excl(k)
                }
                _ => break,
            };
        }
    }
    if page.truncated {
        match page.entries.last() {
            Some(VersionEntry::Version(v)) => {
                page.next_key_marker = Some(v.key.clone());
                page.next_version_id_marker = Some(v.version_id.clone());
            }
            Some(VersionEntry::CommonPrefix(cp)) => page.next_key_marker = Some(cp.clone()),
            None => {}
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::store::meta::schema;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    // Boundary characters: ASCII below '/', '/', multi-byte, the last scalar
    // before the surrogate gap, U+FFFF and the last scalar value U+10FFFF.
    const ALPHABET: &[char] = &[
        '!',
        '/',
        '0',
        'a',
        'b',
        '\u{7f}',
        'é',
        '\u{D7FF}',
        '\u{FFFF}',
        '😀',
        '\u{10FFFF}',
    ];

    fn word(rng: &mut Rng, max: usize) -> String {
        let n = 1 + rng.below(max);
        (0..n)
            .map(|_| ALPHABET[rng.below(ALPHABET.len())])
            .collect()
    }

    /// Reference: entries = keys under the prefix, collapsed to common
    /// prefixes, those with sort key <= marker dropped.
    fn model(
        keys: &BTreeSet<String>,
        p: &ListParams,
    ) -> (Vec<(String, bool)>, bool, Option<String>) {
        let d = p.delimiter.as_deref().filter(|d| !d.is_empty());
        let mut all: Vec<(String, bool)> = Vec::new();
        for k in keys.iter().filter(|k| k.starts_with(&p.prefix)) {
            let e = match d.and_then(|d| k[p.prefix.len()..].find(d).map(|i| (i, d))) {
                Some((i, d)) => (k[..p.prefix.len() + i + d.len()].to_string(), true),
                None => (k.clone(), false),
            };
            if p.marker.as_ref().is_some_and(|m| e.0 <= *m) || all.last() == Some(&e) {
                continue;
            }
            all.push(e);
        }
        let truncated = all.len() > p.max_keys;
        all.truncate(p.max_keys);
        let next = if truncated {
            all.last().map(|e| e.0.clone())
        } else {
            None
        };
        (all, truncated, next)
    }

    fn flat(page: &ListPage) -> Vec<(String, bool)> {
        page.entries
            .iter()
            .map(|e| match e {
                ListEntry::Object(r) => (r.key.clone(), false),
                ListEntry::CommonPrefix(p) => (p.clone(), true),
            })
            .collect()
    }

    /// Property test against the in-memory model: every page and the full
    /// pagination by next marker, for random keys, prefixes, delimiters,
    /// markers and page sizes.
    #[test]
    fn listing_matches_model_for_random_keys_and_parameters() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _set in 0..150 {
            let mut keys = BTreeSet::new();
            for _ in 0..rng.below(60) {
                let mut k = word(&mut rng, 3);
                for _ in 0..rng.below(3) {
                    k.push('/');
                    k.push_str(&word(&mut rng, 2));
                }
                keys.insert(k);
            }
            let mut conn = rusqlite::Connection::open_in_memory().unwrap();
            schema::migrate(&mut conn).unwrap();
            for (i, k) in keys.iter().enumerate() {
                conn.execute(
                    "INSERT INTO current (key, seq, size, etag, last_modified_ms) VALUES (?1, ?2, 1, 'e', 0)",
                    rusqlite::params![k, i as i64],
                )
                .unwrap();
            }
            let key_list: Vec<&String> = keys.iter().collect();
            for _case in 0..20 {
                let prefix = match rng.below(4) {
                    0 => String::new(),
                    1 if !key_list.is_empty() => {
                        let k: Vec<char> = key_list[rng.below(key_list.len())].chars().collect();
                        k[..rng.below(k.len() + 1)].iter().collect()
                    }
                    _ => word(&mut rng, 2),
                };
                let delimiter = match rng.below(5) {
                    0 => None,
                    1 | 2 => Some("/".to_string()),
                    3 => Some(ALPHABET[rng.below(ALPHABET.len())].to_string()),
                    _ => Some(word(&mut rng, 2)),
                };
                let marker = match rng.below(4) {
                    0 | 1 => None,
                    2 if !key_list.is_empty() => Some(key_list[rng.below(key_list.len())].clone()),
                    _ => Some(format!("{prefix}{}", word(&mut rng, 3))),
                };
                let max_keys = 1 + rng.below(6);
                let p = ListParams {
                    prefix,
                    delimiter,
                    marker,
                    max_keys,
                };

                let page = list_current(&conn, &p).unwrap();
                let (want, want_trunc, want_next) = model(&keys, &p);
                assert_eq!(flat(&page), want, "page for {p:?}");
                assert_eq!(page.truncated, want_trunc, "truncation for {p:?}");
                assert_eq!(page.next_marker, want_next, "next marker for {p:?}");

                // Full pagination through next markers equals one unbounded listing.
                let (all, _, _) = model(
                    &keys,
                    &ListParams {
                        max_keys: usize::MAX,
                        ..p.clone()
                    },
                );
                let mut got = Vec::new();
                let mut q = p.clone();
                loop {
                    let pg = list_current(&conn, &q).unwrap();
                    got.extend(flat(&pg));
                    if !pg.truncated {
                        break;
                    }
                    q.marker = pg.next_marker.clone();
                    assert!(
                        got.len() <= all.len(),
                        "pagination does not terminate for {p:?}"
                    );
                }
                assert_eq!(got, all, "pagination for {p:?}");
            }
        }
    }

    /// Reference for ListObjectVersions: every version under the prefix,
    /// keys ascending and versions newest first, grouped by the delimiter,
    /// entries at or before the (key, version) marker dropped.
    fn version_model(rows: &[(String, i64)], p: &VersionParams) -> Vec<(String, Option<i64>)> {
        let d = p.delimiter.as_deref().filter(|d| !d.is_empty());
        let mut sorted: Vec<&(String, i64)> = rows
            .iter()
            .filter(|(k, _)| k.starts_with(&p.prefix))
            .collect();
        sorted.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        let mut out: Vec<(String, Option<i64>)> = Vec::new();
        for (k, s) in sorted {
            let e = match d.and_then(|d| k[p.prefix.len()..].find(d).map(|i| (i, d))) {
                Some((i, d)) => (k[..p.prefix.len() + i + d.len()].to_string(), None),
                None => (k.clone(), Some(*s)),
            };
            let after_marker = match (&p.key_marker, &e) {
                (None, _) => true,
                (Some(m), (cp, None)) => cp > m,
                (Some(m), (k, Some(s))) => k > m || (k == m && p.after_seq.is_some_and(|a| *s < a)),
            };
            if after_marker && out.last() != Some(&e) {
                out.push(e);
            }
        }
        out
    }

    fn flat_versions(page: &VersionPage) -> Vec<(String, Option<i64>)> {
        page.entries
            .iter()
            .map(|e| match e {
                VersionEntry::Version(v) => (v.key.clone(), Some(v.seq)),
                VersionEntry::CommonPrefix(p) => (p.clone(), None),
            })
            .collect()
    }

    /// ListObjectVersions against the model: random keys with several
    /// versions each, random prefix, delimiter, (key, version) marker and
    /// page size; the first page and the full pagination by the next markers.
    #[test]
    fn version_listing_matches_model_for_random_versions_and_markers() {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        for _set in 0..120 {
            let mut keys = BTreeSet::new();
            for _ in 0..rng.below(25) {
                let mut k = word(&mut rng, 3);
                for _ in 0..rng.below(3) {
                    k.push('/');
                    k.push_str(&word(&mut rng, 2));
                }
                keys.insert(k);
            }
            let mut conn = rusqlite::Connection::open_in_memory().unwrap();
            schema::migrate(&mut conn).unwrap();
            let mut rows = Vec::new();
            let mut seq = 0i64;
            for _round in 0..3 {
                for k in &keys {
                    if rng.below(2) == 0 {
                        continue;
                    }
                    seq += 1;
                    conn.execute(
                        "INSERT INTO versions (key, seq, version_id, is_latest, is_delete_marker, size, last_modified_ms) \
                         VALUES (?1, ?2, ?3, 0, ?4, 1, 0)",
                        rusqlite::params![k, seq, format!("{seq:016x}"), (rng.below(4) == 0) as i64],
                    )
                    .unwrap();
                    rows.push((k.clone(), seq));
                }
            }
            for _case in 0..20 {
                let prefix = match rng.below(3) {
                    0 => String::new(),
                    _ => word(&mut rng, 1),
                };
                let delimiter = match rng.below(4) {
                    0 | 1 => None,
                    2 => Some("/".to_string()),
                    _ => Some(ALPHABET[rng.below(ALPHABET.len())].to_string()),
                };
                let (key_marker, after_seq) = match rng.below(4) {
                    0 | 1 => (None, None),
                    2 if !rows.is_empty() => {
                        let (k, s) = &rows[rng.below(rows.len())];
                        (Some(k.clone()), Some(*s))
                    }
                    _ => (Some(word(&mut rng, 3)), None),
                };
                let max_keys = 1 + rng.below(5);
                let p = VersionParams {
                    prefix,
                    delimiter,
                    key_marker,
                    after_seq,
                    max_keys,
                };
                let all = version_model(&rows, &p);
                let page = list_versions(&conn, &p).unwrap();
                let first: Vec<_> = all.iter().take(max_keys).cloned().collect();
                assert_eq!(flat_versions(&page), first, "page for {p:?}");
                assert_eq!(page.truncated, all.len() > max_keys, "truncation for {p:?}");

                let mut got = Vec::new();
                let mut q = p.clone();
                loop {
                    let pg = list_versions(&conn, &q).unwrap();
                    got.extend(flat_versions(&pg));
                    if !pg.truncated {
                        break;
                    }
                    q.key_marker = pg.next_key_marker.clone();
                    q.after_seq = pg
                        .next_version_id_marker
                        .as_deref()
                        .map(|v| i64::from_str_radix(&v[..16], 16).unwrap());
                    assert!(
                        got.len() <= all.len(),
                        "pagination does not terminate for {p:?}"
                    );
                }
                assert_eq!(got, all, "pagination for {p:?}");
            }
        }
    }
}
