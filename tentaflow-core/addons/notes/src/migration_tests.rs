// =============================================================================
// File: addons/notes/src/migration_tests.rs
// Purpose: migrations 006 and 007 on realistic data. Two replicas holding
//          the same 2000 notes, written in different physical order, must end
//          with byte-identical notes, tags and word-search index (FTS shadow
//          tables included): the backfill uses no clock, no randomness and
//          orders by note id. 007 fills the node-local note_view from the
//          notes without moving the clock or rewriting the index.
// Example: cargo test -p tentaflow-addon-notes --release migration_tests -- --ignored --nocapture
// =============================================================================

use rusqlite::types::Value;
use rusqlite::Connection;

use crate::testdb;

const WORDS: &[&str] = &[
    "umowa",
    "umowy",
    "Łódź",
    "łączność",
    "żółw",
    "źdźbło",
    "spotkanie",
    "budżet",
    "projekt",
    "Kraków",
    "faktura",
    "termin",
    "#praca",
    "#dom/remont",
    "[[Plan 2027]]",
    "kod",
    "Straße",
    "Øresund",
    "wniosek",
    "zażółć",
    "gęślą",
    "jaźń",
];

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize
    }
}

struct Seed {
    id: String,
    owner: String,
    title: String,
    content: String,
    updated_at: i64,
    deleted_at: Option<i64>,
    tags: Vec<String>,
    share: Option<(String, String)>,
}

