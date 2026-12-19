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
//   Databases   rows in PostgreSQL the node may delete from. Every node does it
//               after its own part, so rows it sent late go as well; what another
//               node removed already is not there. A database of an administrator
//               (`schema_mode = external`) waits for their word instead
//               (`repo::confirm_database_cleared`).
//
// A step that fails leaves the record, with the reason, and the whole is run
// again after a pause that grows (`bus::erasure::pause_ms`). Audit entries are
// not part of any of this: they stay.
// =============================================================================

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::bus::erasure as topics;
use crate::crypto::SettingsCipher;
use crate::db::repository::erasures::{self, OrgErasure, OrgErasureRemoved};
use crate::db::DbPool;
use crate::metrics::traffic;

/// How often the records are looked at without being woken.
const TICK: Duration = Duration::from_secs(10);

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
    Databases,
}

const STEPS: [Step; 4] = [Step::Bus, Step::Journals, Step::Statistics, Step::Databases];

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
        let mut outcome = self.check_deleted(&job.org_id);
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
        erasures::org_erasure_finished(&self.pool, &job.org_id, now_ms)?;
        let removed = erasures::org_erasure_get(&self.pool, &job.org_id)?
            .map(|done| done.removed)
            .unwrap_or_default();
        tracing::info!(org_id = %job.org_id, ?removed, "organization erasure: this node is clear");
        self.audit(job, "org.data_removed", &serde_json::to_string(&removed)?)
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
            self.audit(job, "org.data_removal_failed", error)?;
        }
        Ok(())
    }

    fn audit(&self, job: &OrgErasure, action: &str, what: &str) -> anyhow::Result<()> {
        let node = crate::sync::runtime::local_node_id();
        crate::db::repository::log_audit(
            &self.pool,
            job.request.requested_by.as_deref(),
            None,
            action,
            Some(&job.org_id),
            Some(&format!(
                "request={} requested_on={} {what}",
                job.request.request_id, job.request.requested_on_node
            )),
            None,
            node.as_deref(),
        )?;
        Ok(())
    }

    /// One step, with what it removed added to the account of the organization at
    /// once: a later failure or a restart does not lose the count.
    async fn run(&self, step: Step, job: &OrgErasure) -> anyhow::Result<()> {
        let removed = match step {
            Step::Bus => self.erase_bus(&job.org_id).await?,
            Step::Journals => {
                let (dir, org_id) = (self.data_dir.clone(), job.org_id.clone());
                let erased = tokio::task::spawn_blocking(move || {
                    crate::bus::bridge::journal::sqlite::erase_org(&dir, &org_id)
                })
                .await??;
                OrgErasureRemoved {
                    journal_files: erased.files,
                    journal_rows: erased.rows,
                    ..Default::default()
                }
            }
            Step::Statistics => {
                let org_id = job.org_id.clone();
                let rows = tokio::task::spawn_blocking(move || {
                    traffic::service::store()
                        .map_or(Ok(0), |store| store.erase_org(traffic::recorder(), &org_id))
                })
                .await??;
                OrgErasureRemoved {
                    statistics_rows: rows,
                    ..Default::default()
                }
            }
            Step::Databases => return self.erase_databases(&job.org_id).await,
        };
        self.add_removed(&job.org_id, &removed)
    }

    fn add_removed(&self, org_id: &str, removed: &OrgErasureRemoved) -> anyhow::Result<()> {
        if *removed == OrgErasureRemoved::default() {
            return Ok(());
        }
        erasures::org_erasure_add_removed(&self.pool, org_id, removed)
    }

    /// Every instance installed here, also one that is disabled. An instance that
    /// fails does not keep the others waiting.
    async fn erase_bus(&self, org_id: &str) -> anyhow::Result<OrgErasureRemoved> {
        let (pool, org) = (self.pool.clone(), org_id.to_string());
        let (removed, failures) = tokio::task::spawn_blocking(move || {
            let mut removed = OrgErasureRemoved::default();
            let mut failures = Vec::new();
            let instances = crate::bus::native::installed_instances(&pool).unwrap_or_else(|e| {
                failures.push(format!("{e:#}"));
                Vec::new()
            });
            for instance_id in instances {
                let purged = crate::bus::native::with_engine(&pool, &instance_id, |engine| {
                    engine.purge_org(&org).map_err(anyhow::Error::from)
                });
                match purged.and_then(|purged| purged) {
                    Ok(report) => removed.add(&OrgErasureRemoved {
                        topics: u64::from(report.topics_deleted),
                        partitions: u64::from(report.partitions_deleted),
                        bytes: report.bytes_deleted,
                        groups: u64::from(report.groups_deleted),
                        bridges: u64::from(report.bridges_deleted),
                        ..Default::default()
                    }),
                    Err(e) => failures.push(format!("{instance_id}: {e:#}")),
                }
            }
            (removed, failures)
        })
        .await?;
        if !failures.is_empty() {
            // What the other instances removed is gone, so it is counted now.
            self.add_removed(org_id, &removed)?;
            anyhow::bail!(failures.join("; "));
        }
        if removed.bridges > 0 {
            // Their pumps were told to stop; one that is writing a batch into a
            // journal gets this long before it is dropped.
            tokio::time::sleep(
                crate::bus::bridge::supervisor::PUMP_STOP_BUDGET + Duration::from_secs(1),
            )
            .await;
        }
        Ok(removed)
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
            match self.erase_database(&database).await {
                Ok(rows) => {
                    erasures::org_erasure_database_done(
                        &self.pool,
                        org_id,
                        &database.target_id,
                        rows,
                    )?;
                    self.add_removed(
                        org_id,
                        &OrgErasureRemoved {
                            database_rows: rows,
                            ..Default::default()
                        },
                    )?;
                }
                Err(e) => {
                    let error = e.to_string();
                    erasures::org_erasure_database_failed(
                        &self.pool,
                        org_id,
                        &database.target_id,
                        &error,
                    )?;
                    failures.push(format!("{}: {error}", database.label));
                }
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
    ) -> Result<u64, traffic::ship::ShipError> {
        let target = database_target(&self.pool, self.cipher.as_deref(), database).await?;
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
        Ok(traffic::pg::erase_org(&target, &tables, &database.org_id).await?)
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
                    Err(e) => {
                        tracing::warn!(instance = %instance_id, error = %e, "bus erasure: the instance cannot be opened, will retry")
                    }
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
        let rows = traffic::store::TopicRows {
            instance_id,
            org_id: &left.mark.org_id,
            topic: &left.mark.topic,
            before_ms: left.before_ms,
            deleted_at_ms: left.mark.deleted_at_ms,
        };
        traffic::ship::erase_topic(&source, store, &rows)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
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
