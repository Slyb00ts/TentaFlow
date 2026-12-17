// =============================================================================
// File: addons/notes/src/links.rs
// Purpose: freshness of the links panel. Every mutation of what a note's
//          links panel shows (related notes, entities, merge suggestions,
//          analysis status) bumps the note's version in note_link_versions.
//          A panel renders the version it read and binds a "links changed"
//          notice to the state path of THAT version; the service tick sets
//          the paths of the versions below the newest one, for the readers of
//          the note only. A tab showing the newest version binds a path nobody
//          sets, so a tab that just repainted is never nagged.
//          The bump is replicated like every write of the addon database and
//          stamps the row with the clock of the node applying it; each node's
//          tick walks the rows in that order from a cursor kept in the node's
//          own state store, since what one node announced means nothing on
//          another. No write here can match zero rows on a replica.
// =============================================================================

use std::collections::BTreeSet;

use tentaflow_addon_sdk::ui_v1::{self as ui, state_path};
use tentaflow_addon_sdk::ui_v1::{PatchOp, PatchOpKind, StatePatch, UiPayload, Value as CborValue};
use tentaflow_addon_sdk::{
    directory_users, log, sql_exec, sql_query, sql_query_one, state_get, state_set, SqlValue,
    StateTier,
};

use crate::db::ListRead;

/// Notes whose readers one tick notifies; the rest wait for the next tick.
const NOTICES_PER_TICK: usize = 32;
/// Versions one notice marks at most. A tab further behind was already
/// marked by an earlier notice, since it rendered before that one ran.
const STALE_KEYS_MAX: i64 = 32;
/// Wall clock in ms of the node running the statement, evaluated by SQLite
/// so a replicated bump is stamped when THIS node applies it.
macro_rules! now_ms_sql {
    () => {
        "CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)"
    };
}
/// Changes younger than this are left for the next tick: a bump stamped just
/// before a tick's read may commit just after it, and the cursor must not
/// pass it unseen.
const COMMIT_GRACE_MS: i64 = 1_000;
/// Node-local state key of the announcement cursor.
const CURSOR_KEY: &str = "links.notice_cursor";
/// Root of the per-note "links changed" flags in the panel state.
const STALE_ROOT: &str = "links.stale";

/// State path a links panel rendered at `version` binds its notice to.
/// Note ids hold no `.`, so the dotted form splits into exactly four keys.
pub fn stale_path(note_id: &str, version: i64) -> String {
    format!("{STALE_ROOT}.{note_id}.v{version}")
}

/// Versions a notice for `version` marks stale: every version below it a tab
/// may still show, newest `STALE_KEYS_MAX` only. Setting a flag twice is
/// harmless, so a notice never needs to know what an earlier one marked.
/// Pure - unit-tested.
pub fn stale_versions(version: i64) -> std::ops::Range<i64> {
    (version - STALE_KEYS_MAX).max(0)..version.max(0)
}

/// Statement bumping the link version of one note. An upsert on the primary
/// key, so its replay on a peer always lands. Pure - tested on SQLite.
fn bump_stmt(note_id: &str) -> (&'static str, Vec<SqlValue>) {
    (
        concat!(
            "INSERT INTO note_link_versions (note_id, version, changed_at_ms) VALUES (?, 1, ",
            now_ms_sql!(),
            ") ON CONFLICT(note_id) DO UPDATE SET version = version + 1, changed_at_ms = ",
            now_ms_sql!()
        ),
        vec![SqlValue::String(note_id.to_string())],
    )
}

/// Marks what the links panels of `note_ids` show as changed. A failed bump
/// only costs the notice (the data itself is already written), so it is
/// logged, not returned.
pub fn bump(note_ids: &[String]) {
    let unique: BTreeSet<&str> = note_ids
        .iter()
        .map(String::as_str)
        .filter(|id| !id.is_empty())
        .collect();
    for note_id in unique {
        let (sql, params) = bump_stmt(note_id);
        if let Err(e) = sql_exec(sql, &params) {
            log::warn(&format!(
                "notes: link version bump of '{note_id}' failed: {e}"
            ));
        }
    }
}

