// =============================================================================
// Plik: db/mod.rs
// Opis: Modul bazy danych SQLite - inicjalizacja, pool, migracje.
// =============================================================================

mod agent_result_sources;
pub mod legal_documents;
pub mod migrations;
pub mod models;
pub mod repository;
pub mod seed;

use anyhow::Result;
use parking_lot::{Mutex, MutexGuard};
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{Connection, OpenFlags};
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tracing::info;

/// Uchwyt do bazy SQLite współdzielony przez cały runtime.
pub type DbPool = Arc<Db>;

/// Błąd dostępu do bazy. Implementuje `Display`/`Error`, więc dotychczasowe
/// `.map_err(|e| anyhow!("...: {e}"))` przy `db.read()/db.write()` działają bez zmian.
#[derive(Debug)]
pub enum DbError {
    /// Pula odczytu nie wydała połączenia w `connection_timeout` (wyczerpana / I/O).
    Pool(r2d2::Error),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DbError::Pool(e) => write!(f, "db read pool: {e}"),
        }
    }
}

impl std::error::Error for DbError {}

/// Warstwa dostępu do SQLite rozdzielająca odczyty od zapisów.
///
/// SQLite w trybie WAL pozwala na wielu równoległych czytelników i JEDNEGO
/// pisarza. Dawniej cały runtime dzielił jedno `Mutex<Connection>`, więc każdy
/// odczyt serializował się za niezwiązanym zapisem. Tu:
/// - `read()` wydaje połączenie z puli r2d2 (`query_only`) - odczyty idą równolegle,
/// - `write()` bierze jedyne połączenie pisarza spod `Mutex` - zapisy serializują się
///   między sobą (nieuniknione w SQLite), ale NIE blokują odczytów.
///
/// Bazy in-memory (testy) też dostają pulę: `init()` używa nazwanej shared-cache
/// bazy in-memory (`file:<name>?mode=memory&cache=shared`), więc pisarz i wszystkie
/// połączenia puli widzą TĘ SAMĄ bazę. `from_connection()` (pojedyncze połączenie,
/// bez puli) nadal spada na pisarza w `read()`.
#[derive(Debug)]
pub struct Db {
    writer: Mutex<Connection>,
    read_pool: Option<r2d2::Pool<SqliteConnectionManager>>,
}

/// Wynik `Db::read()` - połączenie z puli albo (dla in-memory) uchwyt pisarza.
/// Dereferencuje do `Connection`, więc kod wołający używa go jak dawnego guarda.
pub enum ReadGuard<'a> {
    Pooled(r2d2::PooledConnection<SqliteConnectionManager>),
    Writer(MutexGuard<'a, Connection>),
}

impl Deref for ReadGuard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        match self {
            ReadGuard::Pooled(c) => c,
            ReadGuard::Writer(c) => c,
        }
    }
}

impl DerefMut for ReadGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        match self {
            ReadGuard::Pooled(c) => c,
            ReadGuard::Writer(c) => c,
        }
    }
}

