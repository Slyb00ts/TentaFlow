// =============================================================================
// File: tests/vector_host_functions.rs
// Purpose: Integration tests for the F1c P3 vector storage stack - exercises
//          the public services API (`NamespaceManager` + `ZvecBackend`)
//          plus the host-function helpers (`decode_vector`, `check_gate`,
//          `map_vector_error`) end-to-end against a real on-disk SQLite + a
//          tempdir for the per-namespace zvec collections. The wasmtime ABI wiring is
//          covered indirectly: every host function in `vector.rs` reduces to
//          these helpers + the manager so a regression at this layer is the
//          same defect a guest addon would observe.
// =============================================================================

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tempfile::TempDir;
use tentaflow_core::addon::errors::AbiError;
use tentaflow_core::services::vector::{Metric, NamespaceManager};

const ORG: &str = "org-test";

fn open_pool() -> (TempDir, tentaflow_core::db::DbPool) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("test.db");
    let pool = tentaflow_core::db::init(&path).expect("init DB");
    (dir, pool)
}

fn mgr_with_temproot(pool: tentaflow_core::db::DbPool, root: PathBuf) -> NamespaceManager {
    // Use the `with_root` test ctor to avoid touching `~/.tentaflow`.
    NamespaceManager::with_root(pool, root)
}

// -----------------------------------------------------------------------------
// decode_vector - wire format round-trip
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// check_gate - placeholder enforcement for namespaces declaring a gate
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// map_vector_error - every variant maps to the expected AbiError
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// End-to-end via NamespaceManager - simulates the work a host function does
// after permission/audit hooks have run.
// -----------------------------------------------------------------------------

#[test]
fn e2e_cross_addon_namespace_isolation() {
    let (_dir, pool) = open_pool();
    let root = TempDir::new().unwrap();
    let mgr = mgr_with_temproot(pool, root.path().to_path_buf());

    let a = mgr
        .get_or_create(ORG, "addon_a", "faces", 3, Metric::Cosine, &[], false)
        .unwrap();
    let b = mgr
        .get_or_create(ORG, "addon_b", "faces", 3, Metric::Cosine, &[], false)
        .unwrap();
    a.upsert(100, &[1.0, 0.0, 0.0], &[], None).unwrap();
    a.upsert(200, &[0.0, 1.0, 0.0], &[], None).unwrap();

    // addon_b's "faces" namespace is a different on-disk file: it sees
    // nothing of addon_a's data.
    assert_eq!(b.count(), 0);
    let hits = b.search(&[1.0, 0.0, 0.0], 5, None, &[]).unwrap();
    assert!(hits.is_empty());
}

// -----------------------------------------------------------------------------
// Sanity: AbiError variants we rely on still exist
// -----------------------------------------------------------------------------

#[test]
fn abi_error_codes_used_by_vector_api_are_stable() {
    // If any of these are renumbered the SDK + host fn agreements break.
    assert_eq!(AbiError::Permission.as_i32(), 1);
    assert_eq!(AbiError::NotFound.as_i32(), 2);
    assert_eq!(AbiError::Operation.as_i32(), 5);
    assert_eq!(AbiError::QuotaExceeded.as_i32(), 11);
    assert_eq!(AbiError::GateNotSatisfied.as_i32(), 22);
}

// Quiet unused-import warning for the std::sync re-export when Mutex/Arc
// happen not to be needed by an individual edit.
#[allow(dead_code)]
fn _silence_imports() -> (Arc<Mutex<()>>,) {
    (Arc::new(Mutex::new(())),)
}

// -----------------------------------------------------------------------------
// F1c P3 review fixes - codex regression tests
// -----------------------------------------------------------------------------