fn corpus(n: usize, words_per_note: usize) -> Vec<Seed> {
    let mut rng = Lcg(42);
    (0..n)
        .map(|i| {
            let mut text = |count: usize| {
                (0..count)
                    .map(|_| WORDS[rng.next() % WORDS.len()])
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let title = text(3);
            let content = text(words_per_note);
            let tags: Vec<String> = (0..rng.next() % 4)
                .map(|k| ["praca", "dom rodzina", "Pilne", "q1"][(i + k) % 4].to_string())
                .collect();
            Seed {
                id: format!("note_{i:05}"),
                owner: format!("u{}", rng.next() % 7),
                title,
                content,
                updated_at: 1_700_000_000 + (rng.next() % 1_000_000) as i64,
                deleted_at: rng.next().is_multiple_of(10).then_some(1_700_500_000),
                tags,
                share: rng
                    .next()
                    .is_multiple_of(5)
                    .then(|| ("user".to_string(), "u9".to_string())),
            }
        })
        .collect()
}

/// A pre-N3 database holding `seeds`, written in the given order.
fn seed_db(conn: &Connection, seeds: &[&Seed]) {
    testdb::migrate(conn, None, Some("006"));
    let tx = conn.unchecked_transaction().unwrap();
    for s in seeds {
        tx.execute(
            "INSERT INTO notes (id, org_id, owner_user_id, title, content, created_at, updated_at, deleted_at) \
             VALUES (?1, 'org', ?2, ?3, ?4, 1, ?5, ?6)",
            rusqlite::params![s.id, s.owner, s.title, s.content, s.updated_at, s.deleted_at],
        )
        .unwrap();
        for t in s.tags.iter().rev() {
            tx.execute(
                "INSERT OR IGNORE INTO note_tags (note_id, tag) VALUES (?1, ?2)",
                rusqlite::params![s.id, t],
            )
            .unwrap();
        }
        if let Some((kind, subject)) = &s.share {
            tx.execute(
                "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at) \
                 VALUES (?1, ?2, ?3, 'read', ?4, 1)",
                rusqlite::params![s.id, kind, subject, s.owner],
            )
            .unwrap();
        }
    }
    tx.commit().unwrap();
}

/// Every row of `sql` rendered column by column.
fn dump(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let cols = stmt.column_count();
    stmt.query_map([], |r| {
        Ok((0..cols)
            .map(|i| format!("{:?}", r.get::<_, Value>(i).unwrap()))
            .collect::<Vec<_>>()
            .join("|"))
    })
    .unwrap()
    .map(|r| r.unwrap())
    .collect()
}

const COMPARED: &[(&str, &str)] = &[
    ("notes", "SELECT * FROM notes ORDER BY id"),
    ("note_tags", "SELECT * FROM note_tags ORDER BY note_id, tag"),
    ("note_fts", "SELECT rowid, * FROM note_fts ORDER BY rowid"),
    ("note_fts_data", "SELECT * FROM note_fts_data ORDER BY id"),
    (
        "note_fts_idx",
        "SELECT * FROM note_fts_idx ORDER BY segid, term",
    ),
    (
        "note_fts_content",
        "SELECT * FROM note_fts_content ORDER BY id",
    ),
    (
        "note_fts_docsize",
        "SELECT * FROM note_fts_docsize ORDER BY id",
    ),
    (
        "note_fts_config",
        "SELECT * FROM note_fts_config ORDER BY k",
    ),
    ("note_fts_keys", "SELECT * FROM note_fts_keys ORDER BY id"),
    ("note_feed_clock", "SELECT * FROM note_feed_clock"),
    (
        "note_feed_marks",
        "SELECT * FROM note_feed_marks ORDER BY name",
    ),
];

/// Two replicas with the same notes in opposite physical order migrate to
/// identical bytes; a second migration of the same input reproduces them.
#[test]
fn migration_006_is_deterministic_across_replicas() {
    let seeds = corpus(2000, 40);
    let forward: Vec<&Seed> = seeds.iter().collect();
    let backward: Vec<&Seed> = seeds.iter().rev().collect();
    let dbs: Vec<Connection> = [&forward, &backward, &forward]
        .iter()
        .map(|order| {
            let conn = Connection::open_in_memory().unwrap();
            seed_db(&conn, order);
            testdb::migrate(&conn, Some("006"), None);
            conn
        })
        .collect();
    for (table, sql) in COMPARED {
        let a = dump(&dbs[0], sql);
        assert!(!a.is_empty(), "{table} is empty");
        assert_eq!(a, dump(&dbs[1], sql), "{table} differs between replicas");
        assert_eq!(a, dump(&dbs[2], sql), "{table} differs between runs");
    }
    let alive = seeds.iter().filter(|s| s.deleted_at.is_none()).count() as i64;
    let conn = &dbs[0];
    assert_eq!(
        testdb::scalar_i64(conn, "SELECT COUNT(*) FROM note_fts"),
        alive
    );
    assert_eq!(
        testdb::scalar_i64(conn, "SELECT seq FROM note_feed_clock"),
        2000
    );
    // Old tags moved into props_json; trashed notes kept their place.
    let props = testdb::strings(conn, "SELECT props_json FROM notes WHERE id = 'note_00003'");
    let seed = &seeds[3];
    let mut tags = seed.tags.clone();
    tags.sort();
    tags.dedup();
    let expected = if tags.is_empty() {
        "{}".to_string()
    } else {
        serde_json::json!({ "tags": tags }).to_string()
    };
    assert_eq!(props, vec![expected]);
    // Transliterated search works on migrated notes at once.
    let hits = testdb::scalar_i64(
        conn,
        "SELECT COUNT(*) FROM note_fts WHERE note_fts MATCH '\"lodz\"*'",
    );
    let expected_hits = seeds
        .iter()
        .filter(|s| {
            s.deleted_at.is_none() && (s.title.contains("Łódź") || s.content.contains("Łódź"))
        })
        .count() as i64;
    assert_eq!(hits, expected_hits);
    // After the migration the tick indexes every note once: tags of the
    // text join the explicit ones.
    let rows = testdb::rows(conn, &crate::index::pending_stmt(0, 5000));
    let mut remaining = rows.as_slice();
    let mut mark = 0;
    while !remaining.is_empty() {
        let (stmts, reached, _) = crate::index::batch_stmts(&mut remaining);
        let reached = reached.unwrap();
        assert!(reached > mark);
        testdb::exec_all(conn, &stmts);
        mark = reached;
        // A restart after any commit must resume at the next unindexed note.
        if let Some(next) = remaining.first() {
            let resumed = testdb::rows(conn, &crate::index::pending_stmt(mark, 1));
            assert_eq!(resumed[0][1], next[1]);
        }
    }
    assert_eq!(mark, 2000);
    assert!(
        testdb::scalar_i64(
            conn,
            "SELECT COUNT(*) FROM note_tags WHERE tag = 'dom/remont'"
        ) > 0
    );
    assert!(
        testdb::scalar_i64(
            conn,
            "SELECT COUNT(*) FROM note_tags WHERE tag = 'dom-rodzina'"
        ) > 0
    );
}

/// 007 on a database 006 left: every live and trashed note gets its view
/// with the text it holds, a purged one none; the clock, the marks and the
/// word-search index stay byte-identical, so nothing is re-sent or
/// re-indexed. The view then keeps the index and its own clock.
#[test]
fn migration_007_fills_note_view_without_moving_the_clock() {
    let seeds = corpus(300, 20);
    let order: Vec<&Seed> = seeds.iter().collect();
    let conn = Connection::open_in_memory().unwrap();
    seed_db(&conn, &order);
    testdb::migrate(&conn, Some("006"), Some("007"));
    conn.execute_batch(
        "INSERT INTO note_purges (note_id, deleted_at, purged_at) VALUES ('note_00001', 1, 2);",
    )
    .unwrap();
    let kept: Vec<(&str, &str)> = COMPARED
        .iter()
        .copied()
        .filter(|(t, _)| *t != "notes")
        .collect();
    let before: Vec<Vec<String>> = kept.iter().map(|(_, sql)| dump(&conn, sql)).collect();
    testdb::migrate(&conn, Some("007"), Some("009"));
    for ((table, sql), old) in kept.iter().zip(&before) {
        assert_eq!(&dump(&conn, sql), old, "{table} changed");
    }
    // 009 starts the folder trees where the fan-out stands: none is owed.
    testdb::migrate(&conn, Some("009"), Some("024"));
    let mark = |name: &str| {
        testdb::scalar_i64(
            &conn,
            &format!("SELECT seq FROM note_feed_marks WHERE name = '{name}'"),
        )
    };
    assert_eq!(mark("folders"), mark("fanout"));
    assert_eq!(
        dump(
            &conn,
            "SELECT note_id, title, content, feed_seq FROM note_view ORDER BY note_id"
        ),
        dump(
            &conn,
            "SELECT id, title, content, 0 FROM notes WHERE purged_at IS NULL ORDER BY id"
        )
    );
    assert_eq!(
        testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_view"),
        299
    );

    let clock = testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock");
    // Legacy text still waiting on its first index keeps its original
    // position. The upgrade must not manufacture a new panel revision.
    testdb::migrate(&conn, Some("024"), None);
    assert_eq!(
        testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock"),
        clock
    );
    assert_eq!(testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_view v JOIN notes n ON n.id=v.note_id WHERE v.feed_seq=n.feed_seq AND v.feed_seq>0"), 299);
    let live = testdb::strings(
        &conn,
        "SELECT id FROM notes WHERE deleted_at IS NULL AND purged_at IS NULL ORDER BY id LIMIT 1",
    )
    .remove(0);
    conn.execute(
        "UPDATE note_view SET content = 'kwiatostan' WHERE note_id = ?1",
        [&live],
    )
    .unwrap();
    assert_eq!(
        testdb::strings(
            &conn,
            "SELECT note_id FROM note_fts WHERE note_fts MATCH '\"kwiatostan\"*'"
        ),
        vec![live.clone()]
    );
    assert_eq!(
        testdb::scalar_i64(
            &conn,
            &format!("SELECT feed_seq FROM note_view WHERE note_id = '{live}'")
        ),
        clock + 1
    );
    let rows = testdb::rows(&conn, &crate::index::pending_stmt(clock, 10));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][1], tentaflow_addon_sdk::SqlValue::String(live));
}

