// =============================================================================
// File: db/repository/erasures.rs - what this node still has to erase
// =============================================================================
// Rows of migration v239, local to the node and never replicated: the deleted
// topic incarnations whose data is still here (`bus_topic_erasures`) and the
// deleted organizations with the databases their rows may be in
// (`org_erasures`, `org_erasure_databases`). Who does the work:
// `bus/erasure.rs` and `services/org/erasure.rs`.
//
// A row is written in the transaction that makes the deletion true, so a crash
// between the two cannot leave data nobody remembers to remove. It is found
// again by its identifiers alone (generation, organization id), never by a name.
// =============================================================================

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use super::bus_bridges::{DbBusBridge, DbBusBridgeSecret};
use super::{acquire, acquire_read, with_writer_tx, DbBusTopic};
use crate::db::DbPool;

// ---------------------------------------------------------------------------
// Topics
// ---------------------------------------------------------------------------

/// A deleted topic incarnation (and every older one of the name) whose data this
/// node still has to remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicErasure {
    pub org_id: String,
    pub topic: String,
    /// The newest incarnation that is gone; data of a later one is kept.
    pub generation: u64,
    /// When it was deleted, on the node that deleted it.
    pub deleted_at_ms: i64,
    /// The removed row, while the mesh is still to be told of the delete. Only
    /// on the node the topic was deleted on.
    pub announce_json: Option<String>,
    /// What this node itself keeps of it is gone; its rows in the shared
    /// history of the statistics may still be there.
    pub local_done: bool,
    pub attempts: u32,
}

/// Marks `topic` up to `generation`, deleted at `deleted_at_ms`, for removal from
/// this node. The mark only ever moves forward, and a new deletion starts its
/// attempts afresh. Of two deletes of one incarnation the earlier one counts:
/// the later one found nothing left to delete.
pub(crate) fn topic_erasure_mark_tx(
    tx: &Connection,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    generation: u64,
    deleted_at_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO bus_topic_erasures \
             (instance_id, org_id, topic, generation, deleted_at_ms, requested_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(instance_id, org_id, topic) DO UPDATE SET \
             deleted_at_ms = CASE \
                 WHEN excluded.generation > generation THEN excluded.deleted_at_ms \
                 WHEN excluded.generation = generation \
                     THEN MIN(deleted_at_ms, excluded.deleted_at_ms) \
                 ELSE deleted_at_ms END, \
             generation = MAX(generation, excluded.generation), local_done = 0, \
             attempts = 0, next_attempt_at_ms = 0, last_error = NULL",
        params![
            instance_id,
            org_id,
            topic,
            generation as i64,
            deleted_at_ms,
            crate::bus::now_ms()
        ],
    )?;
    Ok(())
}

/// When the incarnation of `row` was deleted, from its mark: told to the other
/// nodes with the delete, which may reach them much later.
pub(crate) fn topic_deleted_at(pool: &DbPool, row: &DbBusTopic) -> Result<Option<i64>> {
    Ok(acquire_read(pool)?
        .query_row(
            "SELECT deleted_at_ms FROM bus_topic_erasures \
             WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND generation = ?4",
            params![row.instance_id, row.org_id, row.name, row.generation as i64],
            |r| r.get(0),
        )
        .optional()?)
}

/// Notes, in the transaction that removed `row` and marked it, that the mesh is
/// still to be told of the delete.
pub(crate) fn topic_erasure_announce_tx(tx: &Connection, row: &DbBusTopic) -> Result<()> {
    tx.execute(
        "UPDATE bus_topic_erasures SET announce_json = ?4 \
         WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3",
        params![
            row.instance_id,
            row.org_id,
            row.name,
            serde_json::to_string(row)?
        ],
    )?;
    Ok(())
}

/// The mesh was told of the delete of `row`. A later delete of the name keeps
/// its own note.
pub(crate) fn topic_erasure_announced(pool: &DbPool, row: &DbBusTopic) -> Result<()> {
    acquire(pool)?.execute(
        "UPDATE bus_topic_erasures SET announce_json = NULL \
         WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND generation = ?4",
        params![row.instance_id, row.org_id, row.name, row.generation as i64],
    )?;
    Ok(())
}

/// The topics of an organization that is being erased go with it, so its marks
/// wait until that is over.
const OF_NO_PENDING_ORG: &str = "NOT EXISTS (SELECT 1 FROM org_erasures o \
     WHERE o.org_id = bus_topic_erasures.org_id AND o.state = 'pending')";

