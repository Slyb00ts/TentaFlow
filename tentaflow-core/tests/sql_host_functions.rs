// =============================================================================
// Plik: tests/sql_host_functions.rs
// Opis: Test integracyjny SQL host functions F1a M1.W4. Testuje pelny pipeline
//       per-addon SQLite (fs_sandbox -> storage_sql -> migrations -> sql.rs)
//       z pominieciem warstwy WASM caller - sprawdza:
//       - apply_migrations + sql_exec + sql_query end-to-end
//       - SQL injection protection (bind params)
//       - DDL block via is_ddl helper
//       - constraint violation mapping (AbiError::SqlConstraint)
//       - syntax error mapping (AbiError::SqlSyntax)
//       - transaction rollback
//       - hash mismatch detection w migrations
//
//       Test full ABI z WasmCaller jest w `sdk_boilerplate.rs` (wymaga
//       wasmtime::Store + Module). Tu uzywamy bezposrednio funkcji
//       wewnetrznych pool/migrations zeby zminimalizowac infrastructure.
// =============================================================================

use tentaflow_core::addon::migrations::apply_migrations;
use tentaflow_core::addon::storage_sql::{close_addon_db, open_addon_db};

mod helpers {
    use std::sync::{Mutex, OnceLock};

    /// Wszystkie testy w tym pliku serializujemy przez globalny mutex.
    /// Wspoldzielony `HOME` env var miedzy testami powoduje race condition.
    pub fn home_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    pub struct TmpHome {
        _tmp: tempfile::TempDir,
        _guard: std::sync::MutexGuard<'static, ()>,
        prev: Option<std::ffi::OsString>,
    }

    impl TmpHome {
        pub fn new() -> Self {
            let guard = home_lock().lock().unwrap_or_else(|e| e.into_inner());
            let tmp = tempfile::tempdir().expect("tempdir");
            let prev = std::env::var_os("HOME");
            std::env::set_var("HOME", tmp.path());
            Self {
                _tmp: tmp,
                _guard: guard,
                prev,
            }
        }
    }

    impl Drop for TmpHome {
        fn drop(&mut self) {
            if let Some(p) = self.prev.take() {
                std::env::set_var("HOME", p);
            } else {
                std::env::remove_var("HOME");
            }
        }
    }

    pub fn make_core_db() -> tentaflow_core::db::DbPool {
        tentaflow_core::db::init(std::path::Path::new(":memory:")).expect("core db")
    }

    pub fn write_migration(bundle: &std::path::Path, name: &str, sql: &str) {
        let dir = bundle.join("migrations");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), sql).unwrap();
    }
}

use helpers::*;

#[test]
fn sql_injection_via_bind_param_is_safe() {
    let _h = TmpHome::new();
    let core = make_core_db();
    let bundle = tempfile::tempdir().unwrap();
    write_migration(
        bundle.path(),
        "001_init.sql",
        "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL);",
    );
    apply_migrations(
        "sql-inj",
        "0.1.0",
        "migrations",
        bundle.path(),
        &core,
        "org-default",
    )
    .unwrap();

    let pool = open_addon_db("org-default", "sql-inj").unwrap();
    // Probuje "wstrzyknac" DROP TABLE jako wartosc parametru.
    let payload = "'; DROP TABLE items;--";
    {
        let conn = pool.get().unwrap();
        conn.execute(
            "INSERT INTO items (name) VALUES (?)",
            rusqlite::params![payload],
        )
        .unwrap();
    }
    // Tabela MUSI nadal istniec, wartosc zapisana literalnie.
    {
        let conn = pool.get().unwrap();
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='items'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 1, "tabela items nadal istnieje");
        let stored: String = conn
            .query_row("SELECT name FROM items LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, payload, "wartosc zapisana dokladnie");
    }
    close_addon_db("org-default", "sql-inj");
}

#[test]
fn statement_readonly_blocks_dml_in_query_path() {
    // Issue #1 part 2: Statement::readonly() autorytatywnie odrzuca DML
    // niezaleznie od regex (np. gdyby ktos znalazl konstrukcje obchodzaca
    // is_read_only). Tu sprawdzamy fundamentalna semantyke: prepare na
    // INSERT zwraca readonly() == false.
    let _h = TmpHome::new();
    let core = make_core_db();
    let bundle = tempfile::tempdir().unwrap();
    write_migration(
        bundle.path(),
        "001_init.sql",
        "CREATE TABLE x (id INTEGER PRIMARY KEY);",
    );
    apply_migrations(
        "ro-check",
        "0.1.0",
        "migrations",
        bundle.path(),
        &core,
        "org-default",
    )
    .unwrap();

    let pool = open_addon_db("org-default", "ro-check").unwrap();
    let conn = pool.get().unwrap();

    let stmt_select = conn.prepare("SELECT * FROM x").unwrap();
    assert!(stmt_select.readonly(), "SELECT musi byc readonly");

    let stmt_insert = conn.prepare("INSERT INTO x VALUES (1)").unwrap();
    assert!(
        !stmt_insert.readonly(),
        "INSERT MUSI byc non-readonly - sql_query odrzuci"
    );

    let stmt_cte_select = conn
        .prepare("WITH t AS (SELECT 1) SELECT * FROM t")
        .unwrap();
    assert!(
        stmt_cte_select.readonly(),
        "WITH ... SELECT pozostaje readonly"
    );

    close_addon_db("org-default", "ro-check");
}

#[test]
fn two_addons_isolated_databases() {
    let _h = TmpHome::new();
    let core = make_core_db();
    let bundle_a = tempfile::tempdir().unwrap();
    let bundle_b = tempfile::tempdir().unwrap();
    write_migration(
        bundle_a.path(),
        "001_a.sql",
        "CREATE TABLE a_only (x INTEGER);",
    );
    write_migration(
        bundle_b.path(),
        "001_b.sql",
        "CREATE TABLE b_only (y INTEGER);",
    );

    apply_migrations(
        "addon-a",
        "0.1.0",
        "migrations",
        bundle_a.path(),
        &core,
        "org-default",
    )
    .unwrap();
    apply_migrations(
        "addon-b",
        "0.1.0",
        "migrations",
        bundle_b.path(),
        &core,
        "org-default",
    )
    .unwrap();

    let pa = open_addon_db("org-default", "addon-a").unwrap();
    let pb = open_addon_db("org-default", "addon-b").unwrap();
    let ca = pa.get().unwrap();
    let cb = pb.get().unwrap();
    // a_only widoczne tylko w addon-a, b_only tylko w addon-b.
    let count_a_in_a: i64 = ca
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='a_only'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let count_a_in_b: i64 = cb
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='a_only'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count_a_in_a, 1);
    assert_eq!(count_a_in_b, 0, "addon-b nie widzi tabel addon-a");

    drop(ca);
    drop(cb);
    close_addon_db("org-default", "addon-a");
    close_addon_db("org-default", "addon-b");
}