impl Db {
    /// Wydaje połączenie do odczytu (pula r2d2; in-memory → pisarz).
    pub fn read(&self) -> std::result::Result<ReadGuard<'_>, DbError> {
        match &self.read_pool {
            Some(pool) => pool.get().map(ReadGuard::Pooled).map_err(DbError::Pool),
            None => Ok(ReadGuard::Writer(self.writer.lock())),
        }
    }

    /// Bierze jedyne połączenie pisarza. Zapisy serializują się tutaj, nie na odczytach.
    /// Zwraca `Result` dla zgodności wzorców wołających (`?`, `.map_err`); nigdy nie błądzi.
    pub fn write(&self) -> std::result::Result<MutexGuard<'_, Connection>, DbError> {
        Ok(self.writer.lock())
    }

    /// Konstruktor dla testów / baz in-memory: jedno połączenie, bez puli odczytu.
    pub fn from_connection(conn: Connection) -> Self {
        Db {
            writer: Mutex::new(conn),
            read_pool: None,
        }
    }

    /// A database whose read pool never hands out a connection, as when it
    /// times out under load: writes work, every `read()` fails with
    /// [`DbError::Pool`]. For tests of how a node tells that outage apart.
    #[cfg(test)]
    pub fn with_unavailable_reads(writer: Connection) -> Self {
        let manager = SqliteConnectionManager::file("/nonexistent/tentaflow-unreadable.db")
            .with_flags(OpenFlags::SQLITE_OPEN_READ_ONLY);
        let read_pool = r2d2::Pool::builder()
            .max_size(1)
            .min_idle(Some(0))
            .connection_timeout(std::time::Duration::from_millis(50))
            .build_unchecked(manager);
        Db {
            writer: Mutex::new(writer),
            read_pool: Some(read_pool),
        }
    }

    /// A database at `db_path` with ONE read connection, given up after
    /// `acquire_timeout`: a test that takes that connection makes every
    /// later `read()` fail with [`DbError::Pool`] while writes go on, as
    /// when the pool times out under load in the middle of an operation.
    #[cfg(test)]
    pub fn with_one_reader(
        writer: Connection,
        db_path: &Path,
        acquire_timeout: std::time::Duration,
    ) -> Self {
        let manager = SqliteConnectionManager::file(db_path)
            .with_flags(OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_init(init_read_connection);
        let read_pool = r2d2::Pool::builder()
            .max_size(1)
            .min_idle(Some(0))
            .connection_timeout(acquire_timeout)
            .build_unchecked(manager);
        Db {
            writer: Mutex::new(writer),
            read_pool: Some(read_pool),
        }
    }

    /// Writer connection plus a read pool over the same file, for a SIDE
    /// database that is not the core one (`events.db`). Runs no migrations,
    /// seeds nothing and does not touch the global pool: the caller has already
    /// opened `writer`, set its pragmas and brought its schema up to date.
    ///
    /// The point is what `from_connection` cannot give such a database. With no
    /// read pool `read()` hands back the WRITER MUTEX, so every query serialises
    /// against every write on that file - which is exactly the contention a
    /// separate database was supposed to escape. WAL already allows many
    /// readers next to one writer; this adds the reader connections that make
    /// use of it.
    ///
    /// Read connections are sized and initialised exactly as [`init`] does -
    /// same core-scaled clamp, same lazy `min_idle(1)`, same acquisition
    /// timeout, same `query_only=ON` initialiser - so a side database cannot
    /// drift into different pool behaviour than the main one.
    pub fn with_read_pool(writer: Connection, db_path: &Path) -> Result<Self> {
        let read_size = read_pool_size();
        let manager = SqliteConnectionManager::file(db_path)
            .with_flags(OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_init(init_read_connection);
        let read_pool = r2d2::Pool::builder()
            .max_size(read_size)
            .min_idle(Some(1))
            .connection_timeout(READ_POOL_ACQUIRE_TIMEOUT)
            .build(manager)?;
        Ok(Db {
            writer: Mutex::new(writer),
            read_pool: Some(read_pool),
        })
    }
}

/// Read connections per pool: scaled to the cores but hard-capped, see `init`.
pub(crate) fn read_pool_size() -> u32 {
    (num_cpus::get() as u32 * 2).clamp(4, 16)
}

/// How long a read waits for a free pooled connection before `DbError`.
pub(crate) const READ_POOL_ACQUIRE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Globalny uchwyt do poola - ustawiony w `init()`. Pozwala modulom ktore nie
/// dostaja DbPool przez argumenty (np. transcript_store wolany z reverse_request)
/// na zapis trwaly do SQLite bez przekazywania referencji przez polowe stacku.
static GLOBAL_POOL: OnceLock<DbPool> = OnceLock::new();

/// Ustawia globalny pool - wolane raz, w `init()`. Kolejne wywolania ignorowane.
fn set_global_pool(pool: DbPool) {
    let _ = GLOBAL_POOL.set(pool);
}

/// Zwraca globalny pool jesli `init()` zostal wywolany. None w testach bez DB.
pub fn global_pool() -> Option<DbPool> {
    GLOBAL_POOL.get().cloned()
}

/// Wymusza WAL checkpoint - migruje wszystkie strony z pliku -wal do glownej
/// bazy i obciąż WAL. Wolac przy shutdown zeby nie zostawiac niesfl ushowanych
/// zmian (wazne szczegolnie po SIGKILL).
pub fn checkpoint_wal(pool: &DbPool) -> Result<()> {
    let conn = pool.write()?;
    conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")?;
    conn.pragma_update(None, "optimize", "0x10002")?;
    info!("WAL checkpoint + optimize wykonane");
    Ok(())
}

/// Pragmy ustawiane na KAŻDYM połączeniu w puli odczytu. `query_only=ON` gwarantuje,
/// że pula nigdy nie zapisuje (zapisy idą wyłącznie przez `Db::write()`); `journal_mode`
/// jest atrybutem pliku (ustawiony przez pisarza), tu dbamy o per-connection busy_timeout
/// i foreign_keys, by odczyty zachowywały się spójnie.
fn init_read_connection(conn: &mut Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "busy_timeout", 5000)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "query_only", "ON")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -65536)?;
    conn.pragma_update(None, "mmap_size", 268435456_i64)?;
    Ok(())
}

