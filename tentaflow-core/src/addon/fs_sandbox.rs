// =============================================================================
// Plik: addon/fs_sandbox.rs
// Opis: Per-addon FS sandbox dla F1a §6.5 (TentaVision M1.W4). Zapewnia
//       deterministyczne sciezki katalogu danych addonu w ~/.tentaflow/addons/
//       z sanityzacja addon_id (regex strict, blokuje path traversal i NULL byte).
//       Pliki SQLite per-addon (data.db) zywia w katalogu zwracanym przez
//       addon_data_dir(); migrations runner i storage_sql wolaja tylko stad.
// =============================================================================

use std::path::PathBuf;
use std::sync::OnceLock;

use regex::Regex;

use super::errors::AbiError;

// =============================================================================
// Walidacja addon_id
// =============================================================================

/// Regex sciezki bezpiecznej dla addon_id: tylko male litery, cyfry, myslnik;
/// pierwszy znak alfanumeryczny; dlugosc 1-64. Strict subset addon.id z
/// manifestu (manifest dopuszcza takze '.' i '_' - tutaj zacieskamy, bo nazwa
/// trafia bezposrednio do sciezki na dysku).
fn addon_id_regex() -> &'static Regex {
    static RX: OnceLock<Regex> = OnceLock::new();
    RX.get_or_init(|| {
        Regex::new(r"^[a-z0-9][a-z0-9-]{0,63}$").expect("regex addon_id stale poprawny")
    })
}

/// Sprawdza czy addon_id jest bezpieczny do uzycia jako segment sciezki.
///
/// Zwraca `AbiError::Operation` gdy:
/// - addon_id pusty
/// - addon_id zawiera path traversal (`..`), separator (`/`, `\`), NULL byte
/// - addon_id zawiera znaki spoza regex (uppercase, kropki, podkreslnik...)
///
/// Wywolywane przed `addon_data_dir` i `addon_db_path` (oba uzywaja id w
/// `PathBuf::join`). Tym samym uniemozliwia eskape sandboxa.
pub fn validate_addon_id(addon_id: &str) -> Result<(), AbiError> {
    if addon_id.is_empty() {
        return Err(AbiError::Operation);
    }
    if addon_id.contains('\0')
        || addon_id.contains('/')
        || addon_id.contains('\\')
        || addon_id.contains("..")
    {
        return Err(AbiError::Operation);
    }
    if !addon_id_regex().is_match(addon_id) {
        return Err(AbiError::Operation);
    }
    Ok(())
}

// =============================================================================
// Lokalizacja katalogu danych
// =============================================================================

/// F2 P1.b - root for per-org addon sandboxes: `<orgs_dir>/<org_id>/addons/`.
///
/// `org_id` is validated with the same path-safety regex as `addon_id`. Pre-F2
/// installs live at the legacy `~/.tentaflow/addons/<addon_id>/` location; the
/// boot-time migration `lifecycle::migrate_addon_dirs_to_org_default` moves
/// those trees to the new layout, so by the time runtime sees `addon_data_dir`
/// every existing addon has been re-homed under `org-default`. Root idzie
/// przez `paths::orgs_dir()` - respektuje `addons_data_dir` z Ustawien i
/// wspolny `tentaflow_home()` (koniec rozjazdu `~/.tentaflow` vs `.runtime`).
fn addons_root(org_id: &str) -> Result<PathBuf, AbiError> {
    validate_addon_id(org_id)?;
    Ok(crate::paths::orgs_dir().join(org_id).join("addons"))
}

/// The per-addon data directory WITHOUT creating it, for callers that only ask
/// whether something is already there. TentaVM's environment probe reads its
/// cache out of the instance database during a dashboard READ, and a read must
/// not bring the directory (and with it the database) into existence on a node
/// where the app was never initialized.
pub fn addon_data_dir_path(org_id: &str, addon_id: &str) -> Result<PathBuf, AbiError> {
    validate_addon_id(addon_id)?;
    Ok(addons_root(org_id)?.join(addon_id))
}