/// The instances that have a mark whose next attempt is due.
pub fn topic_erasure_instances(pool: &DbPool, now_ms: i64) -> Result<Vec<String>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT DISTINCT instance_id FROM bus_topic_erasures \
         WHERE next_attempt_at_ms <= ?1 AND {OF_NO_PENDING_ORG} ORDER BY instance_id"
    ))?;
    let ids = stmt
        .query_map(params![now_ms], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// The marks of one instance whose next attempt is due.
pub fn topic_erasures_due(
    pool: &DbPool,
    instance_id: &str,
    now_ms: i64,
) -> Result<Vec<TopicErasure>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT org_id, topic, generation, announce_json, local_done, attempts, deleted_at_ms \
         FROM bus_topic_erasures \
         WHERE instance_id = ?1 AND next_attempt_at_ms <= ?2 AND {OF_NO_PENDING_ORG} \
         ORDER BY org_id, topic"
    ))?;
    let rows = stmt
        .query_map(params![instance_id, now_ms], |r| {
            Ok(TopicErasure {
                org_id: r.get(0)?,
                topic: r.get(1)?,
                generation: r.get::<_, i64>(2)? as u64,
                announce_json: r.get(3)?,
                local_done: r.get(4)?,
                attempts: r.get::<_, i64>(5)?.max(0) as u32,
                deleted_at_ms: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// What this node keeps of the incarnations up to `generation` is gone, so a
/// later attempt has only the shared history left. `false` when a later deletion
/// raised the mark meanwhile.
pub fn topic_erasure_local_done(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    generation: u64,
) -> Result<bool> {
    Ok(acquire(pool)?.execute(
        "UPDATE bus_topic_erasures SET local_done = 1 \
         WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND generation = ?4",
        params![instance_id, org_id, topic, generation as i64],
    )? > 0)
}

/// The data up to `generation` is gone. A mark raised meanwhile by a later
/// deletion stays.
pub fn topic_erasure_done(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    topic: &str,
    generation: u64,
) -> Result<()> {
    acquire(pool)?.execute(
        "DELETE FROM bus_topic_erasures \
         WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND generation <= ?4",
        params![instance_id, org_id, topic, generation as i64],
    )?;
    Ok(())
}

/// Puts the next attempt off and records why this one failed.
pub fn topic_erasure_failed(
    pool: &DbPool,
    instance_id: &str,
    mark: &TopicErasure,
    error: &str,
    next_attempt_at_ms: i64,
) -> Result<()> {
    acquire(pool)?.execute(
        "UPDATE bus_topic_erasures SET attempts = attempts + 1, last_error = ?5, \
             next_attempt_at_ms = ?6 \
         WHERE instance_id = ?1 AND org_id = ?2 AND topic = ?3 AND generation = ?4",
        params![
            instance_id,
            mark.org_id,
            mark.topic,
            mark.generation as i64,
            error,
            next_attempt_at_ms
        ],
    )?;
    Ok(())
}

/// Forgets the marks of one instance, or of one organization in it: their data
/// went as a whole (uninstall, organization purge).
pub fn topic_erasures_forget(
    pool: &DbPool,
    instance_id: &str,
    org_id: Option<&str>,
) -> Result<usize> {
    Ok(acquire(pool)?.execute(
        "DELETE FROM bus_topic_erasures \
         WHERE instance_id = ?1 AND (?2 IS NULL OR org_id = ?2)",
        params![instance_id, org_id],
    )?)
}

// ---------------------------------------------------------------------------
// Organizations
// ---------------------------------------------------------------------------

/// Who asked for an organization to be deleted, and when. Travels with the
/// replicated status, so every node's account names the same request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgErasureRequest {
    pub request_id: String,
    #[serde(default)]
    pub requested_by: Option<String>,
    pub requested_on_node: String,
    pub requested_at_ms: i64,
}

/// The fields of an organization's operation that carry the request and the word
/// of the administrator. A build that does not know them ignores them.
pub const REQUEST_FIELD: &str = "erasure_request";
pub const CONFIRMATION_FIELD: &str = "erasure_database_cleared";
/// The account of a node that has cleared the organization (`OrganizationOnNode`
/// as JSON), sent by that node once it is done.
pub const FINISHED_FIELD: &str = "erasure_finished";

/// Where a node keeps the account another one gave once it had cleared an
/// organization: `<prefix><org_id>:<node_id>`. It stands for that node on the
/// page while the node does not answer. Settings are local: every node keeps
/// what reached it, through the ledger (`FINISHED_FIELD`) or as an answer to
/// its own page.
pub const FINISHED_PREFIX: &str = "org_erasure.finished:";

/// The administrator says the rows of a deleted organization are gone from a
/// database the nodes may not delete from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseConfirmation {
    pub target_id: String,
    pub confirmed_by: String,
    pub confirmed_at_ms: i64,
}

impl OrgErasureRequest {
    pub fn new(requested_by: Option<&str>) -> Self {
        Self {
            request_id: uuid::Uuid::new_v4().to_string(),
            requested_by: requested_by.map(str::to_string),
            requested_on_node: crate::sync::runtime::local_node_id().unwrap_or_default(),
            requested_at_ms: crate::bus::now_ms(),
        }
    }

    /// `what` as the details of an audit entry of this deletion.
    pub(crate) fn audit_details(&self, what: &str) -> String {
        format!(
            "request={} requested_on={} {what}",
            self.request_id, self.requested_on_node
        )
    }
}

/// What one node removed, summed over every attempt. `at_least`: a step was cut
/// off, or failed, after it had removed something that was not counted;
/// `database_rows_at_least` is the same for the rows in PostgreSQL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrgErasureRemoved {
    pub topics: u64,
    pub partitions: u64,
    pub bytes: u64,
    pub groups: u64,
    pub bridges: u64,
    pub statistics_rows: u64,
    pub journal_files: u64,
    pub journal_rows: u64,
    pub database_rows: u64,
    pub at_least: bool,
    pub database_rows_at_least: bool,
}

impl OrgErasureRemoved {
    pub fn add(&mut self, other: &Self) {
        self.topics += other.topics;
        self.partitions += other.partitions;
        self.bytes += other.bytes;
        self.groups += other.groups;
        self.bridges += other.bridges;
        self.statistics_rows += other.statistics_rows;
        self.journal_files += other.journal_files;
        self.journal_rows += other.journal_rows;
        self.database_rows += other.database_rows;
        self.at_least |= other.at_least;
        self.database_rows_at_least |= other.database_rows_at_least;
    }
}

/// This node's account of one deleted organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgErasure {
    pub org_id: String,
    pub org_name: String,
    pub request: OrgErasureRequest,
    /// Everything this node removes by itself is gone. A database the
    /// administrator of it has to clear is not part of this.
    pub done: bool,
    /// Nothing on this node writes rows of it any more, into a database either.
    pub writes_ended: bool,
    pub attempts: u32,
    pub next_attempt_at_ms: i64,
    pub last_error: Option<String>,
    pub removed: OrgErasureRemoved,
    pub finished_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErasureDatabaseKind {
    /// The table of a message journal bridge.
    Journal,
    /// The shared history of the traffic statistics.
    Statistics,
}

impl OrgErasureDatabase {
    /// The place in the database the bridge was set up with.
    pub fn postgres(&self) -> Option<crate::bus::bridge::journal::PgSettings> {
        Some(postgres_settings(&self.bridge)?.0)
    }

    /// Which database it is, as its administrator names it.
    pub fn place(&self) -> String {
        postgres_settings(&self.bridge)
            .map(|(settings, hosts)| place(&settings, &hosts))
            .unwrap_or_default()
    }
}

fn place(settings: &crate::bus::bridge::journal::PgSettings, hosts: &[String]) -> String {
    format!(
        "{}/{}/{}",
        hosts.join(","),
        settings.database,
        settings.schema
    )
}

/// The settings of a journal in PostgreSQL with its hosts (`host:port`), in the
/// order they are tried: the first that answers is written to. `None`
/// for a bridge that is none. A row that no longer reads as one was never one
/// that wrote.
fn postgres_settings(
    bridge: &DbBusBridge,
) -> Option<(crate::bus::bridge::journal::PgSettings, Vec<String>)> {
    use crate::bus::bridge::journal::{Backend, JournalSettings};
    use crate::bus::bridge::model::{BridgeConfig, BridgeKind};
    let config = BridgeConfig::from_row(bridge)
        .ok()
        .filter(|config| config.kind == BridgeKind::MessageLog)?;
    let settings = JournalSettings::parse(&config.endpoint, &config.auth)
        .ok()
        .filter(|settings| settings.backend == Backend::Postgres)?
        .postgres?;
    let hosts = crate::bus::bridge::supervisor::parse_hosts(&config.endpoint)
        .unwrap_or_default()
        .into_iter()
        .map(|(host, port)| format!("{}:{port}", host.to_lowercase()))
        .collect();
    Some((settings, hosts))
}

/// The id of a database in the account of a deletion: what it is for, and the
/// place itself. Nodes that were split may have written to two databases through
/// one setting, and each of them has to be cleared and confirmed.
fn target_id(
    kind: ErasureDatabaseKind,
    bridge: &DbBusBridge,
    settings: &crate::bus::bridge::journal::PgSettings,
    hosts: &[String],
) -> String {
    use sha2::{Digest, Sha256};
    let place = place(settings, hosts);
    let (what, place) = match kind {
        ErasureDatabaseKind::Statistics => ("statistics".to_string(), place),
        ErasureDatabaseKind::Journal => (
            format!("{}/{}", bridge.instance_id, bridge.bridge_id),
            format!("{place}/{}", settings.table),
        ),
    };
    let digest = hex::encode(Sha256::digest(place.as_bytes()));
    format!("{what}@{}", &digest[..16])
}

impl ErasureDatabaseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Journal => "journal",
            Self::Statistics => "statistics",
        }
    }

    fn parse(text: &str) -> Self {
        if text == "statistics" {
            Self::Statistics
        } else {
            Self::Journal
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErasureDatabaseState {
    Pending,
    /// This node removed the rows.
    Done,
    /// The administrator said the script was run.
    Confirmed,
}

impl ErasureDatabaseState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Confirmed => "confirmed",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "done" => Self::Done,
            "confirmed" => Self::Confirmed,
            _ => Self::Pending,
        }
    }
}