/// Otwiera ISTNIEJĄCĄ bazę wyłącznie do odczytu - dla odchudzonych procesów
/// roboczych (vision workers), które współdzielą plik SQLite core'a przez WAL.
/// Brak migracji, seeda i pisarza: nawet slot `Db::write()` dostaje połączenie
/// otwarte z `SQLITE_OPEN_READONLY` + `query_only=ON`, więc każda próba zapisu
/// kończy się błędem SQLite zamiast złamać dyscyplinę single-writer (core jest
/// jedynym pisarzem). Nie instaluje FlowScheduler-a ani innych singletonów
/// runtime'u core'a - tylko pool + `set_global_pool` (moduły czytające przez
/// `global_pool()` działają; piszące dostają twardy błąd, celowo).
pub fn init_read_only(db_path: &Path) -> Result<DbPool> {
    info!("Otwieranie bazy danych read-only: {:?}", db_path);

    let (target, is_memory) = connection_target(db_path);
    let flags = if is_memory {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };

    // Slot "pisarza" - używany tylko jako fallback `Db::write()`; otwarty
    // read-only, więc wołający zapis dostaje błąd zamiast zapisu.
    let mut writer_slot = Connection::open_with_flags(&target, flags)?;
    init_read_connection(&mut writer_slot)?;

    let read_size = read_pool_size();
    let manager = SqliteConnectionManager::file(&target)
        .with_flags(flags)
        .with_init(init_read_connection);
    let read_pool = r2d2::Pool::builder()
        .max_size(read_size)
        .min_idle(Some(1))
        .connection_timeout(READ_POOL_ACQUIRE_TIMEOUT)
        .build(manager)?;

    let pool = Arc::new(Db {
        writer: Mutex::new(writer_slot),
        read_pool: Some(read_pool),
    });
    set_global_pool(pool.clone());
    Ok(pool)
}

/// Monotoniczny licznik nadający unikalną nazwę każdej shared-cache bazie in-memory,
/// żeby równoległe `init()` (testy) nie dzieliły przypadkiem jednej bazy.
static MEMORY_DB_SEQ: AtomicU64 = AtomicU64::new(0);

