// =============================================================================
// File: pg/mod.rs - the PostgreSQL client every module of the core shares
// =============================================================================
// PLAN-TB05 section 3.15. One `connect` for the message journal of the
// bridges (D2) and, later, the lakehouse modules: tokio-postgres over the
// `ClientConfig` of `bus/bridge/tls.rs` (rustls with the `ring` provider, CA,
// SPKI pin, TLS 1.2 floor, no "do not verify" switch).
//
//   * The address comes from `addr_guard` (the caller resolved the host once
//     and checked every address). The connection goes to that address
//     (`hostaddr`); the host NAME is what the TLS layer sends as SNI and
//     verifies the certificate against (`verify-full`), or the `server_name`
//     of the TLS settings.
//   * With TLS the mode is `require`: the server must speak TLS, there is no
//     fall back to plain text. Without TLS no node connects, whatever its
//     environment, unless the caller says the administrator allowed it
//     (`allow_unencrypted`; the journal bridges keep that in their settings,
//     `journal::PgSettings::allow_unencrypted`): the password of the role and
//     the rows would cross the network in plain text.
//   * SCRAM channel binding (SCRAM-SHA-256-PLUS) is on when the server offers
//     it (`prefer`), or mandatory with `require_channel_binding`.
//   * Every connect and every statement has a time limit (`lock_timeout` too,
//     when the caller sets it: a statement that waits for a lock fails with
//     SQLSTATE 55P03, a transient `lock_timeout`); failures come out
//     as `DriverError` (`error.rs`), so the pumps' backoff applies as is.
//   * One connection, no pool: the journal bridge keeps one per node.
// =============================================================================

mod error;

use std::future::Future;
use std::time::Duration;

use tentaflow_protocol::environment::NodeEnvironment;
use tokio::task::JoinHandle;
use tokio_postgres::config::{ChannelBinding, SslMode, TargetSessionAttrs};
use tokio_postgres::{Client, Config};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::bus::bridge::driver::{DriverError, ErrorClass, ResolvedHost};
use crate::bus::bridge::model::BridgeSecret;
use crate::bus::bridge::net;
use crate::bus::bridge::tls::TlsBuilt;

pub use error::{map_error, map_sqlstate};

/// How long past the server-side `statement_timeout` the client waits, so the
/// answer of the server (SQLSTATE 57014) normally arrives first.
const QUERY_GRACE: Duration = Duration::from_secs(2);

/// The time limit of a statement unless the connection sets its own.
pub(crate) const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

/// What `connect` needs. `hosts` are the addresses `addr_guard` approved.
pub struct PgConnectOptions {
    pub hosts: Vec<ResolvedHost>,
    pub database: String,
    pub user: String,
    /// `None` for certificate login (mTLS) or a server that needs none.
    pub password: Option<BridgeSecret>,
    /// `None` means no encryption (see `allow_unencrypted`).
    pub tls: Option<TlsBuilt>,
    pub env: NodeEnvironment,
    /// The administrator allowed a connection without TLS; without it `tls`
    /// must be set, on every node.
    pub allow_unencrypted: bool,
    pub application_name: String,
    /// The whole connect: TCP, TLS and login.
    pub connect_timeout: Duration,
    /// Each statement (also set on the session as `statement_timeout`).
    pub query_timeout: Duration,
    /// How long a statement waits for a lock (set on the session as
    /// `lock_timeout`); `None` leaves the server's setting (no limit).
    pub lock_timeout: Option<Duration>,
    /// Start every transaction of the session read-only
    /// (`default_transaction_read_only`), for a connection that only reads.
    pub read_only: bool,
    /// Refuse a server that is read-only (a standby): the journal must write.
    pub require_read_write: bool,
    /// Refuse a login without SCRAM-SHA-256-PLUS.
    pub require_channel_binding: bool,
}

impl PgConnectOptions {
    pub fn new(
        hosts: Vec<ResolvedHost>,
        database: impl Into<String>,
        user: impl Into<String>,
        env: NodeEnvironment,
    ) -> Self {
        Self {
            hosts,
            database: database.into(),
            user: user.into(),
            password: None,
            tls: None,
            env,
            allow_unencrypted: false,
            application_name: "tentaflow".to_string(),
            connect_timeout: Duration::from_secs(10),
            query_timeout: QUERY_TIMEOUT,
            lock_timeout: None,
            read_only: false,
            require_read_write: false,
            require_channel_binding: false,
        }
    }
}