/// Current link version of a note: at most one row (none before its first
/// change). Read in the same statement as the panel data, so a change
/// committed after it marks the panel stale instead of leaving it behind
/// unmarked. Pure - tested on SQLite.
pub fn version_list(note_id: &str) -> ListRead {
    ListRead {
        sql: "SELECT 1 AS rn, version FROM note_link_versions WHERE note_id = ?".into(),
        params: vec![SqlValue::String(note_id.to_string())],
        columns: 1,
    }
}

/// Notes linked to or from `note_id`, whatever the link kind: the notes whose
/// related list shows `note_id` (or is shown by it). Pure - tested on SQLite.
fn neighbours_stmt(note_id: &str) -> (&'static str, Vec<SqlValue>) {
    (
        "SELECT dst_note_id FROM note_links WHERE src_note_id = ? \
         UNION SELECT src_note_id FROM note_links WHERE dst_note_id = ? \
         ORDER BY 1",
        vec![
            SqlValue::String(note_id.to_string()),
            SqlValue::String(note_id.to_string()),
        ],
    )
}

pub fn neighbours(note_id: &str) -> Vec<String> {
    let (sql, params) = neighbours_stmt(note_id);
    column_strings(sql_query(sql, &params))
}

/// Notes mentioning any of `entity_ids` directly or through an alias: the
/// notes whose entity chips and merge cards a merge decision changes. Pure -
/// tested on SQLite.
fn entity_notes_stmt(entity_ids: &[String]) -> (String, Vec<SqlValue>) {
    let ph = vec!["?"; entity_ids.len()].join(", ");
    let sql = format!(
        "SELECT DISTINCT ne.note_id FROM note_entities ne \
         JOIN entities e ON e.id = ne.entity_id \
         WHERE e.id IN ({ph}) OR e.canonical_id IN ({ph}) ORDER BY 1"
    );
    let params = entity_ids
        .iter()
        .chain(entity_ids.iter())
        .map(|id| SqlValue::String(id.clone()))
        .collect();
    (sql, params)
}

pub fn notes_with_entities(entity_ids: &[String]) -> Vec<String> {
    if entity_ids.is_empty() {
        return Vec::new();
    }
    let (sql, params) = entity_notes_stmt(entity_ids);
    column_strings(sql_query(&sql, &params))
}

fn column_strings<E: std::fmt::Display>(
    rows: Result<Vec<tentaflow_addon_sdk::SqlRow>, E>,
) -> Vec<String> {
    match rows {
        Ok(rows) => rows
            .iter()
            .filter_map(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
            .collect(),
        Err(e) => {
            log::warn(&format!("notes: link neighbours read failed: {e}"));
            Vec::new()
        }
    }
}

/// One note whose links changed after the cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingNotice {
    pub note_id: String,
    pub version: i64,
    pub changed_at_ms: i64,
    pub owner: Option<String>,
}

/// Position of the last announced change: (changed_at_ms, note_id).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cursor {
    pub changed_at_ms: i64,
    pub note_id: String,
}

impl Cursor {
    /// `<ms> <note_id>`; note ids hold no space. Pure - unit-tested.
    fn encode(&self) -> String {
        format!("{} {}", self.changed_at_ms, self.note_id)
    }

    fn decode(raw: &[u8]) -> Option<Cursor> {
        let text = std::str::from_utf8(raw).ok()?;
        let (ms, id) = text.split_once(' ')?;
        Some(Cursor {
            changed_at_ms: ms.parse().ok()?,
            note_id: id.to_string(),
        })
    }
}

/// Changes after `cursor` and older than the commit grace, in the order this
/// node applied them, with the note's owner (None for a note that is gone -
/// its readers are unknown, so it is only passed). Pure - tested on SQLite.
fn pending_stmt(cursor: &Cursor, limit: usize) -> (&'static str, Vec<SqlValue>) {
    (
        concat!(
            "SELECT v.note_id, v.version, v.changed_at_ms, n.owner_user_id \
             FROM note_link_versions v LEFT JOIN notes n ON n.id = v.note_id \
             WHERE v.changed_at_ms < ",
            now_ms_sql!(),
            " - ? AND (v.changed_at_ms > ? OR (v.changed_at_ms = ? AND v.note_id > ?)) \
             ORDER BY v.changed_at_ms, v.note_id LIMIT ?"
        ),
        vec![
            SqlValue::I64(COMMIT_GRACE_MS),
            SqlValue::I64(cursor.changed_at_ms),
            SqlValue::I64(cursor.changed_at_ms),
            SqlValue::String(cursor.note_id.clone()),
            SqlValue::I64(limit as i64),
        ],
    )
}