// =============================================================================
// Local / replicated split (P2 `[[local_table]]`)
// =============================================================================

/// Tables the manifest declares node-local.
fn manifest_local_tables() -> Vec<String> {
    let manifest = include_str!("../manifest.toml");
    let mut out = Vec::new();
    let mut in_local = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_local = line == "[[local_table]]";
            continue;
        }
        if in_local {
            if let Some(name) = line
                .strip_prefix("name = \"")
                .and_then(|r| r.strip_suffix('"'))
            {
                out.push(name.to_string());
            }
        }
    }
    out
}

#[derive(Debug, PartialEq)]
enum Scope {
    Local,
    Replicated,
}

/// The same rule Core applies when the addon writes (storage_sql_exec.rs
/// `prepare_write`), checked here on the addon's real schema: the
/// statement's own accesses are all local or all replicated, and a local
/// write fires no trigger writing a replicated table.
fn classify(conn: &Connection, sql: &str, local: &[String]) -> Result<Scope, String> {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::{Arc, Mutex};
    // SQLite also supplies an accessor for a view or CTE. Only an actual
    // trigger is exempt from the statement's local/replicated read split.
    let triggers = testdb::strings(
        conn,
        "SELECT lower(name) FROM sqlite_schema WHERE type='trigger'",
    );
    let seen: Arc<Mutex<Vec<(String, bool, bool)>>> = Arc::default();
    let sink = Arc::clone(&seen);
    conn.authorizer(Some(move |ctx: AuthContext<'_>| {
        let (table, write) = match ctx.action {
            AuthAction::Read { table_name, .. } => (table_name, false),
            AuthAction::Insert { table_name }
            | AuthAction::Delete { table_name }
            | AuthAction::Update { table_name, .. } => (table_name, true),
            _ => return Authorization::Allow,
        };
        let trigger = ctx
            .accessor
            .is_some_and(|name| triggers.iter().any(|t| t.eq_ignore_ascii_case(name)));
        sink.lock()
            .unwrap()
            .push((table.to_ascii_lowercase(), write, trigger));
        Authorization::Allow
    }))
    .unwrap();
    let prepared = conn.prepare(sql).map(drop);
    conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
        .unwrap();
    prepared.map_err(|e| format!("{sql}: {e}"))?;
    let shadow: Vec<String> = testdb::strings(
        conn,
        "SELECT name FROM pragma_table_list WHERE type = 'shadow'",
    );
    let ignored = |t: &str| {
        t.starts_with("sqlite_") || (shadow.iter().any(|s| s == t) && !local.iter().any(|l| l == t))
    };
    let is_local = |t: &str| local.iter().any(|l| l == t);
    let (mut own_local, mut own_repl, mut trig_repl) = (Vec::new(), Vec::new(), Vec::new());
    for (table, write, from_trigger) in seen.lock().unwrap().iter() {
        if ignored(table) {
            continue;
        }
        if *from_trigger {
            if *write && !is_local(table) {
                trig_repl.push(table.clone());
            }
        } else if is_local(table) {
            own_local.push(table.clone());
        } else {
            own_repl.push(table.clone());
        }
    }
    if own_local.is_empty() {
        return Ok(Scope::Replicated);
    }
    if !own_repl.is_empty() {
        return Err(format!(
            "mixes local {own_local:?} and replicated {own_repl:?}: {sql}"
        ));
    }
    if !trig_repl.is_empty() {
        return Err(format!(
            "local write fires replicated writes {trig_repl:?}: {sql}"
        ));
    }
    Ok(Scope::Local)
}

