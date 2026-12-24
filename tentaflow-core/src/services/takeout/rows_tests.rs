// ===== File: services/takeout/rows_tests.rs - what a table looks like in the files =====

use rusqlite::{params, Connection};

use super::rows::Snapshot;
use super::tables::{take, Table};

fn database() -> (tempfile::TempDir, std::path::PathBuf, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 0;
         CREATE TABLE things(id INTEGER, name TEXT, size REAL, picture BLOB, password_hash TEXT, note TEXT, old_secret TEXT);
         CREATE TABLE settings(key TEXT, value TEXT, is_secret INTEGER);",
    )
    .unwrap();
    (dir, path, conn)
}

fn written(snapshot: &Snapshot, table: &Table<'_>) -> (String, String) {
    let (mut json, mut csv) = (Vec::new(), Vec::new());
    snapshot
        .write(table, &mut json, Some(&mut csv), &mut |_| Ok(()))
        .unwrap();
    (
        String::from_utf8(json).unwrap(),
        String::from_utf8(csv).unwrap(),
    )
}

#[test]
fn rows_go_out_whole_and_without_secrets() {
    let (_dir, path, conn) = database();
    conn.execute(
        "INSERT INTO things VALUES(1, ?1, 1.5, ?2, 'hash-1', 'only mine', 'left-1')",
        params!["=1+1 \"Zażółć\"\n", [0u8, 255]],
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO settings VALUES('language', 'pl', 0), ('smtp_password', 'tajne', 0), ('plain', 'tajne', 1);",
    )
    .unwrap();
    let snapshot = Snapshot::open(&path).unwrap();
    let mut things = take("things", "");
    things.secret = &["password_hash"];
    things.personal = &["note"];
    let (json, csv) = written(&snapshot, &things);
    let row: serde_json::Value = serde_json::from_str(json.trim_end()).unwrap();
    // `old_secret` is on no list, its name is enough.
    assert_eq!(
        row,
        serde_json::json!({"id": 1, "name": "=1+1 \"Zażółć\"\n", "size": 1.5, "picture": {"base64": "AP8="}})
    );
    assert_eq!(
        csv,
        "id,name,size,picture\n1,\"'=1+1 \"\"Zażółć\"\"\n\",1.5,AP8=\n"
    );

    let mut settings = take("settings", "");
    settings.keyed = Some(("key", "value"));
    let (json, csv) = written(&snapshot, &settings);
    assert!(
        !json.contains("tajne") && !csv.contains("tajne"),
        "{json}{csv}"
    );
    assert!(
        json.contains(r#"{"key":"language","value":"pl","is_secret":0}"#),
        "{json}"
    );
}

/// People work while a database is read: their writes go through at once, and
/// the files show the moment the reading began.
#[test]
fn a_long_read_stops_nobody_and_shows_one_moment() {
    let (_dir, path, conn) = database();
    conn.execute_batch("INSERT INTO things(id) VALUES(1);")
        .unwrap();
    let snapshot = Snapshot::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO things(id) VALUES(2); INSERT INTO settings(key) VALUES('new');",
    )
    .unwrap();
    assert_eq!(written(&snapshot, &take("things", "")).0.lines().count(), 1);
    assert_eq!(written(&snapshot, &take("settings", "")).0, "");
    drop(snapshot);
    conn.execute_batch("PRAGMA journal_mode = DELETE;").unwrap();
    assert!(
        Snapshot::open(&path).is_err(),
        "a database not in WAL mode is refused"
    );
}