/// Cursor of a node without one (fresh process): the present. Panels open
/// before a restart reopened against fresh data, so nothing older is owed.
fn start_cursor() -> Option<Cursor> {
    let row = sql_query_one(
        concat!("SELECT ", now_ms_sql!(), " - ?"),
        &[SqlValue::I64(COMMIT_GRACE_MS)],
    )
    .ok()
    .flatten()?;
    Some(Cursor {
        changed_at_ms: row.first().and_then(|v| v.as_i64())?,
        note_id: String::new(),
    })
}

fn load_cursor() -> Option<Cursor> {
    match state_get(CURSOR_KEY) {
        Ok(Some(raw)) => Cursor::decode(&raw).or_else(|| {
            let cursor = start_cursor()?;
            store_cursor(&cursor);
            Some(cursor)
        }),
        Ok(None) => {
            let cursor = start_cursor()?;
            store_cursor(&cursor);
            None
        }
        Err(e) => {
            log::warn(&format!("notes: link notice cursor read failed: {e:?}"));
            None
        }
    }
}

fn store_cursor(cursor: &Cursor) {
    if let Err(e) = state_set(CURSOR_KEY, cursor.encode().as_bytes(), StateTier::Ephemeral) {
        log::warn(&format!("notes: link notice cursor not stored: {e:?}"));
    }
}

/// Shares of the notes in `note_ids`: (note_id, subject_type, subject_id).
pub(crate) fn shares_stmt(note_ids: &[String]) -> (String, Vec<SqlValue>) {
    let ph = vec!["?"; note_ids.len()].join(", ");
    (
        format!(
            "SELECT note_id, subject_type, subject_id FROM note_shares \
             WHERE note_id IN ({ph}) AND revoked = 0 ORDER BY note_id, subject_type, subject_id"
        ),
        note_ids
            .iter()
            .map(|id| SqlValue::String(id.clone()))
            .collect(),
    )
}

/// A directory user as the audience computation needs it.
#[derive(Debug, Clone)]
pub struct Reader {
    pub id: String,
    pub groups: Vec<String>,
}

/// Users who may read a note: its owner, users it is shared with, members of
/// groups it is shared with and, with an org share, every active user. The
/// same rule as `db::acl_read_clause`, evaluated over the directory. Pure -
/// unit-tested.
pub fn readers_of(owner: &str, shares: &[(String, String)], directory: &[Reader]) -> Vec<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    if !owner.is_empty() {
        out.insert(owner.to_string());
    }
    let org = shares.iter().any(|(kind, _)| kind == "org");
    for user in directory {
        let shared = org
            || shares.iter().any(|(kind, subject)| match kind.as_str() {
                "user" => subject == &user.id,
                "group" => user.groups.iter().any(|g| g == subject),
                _ => false,
            });
        if shared {
            out.insert(user.id.clone());
        }
    }
    out.into_iter().collect()
}

