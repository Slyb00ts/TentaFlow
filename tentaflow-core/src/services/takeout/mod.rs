// ===== File: services/takeout/mod.rs - all data of this server in one folder, in files that open without TentaFlow =====

pub mod buckets;
pub mod clean;
pub mod databases;
pub mod describe;
pub mod files;
pub mod folder;
pub mod messages;
pub mod names;
pub mod place;
pub mod processes;
pub mod registers;
pub mod rows;
#[cfg(test)]
mod rows_tests;
pub mod run;
#[cfg(test)]
mod run_tests;
pub mod service;
#[cfg(test)]
mod service_tests;
pub mod sources;
pub mod state;
pub mod tables;
pub mod vectors;
#[cfg(test)]
mod whole_tests;

/// The present moment as the lists of a takeout write it.
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
