// =============================================================================
// File: pg/error.rs - PostgreSQL failures as bridge error classes
// =============================================================================
// PLAN-TB05 sections 3.11 and 3.15: a failure of the PostgreSQL client comes
// down to the `DriverError` the bridge runtime already understands, so the
// backoff, the pause after refused logins and the status text need nothing
// new. The texts are fixed: nothing the server said is passed on (an error
// message of a server may quote a value of a row or a user name).
//
//   Auth       28xxx (28P01 wrong password, 28000 no pg_hba rule), a failed
//              SCRAM exchange (channel binding included)
//   Config     a certificate or handshake that retrying does not change, a
//              missing database, table or privilege, a bad statement, a row
//              the server cannot take (class 22, 23, 54000: route scope)
//   Transient  network, timeout, server shutdown or overload, a read-only
//              server (25006, a failover that has not finished), a lock that
//              was not got in time (55P03), a row of a day without a
//              partition (23514 with no constraint: `partition_missing`)
// =============================================================================

use std::error::Error as _;

use tokio_postgres::error::SqlState;

use crate::bus::bridge::driver::DriverError;
use crate::bus::bridge::net::{classify_io, classify_rustls, NetFault};

/// The failure of a connection or of a statement.
pub fn map_error(error: &tokio_postgres::Error) -> DriverError {
    if let Some(db) = error.as_db_error() {
        // A row of a day no partition covers is a CHECK violation of the table
        // itself: it names no constraint (a CHECK of the table does), and it
        // is the table that is not ready, not the row that is bad.
        if db.code() == &SqlState::CHECK_VIOLATION && db.constraint().is_none() {
            return partition_missing();
        }
        return map_sqlstate(db.code());
    }
    let text = chain_text(error);
    // These carry a cause that is a plain string (or an I/O error that is not
    // a network fault), so they are told apart before the typed causes.
    if text.contains("does not allow writes") {
        return read_only();
    }
    if text.contains("does not support tls") {
        return DriverError::config("tls_unavailable", "the server does not offer TLS");
    }
    if text.contains("authentication error") {
        return DriverError::auth(
            "the login was refused (SCRAM exchange or channel binding failed)",
        );
    }
    if let Some(fault) = chain_fault(error) {
        return map_fault(fault);
    }
    if text.contains("tls handshake") {
        return map_fault(NetFault::Handshake);
    }
    if text.contains("invalid configuration") {
        return DriverError::config("pg_config", "the connection settings are not usable");
    }
    if text.contains("timed out") || text.contains("timeout") {
        return map_fault(NetFault::Timeout);
    }
    if text.contains("parsing response") || text.contains("unexpected message") {
        return DriverError::transient(
            "protocol",
            "the server sent something the client could not follow",
        );
    }
    map_fault(NetFault::Network)
}

/// What an error code of the server (SQLSTATE) means for the bridge.
pub fn map_sqlstate(state: &SqlState) -> DriverError {
    let code = state.code();
    if state == &SqlState::READ_ONLY_SQL_TRANSACTION {
        return read_only();
    }
    if state == &SqlState::QUERY_CANCELED {
        return map_fault(NetFault::Timeout);
    }
    if state == &SqlState::LOCK_NOT_AVAILABLE {
        return DriverError::transient(
            "lock_timeout",
            "a statement waited too long for a lock (SQLSTATE 55P03)",
        )
        .for_route();
    }
    if state == &SqlState::INVALID_CATALOG_NAME {
        return DriverError::config("database_missing", "the database does not exist");
    }
    if state == &SqlState::UNDEFINED_TABLE {
        return DriverError::config("table_missing", "the table does not exist (SQLSTATE 42P01)")
            .for_route();
    }
    if state == &SqlState::INSUFFICIENT_PRIVILEGE {
        return DriverError::config(
            "permission_denied",
            "the role lacks a privilege on the table (SQLSTATE 42501)",
        )
        .for_route();
    }
    if state == &SqlState::PROGRAM_LIMIT_EXCEEDED {
        return data_error(code);
    }
    let class = &code[..2.min(code.len())];
    match class {
        "28" => DriverError::auth(format!(
            "the server refused the login (credentials or rights, SQLSTATE {code})"
        )),
        "22" | "23" => data_error(code),
        "42" => DriverError::config(
            "sql_error",
            format!("the statement was refused (SQLSTATE {code})"),
        )
        .for_route(),
        "08" => DriverError::transient(
            "network",
            format!("the connection failed (SQLSTATE {code})"),
        ),
        "40" => DriverError::transient(
            "serialization",
            format!("the transaction was rolled back (SQLSTATE {code})"),
        ),
        "53" => DriverError::transient(
            "server_busy",
            format!("the server is out of resources (SQLSTATE {code})"),
        ),
        "57" => DriverError::transient(
            "server_unavailable",
            format!("the server is shutting down or starting (SQLSTATE {code})"),
        ),
        _ => DriverError::transient(
            "server_error",
            format!("the server reported an error (SQLSTATE {code})"),
        ),
    }
}

/// No partition covers a row (SQLSTATE 23514 without a constraint name): the
/// table waits for a partition of that day, so the batch is neither split nor
/// refused; it is tried again (and the maintenance makes the partition).
fn partition_missing() -> DriverError {
    DriverError::transient(
        "partition_missing",
        "no partition of the table covers the day of a row (SQLSTATE 23514)",
    )
    .for_route()
}

fn read_only() -> DriverError {
    DriverError::transient(
        "read_only",
        "the server is read-only (a standby, or a failover in progress): reconnect to the read-write service",
    )
}

fn data_error(code: &str) -> DriverError {
    DriverError::config(
        "data_error",
        format!("the server refused the data (SQLSTATE {code})"),
    )
    .for_route()
}

fn map_fault(fault: NetFault) -> DriverError {
    match fault {
        NetFault::Certificate => DriverError::config(
            "tls_certificate",
            "a certificate was refused (untrusted, expired, wrong name or pin mismatch)",
        ),
        NetFault::Handshake => DriverError::config(
            "tls_handshake",
            "the TLS handshake with the server failed (versions, ciphers or server name)",
        ),
        NetFault::Timeout => DriverError::transient("timeout", "the server did not answer in time"),
        NetFault::Network => {
            DriverError::transient("network", "the connection to the server failed")
        }
    }
}

/// The TLS or I/O failure somewhere in the source chain.
fn chain_fault(error: &tokio_postgres::Error) -> Option<NetFault> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = error.source();
    while let Some(err) = current {
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            return Some(classify_io(io));
        }
        if let Some(tls) = err.downcast_ref::<rustls::Error>() {
            return Some(classify_rustls(tls));
        }
        current = err.source();
    }
    None
}

/// The lower-cased texts of the whole chain, for the failures that carry no
/// typed cause (tokio-postgres hides its error kind).
fn chain_text(error: &tokio_postgres::Error) -> String {
    let mut out = error.to_string();
    let mut current = error.source();
    while let Some(err) = current {
        out.push_str(": ");
        out.push_str(&err.to_string());
        current = err.source();
    }
    out.to_ascii_lowercase()
}
