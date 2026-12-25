//! Measuring this server: which sources of numbers there are (`sources`), the
//! programs they need (`tools`), one measurement from start to report
//! (`session`) and where the reports are kept (`storage`).

mod record;
pub mod session;
#[cfg(unix)]
mod shell;
mod sources;
pub mod storage;
pub mod tools;

use std::sync::LazyLock;

use storage::ProfileStorage;

/// The measurements of this server, in the home directory of TentaFlow.
pub static PROFILE_STORAGE: LazyLock<ProfileStorage> =
    LazyLock::new(|| ProfileStorage::new(crate::paths::tentaflow_home()));

/// What this server tells the others with its heartbeat.
#[derive(Clone, Default)]
pub struct Offer {
    pub sources: Vec<String>,
    /// The version of `nsys`, when it is there.
    pub nsys: Option<String>,
}

/// Runs the programs to ask for their versions, so not for a thread that serves
/// others.
pub fn offer() -> Offer {
    Offer { sources: sources::available(), nsys: tools::version("nsys") }
}