pub fn assert_local(conn: &Connection, stmts: &[(String, Vec<tentaflow_addon_sdk::SqlValue>)]) {
    let local = manifest_local_tables();
    for (sql, _) in stmts {
        assert_eq!(classify(conn, sql, &local), Ok(Scope::Local), "{sql}");
    }
}

/// Every write the addon builds passes Core's local-table classification,
/// and the ones writing derived data are local (never captured).
#[test]
fn every_write_statement_respects_the_local_table_split() {
    use crate::{db, feed, folders, index, trash};
    let local = manifest_local_tables();
    assert_eq!(local.len(), 20, "{local:?}");
    assert!(local.iter().any(|name| name == "note_folder_changes"));
    let conn = testdb::migrated();
    for table in &local {
        assert_eq!(
            testdb::scalar_i64(
                &conn,
                &format!("SELECT COUNT(*) FROM sqlite_schema WHERE name = '{table}'")
            ),
            1,
            "{table} is not in the schema"
        );
    }
    let derived = index::derive("Tytuł", "#tag [[Cel]]", &["x".into()]);
    let mut expect_local: Vec<(String, Vec<tentaflow_addon_sdk::SqlValue>)> =
        index::index_stmts("n", &derived, None);
    expect_local.push(feed::mark_stmt(feed::MARK_FANOUT, 1));
    expect_local.push(db::props_guard_stmt("n", 1));
    expect_local.push(db::sharing::guard_stmt("note", "n", "u1", "[]"));
    expect_local.extend(feed::prune_removals_stmts(1));
    for (sql, p) in [
        crate::drafts::claim_stmt("d", "u1", 1, 1, None),
        (crate::drafts::INSERT_KEY, vec![]),
        (crate::drafts::TOUCH, vec![]),
        crate::drafts::expire_stmt("d", "u1", 1),
    ] {
        expect_local.push((sql.to_string(), p));
    }
    expect_local.push((
        "INSERT OR IGNORE INTO note_node (id, node_id) VALUES (1, ?)".into(),
        vec![],
    ));
    let doc = tentaflow_addon_sdk::CollabMaterialized {
        doc_id: "n".into(),
        title: "t".into(),
        markdown: "m".into(),
        state_vector: vec![0],
        content_sha256: tentaflow_addon_sdk::Hash32([0; 32]),
        word_count: 1,
        schema: 1,
        materialized_ms: 1,
        authored_here: true,
        edited: true,
        edited_ms: 1,
        update_count: 1,
    };
    let (sql, p) = index::view_stmt(&doc);
    expect_local.push((sql.to_string(), p));
    expect_local.push(index::provisional_view_stmt("n", "t", "m"));
    assert_local(&conn, &expect_local);

    let stamp = db::Stamp {
        ms: 1,
        node: "a".into(),
    };
    let e = |a: &str| db::ShareEntry {
        subject_type: "user".into(),
        subject_id: "u2".into(),
        access: a.into(),
    };
    let mut expect_replicated: Vec<(String, Vec<tentaflow_addon_sdk::SqlValue>)> = vec![
        db::insert_note_stmt("n", "o", "u1", None, "{}", &stamp),
        db::lww_update_stmt(
            "n",
            &[
                db::Field::Props("{}"),
                db::Field::Pinned(true),
                db::Field::Folder(Some("f")),
                db::Field::Trash(None),
            ],
            &stamp,
            1,
        ),
        {
            let (s, p) = folders::insert_stmt("f", "o", "u1", None, "F", "i", &stamp);
            (s.to_string(), p)
        },
        folders::update_stmt(
            "f",
            &[
                folders::FolderField::Name("n"),
                folders::FolderField::Place(None, "i"),
                folders::FolderField::Trash(Some(1)),
            ],
            &stamp,
        ),
        ("INSERT OR IGNORE INTO note_title_aliases (note_id, title_norm, created_at) VALUES (?, ?, ?)".into(), vec![]),
    ];
    for (current, wanted) in [
        (vec![e("read")], vec![e("write")]),
        (vec![], vec![e("read")]),
        (vec![e("read")], vec![]),
    ] {
        expect_replicated.extend(
            db::share_diff_stmts(false, "n", &current, &wanted, "u1", &stamp, |_| Ok(vec![1]))
                .unwrap(),
        );
        expect_replicated.extend(
            db::share_diff_stmts(true, "f", &current, &wanted, "u1", &stamp, |_| Ok(vec![1]))
                .unwrap(),
        );
    }
    expect_replicated.extend(trash::trash_stmts("n", 1, &stamp));
    expect_replicated.extend(trash::restore_stmts("n", &stamp));
    expect_replicated.extend(trash::purge_stmts("n", 1, 2));
    for (sql, _) in &expect_replicated {
        assert_eq!(classify(&conn, sql, &local), Ok(Scope::Replicated), "{sql}");
    }
    // The rule itself bites: a statement joining the two kinds is refused.
    assert!(classify(
        &conn,
        "UPDATE notes SET pinned = 1 WHERE id IN (SELECT note_id FROM note_tags)",
        &local
    )
    .is_err());
}