/// A PostgreSQL database that may hold rows of a deleted organization, as its
/// bridge described it when the organization was deleted.
#[derive(Debug, Clone)]
pub struct OrgErasureDatabase {
    pub org_id: String,
    pub target_id: String,
    pub kind: ErasureDatabaseKind,
    /// The node may delete rows there; otherwise the administrator of the
    /// database runs a script.
    pub managed: bool,
    /// What the administrator knows the bridge by.
    pub label: String,
    pub bridge: DbBusBridge,
    /// `(name, sealed value)`, bound to the bridge they were taken from.
    pub secrets: Vec<(String, String)>,
    pub state: ErasureDatabaseState,
    pub rows_deleted: u64,
    /// More may have gone than `rows_deleted` says (`OrgErasureRemoved`).
    pub rows_at_least: bool,
    pub last_error: Option<String>,
    pub confirmed_by: Option<String>,
    pub confirmed_at_ms: Option<i64>,
}

/// Whether the organization is deleted, asked inside a transaction that is
/// about to write something of it.
pub(crate) fn org_is_deleted_tx(conn: &Connection, org_id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM organizations WHERE org_id = ?1 AND status = 'deleted')",
    )?
    .query_row(params![org_id], |r| r.get(0))
}

/// Refuses, in the transaction that writes a row of `org_id`, a write that set
/// out before the organization was deleted: its data is being cleared, and the
/// row would be left behind.
pub(crate) fn refuse_if_deleted_tx(conn: &Connection, org_id: &str) -> Result<()> {
    if org_is_deleted_tx(conn, org_id)? {
        return Err(anyhow::Error::new(super::OrganizationDeleted(
            org_id.to_string(),
        )));
    }
    Ok(())
}