/// Zwraca per-addon katalog danych `<orgs_dir>/<org_id>/addons/<addon_id>/`.
/// Tworzy katalog (idempotent) wraz z hierarchia jesli nie istnieje.
/// Na Unixach ustawia uprawnienia 0700 (tylko wlasciciel).
pub fn addon_data_dir(org_id: &str, addon_id: &str) -> Result<PathBuf, AbiError> {
    let path = addon_data_dir_path(org_id, addon_id)?;
    std::fs::create_dir_all(&path).map_err(|_| AbiError::Operation)?;

    // Restrict dostepu do katalogu addonu - chroni dane przed innymi
    // uzytkownikami systemu (multi-user host). Best-effort: gdy chmod
    // sie nie powiedzie (FAT/exFAT, Windows), kontynuujemy bez bledu.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(&path) {
            let mut perms = metadata.permissions();
            perms.set_mode(0o700);
            let _ = std::fs::set_permissions(&path, perms);
        }
    }

    Ok(path)
}

/// Same path `addon_data_dir` computes, without creating it or touching its
/// permissions. For callers that must not resurrect a directory an uninstall
/// (or a not-yet-finished install) may have removed - e.g. a disable
/// notification, which only needs to know where a hook's `data_dir` argument
/// would point, not to guarantee the directory exists.
pub fn addon_data_dir_no_create(org_id: &str, addon_id: &str) -> Result<PathBuf, AbiError> {
    validate_addon_id(addon_id)?;
    Ok(addons_root(org_id)?.join(addon_id))
}

/// The data directories `addon_id` has in any organization. An addon keeps
/// its SQL store and files per organization it served, so an uninstall
/// removes every one of them, not only the default organization's.
pub fn addon_data_dirs_in_all_orgs(addon_id: &str) -> Result<Vec<PathBuf>, AbiError> {
    validate_addon_id(addon_id)?;
    let orgs = match std::fs::read_dir(crate::paths::orgs_dir()) {
        Ok(orgs) => orgs,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(AbiError::Operation),
    };
    let mut dirs = Vec::new();
    for org in orgs {
        let org = org.map_err(|_| AbiError::Operation)?;
        let named_org = org
            .file_name()
            .to_str()
            .is_some_and(|name| validate_addon_id(name).is_ok());
        let dir = org.path().join("addons").join(addon_id);
        if named_org && dir.is_dir() {
            dirs.push(dir);
        }
    }
    Ok(dirs)
}

/// Sciezka per-addon SQLite (data.db) - uzywana przez storage_sql i migrations.
pub fn addon_db_path(org_id: &str, addon_id: &str) -> Result<PathBuf, AbiError> {
    Ok(addon_data_dir(org_id, addon_id)?.join("data.db"))
}

// =============================================================================
// Testy
// =============================================================================