/// Service tick: tells the readers' open Notes panels which links panels are
/// out of date. Each note gets its own message, sent to its readers only, so
/// no user learns the id of a note they cannot open. An idle tick costs one
/// state read and one indexed query.
pub fn announce_pending() {
    let Some(cursor) = load_cursor() else {
        return;
    };
    let (sql, params) = pending_stmt(&cursor, NOTICES_PER_TICK);
    let rows = match sql_query(sql, &params) {
        Ok(rows) => rows,
        Err(e) => {
            log::warn(&format!("notes: link notice read failed: {e}"));
            return;
        }
    };
    if rows.is_empty() {
        return;
    }
    let pending: Vec<PendingNotice> = rows
        .iter()
        .filter_map(|r| {
            Some(PendingNotice {
                note_id: r.first().and_then(|v| v.as_str())?.to_string(),
                version: r.get(1).and_then(|v| v.as_i64()).unwrap_or(0),
                changed_at_ms: r.get(2).and_then(|v| v.as_i64())?,
                owner: r.get(3).and_then(|v| v.as_str()).map(str::to_string),
            })
        })
        .collect();

    let live: Vec<String> = pending
        .iter()
        .filter(|p| p.owner.is_some())
        .map(|p| p.note_id.clone())
        .collect();
    let shares: Vec<(String, String, String)> = if live.is_empty() {
        Vec::new()
    } else {
        let (sql, params) = shares_stmt(&live);
        match sql_query(&sql, &params) {
            Ok(rows) => rows
                .iter()
                .filter_map(|r| {
                    Some((
                        r.first().and_then(|v| v.as_str())?.to_string(),
                        r.get(1).and_then(|v| v.as_str())?.to_string(),
                        r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    ))
                })
                .collect(),
            Err(e) => {
                // Without the shares the audience would be the owner alone;
                // the cursor stays put and the next tick retries.
                log::warn(&format!("notes: link notice shares read failed: {e}"));
                return;
            }
        }
    };
    let directory: Vec<Reader> = if shares.is_empty() {
        Vec::new()
    } else {
        match directory_users() {
            Ok(users) => users
                .into_iter()
                .filter(|u| u.is_active)
                .map(|u| Reader {
                    id: u.id,
                    groups: u.groups,
                })
                .collect(),
            Err(e) => {
                log::warn(&format!("notes: link notice directory read failed: {e}"));
                return;
            }
        }
    };

    for notice in &pending {
        if let Some(owner) = &notice.owner {
            let note_shares: Vec<(String, String)> = shares
                .iter()
                .filter(|(id, _, _)| id == &notice.note_id)
                .map(|(_, kind, subject)| (kind.clone(), subject.clone()))
                .collect();
            let audience = readers_of(owner, &note_shares, &directory);
            send_notice(notice, &audience);
        }
    }
    if let Some(last) = pending.last() {
        store_cursor(&Cursor {
            changed_at_ms: last.changed_at_ms,
            note_id: last.note_id.clone(),
        });
    }
}

/// Sends the stale flags of one note to its readers' open panels, at most
/// `RENDER_AUDIENCE_MAX` users per message. Core puts each tab's own epoch on
/// a background message, hence the 0 here.
fn send_notice(notice: &PendingNotice, audience: &[String]) {
    let ops: Vec<PatchOp> = stale_versions(notice.version)
        .map(|v| PatchOp {
            path: state_path(&stale_path(&notice.note_id, v)),
            op: PatchOpKind::Set {
                value: CborValue::Bool(true),
            },
        })
        .collect();
    if ops.is_empty() || audience.is_empty() {
        return;
    }
    let payload = UiPayload::StatePatch(StatePatch {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: 0,
        base_revision: 0,
        new_revision: 0,
        ops,
    });
    for chunk in audience.chunks(ui::RENDER_AUDIENCE_MAX) {
        let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
        if let Err(e) = ui::render_to(&payload, &ids) {
            log::warn(&format!(
                "notes: link notice of '{}' not delivered: {e}",
                notice.note_id
            ));
        }
    }
}