pub fn org_is_deleted(pool: &DbPool, org_id: &str) -> Result<bool> {
    Ok(org_is_deleted_tx(&*acquire_read(pool)?, org_id)?)
}

/// The ids of every deleted organization this node knows.
pub fn deleted_org_ids(pool: &DbPool) -> Result<Vec<String>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT org_id FROM organizations WHERE status = 'deleted' ORDER BY org_id",
    )?;
    let ids = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Records that this node has to clear `org_id`, with the databases its rows may
/// be in, in the transaction that makes it deleted. `false` when it is already
/// recorded (nothing changes then: a repeated request must not start finished
/// work again), and for the default organization, which is never erased: what the
/// nodes keep for themselves is recorded under it.
pub(crate) fn org_erasure_begin_tx(
    tx: &Transaction<'_>,
    org_id: &str,
    request: &OrgErasureRequest,
) -> Result<bool> {
    if org_id == crate::services::org::DEFAULT_ORG_ID {
        return Ok(false);
    }
    let name: Option<String> = tx
        .query_row(
            "SELECT name FROM organizations WHERE org_id = ?1",
            params![org_id],
            |r| r.get(0),
        )
        .optional()?;
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO org_erasures \
         (org_id, org_name, request_id, requested_by, requested_on_node, requested_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            org_id,
            name.unwrap_or_default(),
            request.request_id,
            request.requested_by,
            request.requested_on_node,
            request.requested_at_ms
        ],
    )?;
    if inserted == 0 {
        return Ok(false);
    }
    // Every node runs this for itself, so nothing is captured here.
    super::external_services::remove_org_tx(tx, org_id)?;
    crate::scheduler::store::remove_org_tx(tx, org_id)?;
    for database in databases_of_org_tx(tx, org_id)? {
        tx.execute(
            "INSERT OR IGNORE INTO org_erasure_databases \
             (org_id, target_id, kind, managed, label, bridge_json, secrets_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                org_id,
                database.target_id,
                database.kind.as_str(),
                database.managed,
                database.label,
                serde_json::to_string(&database.bridge)?,
                serde_json::to_string(&database.secrets)?
            ],
        )?;
    }
    Ok(true)
}