/// Buduje opis połączenia dla podanej ścieżki. Dla `:memory:` (lub pustej ścieżki)
/// zwraca URI nazwanej shared-cache bazy in-memory - wszystkie połączenia otwarte na
/// tym URI (pisarz + pula odczytu) współdzielą TĘ SAMĄ bazę, o ile choć jedno
/// połączenie żyje. Dla realnej ścieżki na dysku zwraca ją bez zmian (produkcja).
///
/// Zwraca `(target, is_memory)`: `target` przekazuje się do `Connection::open_with_flags`
/// oraz `SqliteConnectionManager::file`, a `is_memory` decyduje o dodaniu
/// `SQLITE_OPEN_URI` do flag otwarcia.
fn connection_target(db_path: &Path) -> (String, bool) {
    let is_memory = db_path.as_os_str().is_empty() || db_path == Path::new(":memory:");
    if is_memory {
        let seq = MEMORY_DB_SEQ.fetch_add(1, Ordering::Relaxed);
        (
            format!("file:tentaflow-mem-{seq}?mode=memory&cache=shared"),
            true,
        )
    } else {
        (db_path.to_string_lossy().into_owned(), false)
    }
}

/// Inicjalizuje baze danych SQLite.
/// Tworzy plik jesli nie istnieje, uruchamia migracje i seed.
pub fn init(db_path: &Path) -> Result<DbPool> {
    info!("Inicjalizacja bazy danych: {:?}", db_path);

    let (target, is_memory) = connection_target(db_path);

    // Pisarz otwiera bazę z flagą URI tylko dla in-memory (dysk nie potrzebuje URI).
    // To połączenie żyje w `Db.writer` przez cały czas życia puli - dla shared-cache
    // bazy in-memory utrzymuje ją przy życiu (zniknęłaby, gdyby ostatnie połączenie
    // się zamknęło).
    let writer_flags = if is_memory {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_URI
    } else {
        OpenFlags::default()
    };
    let conn = Connection::open_with_flags(&target, writer_flags)?;

    // Pragmy wydajnosciowe SQLite. cache_size=-65536 (64MB) dla high-throughput
    // mesh_topology upsertow i per-request metryk. busy_timeout=5000 - pod mesh
    // gossip burstem writery z roznych taskow moga kolidowac; bez timeoutu SQLITE_BUSY
    // wraca natychmiast. wal_autocheckpoint=2000 (8MB) - checkpoint rzadziej,
    // mniej fsync na tick.
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;\
         PRAGMA foreign_keys=ON;\
         PRAGMA synchronous=NORMAL;\
         PRAGMA cache_size=-65536;\
         PRAGMA mmap_size=268435456;\
         PRAGMA temp_store=MEMORY;\
         PRAGMA busy_timeout=5000;\
         PRAGMA wal_autocheckpoint=2000;",
    )?;

    // Uruchom migracje
    migrations::run(&conn)?;

    // F2 P1.b - migrate any pre-F2 `~/.tentaflow/addons/<addon_id>/`
    // directories into the new per-org layout
    // `~/.tentaflow/orgs/org-default/addons/<addon_id>/`. Runs once after
    // migrations have populated the DB column; subsequent boots find the
    // legacy root gone and return Ok(0). Failure is logged, not fatal -
    // an addon whose dir refuses to move will surface a config error at
    // first runtime access, which is easier to diagnose than a boot abort.
    if let Some(home) = dirs::home_dir() {
        match crate::addon::lifecycle::migrate_addon_dirs_to_org_default(&home) {
            Ok(n) if n > 0 => info!(
                "lifecycle: migrated {} legacy addon dir(s) to per-org layout",
                n
            ),
            Ok(_) => {}
            Err(e) => tracing::warn!(
                "lifecycle: legacy addon dir migration partial: {} - manual cleanup may be required",
                e
            ),
        }
    }

    // F1c P5 - flow_invocations rows left in `status='running'` after a
    // crash/restart can never be finalized by a live scheduler, so reconcile
    // them to `failed/core_restart` before the new process begins issuing
    // invocations.
    match crate::flow_runtime::boot::mark_orphaned_invocations(&conn) {
        Ok(n) if n > 0 => info!("flow_runtime: reconciled {} orphaned flow_invocations", n),
        Ok(_) => {}
        Err(e) => tracing::warn!("flow_runtime: orphan reconciliation failed: {}", e),
    }

    // Seed domyslnych danych
    seed::seed_defaults(&conn)?;

    // Pula odczytu - osobne połączenia do tego samego pliku. WAL pozwala im czytać
    // równolegle z pisarzem. Rozmiar skalowany do liczby rdzeni, ale TWARDO ograniczony:
    // na maszynach o dużej liczbie rdzeni (np. DGX, setki rdzeni) niesprowadzony rozmiar
    // tworzyłby setki połączeń, a `build()` z domyślnym `min_idle == max_size` otwierałby
    // je WSZYSTKIE od razu (każde z 256MB mmap), przekraczając `connection_timeout` →
    // "timed out waiting for connection" już przy starcie. 16 połączeń odczytu w zupełności
    // wystarcza na równoległość; `min_idle(1)` sprawia, że start otwiera tylko jedno, a
    // reszta powstaje leniwie na żądanie.
    let read_size = read_pool_size();
    let read_flags = if is_memory {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let manager = SqliteConnectionManager::file(&target)
        .with_flags(read_flags)
        .with_init(init_read_connection);
    let read_pool = r2d2::Pool::builder()
        .max_size(read_size)
        .min_idle(Some(1))
        .connection_timeout(READ_POOL_ACQUIRE_TIMEOUT)
        .build(manager)?;

    let pool = Arc::new(Db {
        writer: Mutex::new(conn),
        read_pool: Some(read_pool),
    });
    set_global_pool(pool.clone());

    // F1c P5 chunk B - install the flow scheduler singleton with the same
    // pool the rest of the runtime uses. Idempotent: a second `init` (test
    // harnesses, integration suites) leaves the original instance in place.
    crate::flow_runtime::scheduler::FlowScheduler::init(pool.clone());

    // Upgrade path: copy `trusted_nodes` rows + legacy contact hint settings
    // into peer_persisted / peer_hints. Idempotent (INSERT OR IGNORE), so a
    // second startup is a no-op once both source sets are empty.
    match repository::migrate_settings_trusted_contacts_to_peer_hints(&pool) {
        Ok(n) if n > 0 => info!("Migrated {} trusted peer rows into peer_persisted", n),
        Ok(_) => {}
        Err(e) => tracing::warn!("peer_persisted migration failed: {}", e),
    }

    info!("Baza danych zainicjalizowana pomyslnie");

    Ok(pool)
}

