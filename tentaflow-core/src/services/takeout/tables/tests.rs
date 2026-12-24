// ===== File: services/takeout/tables/tests.rs - the list of tables against databases the program really makes =====

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{database, Database, Fate, Why, DATABASES};
use crate::addon::app_db;
use crate::services::takeout::rows::Snapshot;

/// Makes the database the way the running program does and says where it is.
fn fresh(file: &str, dir: &Path) -> PathBuf {
    let path = dir.join(file);
    let app = |migrate: app_db::Migrate| {
        let id = format!("takeout-{}", uuid::Uuid::new_v4().simple());
        app_db::open_at(&id, &path, migrate).unwrap();
        app_db::close(&id);
    };
    match file {
        "tentaflow.db" => drop(crate::db::init(&path).unwrap()),
        "projects.db" => drop(crate::project_studio::db::open_pool_at(&path).unwrap()),
        "project.db" => drop(crate::project_studio::project_db::open_pool_at(dir).unwrap()),
        "events.db" => drop(crate::events::db::open_pool_at(&path).unwrap()),
        "ml_studio.db" => drop(crate::ml_studio::db::open_pool_at(&path).unwrap()),
        "traffic-stats.db" => {
            let conn = crate::metrics::traffic::store::open_file(&path).unwrap();
            crate::metrics::traffic::store::migrate(&conn).unwrap();
        }
        "api-requests.db" => drop(crate::api::request_log::file::connect(&path).unwrap()),
        "access_log.db" => drop(crate::s3::access_log::open_db(&path).unwrap()),
        "queries.db" => drop(crate::tables::journal::Journal::open(&path).unwrap()),
        "bus-log" => {
            use crate::bus::bridge::journal::sqlite;
            let bridge = "3f0c8c8e-5a51-4a0e-9a0b-0d5f3f1f0a11";
            // The journal trims itself in a task of the runtime.
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let _inside = runtime.enter();
            drop(sqlite::SqliteDriver::open(dir, bridge, 30, 1 << 30, true).unwrap());
            return sqlite::file_path(dir, bridge);
        }
        "tentabus.db" => app(crate::bus::db::migrate),
        "tentanas.db" => app(crate::tentanas::db::migrate),
        "tentavm.db" => app(crate::tentavm::db::migrate),
        "tentaquant.db" => app(crate::tentaquant::db::migrate),
        "benchmark.db" => app(crate::benchmark::db::migrate),
        "code_studio.db" => app(crate::code_studio::db::migrate),
        "workspace.db" => drop(crate::code_studio::workspace_db::open_pool_at(dir).unwrap()),
        other => panic!("no test makes {other}"),
    }
    path
}

fn named(database: &Database) -> Vec<&str> {
    let taken = database.taken.iter().flat_map(|(_, tables)| *tables);
    let left = database.left.iter().flat_map(|(_, names)| *names);
    let tables = taken.chain(database.private).map(|t| t.name);
    tables.chain(left.copied()).collect()
}

/// New data cannot be forgotten: a table made by a migration and not named in
/// the list fails here, and so does a new column that sounds like a secret.
/// Opening it also proves that the database is in WAL mode, where a long read
/// does not stop those who write.
#[test]
fn every_table_of_every_database_has_its_place() {
    let mut wrong = Vec::new();
    for database in DATABASES {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = Snapshot::open(&fresh(database.file, dir.path())).unwrap();
        let real: BTreeSet<String> = snapshot.tables().unwrap().into_iter().collect();
        let names = named(database);
        let file = database.file;
        for table in &real {
            if matches!(database.fate(table), Fate::Left(Why::Unknown)) {
                wrong.push(format!(
                    "{file}: {table} is not named: is it taken, private or left?"
                ));
            }
        }
        for (i, name) in names.iter().enumerate() {
            if !real.contains(*name) {
                wrong.push(format!("{file}: there is no table {name} any more"));
            }
            if names[..i].contains(name) {
                wrong.push(format!("{file}: {name} is named twice"));
            }
        }
        let tables = database.taken.iter().flat_map(|(_, tables)| *tables);
        for table in tables
            .chain(database.private)
            .filter(|t| real.contains(t.name))
        {
            let columns = snapshot.columns(table.name).unwrap();
            let has = |name: &str| columns.iter().any(|c| c.name == name);
            let keyed = table.keyed.iter().flat_map(|(key, value)| [*key, *value]);
            let said = table.secret.iter().chain(table.personal).copied();
            for name in said.chain(keyed).chain(table.owner) {
                if !has(name) {
                    wrong.push(format!("{file}: {} has no column {name}", table.name));
                }
            }
            for column in &columns {
                if super::sounds_secret(&column.name) && !table.secret.contains(&&*column.name) {
                    wrong.push(format!(
                        "{file}: {}.{} sounds like a secret: name it in `without` or in `HARMLESS`",
                        table.name, column.name
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A table of another version of the program is not guessed about.
#[test]
fn an_unknown_table_stays() {
    let main = database("tentaflow.db").unwrap();
    assert!(matches!(
        main.fate("left_from_before"),
        Fate::Left(Why::Unknown)
    ));
}