/// The PostgreSQL databases that may hold rows of an organization now: those of
/// its message journals, and the one of the shared statistics.
pub fn databases_of_org(pool: &DbPool, org_id: &str) -> Result<Vec<OrgErasureDatabase>> {
    let conn = acquire_read(pool)?;
    let tx = conn.unchecked_transaction()?;
    databases_of_org_tx(&tx, org_id)
}

fn databases_of_org_tx(tx: &Transaction<'_>, org_id: &str) -> Result<Vec<OrgErasureDatabase>> {
    let environment = crate::services::environment::node_environment_tx(tx)?.as_str();
    let journals: Vec<(String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT instance_id, bridge_id FROM bus_bridges \
             WHERE org_id = ?1 AND kind = 'message_log' AND environment = ?2 \
             ORDER BY instance_id, bridge_id",
        )?;
        let rows = stmt
            .query_map(params![org_id, environment], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        rows
    };
    let mut databases = Vec::new();
    for (instance_id, bridge_id) in journals {
        databases.extend(database_of_bridge_tx(
            tx,
            org_id,
            ErasureDatabaseKind::Journal,
            (&instance_id, org_id, &bridge_id),
        )?);
    }
    let statistics: Option<String> = tx
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![crate::metrics::traffic::settings::PG_BRIDGE_KEY],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(r) = statistics.and_then(|raw| crate::metrics::traffic::PgBridgeRef::parse(&raw)) {
        databases.extend(database_of_bridge_tx(
            tx,
            org_id,
            ErasureDatabaseKind::Statistics,
            (&r.instance_id, &r.org_id, &r.bridge_id),
        )?);
    }
    Ok(databases)
}

/// A copy of the bridge that names a database, with its secrets as they are
/// sealed: the bridge itself goes before the rows do. `None` for a bridge that is
/// not here or keeps its journal in a file.
fn database_of_bridge_tx(
    tx: &Transaction<'_>,
    org_id: &str,
    kind: ErasureDatabaseKind,
    (instance_id, bridge_org, bridge_id): (&str, &str, &str),
) -> Result<Option<OrgErasureDatabase>> {
    let Some(bridge) = super::bus_bridges::bridge_in_tx(tx, instance_id, bridge_org, bridge_id)?
    else {
        return Ok(None);
    };
    let Some((settings, hosts)) = postgres_settings(&bridge) else {
        return Ok(None);
    };
    let secrets = super::bus_bridges::bridge_secrets_tx(tx, instance_id, bridge_org, bridge_id)?
        .into_iter()
        .filter_map(|s: DbBusBridgeSecret| Some((s.name, s.encrypted_value?)))
        .collect();
    Ok(Some(OrgErasureDatabase {
        org_id: org_id.to_string(),
        target_id: target_id(kind, &bridge, &settings, &hosts),
        kind,
        managed: settings.managed,
        label: bridge.name.clone(),
        bridge,
        secrets,
        state: ErasureDatabaseState::Pending,
        rows_deleted: 0,
        rows_at_least: false,
        last_error: None,
        confirmed_by: None,
        confirmed_at_ms: None,
    }))
}

/// Deleted organizations this node has no account of yet (deleted while a build
/// before this one ran here, or taken over with a baseline) get one now. Returns
/// their ids.
pub fn org_erasures_reconcile(pool: &DbPool) -> Result<Vec<String>> {
    let unaccounted = |conn: &Connection| -> Result<Vec<String>> {
        let mut stmt = conn.prepare_cached(
            "SELECT org_id FROM organizations o WHERE status = 'deleted' AND org_id != ?1 \
             AND NOT EXISTS (SELECT 1 FROM org_erasures e WHERE e.org_id = o.org_id)",
        )?;
        let ids = stmt
            .query_map(params![crate::services::org::DEFAULT_ORG_ID], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    };
    // Looked at every round of the worker, so without the writer.
    let missing = {
        let conn = acquire_read(pool)?;
        unaccounted(&conn)?
    };
    if missing.is_empty() {
        return Ok(missing);
    }
    with_writer_tx(pool, |tx| {
        for org_id in &missing {
            org_erasure_begin_tx(
                tx,
                org_id,
                &OrgErasureRequest {
                    request_id: String::new(),
                    requested_by: None,
                    requested_on_node: String::new(),
                    requested_at_ms: crate::bus::now_ms(),
                },
            )?;
        }
        Ok(())
    })?;
    Ok(missing)
}

const ERASURE_COLUMNS: &str = "org_id, org_name, request_id, requested_by, requested_on_node, \
     requested_at_ms, state, attempts, next_attempt_at_ms, last_error, removed_json, \
     finished_at_ms, writes_ended";

fn map_erasure(r: &rusqlite::Row<'_>) -> rusqlite::Result<OrgErasure> {
    Ok(OrgErasure {
        org_id: r.get(0)?,
        org_name: r.get(1)?,
        request: OrgErasureRequest {
            request_id: r.get(2)?,
            requested_by: r.get(3)?,
            requested_on_node: r.get(4)?,
            requested_at_ms: r.get(5)?,
        },
        done: r.get::<_, String>(6)? == "done",
        attempts: r.get::<_, i64>(7)?.max(0) as u32,
        next_attempt_at_ms: r.get(8)?,
        last_error: r.get(9)?,
        removed: serde_json::from_str(&r.get::<_, String>(10)?).unwrap_or_default(),
        finished_at_ms: r.get(11)?,
        writes_ended: r.get(12)?,
    })
}

pub fn org_erasure_get(pool: &DbPool, org_id: &str) -> Result<Option<OrgErasure>> {
    Ok(acquire_read(pool)?
        .query_row(
            &format!("SELECT {ERASURE_COLUMNS} FROM org_erasures WHERE org_id = ?1"),
            params![org_id],
            map_erasure,
        )
        .optional()?)
}

/// Every deleted organization this node has an account of, newest request first.
pub fn org_erasures(pool: &DbPool) -> Result<Vec<OrgErasure>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT {ERASURE_COLUMNS} FROM org_erasures ORDER BY requested_at_ms DESC, org_id"
    ))?;
    let rows = stmt
        .query_map([], map_erasure)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// A step is about to remove data of the organization: what the node keeps itself