#[cfg(test)]
mod pool_concurrency_tests {
    use super::*;

    /// Writers serialise on the writer mutex while pooled readers run beside them;
    /// neither side may ever surface SQLITE_BUSY ("database is locked").
    #[test]
    fn concurrent_readers_and_writers_never_hit_locked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = init(&dir.path().join("core.db")).expect("init");
        pool.write()
            .unwrap()
            .execute_batch("CREATE TABLE IF NOT EXISTS pool_probe (id INTEGER PRIMARY KEY, v INTEGER)")
            .unwrap();

        let writers: Vec<_> = (0..4)
            .map(|w| {
                let pool = pool.clone();
                std::thread::spawn(move || {
                    for i in 0..100 {
                        let conn = pool.write().unwrap();
                        conn.execute("INSERT INTO pool_probe (v) VALUES (?1)", [w * 1000 + i])
                            .expect("write");
                    }
                })
            })
            .collect();
        let readers: Vec<_> = (0..8)
            .map(|_| {
                let pool = pool.clone();
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        let conn = pool.read().expect("pooled connection");
                        let _: i64 = conn
                            .query_row("SELECT COUNT(*) FROM pool_probe", [], |r| r.get(0))
                            .expect("read");
                    }
                })
            })
            .collect();
        for t in writers.into_iter().chain(readers) {
            t.join().expect("worker");
        }
        let total: i64 = pool
            .read()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM pool_probe", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total, 400);
    }
}
