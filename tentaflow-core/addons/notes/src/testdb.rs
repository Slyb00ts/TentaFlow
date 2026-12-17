// =============================================================================
// File: addons/notes/src/testdb.rs
// Purpose: native test support - a SQLite database migrated with the real
//          Notes migrations, and runners that execute the addon's statement
//          builders ((sql, params) pairs) and return rows in the same
//          `SqlRow` shape the host functions give the wasm build.
// Example: let conn = testdb::migrated();
//          testdb::exec(&conn, &(sql, params));
// =============================================================================

use rusqlite::types::Value as Sql;
use rusqlite::Connection;
use tentaflow_addon_sdk::{SqlRow, SqlValue};

fn migration_files() -> Vec<std::path::PathBuf> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "sql"))
        .collect();
    files.sort();
    files
}

/// Applies the migrations whose file name sorts from `from` (inclusive)
/// up to `before` (exclusive), each in its own transaction like the host.
pub fn migrate(conn: &Connection, from: Option<&str>, before: Option<&str>) {
    for f in migration_files() {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        if before.is_some_and(|b| name.as_str() >= b) || from.is_some_and(|a| name.as_str() < a) {
            continue;
        }
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute_batch(&std::fs::read_to_string(&f).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        tx.commit().unwrap();
    }
}

/// In-memory database with every Notes migration applied.
pub fn migrated() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    migrate(&conn, None, None);
    conn
}

pub fn bind(params: &[SqlValue]) -> Vec<Sql> {
    params
        .iter()
        .map(|v| match v {
            SqlValue::Null => Sql::Null,
            SqlValue::Bool(b) => Sql::Integer(*b as i64),
            SqlValue::I64(i) => Sql::Integer(*i),
            SqlValue::F64(f) => Sql::Real(*f),
            SqlValue::String(s) => Sql::Text(s.clone()),
            SqlValue::Bytes(b) => Sql::Blob(b.clone()),
        })
        .collect()
}

/// Runs one statement; rows affected.
pub fn exec<S: AsRef<str>>(conn: &Connection, (sql, params): &(S, Vec<SqlValue>)) -> usize {
    conn.execute(sql.as_ref(), rusqlite::params_from_iter(bind(params)))
        .unwrap_or_else(|e| panic!("{}: {e}", sql.as_ref()))
}

/// Runs statements in one transaction, like `sql_transaction`.
pub fn exec_all<S: AsRef<str>>(conn: &Connection, stmts: &[(S, Vec<SqlValue>)]) {
    let tx = conn.unchecked_transaction().unwrap();
    for stmt in stmts {
        exec(&tx, stmt);
    }
    tx.commit().unwrap();
}

/// Rows of a query in the host's `SqlRow` shape.
pub fn rows<S: AsRef<str>>(conn: &Connection, (sql, params): &(S, Vec<SqlValue>)) -> Vec<SqlRow> {
    let mut stmt = conn
        .prepare(sql.as_ref())
        .unwrap_or_else(|e| panic!("{}: {e}", sql.as_ref()));
    let cols = stmt.column_count();
    stmt.query_map(rusqlite::params_from_iter(bind(params)), |r| {
        Ok((0..cols)
            .map(|i| match r.get::<_, Sql>(i).unwrap() {
                Sql::Null => SqlValue::Null,
                Sql::Integer(v) => SqlValue::I64(v),
                Sql::Real(v) => SqlValue::F64(v),
                Sql::Text(v) => SqlValue::String(v),
                Sql::Blob(v) => SqlValue::Bytes(v),
            })
            .collect())
    })
    .unwrap()
    .map(|r| r.unwrap())
    .collect()
}

/// Rows of one list read alone, without their place column, as `run_list`
/// returns them.
pub fn list_rows(conn: &Connection, list: &crate::db::ListRead) -> Vec<SqlRow> {
    rows(conn, &crate::db::list_stmt(list))
        .into_iter()
        .map(|r| r.into_iter().skip(1).collect())
        .collect()
}

/// Inserts a live note with explicit columns (tests only).
pub fn insert_note(conn: &Connection, id: &str, owner: &str, title: &str, content: &str) {
    conn.execute(
        "INSERT INTO notes (id, org_id, owner_user_id, title, content, created_at, updated_at) \
         VALUES (?1, 'org', ?2, ?3, ?4, 1, 1)",
        rusqlite::params![id, owner, title, content],
    )
    .unwrap();
}

pub fn scalar_i64(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

pub fn strings(conn: &Connection, sql: &str) -> Vec<String> {
    conn.prepare(sql)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}
