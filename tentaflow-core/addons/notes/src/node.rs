// =============================================================================
// File: addons/notes/src/node.rs
// Purpose: randomness and this node's identity. Ids carry 128 random bits
//          from the WASI `random_get` the host already provides (no extra
//          dependency); the node id breaks ties between write stamps of the
//          same millisecond and names the node that runs a note's trash
//          retention. It is minted once into the node-local `note_node` row.
// Example: let id = node::random_hex(16)?;  let me = node::node_id()?;
// =============================================================================

use crate::errors::NotesError;
use std::sync::OnceLock;

use tentaflow_addon_sdk::{sql_exec, sql_query_one, SqlValue};

#[cfg(target_arch = "wasm32")]
mod wasi {
    #[link(wasm_import_module = "wasi_snapshot_preview1")]
    extern "C" {
        /// WASI preview1: fills `len` bytes at `buf`, returns an errno.
        pub fn random_get(buf: *mut u8, len: usize) -> u16;
    }
}

/// `n` random bytes from the host's OS random source.
#[cfg(target_arch = "wasm32")]
pub fn random_bytes(n: usize) -> Result<Vec<u8>, NotesError> {
    let mut buf = vec![0u8; n];
    // SAFETY: the buffer is valid for `n` writable bytes for the whole call.
    let errno = unsafe { wasi::random_get(buf.as_mut_ptr(), n) };
    if errno == 0 {
        Ok(buf)
    } else {
        Err(NotesError::internal(
            "id randomness",
            format!("random_get errno {errno}"),
        ))
    }
}

/// `n` random bytes from the OS (native builds run the tests).
#[cfg(not(target_arch = "wasm32"))]
pub fn random_bytes(n: usize) -> Result<Vec<u8>, NotesError> {
    use std::io::Read;
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|e| NotesError::internal("/dev/urandom", e))?;
    Ok(buf)
}

/// `n` random bytes as lowercase hex.
pub fn random_hex(n: usize) -> Result<String, NotesError> {
    Ok(random_bytes(n)?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

static NODE_ID: OnceLock<String> = OnceLock::new();

/// This node's id, minted on first use. Every pooled instance of the node
/// reads the same row, so they agree.
pub fn node_id() -> Result<String, NotesError> {
    if let Some(id) = NODE_ID.get() {
        return Ok(id.clone());
    }
    let read = || {
        sql_query_one("SELECT node_id FROM note_node WHERE id = 1", &[])
            .map_err(|e| NotesError::internal("node id read", e))
            .map(|r| r.and_then(|r| r.first().and_then(|v| v.as_str()).map(str::to_string)))
    };
    let id = match read()? {
        Some(id) => id,
        None => {
            sql_exec(
                "INSERT OR IGNORE INTO note_node (id, node_id) VALUES (1, ?)",
                &[SqlValue::String(random_hex(16)?)],
            )
            .map_err(|e| NotesError::internal("node id write", e))?;
            read()?.ok_or(NotesError::internal("node id", "missing"))?
        }
    };
    Ok(NODE_ID.get_or_init(|| id).clone())
}