/// Globalny mutex serializujacy testy ktore modyfikuja `HOME`. Cargo
/// uruchamia testy z jednego modulu sekwencyjnie, ale roznych modulow
/// rownolegle - bez tej blokady `fs_sandbox`, `storage_sql` i `migrations`
/// walcza o globalna zmienna srodowiskowa. Eksportowany pod cfg(test).
#[cfg(test)]
pub(crate) fn test_home_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// Per-test unique addon id for `open_addon_db`-based fixtures.
///
/// `tentaflow_home()` caches its resolved path in a process-wide `OnceLock`
/// on FIRST call - a `with_tmp_home`-style env override only takes effect if
/// this test's thread happens to be the very first caller in the whole test
/// binary; any earlier caller elsewhere (a near-certainty under `cargo test`'s
/// default parallelism) permanently pins every later `open_addon_db` call,
/// including this one, to that first-resolved directory (often the repo-local
/// `.runtime/`, which survives across separate `cargo test` invocations). A
/// static addon id (`"sync-capture-test"`, ...) then collides with leftover
/// tables from a previous run or a concurrently running test using the same
/// id. Suffixing with a fresh UUID makes every test invocation land on a
/// brand-new addon directory regardless of caching or leftovers - safer under
/// parallel threads than cleaning up a shared path on entry.
#[cfg(test)]
pub(crate) fn unique_test_addon_id(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

/// Runs `f` with `HOME` and `TENTAFLOW_HOME` pointed at a fresh temp dir,
/// under [`test_home_lock`]. Both variables matter: `tentaflow_home()` prefers
/// the checkout's live `.runtime/` over `HOME`, so `HOME` alone would not keep
/// a test's addon data out of the developer's runtime tree.
#[cfg(test)]
pub(crate) fn with_tmp_home<F: FnOnce()>(f: F) {
    let _guard = test_home_lock().lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("HOME");
    let prev_tf = std::env::var_os("TENTAFLOW_HOME");
    std::env::set_var("HOME", tmp.path());
    std::env::set_var("TENTAFLOW_HOME", tmp.path());
    f();
    match prev_home {
        Some(p) => std::env::set_var("HOME", p),
        None => std::env::remove_var("HOME"),
    }
    match prev_tf {
        Some(p) => std::env::set_var("TENTAFLOW_HOME", p),
        None => std::env::remove_var("TENTAFLOW_HOME"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_addon_ids() {
        for id in &[
            "a",
            "a1",
            "tentavision",
            "teams-bot",
            "x-y-z",
            "abc-123-def",
            "0",
        ] {
            assert!(validate_addon_id(id).is_ok(), "powinno akceptowac: {}", id);
        }
    }

    #[test]
    fn invalid_addon_id_with_path_traversal_rejected() {
        for id in &["..", "../etc", "a/..", ".."] {
            assert!(
                validate_addon_id(id).is_err(),
                "powinno odrzucic path traversal: {}",
                id
            );
        }
    }

    #[test]
    fn invalid_addon_id_with_absolute_path_rejected() {
        for id in &["/etc/passwd", "\\windows\\system32"] {
            assert!(
                validate_addon_id(id).is_err(),
                "powinno odrzucic absolute path: {}",
                id
            );
        }
    }

    #[test]
    fn invalid_addon_id_with_null_byte_rejected() {
        let with_null = "abc\0def";
        assert!(validate_addon_id(with_null).is_err());
    }

    #[test]
    fn invalid_empty_or_disallowed_chars_rejected() {
        assert!(validate_addon_id("").is_err());
        assert!(validate_addon_id("ABC").is_err(), "uppercase forbidden");
        assert!(validate_addon_id("a.b").is_err(), "dot forbidden");
        assert!(validate_addon_id("a_b").is_err(), "underscore forbidden");
        assert!(validate_addon_id("-abc").is_err(), "pierwszy znak dash");
        let too_long = "a".repeat(65);
        assert!(validate_addon_id(&too_long).is_err(), "max 64 chars");
    }

    #[test]
    fn test_addon_data_dir_creates_directory() {
        with_tmp_home(|| {
            let path = addon_data_dir("org-default", "sdk-showcase").expect("addon_data_dir");
            assert!(path.exists(), "katalog utworzony");
            assert!(path.is_dir());
            assert!(path.ends_with("sdk-showcase"));
        });
    }

    #[test]
    fn test_addon_data_dir_idempotent() {
        with_tmp_home(|| {
            let p1 = addon_data_dir("org-default", "idem-addon").expect("first");
            let p2 = addon_data_dir("org-default", "idem-addon").expect("second");
            assert_eq!(p1, p2, "ta sama sciezka");
            assert!(p1.exists());
        });
    }

    #[test]
    fn test_addon_data_dir_no_create_does_not_create_the_directory() {
        with_tmp_home(|| {
            let path =
                addon_data_dir_no_create("org-default", "never-created").expect("path computed");
            assert!(
                !path.exists(),
                "no-create resolver must not create the directory"
            );
            assert!(path.ends_with("never-created"));
        });
    }

    #[test]
    fn test_addon_data_dir_no_create_matches_the_creating_resolver() {
        with_tmp_home(|| {
            let created = addon_data_dir("org-default", "match-addon").expect("created");
            let computed =
                addon_data_dir_no_create("org-default", "match-addon").expect("no-create path");
            assert_eq!(created, computed);
        });
    }

    #[test]
    fn test_addon_db_path_in_data_dir() {
        with_tmp_home(|| {
            let dbp = addon_db_path("org-default", "db-addon").expect("db path");
            assert!(dbp.ends_with("data.db"));
            assert!(dbp.parent().unwrap().exists());
        });
    }

    #[cfg(unix)]
    #[test]
    fn test_addon_data_dir_permissions_0700() {
        use std::os::unix::fs::PermissionsExt;
        with_tmp_home(|| {
            let p = addon_data_dir("org-default", "perm-test").expect("created");
            let meta = std::fs::metadata(&p).unwrap();
            // Niskie 9 bitow = mode (rwx rwx rwx). 0700 = rwx --- ---.
            let mode_low = meta.permissions().mode() & 0o777;
            assert_eq!(mode_low, 0o700, "katalog addona powinien byc 0700");
        });
    }
}