/// (`target_id` is `None`), or rows in a database. Its count closes this
/// (`org_erasure_add_removed`, `org_erasure_database_tried`).
pub fn org_erasure_counting(pool: &DbPool, org_id: &str, target_id: Option<&str>) -> Result<()> {
    acquire(pool)?.execute(
        "UPDATE org_erasures SET counting = ?2 WHERE org_id = ?1",
        params![org_id, target_id.unwrap_or_default()],
    )?;
    Ok(())
}

/// The work starts, perhaps again. A step that was cut off removed something
/// nobody can count any more: from here on the number is a lower bound.
pub fn org_erasure_resumed(pool: &DbPool, org_id: &str) -> Result<()> {
    with_writer_tx(pool, |tx| {
        let cut_off: Option<String> = tx
            .query_row(
                "SELECT counting FROM org_erasures WHERE org_id = ?1",
                params![org_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(target_id) = cut_off else {
            return Ok(());
        };
        if !target_id.is_empty() {
            tx.execute(
                "UPDATE org_erasure_databases SET rows_at_least = 1 \
                 WHERE org_id = ?1 AND target_id = ?2",
                params![org_id, target_id],
            )?;
        }
        add_removed_tx(
            tx,
            org_id,
            &OrgErasureRemoved {
                at_least: target_id.is_empty(),
                database_rows_at_least: !target_id.is_empty(),
                ..Default::default()
            },
        )
    })
}

/// Adds what a step removed, so a later failure or a restart does not lose the
/// count.
pub fn org_erasure_add_removed(
    pool: &DbPool,
    org_id: &str,
    removed: &OrgErasureRemoved,
) -> Result<()> {
    with_writer_tx(pool, |tx| add_removed_tx(tx, org_id, removed))
}

fn add_removed_tx(tx: &Transaction<'_>, org_id: &str, removed: &OrgErasureRemoved) -> Result<()> {
    let mut total = removed_tx(tx, org_id)?;
    total.add(removed);
    tx.execute(
        "UPDATE org_erasures SET removed_json = ?2, counting = NULL WHERE org_id = ?1",
        params![org_id, serde_json::to_string(&total)?],
    )?;
    Ok(())
}

fn removed_tx(tx: &Transaction<'_>, org_id: &str) -> Result<OrgErasureRemoved> {
    let held: Option<String> = tx
        .query_row(
            "SELECT removed_json FROM org_erasures WHERE org_id = ?1",
            params![org_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(held
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default())
}

/// Nothing on this node writes rows of the organization any more, so nothing
/// hashes with its key either: the key goes with that. It does not come back
/// from a node that still holds it (`bus_field_hash_key_write`).
pub fn org_erasure_writes_ended(pool: &DbPool, org_id: &str) -> Result<()> {
    with_writer_tx(pool, |tx| {
        tx.execute(
            "DELETE FROM bus_field_hash_keys WHERE org_id = ?1",
            params![org_id],
        )?;
        tx.execute(
            "UPDATE org_erasures SET writes_ended = 1 WHERE org_id = ?1",
            params![org_id],
        )?;
        Ok(())
    })
}

/// This node is clear: the state, its audit entry and the word to the other
/// nodes, or none of them. `account` gives what the page shows of this node from
/// the finished record; it travels in `FINISHED_FIELD`, so a node that never
/// asked this one while it ran still shows it done when it is off. `None` when
/// it was recorded before.
pub fn org_erasure_finished(
    pool: &DbPool,
    org_id: &str,
    request: &OrgErasureRequest,
    now_ms: i64,
    account: impl FnOnce(&OrgErasure, &[OrgErasureDatabase]) -> Result<String>,
) -> Result<Option<OrgErasureRemoved>> {
    let node = crate::sync::runtime::local_node_id();
    with_writer_tx(pool, |tx| {
        let finished = tx.execute(
            "UPDATE org_erasures SET state = 'done', last_error = NULL, finished_at_ms = ?2 \
             WHERE org_id = ?1 AND state = 'pending'",
            params![org_id, now_ms],
        )?;
        if finished == 0 {
            return Ok(None);
        }
        let erasure = tx.query_row(
            &format!("SELECT {ERASURE_COLUMNS} FROM org_erasures WHERE org_id = ?1"),
            params![org_id],
            map_erasure,
        )?;
        // With the status and the request, like the word of the administrator:
        // a node this reaches before the deletion starts its own clearing.
        let string = |value: String| crate::sync::ledger::FieldValue::String(value);
        let fields = std::collections::BTreeMap::from([
            ("status".to_string(), string("deleted".to_string())),
            (
                REQUEST_FIELD.to_string(),
                string(serde_json::to_string(request)?),
            ),
            (
                FINISHED_FIELD.to_string(),
                string(account(&erasure, &databases_with(tx, org_id)?)?),
            ),
        ]);
        super::record_core_capture_for_org_tx(
            tx,
            crate::sync::core_registry::CoreSyncResourceKind::Organization,
            org_id,
            org_id,
            crate::sync::runtime::SqlWriteAction::Update,
            fields,
            None,
        )?;
        let removed = removed_tx(tx, org_id)?;
        super::log_audit_tx(
            tx,
            request.requested_by.as_deref(),
            None,
            "org.data_removed",
            Some(org_id),
            Some(&request.audit_details(&serde_json::to_string(&removed)?)),
            None,
            node.as_deref(),
        )?;
        Ok(Some(removed))
    })
}

pub fn org_erasure_failed(
    pool: &DbPool,
    org_id: &str,
    error: &str,
    next_attempt_at_ms: i64,
) -> Result<()> {
    acquire(pool)?.execute(
        "UPDATE org_erasures SET attempts = attempts + 1, last_error = ?2, next_attempt_at_ms = ?3 \
         WHERE org_id = ?1 AND state = 'pending'",
        params![org_id, error, next_attempt_at_ms],
    )?;
    Ok(())
}

pub fn org_erasure_databases(pool: &DbPool, org_id: &str) -> Result<Vec<OrgErasureDatabase>> {
    databases_with(&*acquire_read(pool)?, org_id)
}

fn databases_with(conn: &Connection, org_id: &str) -> Result<Vec<OrgErasureDatabase>> {
    let mut stmt = conn.prepare(
        "SELECT org_id, target_id, kind, managed, label, bridge_json, secrets_json, state, \
                rows_deleted, last_error, confirmed_by, confirmed_at_ms, rows_at_least \
         FROM org_erasure_databases WHERE org_id = ?1 ORDER BY kind, target_id",
    )?;
    let decode = |text: String, column: usize| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, text.into())
    };
    let rows = stmt
        .query_map(params![org_id], |r| {
            Ok(OrgErasureDatabase {
                org_id: r.get(0)?,
                target_id: r.get(1)?,
                kind: ErasureDatabaseKind::parse(&r.get::<_, String>(2)?),
                managed: r.get(3)?,
                label: r.get(4)?,
                bridge: serde_json::from_str(&r.get::<_, String>(5)?)
                    .map_err(|e| decode(e.to_string(), 5))?,
                secrets: serde_json::from_str(&r.get::<_, String>(6)?)
                    .map_err(|e| decode(e.to_string(), 6))?,
                state: ErasureDatabaseState::parse(&r.get::<_, String>(7)?),
                rows_deleted: r.get::<_, i64>(8)?.max(0) as u64,
                last_error: r.get(9)?,
                confirmed_by: r.get(10)?,
                confirmed_at_ms: r.get(11)?,
                rows_at_least: r.get(12)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// What one attempt to clear a database did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatabaseAttempt {
    pub rows: u64,
    /// More may have gone than `rows` (the connection broke in a delete).
    pub at_least: bool,
    /// Why rows are left; `None`: they are all gone.
    pub error: Option<String>,
}

/// Records an attempt with the rows it removed. Once they are all gone the copied
/// secrets go as well: nothing connects there again.
pub fn org_erasure_database_tried(
    pool: &DbPool,
    org_id: &str,
    target_id: &str,
    attempt: &DatabaseAttempt,
) -> Result<()> {
    with_writer_tx(pool, |tx| {
        tx.execute(
            "UPDATE org_erasure_databases SET \
                 rows_deleted = rows_deleted + ?3, \
                 rows_at_least = MAX(rows_at_least, ?4), \
                 last_error = ?5, \
                 state = CASE WHEN ?5 IS NULL THEN 'done' ELSE state END, \
                 secrets_json = CASE WHEN ?5 IS NULL THEN '[]' ELSE secrets_json END \
             WHERE org_id = ?1 AND target_id = ?2",
            params![
                org_id,
                target_id,
                attempt.rows as i64,
                attempt.at_least,
                attempt.error
            ],
        )?;
        add_removed_tx(
            tx,
            org_id,
            &OrgErasureRemoved {
                database_rows: attempt.rows,
                database_rows_at_least: attempt.at_least,
                ..Default::default()
            },
        )
    })
}

/// The administrator says the rows are gone from a database. `false` when there
/// is no such database waiting here. The erasure is looked at again at once.
pub(crate) fn org_erasure_database_confirm_tx(
    tx: &Transaction<'_>,
    org_id: &str,
    confirmed: &DatabaseConfirmation,
) -> Result<bool> {
    let n = tx.execute(
        "UPDATE org_erasure_databases SET state = 'confirmed', confirmed_by = ?3, \
             confirmed_at_ms = ?4, last_error = NULL, secrets_json = '[]' \
         WHERE org_id = ?1 AND target_id = ?2 AND state = 'pending'",
        params![
            org_id,
            confirmed.target_id,
            confirmed.confirmed_by,
            confirmed.confirmed_at_ms
        ],
    )?;
    if n > 0 {
        tx.execute(
            "UPDATE org_erasures SET next_attempt_at_ms = 0 WHERE org_id = ?1 AND state = 'pending'",
            params![org_id],
        )?;
    }
    Ok(n > 0)
}

pub fn remember_finished(
    pool: &DbPool,
    org_id: &str,
    node_id: &str,
    account_json: &str,
) -> Result<()> {
    remember_finished_tx(&*acquire(pool)?, org_id, node_id, account_json)
}

/// Keeps the account `node_id` gave of a cleared organization. The first one
/// stays: a node is done once. Not for this node, whose own record says it, and
/// only an account of that organization that says it is done.
pub(crate) fn remember_finished_tx(
    conn: &Connection,
    org_id: &str,
    node_id: &str,
    account_json: &str,
) -> Result<()> {
    if crate::sync::runtime::local_node_id().as_deref() == Some(node_id) {
        return Ok(());
    }
    let done = serde_json::from_str::<tentaflow_protocol::OrganizationOnNode>(account_json)
        .is_ok_and(|account| {
            account.org_id == org_id
                && account
                    .erasure
                    .is_some_and(|erasure| erasure.state == "done")
        });
    if done {
        conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
            params![format!("{FINISHED_PREFIX}{org_id}:{node_id}"), account_json],
        )?;
    }
    Ok(())
}

/// Drops the kept accounts nobody shows any more: of a node that is not paired
/// with this one, or of an organization this node does not have. Earlier builds
/// kept them for good.
pub(crate) fn forget_unshown_finished_tx(conn: &Connection) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM settings WHERE substr(key, 1, length(?1)) = ?1 AND NOT EXISTS ( \
             SELECT 1 FROM organizations o, trusted_nodes n \
             WHERE settings.key = ?1 || o.org_id || ':' || n.node_id)",
        params![FINISHED_PREFIX],
    )?)
}

/// `(organizations and topics whose last attempt failed, databases waiting for
/// the word of their administrator)`.
pub fn erasure_alarm_counts(pool: &DbPool) -> Result<(u64, u64)> {
    let conn = acquire_read(pool)?;
    let count = |sql: &str| -> rusqlite::Result<u64> {
        conn.prepare_cached(sql)?
            .query_row([], |r| Ok(r.get::<_, i64>(0)?.max(0) as u64))
    };
    Ok((
        count(&format!(
            "SELECT (SELECT COUNT(*) FROM org_erasures WHERE state = 'pending' AND last_error IS NOT NULL) \
                  + (SELECT COUNT(*) FROM bus_topic_erasures \
                     WHERE last_error IS NOT NULL AND {OF_NO_PENDING_ORG})",
        ))?,
        count("SELECT COUNT(*) FROM org_erasure_databases WHERE managed = 0 AND state = 'pending'")?,
    ))
}