/// One connection. Dropping it ends the connection task.
pub struct PgConnection {
    client: Client,
    task: JoinHandle<()>,
    query_timeout: Duration,
    encrypted: bool,
}

impl PgConnection {
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Whether the session runs over TLS.
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    /// The connection is gone (the server closed it or the network failed).
    pub fn is_closed(&self) -> bool {
        self.client.is_closed()
    }

    /// Runs a statement under the query time limit and maps its failure.
    /// A timed out statement leaves the session in an unknown state: the
    /// caller drops the connection (the error has class `Transient`).
    pub async fn timed<T, F>(&self, statement: F) -> Result<T, DriverError>
    where
        F: Future<Output = Result<T, tokio_postgres::Error>>,
    {
        match tokio::time::timeout(self.query_timeout + QUERY_GRACE, statement).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => Err(map_error(&e)),
            Err(_) => Err(DriverError::transient(
                "timeout",
                "the server did not answer in time",
            )),
        }
    }

    /// `SELECT 1` under the query time limit.
    pub async fn ping(&self) -> Result<(), DriverError> {
        self.timed(self.client.simple_query("SELECT 1"))
            .await
            .map(|_| ())
    }
}

impl Drop for PgConnection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The most rows one statement of [`delete_matching`] removes.
const DELETE_BATCH_ROWS: usize = 5_000;

/// How many times [`delete_matching`] goes through the partitions. A second time
/// is for rows moved between them during the first; more than a few means that
/// somebody keeps writing.
const DELETE_PASSES: usize = 5;

/// Deletes the rows of `table` that match `condition` (SQL over the columns of
/// the table, `$n` from `params`) in batches, so a large table never makes one
/// statement that outlives the time limit or holds its locks for long. A table
/// (or a partition) that does not exist holds nothing. Returns how many rows
/// went; safe to repeat, and to run on several nodes at once.
///
/// Partition by partition: `ctid` names a row within one of them only. Another
/// node may move rows into a partition made after the list of them was read
/// (`metrics::traffic::pg`, out of the default one), so the whole table is asked
/// at the end and the partitions are gone through again while it has any.
pub async fn delete_matching(
    conn: &PgConnection,
    schema: &str,
    table: &str,
    condition: &str,
    params: &[&(dyn tokio_postgres::types::ToSql + Sync)],
) -> Result<u64, DriverError> {
    let quoted = |schema: &str, table: &str| {
        format!(
            "\"{}\".\"{}\"",
            schema.replace('"', "\"\""),
            table.replace('"', "\"\"")
        )
    };
    let root = quoted(schema, table);
    let left = format!("SELECT EXISTS(SELECT 1 FROM {root} WHERE {condition})");
    let mut deleted = 0;
    for _ in 0..DELETE_PASSES {
        let leaves: Vec<String> = conn
            .timed(conn.client().query(
                "SELECT n.nspname::text, c.relname::text \
                 FROM pg_partition_tree(to_regclass($1::text)) t \
                 JOIN pg_class c ON c.oid = t.relid \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE t.isleaf ORDER BY c.relname",
                &[&root],
            ))
            .await?
            .iter()
            .map(|row| quoted(row.get(0), row.get(1)))
            .collect();
        for leaf in leaves {
            let sql = format!(
                "DELETE FROM {leaf} WHERE ctid = ANY(ARRAY(\
                 SELECT ctid FROM {leaf} WHERE {condition} LIMIT {DELETE_BATCH_ROWS}))"
            );
            loop {
                match conn.timed(conn.client().execute(&sql, params)).await {
                    Ok(0) => break,
                    Ok(rows) => deleted += rows,
                    // The retention dropped the partition meanwhile.
                    Err(e) if e.code == "table_missing" => break,
                    Err(e) => return Err(e),
                }
            }
        }
        match conn.timed(conn.client().query_one(&left, params)).await {
            Ok(row) if !row.get::<_, bool>(0) => return Ok(deleted),
            Ok(_) => {}
            Err(e) if e.code == "table_missing" => return Ok(deleted),
            Err(e) => return Err(e),
        }
    }
    Err(DriverError::transient(
        "rows_left",
        "rows to delete keep coming back to the table",
    ))
}

