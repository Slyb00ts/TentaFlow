// =============================================================================
// File: services/org/erasure.rs - clearing the data of deleted topics and
//       organizations from this node
// =============================================================================
// An organization is deleted by its status, which every node learns through the
// ledger. The transaction that writes it leaves a record of the work
// (`org_erasures`), so nothing here decides whether to delete: it only finishes
// what a record names. Every node clears what it has itself, one that was off at
// its next start. Deleted topics leave such records too (`bus_topic_erasures`,
// `bus::erasure`), and one worker per process goes through both.
//
// For an organization, in this order, each step safe to repeat:
//
//   Bus         topics, groups, offsets, bridges and log directories of every
//               TentaBus instance installed here, a disabled one too. First: it
//               also ends the bridges that write the two below.
//   Journals    rows and files of the SQLite message journals.
//   Statistics  the counters in memory and in the file of this node.
//   WritesEnded from here on nothing on this node writes a row of it, also into
//               a database. The others are told: the administrator of a database
//               clears it once, after the last of them.
//   Databases   rows in PostgreSQL the node may delete from. Every node does it
//               after its own part, so rows it sent late go as well; what another
//               node removed already is not there. A database of an administrator
//               (`schema_mode = external`) waits for their word instead
//               (`repo::confirm_database_cleared`).
//
// A step that fails leaves the record, with the reason, and the whole is run
// again after a pause that grows (`bus::erasure::pause_ms`). What went is counted
// as it goes; a step cut off before its count leaves a number that says "at
// least" (`erasures::org_erasure_counting`). Audit entries are not part of any of
// this: they stay.
// =============================================================================

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tentaflow_protocol::{
    OrganizationData, OrganizationDatabase, OrganizationErasureOnNode, OrganizationOnNode,
};

use crate::bus::erasure as topics;
use crate::crypto::SettingsCipher;
use crate::db::repository::erasures::{self, OrgErasure, OrgErasureRemoved};
use crate::db::DbPool;
use crate::metrics::traffic;

/// How often the records are looked at without being woken.
const TICK: Duration = Duration::from_secs(10);

/// The longest a statement already sent to PostgreSQL goes on there: the server
/// ends it at the time limit of the session. A phone has no such journals.
#[cfg(not(any(test, target_os = "ios", target_os = "android")))]
const LAST_INSERT: Duration = crate::pg::QUERY_TIMEOUT.saturating_add(Duration::from_secs(1));
#[cfg(any(test, target_os = "ios", target_os = "android"))]
const LAST_INSERT: Duration = Duration::from_millis(50);

/// An organization turned `deleted` here, by a local call or an operation from
/// the mesh: everything that runs on it stops now, its data goes right after.
pub(crate) fn organization_deleted(org_id: &str) {
    crate::services::policy::GateCheckCache::global().invalidate_all();
    crate::services::rbac::PermissionMatrix::global().invalidate_all();
    crate::services::bus_authorizer::bump_acl_generation();
    crate::bus::topics::bump_config_generation();
    for instance in crate::bus::running_instances() {
        crate::bus::bridge::supervisor::stop_org(instance.instance_id(), org_id);
        instance.block_org(org_id);
    }
    topics::wake();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Bus,
    Journals,
    Statistics,
    WritesEnded,
    Databases,
}

const STEPS: [Step; 5] = [
    Step::Bus,
    Step::Journals,
    Step::Statistics,
    Step::WritesEnded,
    Step::Databases,
];

/// The worker. One per process: it belongs to the node, not to a bus instance.
pub struct Eraser {
    pool: DbPool,
    /// Opens the passwords of the bridges whose databases are cleared.
    cipher: Option<Arc<SettingsCipher>>,
    /// Where the journal files of the node are (`bus-log/`).
    data_dir: PathBuf,
}

