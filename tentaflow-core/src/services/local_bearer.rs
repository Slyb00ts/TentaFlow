// =============================================================================
// File: services/local_bearer.rs
// Purpose: The bearer of a local engine that asks for one on every route
//          (`[engine] local_bearer = true`): minted per start, handed to the
//          engine as an owner-only file, read back by probes and clients.
// =============================================================================

use std::path::{Path, PathBuf};

use anyhow::Context;

/// Environment variable naming the credential file to a launcher or a
/// container entrypoint. The file holds the bearer on one line.
pub const CREDENTIAL_FILE_ENV: &str = "TENTAFLOW_CREDENTIAL_FILE";

fn credentials_dir() -> PathBuf {
    crate::paths::keys_dir().join("service-credentials")
}

/// A port belongs to one service at a time on a node, so the pair names one
/// running engine.
fn path_in(dir: &Path, engine_id: &str, port: u16) -> PathBuf {
    dir.join(format!("{engine_id}-{port}.bearer"))
}

fn mint_in(dir: &Path, engine_id: &str, port: u16) -> anyhow::Result<(PathBuf, String)> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let path = path_in(dir, engine_id, port);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("replace {}", path.display())),
    }
    let bearer = crate::crypto::generate_master_key();
    crate::crypto::write_new_key_file(&path, &bearer)
        .with_context(|| format!("write {}", path.display()))?;
    Ok((path, bearer))
}

fn held_in(dir: &Path, engine_id: &str, port: u16) -> Option<String> {
    let text = std::fs::read_to_string(path_in(dir, engine_id, port)).ok()?;
    let bearer = text.trim();
    (!bearer.is_empty()).then(|| bearer.to_string())
}

/// Mints the bearer for the engine about to listen on `port` and writes it,
/// owner-only, replacing the one of an earlier start on the same port. A fresh
/// bearer per start means a credential never outlives the process it was
/// handed to. Returns the file to hand over and the bearer itself.
pub fn mint(engine_id: &str, port: u16) -> anyhow::Result<(PathBuf, String)> {
    mint_in(&credentials_dir(), engine_id, port)
}

/// The bearer a request or a probe to a service of THIS node must carry:
/// `Some` only for an engine whose manifest declares `local_bearer` and whose
/// credential file exists. Every other local engine is anonymous.
pub fn of_service(engine_id: &str, port: Option<u16>) -> Option<String> {
    let manifest = crate::services::manifest::registry().by_id(engine_id)?;
    if !manifest.engine.local_bearer {
        return None;
    }
    held_in(&credentials_dir(), engine_id, port?)
}

/// Removes the credential of a stopped engine. A missing file is not an error:
/// most engines are never handed one.
pub fn forget(engine_id: &str, port: u16) {
    let _ = std::fs::remove_file(path_in(&credentials_dir(), engine_id, port));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minted_bearer_is_read_back_and_replaced_by_the_next_start() {
        let home = tempfile::tempdir().expect("tempdir");
        let dir = home.path().join("service-credentials");
        assert_eq!(held_in(&dir, "engine-x", 5001), None);

        let (path, first) = mint_in(&dir, "engine-x", 5001).expect("mint");
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(held_in(&dir, "engine-x", 5001).as_deref(), Some(first.as_str()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let (again, second) = mint_in(&dir, "engine-x", 5001).expect("mint again");
        assert_eq!(again, path);
        assert_ne!(first, second);
        assert_eq!(held_in(&dir, "engine-x", 5001).as_deref(), Some(second.as_str()));
        // another port is another engine
        assert_eq!(held_in(&dir, "engine-x", 5002), None);
    }
}