/// Opens a connection to the first approved address that takes it. Of several
/// failures the one that tells most is returned: a refused login, then a
/// configuration error, then a transient one.
pub async fn connect(options: &PgConnectOptions) -> Result<PgConnection, DriverError> {
    if options.tls.is_none() && !options.allow_unencrypted {
        return Err(DriverError::config(
            "tls_required",
            "PostgreSQL is reached over TLS only (set up TLS or allow the connection without encryption)",
        ));
    }
    let candidates = net::candidates(&options.hosts, false)
        .map_err(|e| DriverError::config("address_not_allowed", e))?;
    let mut worst: Option<DriverError> = None;
    for (host, addr) in candidates {
        match connect_one(options, &host, addr).await {
            Ok(connection) => return Ok(connection),
            Err(e) => {
                if worst.as_ref().is_none_or(|w| rank(e.class) > rank(w.class)) {
                    worst = Some(e);
                }
            }
        }
    }
    Err(worst.unwrap_or_else(|| DriverError::config("address_not_allowed", "no address")))
}

fn rank(class: ErrorClass) -> u8 {
    match class {
        ErrorClass::Auth => 3,
        ErrorClass::Config | ErrorClass::Unsupported => 2,
        ErrorClass::Transient => 1,
    }
}

async fn connect_one(
    options: &PgConnectOptions,
    host: &str,
    addr: std::net::SocketAddr,
) -> Result<PgConnection, DriverError> {
    // The name the certificate is verified against and the SNI name: the
    // `server_name` of the TLS settings, else the host of the bridge.
    let name = options
        .tls
        .as_ref()
        .and_then(|t| t.server_name.clone())
        .unwrap_or_else(|| host.to_string());

    let mut config = Config::new();
    config
        .host(&name)
        .hostaddr(addr.ip())
        .port(addr.port())
        .user(&options.user)
        .dbname(&options.database)
        .application_name(&options.application_name)
        .connect_timeout(options.connect_timeout)
        .keepalives(true)
        .keepalives_idle(Duration::from_secs(30))
        .tcp_user_timeout(options.query_timeout + QUERY_GRACE)
        .options(&session_options(options))
        .channel_binding(if options.require_channel_binding {
            ChannelBinding::Require
        } else {
            ChannelBinding::Prefer
        });
    if let Some(password) = &options.password {
        config.password(password.expose());
    }
    if options.require_read_write {
        config.target_session_attrs(TargetSessionAttrs::ReadWrite);
    }

    let attempt = async {
        match &options.tls {
            Some(built) => {
                let client_config = built.config_for_name(&name).map_err(|_| {
                    DriverError::config("tls_invalid", "the server name is not usable for TLS")
                })?;
                // `Require`: the server must speak TLS; never a plain fallback.
                config.ssl_mode(SslMode::Require);
                let tls = MakeRustlsConnect::new((*client_config).clone());
                let (client, connection) = config.connect(tls).await.map_err(|e| map_error(&e))?;
                Ok((client, spawn_driver(connection), true))
            }
            None => {
                config.ssl_mode(SslMode::Disable);
                let (client, connection) = config
                    .connect(tokio_postgres::NoTls)
                    .await
                    .map_err(|e| map_error(&e))?;
                Ok((client, spawn_driver(connection), false))
            }
        }
    };
    let (client, task, encrypted) = tokio::time::timeout(options.connect_timeout, attempt)
        .await
        .map_err(|_| DriverError::transient("timeout", "the server did not answer in time"))??;
    Ok(PgConnection {
        client,
        task,
        query_timeout: options.query_timeout,
        encrypted,
    })
}

/// The `options` of the startup message: the limits of the session.
fn session_options(options: &PgConnectOptions) -> String {
    let mut text = format!("-c statement_timeout={}", options.query_timeout.as_millis());
    if let Some(limit) = options.lock_timeout {
        text.push_str(&format!(" -c lock_timeout={}", limit.as_millis()));
    }
    if options.read_only {
        text.push_str(" -c default_transaction_read_only=on");
    }
    text
}

fn spawn_driver<S, T>(connection: tokio_postgres::Connection<S, T>) -> JoinHandle<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::debug!(error = %e, "pg: the connection ended with an error");
        }
    })
}