/// Starts the worker. It ends with `shutdown`; a step it is in the middle of is
/// run again at the next start.
pub fn spawn(
    pool: DbPool,
    cipher: Option<Arc<SettingsCipher>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let eraser = Eraser::new(pool, cipher, crate::paths::data_dir());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
                () = eraser.round(crate::bus::now_ms()) => {
                    tokio::select! {
                        biased;
                        changed = shutdown.changed() => {
                            if changed.is_err() || *shutdown.borrow() {
                                return;
                            }
                        }
                        () = topics::woken() => {}
                        () = tokio::time::sleep(TICK) => {}
                    }
                }
            }
        }
    })
}

impl Eraser {
    pub fn new(pool: DbPool, cipher: Option<Arc<SettingsCipher>>, data_dir: PathBuf) -> Self {
        Self {
            pool,
            cipher,
            data_dir,
        }
    }

    /// Does what is due now.
    pub async fn round(&self, now_ms: i64) {
        match self.read(erasures::org_erasures_reconcile).await {
            Ok(found) => found.iter().for_each(|org_id| organization_deleted(org_id)),
            Err(e) => {
                tracing::warn!(error = %e, "organization erasure: the records cannot be completed")
            }
        }
        let due = match self.read(erasures::org_erasures).await {
            Ok(all) => all
                .into_iter()
                .filter(|job| !job.done && job.next_attempt_at_ms <= now_ms)
                .collect(),
            Err(e) => {
                tracing::warn!(error = %e, "organization erasure: the records cannot be read");
                Vec::new()
            }
        };
        for job in due {
            self.erase_organization(&job).await;
        }
        self.erase_topics(now_ms).await;
    }