// =============================================================================
// Tests - pure helpers and the statements on a real Notes database
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn migrated() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "sql"))
            .collect();
        files.sort();
        for f in files {
            conn.execute_batch(&std::fs::read_to_string(f).unwrap())
                .unwrap();
        }
        conn
    }

    fn bind(params: &[SqlValue]) -> Vec<rusqlite::types::Value> {
        params
            .iter()
            .map(|v| match v {
                SqlValue::String(s) => rusqlite::types::Value::Text(s.clone()),
                SqlValue::I64(i) => rusqlite::types::Value::Integer(*i),
                other => panic!("unexpected param {other:?}"),
            })
            .collect()
    }

    fn exec(conn: &rusqlite::Connection, (sql, params): (&str, Vec<SqlValue>)) -> usize {
        conn.execute(sql, rusqlite::params_from_iter(bind(&params)))
            .unwrap()
    }

    fn strings(conn: &rusqlite::Connection, sql: &str, params: &[SqlValue]) -> Vec<String> {
        conn.prepare(sql)
            .unwrap()
            .query_map(rusqlite::params_from_iter(bind(params)), |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    fn pending(
        conn: &rusqlite::Connection,
        ms: i64,
        id: &str,
    ) -> Vec<(String, i64, i64, Option<String>)> {
        let cursor = Cursor {
            changed_at_ms: ms,
            note_id: id.into(),
        };
        let (sql, params) = pending_stmt(&cursor, 10);
        conn.prepare(sql)
            .unwrap()
            .query_map(rusqlite::params_from_iter(bind(&params)), |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    fn set_changed(conn: &rusqlite::Connection, note_id: &str, ms: i64) {
        conn.execute(
            "UPDATE note_link_versions SET changed_at_ms = ?1 WHERE note_id = ?2",
            rusqlite::params![ms, note_id],
        )
        .unwrap();
    }

    /// A bump always lands (also as a replayed write on a node that never
    /// saw the row) and stamps the applying node's clock; the tick walks the
    /// changes from its cursor in that order, skips the ones too young to be
    /// surely committed, and sees a later bump of an announced note again.
    #[test]
    fn changes_are_walked_in_applied_order_from_the_cursor() {
        let conn = migrated();
        conn.execute_batch(
            "INSERT INTO notes (id, org_id, owner_user_id, created_at, updated_at) \
             VALUES ('a', 'o', 'u1', 1, 1)",
        )
        .unwrap();
        assert_eq!(exec(&conn, bump_stmt("a")), 1);
        assert_eq!(exec(&conn, bump_stmt("a")), 1);
        assert_eq!(exec(&conn, bump_stmt("gone")), 1);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let stamped: i64 = conn
            .query_row(
                "SELECT changed_at_ms FROM note_link_versions WHERE note_id = 'a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            (stamped - now_ms).abs() < 5_000,
            "stamped {stamped}, now {now_ms}"
        );
        assert!(
            pending(&conn, 0, "").is_empty(),
            "fresh changes wait out the grace"
        );

        set_changed(&conn, "a", 1_000);
        set_changed(&conn, "gone", 1_000);
        assert_eq!(
            pending(&conn, 0, ""),
            vec![
                ("a".to_string(), 2, 1_000, Some("u1".to_string())),
                ("gone".to_string(), 1, 1_000, None),
            ]
        );
        assert_eq!(
            pending(&conn, 1_000, "a"),
            vec![("gone".to_string(), 1, 1_000, None)]
        );
        assert!(pending(&conn, 1_000, "gone").is_empty());

        exec(&conn, bump_stmt("a"));
        set_changed(&conn, "a", 2_000);
        assert_eq!(
            pending(&conn, 1_000, "gone"),
            vec![("a".to_string(), 3, 2_000, Some("u1".to_string()))]
        );
    }

    /// A merge touches notes mentioning the merged entity itself and notes
    /// mentioning an alias already pointing at the survivor.
    #[test]
    fn entity_notes_follow_aliases() {
        let conn = migrated();
        conn.execute_batch(
            "INSERT INTO entities (id, org_scope, name, entity_type, canonical_id) VALUES
               ('e1', 'o', 'Acme', 'company', NULL),
               ('e2', 'o', 'ACME SA', 'company', 'e1'),
               ('e3', 'o', 'Other', 'company', NULL);
             INSERT INTO note_entities (note_id, entity_id, count) VALUES
               ('n1', 'e1', 1), ('n2', 'e2', 1), ('n3', 'e3', 1);",
        )
        .unwrap();
        let (sql, params) = entity_notes_stmt(&["e1".to_string()]);
        assert_eq!(strings(&conn, &sql, &params), vec!["n1", "n2"]);
    }

    #[test]
    fn stale_versions_cover_older_renders_and_stay_bounded() {
        assert_eq!(stale_versions(1), 0..1);
        assert_eq!(stale_versions(5), 0..5);
        assert!(stale_versions(0).is_empty());
        assert_eq!(stale_versions(100), 68..100);
        assert_eq!(stale_path("note_1_2", 7), "links.stale.note_1_2.v7");
    }

    #[test]
    fn readers_follow_the_acl_rule() {
        let directory = vec![
            Reader {
                id: "u1".into(),
                groups: vec![],
            },
            Reader {
                id: "u2".into(),
                groups: vec!["g1".into()],
            },
            Reader {
                id: "u3".into(),
                groups: vec!["g2".into()],
            },
        ];
        assert_eq!(readers_of("u1", &[], &directory), vec!["u1"]);
        let user_share = vec![("user".to_string(), "u3".to_string())];
        assert_eq!(readers_of("u1", &user_share, &directory), vec!["u1", "u3"]);
        let group_share = vec![("group".to_string(), "g1".to_string())];
        assert_eq!(readers_of("u1", &group_share, &directory), vec!["u1", "u2"]);
        let org_share = vec![("org".to_string(), String::new())];
        assert_eq!(
            readers_of("u9", &org_share, &directory),
            vec!["u1", "u2", "u3", "u9"]
        );
    }
}