    async fn read<T: Send + 'static>(
        &self,
        read: fn(&DbPool) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let pool = self.pool.clone();
        tokio::task::spawn_blocking(move || read(&pool)).await?
    }

    async fn erase_organization(&self, job: &OrgErasure) {
        let mut outcome = self
            .check_deleted(&job.org_id)
            .and_then(|()| erasures::org_erasure_resumed(&self.pool, &job.org_id));
        for step in STEPS {
            if outcome.is_err() {
                break;
            }
            outcome = self.run(step, job).await;
        }
        let now_ms = crate::bus::now_ms();
        let recorded = match outcome {
            Ok(()) => self.finish(job, now_ms),
            Err(e) => self.put_off(job, &format!("{e:#}"), now_ms),
        };
        if let Err(e) = recorded {
            tracing::warn!(org_id = %job.org_id, error = %e, "organization erasure: the outcome could not be recorded");
        }
    }

    /// The record names the work and the status allows it. The two are written
    /// together and the status has no way back, so this holds; nothing is removed
    /// if it ever does not.
    fn check_deleted(&self, org_id: &str) -> anyhow::Result<()> {
        if !erasures::org_is_deleted(&self.pool, org_id)? {
            anyhow::bail!("the organization is not deleted");
        }
        Ok(())
    }

    fn finish(&self, job: &OrgErasure, now_ms: i64) -> anyhow::Result<()> {
        if let Some(removed) = erasures::org_erasure_finished(
            &self.pool,
            &job.org_id,
            &job.request,
            now_ms,
            finished_account,
        )? {
            tracing::info!(org_id = %job.org_id, ?removed, "organization erasure: this node is clear");
        }
        Ok(())
    }

    fn put_off(&self, job: &OrgErasure, error: &str, now_ms: i64) -> anyhow::Result<()> {
        tracing::error!(
            org_id = %job.org_id, attempts = job.attempts + 1, error,
            "organization erasure: data of a deleted organization is still here, will retry"
        );
        erasures::org_erasure_failed(
            &self.pool,
            &job.org_id,
            error,
            now_ms + topics::pause_ms(job.attempts),
        )?;
        // Once: the attempts go on every hour.
        if job.attempts == 0 {
            let node = crate::sync::runtime::local_node_id();
            crate::db::repository::log_audit(
                &self.pool,
                job.request.requested_by.as_deref(),
                None,
                "org.data_removal_failed",
                Some(&job.org_id),
                Some(&job.request.audit_details(error)),
                None,
                node.as_deref(),
            )?;
        }
        Ok(())
    }

    async fn run(&self, step: Step, job: &OrgErasure) -> anyhow::Result<()> {
        match step {
            Step::Bus => self.erase_bus(&job.org_id).await,
            Step::Journals => {
                let dir = self.data_dir.clone();
                self.counted(&job.org_id, move |org_id| {
                    let erased = crate::bus::bridge::journal::sqlite::erase_org(&dir, org_id)?;
                    Ok(OrgErasureRemoved {
                        journal_files: erased.files,
                        journal_rows: erased.rows,
                        ..Default::default()
                    })
                })
                .await
            }
            Step::Statistics => {
                self.counted(&job.org_id, |org_id| {
                    let rows = traffic::service::store()
                        .map_or(Ok(0), |store| store.erase_org(traffic::recorder(), org_id))?;
                    Ok(OrgErasureRemoved {
                        statistics_rows: rows,
                        ..Default::default()
                    })
                })
                .await
            }
            Step::WritesEnded => self.writes_ended(job).await,
            Step::Databases => self.erase_databases(&job.org_id).await,
        }
    }

    async fn counted(
        &self,
        org_id: &str,
        remove: impl FnOnce(&str) -> anyhow::Result<OrgErasureRemoved> + Send + 'static,
    ) -> anyhow::Result<()> {
        let (pool, org_id) = (self.pool.clone(), org_id.to_string());
        tokio::task::spawn_blocking(move || {
            count_removal(&pool, &org_id, || remove(&org_id)).map(|_| ())
        })
        .await?
    }

    /// Every instance installed here, also one that is disabled. An instance that
    /// fails does not keep the others waiting.
    async fn erase_bus(&self, org_id: &str) -> anyhow::Result<()> {
        let (pool, org) = (self.pool.clone(), org_id.to_string());
        let (bridges, failures) = tokio::task::spawn_blocking(move || {
            let mut bridges = 0;
            let mut failures = Vec::new();
            let instances = crate::bus::native::installed_instances(&pool).unwrap_or_else(|e| {
                failures.push(format!("{e:#}"));
                Vec::new()
            });
            for instance_id in instances {
                let purged = crate::bus::native::with_engine(&pool, &instance_id, |engine| {
                    count_removal(&pool, &org, || {
                        let report = engine.purge_org(&org)?;
                        Ok(OrgErasureRemoved {
                            topics: u64::from(report.topics_deleted),
                            partitions: u64::from(report.partitions_deleted),
                            bytes: report.bytes_deleted,
                            groups: u64::from(report.groups_deleted),
                            bridges: u64::from(report.bridges_deleted),
                            at_least: report.at_least,
                            ..Default::default()
                        })
                    })
                });
                match purged.and_then(|purged| purged) {
                    Ok(removed) => bridges += removed.bridges,
                    Err(e) => failures.push(format!("{instance_id}: {e:#}")),
                }
            }
            (bridges, failures)
        })
        .await?;
        if bridges > 0 {
            // Their pumps were told to stop; one that is writing a batch into a
            // journal gets this long before it is dropped.
            tokio::time::sleep(
                crate::bus::bridge::supervisor::PUMP_STOP_BUDGET + Duration::from_secs(1),
            )
            .await;
        }
        if !failures.is_empty() {
            anyhow::bail!(failures.join("; "));
        }
        Ok(())
    }

    /// The bridges have ended and the statistics count nothing of it any more; a
    /// batch of them read before that is on its way at most, and is waited for. So
    /// is the last `INSERT` of a journal in PostgreSQL: the server finishes it
    /// although the bridge that sent it is gone, and its rows would come after the
    /// delete that is meant to find them.
    async fn writes_ended(&self, job: &OrgErasure) -> anyhow::Result<()> {
        if let Some(store) = traffic::service::store() {
            drop(store.hold_shipping().await);
        }
        let journals = erasures::org_erasure_databases(&self.pool, &job.org_id)?
            .iter()
            .any(|database| database.kind == erasures::ErasureDatabaseKind::Journal);
        if journals && !job.writes_ended {
            tokio::time::sleep(LAST_INSERT).await;
        }
        #[cfg(test)]
        topics::test_hooks::reach("org_writes_ended", &job.org_id, "");
        erasures::org_erasure_writes_ended(&self.pool, &job.org_id)
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    async fn erase_databases(&self, _org_id: &str) -> anyhow::Result<()> {
        Ok(())
    }

    /// The databases the node may delete from. One that cannot be reached does
    /// not keep the others waiting.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    async fn erase_databases(&self, org_id: &str) -> anyhow::Result<()> {
        use erasures::ErasureDatabaseState::Pending;
        let mut failures = Vec::new();
        for database in erasures::org_erasure_databases(&self.pool, org_id)? {
            if !database.managed || database.state != Pending {
                continue;
            }
            erasures::org_erasure_counting(&self.pool, org_id, Some(&database.target_id))?;
            let tried = self.erase_database(&database).await;
            erasures::org_erasure_database_tried(&self.pool, org_id, &database.target_id, &tried)?;
            if let Some(error) = tried.error {
                failures.push(format!("{}: {error}", database.label));
            }
        }
        if !failures.is_empty() {
            anyhow::bail!(failures.join("; "));
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    async fn erase_database(
        &self,
        database: &erasures::OrgErasureDatabase,
    ) -> erasures::DatabaseAttempt {
        let target = match database_target(&self.pool, self.cipher.as_deref(), database).await {
            Ok(target) => target,
            Err(e) => {
                return erasures::DatabaseAttempt {
                    error: Some(e.to_string()),
                    ..Default::default()
                }
            }
        };
        // A batch of statistics read from the file before it was cleared must not
        // arrive after the delete.
        let _shipping = match (database.kind, traffic::service::store()) {
            (erasures::ErasureDatabaseKind::Statistics, Some(store)) => {
                Some(store.hold_shipping().await)
            }
            _ => None,
        };
        let tables = database_tables(database);
        let tables: Vec<&str> = tables.iter().map(String::as_str).collect();
        match traffic::pg::erase_org(&target, &tables, &database.org_id).await {
            Ok(rows) => erasures::DatabaseAttempt {
                rows,
                ..Default::default()
            },
            Err(stopped) => erasures::DatabaseAttempt {
                rows: stopped.deleted,
                at_least: stopped.reached,
                error: Some(traffic::ship::ShipError::from(stopped.error).to_string()),
            },
        }
    }

    /// The deleted topics of every instance: what this node keeps of them, then
    /// their rows in the shared history of the statistics.
    async fn erase_topics(&self, now_ms: i64) {
        let pool = self.pool.clone();
        let remains = tokio::task::spawn_blocking(move || {
            let instances = match erasures::topic_erasure_instances(&pool, now_ms) {
                Ok(instances) => instances,
                Err(e) => {
                    tracing::warn!(error = %e, "bus erasure: the deleted topics cannot be read");
                    return Vec::new();
                }
            };
            let installed = match crate::bus::native::installed_instances(&pool) {
                Ok(installed) => installed,
                Err(e) => {
                    tracing::warn!(error = %e, "bus erasure: the instances cannot be read");
                    return Vec::new();
                }
            };
            let mut remains = Vec::new();
            for instance_id in instances {
                // An instance that is gone took its data with it.
                if !installed.contains(&instance_id) {
                    if let Err(e) = erasures::topic_erasures_forget(&pool, &instance_id, None) {
                        tracing::warn!(error = %e, "bus erasure: the outcome could not be recorded");
                    }
                    continue;
                }
                match crate::bus::native::with_engine(&pool, &instance_id, |engine| {
                    engine.erase_deleted_topics(now_ms)
                }) {
                    Ok(left) => {
                        remains.extend(left.into_iter().map(|left| (instance_id.clone(), left)))
                    }
                    Err(e) => instance_failed(&pool, &instance_id, &format!("{e:#}"), now_ms),
                }
            }
            remains
        })
        .await
        .unwrap_or_default();
        for (instance_id, left) in remains {
            match self.erase_shared_topic_rows(&instance_id, &left).await {
                Ok(()) => {
                    if let Err(e) = topics::finish_topic(&self.pool, &instance_id, &left.mark) {
                        tracing::warn!(error = %e, "bus erasure: the outcome could not be recorded");
                    }
                }
                Err(e) => topics::topic_failed(&self.pool, &instance_id, &left.mark, &e, now_ms),
            }
        }
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    async fn erase_shared_topic_rows(
        &self,
        _instance_id: &str,
        _left: &topics::TopicRemains,
    ) -> Result<(), String> {
        Ok(())
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    async fn erase_shared_topic_rows(
        &self,
        instance_id: &str,
        left: &topics::TopicRemains,
    ) -> Result<(), String> {
        let Some(store) = traffic::service::store() else {
            return Ok(());
        };
        let source = traffic::ship::BridgeSource {
            pool: self.pool.clone(),
            cipher: self.cipher.clone(),
        };
        let rows = || {
            topics::statistics_left(&self.pool, instance_id, left)
                .map_err(|e| traffic::ship::ShipError::local("topic_unreadable", e.to_string()))
        };
        traffic::ship::erase_topic(&source, store, rows)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Runs a step that removes something, with the mark that it is being counted: a
/// step that fails, or never gets to its count, may have removed more than the
/// account of the organization says, and the account then says so.
fn count_removal(
    pool: &DbPool,
    org_id: &str,
    remove: impl FnOnce() -> anyhow::Result<OrgErasureRemoved>,
) -> anyhow::Result<OrgErasureRemoved> {
    erasures::org_erasure_counting(pool, org_id, None)?;
    let outcome = remove();
    #[cfg(test)]
    topics::test_hooks::reach("org_data_removed", org_id, "");
    let unknown = OrgErasureRemoved {
        at_least: true,
        ..Default::default()
    };
    erasures::org_erasure_add_removed(pool, org_id, outcome.as_ref().unwrap_or(&unknown))?;
    outcome
}

/// The instance does not open, so none of its deleted topics can be looked at:
/// each waits with the reason, where the alarm sees it.
fn instance_failed(pool: &DbPool, instance_id: &str, error: &str, now_ms: i64) {
    match erasures::topic_erasures_due(pool, instance_id, now_ms) {
        Ok(marks) => marks
            .iter()
            .for_each(|mark| topics::topic_failed(pool, instance_id, mark, error, now_ms)),
        Err(e) => {
            tracing::warn!(instance = %instance_id, error = %e, "bus erasure: the deleted topics cannot be read")
        }
    }
}

/// This node's clearing of an organization as the page shows it.
pub(crate) fn erasure_on_node(
    erasure: &OrgErasure,
    databases: &[erasures::OrgErasureDatabase],
) -> OrganizationErasureOnNode {
    OrganizationErasureOnNode {
        state: match (&erasure.last_error, erasure.done) {
            (_, true) => "done",
            (Some(_), false) => "failed",
            (None, false) => "running",
        }
        .to_string(),
        writes_ended: erasure.writes_ended,
        removed: OrganizationData {
            topics: erasure.removed.topics,
            partitions: erasure.removed.partitions,
            bytes: erasure.removed.bytes,
            groups: erasure.removed.groups,
            bridges: erasure.removed.bridges,
            statistics_rows: erasure.removed.statistics_rows,
            journal_rows: erasure.removed.journal_rows,
            at_least: erasure.removed.at_least,
        },
        error: erasure.last_error.clone(),
        finished_at_ms: erasure.finished_at_ms,
        databases: databases.iter().map(database_on_node).collect(),
    }
}

/// What a node that is done says of it to the others: the account of the
/// deletion only, what it holds now is asked anew.
pub(crate) fn finished_account(
    erasure: &OrgErasure,
    databases: &[erasures::OrgErasureDatabase],
) -> anyhow::Result<String> {
    Ok(serde_json::to_string(&OrganizationOnNode {
        org_id: erasure.org_id.clone(),
        data: OrganizationData::default(),
        kept_s3_keys: Vec::new(),
        erasure: Some(erasure_on_node(erasure, databases)),
    })?)
}

pub(crate) fn database_on_node(database: &erasures::OrgErasureDatabase) -> OrganizationDatabase {
    use erasures::ErasureDatabaseState::Pending;
    OrganizationDatabase {
        target_id: database.target_id.clone(),
        label: database.label.clone(),
        place: database.place(),
        kind: database.kind.as_str().to_string(),
        managed: database.managed,
        rows: None,
        state: if database.state == Pending && database.last_error.is_some() {
            "failed".to_string()
        } else {
            database.state.as_str().to_string()
        },
        rows_deleted: database.rows_deleted,
        rows_at_least: database.rows_at_least,
        error: database.last_error.clone(),
        confirmed_by: database.confirmed_by.clone(),
        confirmed_at_ms: database.confirmed_at_ms,
        script: database_script(database),
    }
}

/// What the administrator of the database runs to remove the rows.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn database_script(database: &erasures::OrgErasureDatabase) -> String {
    let Some(settings) = database.postgres() else {
        return String::new();
    };
    let tables = database_tables(database);
    let tables: Vec<&str> = tables.iter().map(String::as_str).collect();
    traffic::pg::erase_org_script(&settings.schema, &tables, &database.org_id)
}

#[cfg(any(target_os = "ios", target_os = "android"))]
fn database_script(_database: &erasures::OrgErasureDatabase) -> String {
    String::new()
}

/// The tables of a database that may hold rows of an organization.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn database_tables(database: &erasures::OrgErasureDatabase) -> Vec<String> {
    match database.kind {
        erasures::ErasureDatabaseKind::Statistics => vec![
            traffic::pg::MINUTE_TABLE.to_string(),
            traffic::pg::HOUR_TABLE.to_string(),
        ],
        erasures::ErasureDatabaseKind::Journal => database
            .postgres()
            .map(|settings| settings.table)
            .into_iter()
            .collect(),
    }
}

/// The connection to a recorded database. The bridge of the statistics lives on
/// in another organization, and its password may have been changed since: what it
/// has now is used as long as it still points at the same database.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) async fn database_target(
    pool: &DbPool,
    cipher: Option<&SettingsCipher>,
    database: &erasures::OrgErasureDatabase,
) -> Result<traffic::pg::PgTarget, traffic::ship::ShipError> {
    use crate::db::repository::bus_bridges;
    let copied = &database.bridge;
    let key = (
        copied.instance_id.as_str(),
        copied.org_id.as_str(),
        copied.bridge_id.as_str(),
    );
    let current = bus_bridges::bus_bridge_get(pool, key.0, key.1, key.2)
        .ok()
        .flatten()
        .filter(|now| now.endpoint_json == copied.endpoint_json);
    let (bridge, secrets) = match current {
        Some(now) => {
            let secrets = bus_bridges::bus_bridge_secret_list(pool, key.0, key.1, key.2)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|secret| Some((secret.name, secret.encrypted_value?)))
                .collect();
            (now, secrets)
        }
        None => (copied.clone(), database.secrets.clone()),
    };
    let env = crate::services::environment::get_node_environment(pool);
    traffic::ship::erasure_target(&bridge, &secrets, cipher, env).await
}

/// What the operator has to look at: nodes that cannot clear their data, and
/// databases nobody confirmed yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ErasureAlarms {
    /// Deleted organizations and topics whose data a failed attempt left here.
    pub failing: u64,
    /// Databases that wait for the word of their administrator.
    pub waiting_for_confirmation: u64,
}

pub fn alarms(pool: &DbPool) -> anyhow::Result<ErasureAlarms> {
    let (failing, waiting_for_confirmation) = erasures::erasure_alarm_counts(pool)?;
    Ok(ErasureAlarms {
        failing,
        waiting_for_confirmation,
    })
}

#[cfg(test)]
#[path = "erasure_tests.rs"]
mod tests;
