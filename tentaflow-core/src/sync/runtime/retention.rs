// =============================================================================
// File: sync/runtime/retention.rs - bounded retention of addon-SQL sync state
// =============================================================================
//
// Every replicated addon-SQL write leaves copies behind: the capture row in the
// addon database, the operation in the ledger, outbox rows on the source, an
// inbox row and an applied marker on every replica. One pass here trims each of
// them under rules that never drop what a peer may still need:
//
// - capture rows: once ledgered (the operation carries the same statement);
// - inbox rows + applied markers: once the entry settled long enough ago, the
//   author's chain frontier answers any re-delivery, and no snapshot is stored;
// - closed conflicts: after the conflict retention period;
// - operations: an UPDATE superseded by the next write of the same author to
//   the same row (by primary key) when that write is the same statement and no
//   write of that author to the table whose rows its text does not name lies
//   between them; acknowledged by every target, past the compaction age. It
//   keeps its signed chain position. INSERTs and DELETEs are never compacted:
//   a late joiner replaying INSERT, (DELETE), INSERT would hit the key;
// - chunks and manifests of addon files (`[[file_store]]`): at once when the
//   file's row is a tombstone, otherwise once every target has the bytes and
//   the operation is past the compaction age. A node that never got them
//   (late, joined by baseline) reads the file by a mesh fetch from a holder.
//   `core.blob` chunks stay: nothing could repair them.
//
// Each step does bounded work per pass, so the scheduler can call it often.

use super::*;
use crate::sync::ledger::RetainedRow;

/// Ages and batch size of one retention pass.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RetentionConfig {
    /// A ledgered capture row is kept this long after it was ledgered.
    pub capture_grace_ms: i64,
    /// An applied inbox entry (and its applied marker) is kept this long.
    pub applied_inbox_age_ms: i64,
    /// Closed conflicts, and terminal inbox conflicts without an open one, are
    /// kept this long.
    pub conflict_retention_ms: i64,
    /// A superseded operation is compacted no sooner than this after it was
    /// minted.
    pub compaction_age_ms: i64,
    /// Upper bound of rows each step touches in one pass.
    pub batch: usize,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        const MINUTE: i64 = 60 * 1000;
        Self {
            capture_grace_ms: 10 * MINUTE,
            applied_inbox_age_ms: 60 * MINUTE,
            conflict_retention_ms: 30 * 24 * 60 * MINUTE,
            compaction_age_ms: 24 * 60 * MINUTE,
            batch: 512,
        }
    }
}

/// What one retention pass removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RetentionReport {
    pub captures_deleted: usize,
    pub captures_missing_in_ledger: usize,
    pub conflicts_deleted: usize,
    pub inbox_removed: usize,
    pub applied_markers_deleted: usize,
    pub candidates_queued: usize,
    pub operations_compacted: usize,
}

impl RetentionReport {
    fn removed_anything(&self) -> bool {
        self.captures_deleted
            + self.conflicts_deleted
            + self.inbox_removed
            + self.operations_compacted
            > 0
    }
}

/// Runs one pass over every installed addon that uses SQL storage. Returns
/// `Ok(None)` before the runtime is initialized.
pub fn run_sync_retention() -> LedgerResult<Option<RetentionReport>> {
    let Some(runtime) = SYNC_RUNTIME.get() else {
        return Ok(None);
    };
    let addon_ids = crate::addon::storage_sql_exec::installed_sql_addon_ids(&runtime.db)
        .map_err(|e| SyncLedgerError::Runtime(e.to_string()))?;
    let report = runtime.run_retention(&RetentionConfig::default(), &addon_ids, now_ms())?;
    if report.removed_anything() {
        debug!(?report, "sync retention pass");
    }
    Ok(Some(report))
}

/// An inbox row key with the operation it holds.
type InboxRow = (Vec<u8>, OperationId);

pub(super) type PrimaryKeyCache = HashMap<(String, String, String), Option<Vec<String>>>;

/// What one addon-SQL operation writes, as far as its text tells.
enum RowWrite {
    /// One row, named by its full primary key. `update` is the statement
    /// identity of an UPDATE of that row alone, the only write a later one may
    /// supersede. `may_write_another`: it counts as an unkeyed write as well.
    Row {
        row_key: [u8; 32],
        table_key: [u8; 32],
        update: Option<[u8; 32]>,
        may_write_another: bool,
    },
    /// Rows of the table its text does not identify (a predicate, a partial
    /// key, `INSERT ... SELECT`, a table this node lacks).
    Unkeyed { table_key: [u8; 32] },
}

fn length_prefixed_hash<'a>(parts: impl IntoIterator<Item = &'a str>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().into()
}

/// The row the text of an addon write names.
pub(super) struct NamedRow {
    /// Its primary-key values.
    pub(super) key: Vec<serde_json::Value>,
    /// The write may touch another row too, or instead.
    pub(super) may_write_another: bool,
}

/// The one row an addon write names, `None` when its text does not identify a
/// row (a predicate, a partial key, `INSERT ... SELECT`, a table this node
/// lacks).
pub(super) fn named_row(
    capture: &SqlWriteCapture,
    pk_cache: &mut PrimaryKeyCache,
) -> Option<NamedRow> {
    use crate::addon::sql_shape::{insert_key_params, may_write_another_row, statement_key_params};
    let primary_key = pk_cache
        .entry((
            capture.org_id.clone(),
            capture.addon_id.clone(),
            capture.table_name.to_ascii_lowercase(),
        ))
        .or_insert_with_key(|(org, addon, table)| {
            crate::addon::storage_sql_exec::primary_key_columns(org, addon, table)
                .ok()
                .flatten()
        })
        .as_deref()?;
    let key_params = match capture.action {
        SqlWriteAction::Update | SqlWriteAction::Delete => {
            statement_key_params(&capture.query, primary_key)
        }
        SqlWriteAction::Insert => insert_key_params(&capture.query, primary_key),
    };
    let key = key_params?
        .into_iter()
        .map(|param| capture.params.get(param.checked_sub(1)?).cloned())
        .collect::<Option<Vec<_>>>()?;
    Some(NamedRow {
        key,
        may_write_another: may_write_another_row(&capture.query, primary_key),
    })
}

impl SyncRuntime {
    pub(crate) fn run_retention(
        &self,
        config: &RetentionConfig,
        addon_ids: &[String],
        now_ms: i64,
    ) -> LedgerResult<RetentionReport> {
        let _retention = self.push_state.retention_lock.lock();
        let mut report = RetentionReport::default();
        self.prune_addon_tables(config, addon_ids, now_ms, &mut report);
        let result = self
            .prune_settled_inbox(config, now_ms, &mut report)
            .and_then(|()| self.index_superseded_operations(config, &mut report))
            .and_then(|()| self.compact_superseded_operations(config, now_ms, &mut report))
            .and_then(|()| self.compact_file_operations(config, now_ms, &mut report));
        // Whatever the pass got through is handed to the OS once.
        self.ledger.persist_retention()?;
        result.map(|()| report)
    }

    /// Whether `operation`, a full UPDATE or DELETE arriving for a chain
    /// position this node holds only as a placeholder, was overtaken here: a
    /// later write of the same author to the same row is already held. Applying
    /// it now would replay that author's writes to the row out of order - it is
    /// what happens when a peer re-sends an operation another peer compacted
    /// before relaying the chain - so the position stays a placeholder. A later
    /// write that names the row counts even if it may have written another one:
    /// an old DELETE applied over it could not be taken back.
    pub(super) fn overtaken_on_this_node(&self, operation: &SyncOperation) -> LedgerResult<bool> {
        if operation.addon_store().is_none()
            || !matches!(
                operation.body.action,
                ActionType::Update | ActionType::Delete
            )
        {
            return Ok(false);
        }
        let _retention = self.push_state.retention_lock.lock();
        let author = operation.body.actor_node_id.as_str();
        let mut pk_cache = PrimaryKeyCache::new();
        let Some(RowWrite::Row { row_key, .. }) = self.row_write(operation, &mut pk_cache) else {
            return Ok(false);
        };
        // Bring the author's index up to the admitted tip first; the scan is
        // persisted, so this is paid once per position, not per upgrade.
        let mut report = RetentionReport::default();
        self.index_author(author, usize::MAX, &mut pk_cache, &mut report)?;
        self.ledger.persist_retention()?;
        Ok(self
            .ledger
            .retention_row(author, &row_key)?
            .is_some_and(|row| row.node_seq > operation.body.node_seq))
    }

    fn prune_addon_tables(
        &self,
        config: &RetentionConfig,
        addon_ids: &[String],
        now_ms: i64,
        report: &mut RetentionReport,
    ) {
        use crate::addon::storage_sql_exec as exec;
        let org_id = crate::services::org::DEFAULT_ORG_ID;
        for addon_id in addon_ids {
            let held = |op_id: OperationId| self.ledger.holds_operation(op_id).unwrap_or(true);
            match exec::prune_ledgered_captures(
                org_id,
                addon_id,
                now_ms - config.capture_grace_ms,
                config.batch,
                &held,
            ) {
                Ok(pruned) => {
                    report.captures_deleted += pruned.deleted;
                    report.captures_missing_in_ledger += pruned.missing_in_ledger;
                }
                Err(e) => warn!(addon_id, "sync retention: capture prune failed: {e}"),
            }
            match exec::prune_closed_conflicts(
                org_id,
                addon_id,
                now_ms - config.conflict_retention_ms,
                config.batch,
            ) {
                Ok(deleted) => report.conflicts_deleted += deleted,
                Err(e) => warn!(addon_id, "sync retention: conflict prune failed: {e}"),
            }
        }
    }

    /// Removes settled addon-SQL inbox entries, walking the inbox one page per
    /// pass. An applied entry takes its applied marker along: with the entry gone
    /// the operation can no longer be drained again, and a re-delivery stops at
    /// the author's chain frontier. Markers stay while a snapshot is stored,
    /// because a snapshot restore re-applies operations and relies on them.
    fn prune_settled_inbox(
        &self,
        config: &RetentionConfig,
        now_ms: i64,
        report: &mut RetentionReport,
    ) -> LedgerResult<()> {
        let cursor = self.ledger.retention_inbox_cursor()?;
        let page = self.ledger.inbox_page(cursor.as_deref(), config.batch)?;
        let next_cursor = (page.len() >= config.batch)
            .then(|| page.last().map(|(key, _)| key.clone()))
            .flatten();
        let snapshots_held = self.ledger.has_snapshots()?;
        let mut applied: BTreeMap<(String, String), Vec<InboxRow>> = BTreeMap::new();
        for (key, entry) in page {
            if entry.operation.addon_store().is_none() {
                continue;
            }
            let terminal_conflict =
                entry.conflicted && !entry.ordering_exhausted && !entry.schema_pending;
            if !entry.applied && !terminal_conflict {
                continue;
            }
            if entry.settled_at_ms == 0 {
                // Settled before the time was recorded: its age starts now.
                self.ledger.stamp_inbox_settled(&key, now_ms)?;
                continue;
            }
            let body = &entry.operation.body;
            let op_id = entry.operation.op_id;
            if entry.applied {
                if snapshots_held || now_ms - entry.settled_at_ms < config.applied_inbox_age_ms {
                    continue;
                }
                applied
                    .entry((body.org_id.clone(), body.addon_id.clone()))
                    .or_default()
                    .push((key, op_id));
                continue;
            }
            if now_ms - entry.settled_at_ms < config.conflict_retention_ms {
                continue;
            }
            match crate::addon::storage_sql_exec::has_open_conflict(
                &body.org_id,
                &body.addon_id,
                op_id,
            ) {
                Ok(false) => {
                    self.ledger.remove_inbox_entry(&key)?;
                    report.inbox_removed += 1;
                }
                Ok(true) => {}
                Err(e) => {
                    warn!(addon_id = %body.addon_id, "sync retention: conflict lookup failed: {e}")
                }
            }
        }
        for ((org_id, addon_id), entries) in applied {
            // The marker is the only guard against a second apply while any
            // other row of the same operation could still be drained.
            let mut removable = Vec::with_capacity(entries.len());
            for (key, op_id) in entries {
                let settled_everywhere = self
                    .ledger
                    .inbox_entries_for_operation(op_id)?
                    .iter()
                    .all(|other| other.applied || (other.conflicted && !other.ordering_exhausted));
                if settled_everywhere {
                    removable.push((key, op_id));
                }
            }
            let op_ids: Vec<OperationId> = removable.iter().map(|(_, op_id)| *op_id).collect();
            match crate::addon::storage_sql_exec::delete_applied_markers(
                &org_id, &addon_id, &op_ids,
            ) {
                Ok(deleted) => {
                    report.applied_markers_deleted += deleted;
                    for (key, _) in removable {
                        self.ledger.remove_inbox_entry(&key)?;
                        report.inbox_removed += 1;
                    }
                }
                Err(e) => warn!(addon_id, "sync retention: applied marker prune failed: {e}"),
            }
        }
        self.ledger
            .set_retention_inbox_cursor(next_cursor.as_deref())
    }

    /// Advances the per-author scan of the chains this node holds and queues
    /// every operation a newer one of the same author supersedes.
    fn index_superseded_operations(
        &self,
        config: &RetentionConfig,
        report: &mut RetentionReport,
    ) -> LedgerResult<()> {
        let mut authors = vec![self.local_node_id.clone()];
        for author in self.ledger.frontier_node_ids()? {
            if author != self.local_node_id {
                authors.push(author);
            }
        }
        let mut pk_cache = PrimaryKeyCache::new();
        let mut budget = config.batch;
        for author in authors {
            if budget == 0 {
                break;
            }
            budget -= self.index_author(&author, budget, &mut pk_cache, report)?;
        }
        Ok(())
    }

    /// Scans up to `budget` positions of `author`'s chain past the retention
    /// cursor and returns how many it scanned. Only the admitted, contiguous
    /// part of a chain: a position past the frontier may still be filled by a
    /// repair.
    fn index_author(
        &self,
        author: &str,
        budget: usize,
        pk_cache: &mut PrimaryKeyCache,
        report: &mut RetentionReport,
    ) -> LedgerResult<usize> {
        let current_epoch = self.ledger.current_epoch()?;
        let tip = if author == self.local_node_id {
            self.ledger.get_node_head(author)?.map(|head| head.last_seq)
        } else {
            self.ledger.get_node_frontier(author)?.map(|f| f.last_seq)
        }
        .unwrap_or(0);
        let mut cursor = self.ledger.retention_cursor(author)?;
        let mut scanned = 0usize;
        while cursor < tip && scanned < budget {
            let page_size = (budget - scanned).min(4096);
            let page = self.ledger.node_log_page(author, cursor + 1, page_size)?;
            if page.is_empty() {
                break;
            }
            for (node_seq, op_id) in page {
                if node_seq > tip {
                    break;
                }
                scanned += 1;
                cursor = node_seq;
                let operation = match self.ledger.get_operation(op_id) {
                    Ok(operation) => operation,
                    Err(SyncLedgerError::OperationNotFound(_)) => continue,
                    Err(e) => return Err(e),
                };
                if operation.body.epoch != current_epoch {
                    continue;
                }
                if operation.is_addon_file() {
                    self.ledger.add_file_compaction_candidate(op_id)?;
                    report.candidates_queued += 1;
                    continue;
                }
                match self.row_write(&operation, pk_cache) {
                    None => {}
                    Some(RowWrite::Unkeyed { table_key }) => {
                        self.ledger
                            .set_retention_unkeyed_seq(author, &table_key, node_seq)?;
                    }
                    Some(RowWrite::Row {
                        row_key,
                        table_key,
                        update,
                        may_write_another,
                    }) => {
                        if may_write_another {
                            self.ledger
                                .set_retention_unkeyed_seq(author, &table_key, node_seq)?;
                        }
                        if let (Some(update), Some(previous)) =
                            (update, self.ledger.retention_row(author, &row_key)?)
                        {
                            if previous.update_statement == Some(update)
                                && previous.node_seq < node_seq
                                && self.ledger.retention_unkeyed_seq(author, &table_key)?
                                    < previous.node_seq
                            {
                                self.ledger
                                    .add_compaction_candidate(previous.op_id, op_id)?;
                                report.candidates_queued += 1;
                            }
                        }
                        self.ledger.set_retention_row(
                            author,
                            &row_key,
                            &RetainedRow {
                                node_seq,
                                op_id,
                                update_statement: update,
                            },
                        )?;
                    }
                }
            }
            self.ledger.set_retention_cursor(author, cursor)?;
        }
        Ok(scanned)
    }

    /// Reads which row an addon-SQL operation writes; `None` for any other
    /// operation.
    fn row_write(
        &self,
        operation: &SyncOperation,
        pk_cache: &mut PrimaryKeyCache,
    ) -> Option<RowWrite> {
        if operation.addon_store().is_none() {
            return None;
        }
        let body = &operation.body;
        let capture = capture_from_operation(operation).ok()?;
        let table = body.table_name.to_ascii_lowercase();
        let table_key =
            length_prefixed_hash([body.org_id.as_str(), body.addon_id.as_str(), table.as_str()]);
        let Some(row) = named_row(&capture, pk_cache) else {
            return Some(RowWrite::Unkeyed { table_key });
        };
        let values: Vec<String> = row.key.iter().map(|value| value.to_string()).collect();
        let table_hex = hex::encode(table_key);
        let row_key = length_prefixed_hash(
            std::iter::once(table_hex.as_str()).chain(values.iter().map(String::as_str)),
        );
        let update = (matches!(body.action, ActionType::Update) && !row.may_write_another)
            .then(|| length_prefixed_hash([table_hex.as_str(), capture.query.as_str()]));
        Some(RowWrite::Row {
            row_key,
            table_key,
            update,
            may_write_another: row.may_write_another,
        })
    }

    /// Compacts queued operations that every peer already has. A candidate not
    /// yet eligible stays queued; one that can never be (gone, other epoch,
    /// superseding operation gone) leaves the queue.
    fn compact_superseded_operations(
        &self,
        config: &RetentionConfig,
        now_ms: i64,
        report: &mut RetentionReport,
    ) -> LedgerResult<()> {
        let current_epoch = self.ledger.current_epoch()?;
        let mut floors: HashMap<String, Option<u64>> = HashMap::new();
        // A permission backfill replays the summaries of operations to nodes
        // granted access since they were minted; compaction removes summaries.
        // Holding the backfill's lock keeps the two from interleaving, and the
        // epoch is read again right before each compaction, so a grant made
        // during this batch stops it until the backfill has run.
        let _backfill = self.push_state.backfill_lock.lock();
        for (op_id, superseded_by) in self.ledger.compaction_candidates(config.batch)? {
            let operation = match self.ledger.get_operation(op_id) {
                Ok(operation) => operation,
                Err(SyncLedgerError::OperationNotFound(_)) => {
                    self.ledger.remove_compaction_candidate(op_id)?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let body = &operation.body;
            // The superseding operation may itself be compacted by now (a newer
            // one superseded it); only a reset that dropped it ends the claim.
            if body.epoch != current_epoch || !self.ledger.holds_operation(superseded_by)? {
                self.ledger.remove_compaction_candidate(op_id)?;
                continue;
            }
            if now_ms - body.hlc_timestamp.wall_time_ms < config.compaction_age_ms {
                continue;
            }
            // The first live position anchors every pull below it; compacting it
            // would move the serving floor.
            let floor = match floors.get(&body.actor_node_id) {
                Some(floor) => *floor,
                None => {
                    let floor = self.ledger.earliest_live_node_seq(&body.actor_node_id)?;
                    floors.insert(body.actor_node_id.clone(), floor);
                    floor
                }
            };
            if floor == Some(body.node_seq) {
                continue;
            }
            if !self.settled_everywhere(&operation)? {
                continue;
            }
            if !self.backfill_settled(&body.org_id)? {
                break;
            }
            self.ledger.compact_operation(&operation)?;
            self.ledger.remove_compaction_candidate(op_id)?;
            report.operations_compacted += 1;
        }
        Ok(())
    }

    /// Whether every node that should have `operation` has it: its outbox
    /// rows acknowledged and, for this node's own write, every current target
    /// among them; for a write of another author, this node's copy applied.
    fn settled_everywhere(&self, operation: &SyncOperation) -> LedgerResult<bool> {
        let body = &operation.body;
        let outbox = self.ledger.list_outbox_for_operation(operation.op_id)?;
        if outbox.iter().any(|entry| !entry.acknowledged) {
            return Ok(false);
        }
        if body.actor_node_id == self.local_node_id {
            let targets = self.cached_sync_targets_for_resource(
                &body.org_id,
                &body.addon_id,
                &body.resource_type,
                &body.resource_id,
            )?;
            let acknowledged: HashSet<&str> =
                outbox.iter().map(|entry| entry.target.as_str()).collect();
            return Ok(!targets.iter().any(|target| {
                *target != self.local_node_id && !acknowledged.contains(target.as_str())
            }));
        }
        // Only this node's copy can be checked. A peer that later pulls the
        // author's chain from here gets the placeholder (and, for a
        // superseded write, the superseding one, refusing a full copy the
        // author sends it afterwards: `overtaken_on_this_node`).
        Ok(!self
            .ledger
            .inbox_entries_for_operation(operation.op_id)?
            .iter()
            .any(|entry| !entry.applied && (!entry.conflicted || entry.ordering_exhausted)))
    }

    /// Compacts queued chunks and manifests of addon files. A deleted file's
    /// bytes go at once: no node may read them any more. A live file's go
    /// when every node that should have them does and the operation is past
    /// the compaction age. A file whose row has not reached this node yet
    /// waits; an operation of a store this node does not have leaves the
    /// queue and stays in full.
    fn compact_file_operations(
        &self,
        config: &RetentionConfig,
        now_ms: i64,
        report: &mut RetentionReport,
    ) -> LedgerResult<()> {
        use crate::addon::files::replicate::{file_state, FileState};
        let current_epoch = self.ledger.current_epoch()?;
        let mut floors: HashMap<String, Option<u64>> = HashMap::new();
        let _backfill = self.push_state.backfill_lock.lock();
        for op_id in self.ledger.file_compaction_candidates(config.batch)? {
            let operation = match self.ledger.get_operation(op_id) {
                Ok(operation) => operation,
                Err(SyncLedgerError::OperationNotFound(_)) => {
                    self.ledger.remove_file_compaction_candidate(op_id)?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let body = &operation.body;
            if body.epoch != current_epoch {
                self.ledger.remove_file_compaction_candidate(op_id)?;
                continue;
            }
            let deleted = match file_state(
                &body.org_id,
                &body.addon_id,
                &body.resource_type,
                &body.resource_id,
            ) {
                FileState::Deleted => true,
                FileState::Live => false,
                FileState::Missing => continue,
                FileState::NoStore => {
                    self.ledger.remove_file_compaction_candidate(op_id)?;
                    continue;
                }
            };
            if !deleted
                && (now_ms - body.hlc_timestamp.wall_time_ms < config.compaction_age_ms
                    || !self.settled_everywhere(&operation)?)
            {
                continue;
            }
            let floor = match floors.get(&body.actor_node_id) {
                Some(floor) => *floor,
                None => {
                    let floor = self.ledger.earliest_live_node_seq(&body.actor_node_id)?;
                    floors.insert(body.actor_node_id.clone(), floor);
                    floor
                }
            };
            if floor == Some(body.node_seq) {
                continue;
            }
            if !self.backfill_settled(&body.org_id)? {
                break;
            }
            self.ledger.compact_operation(&operation)?;
            self.ledger.remove_file_compaction_candidate(op_id)?;
            report.operations_compacted += 1;
        }
        Ok(())
    }

    fn backfill_settled(&self, org_id: &str) -> LedgerResult<bool> {
        let current = repository::get_sync_permission_epoch(&self.db, org_id)
            .map_err(|e| SyncLedgerError::Runtime(e.to_string()))?;
        let marker = repository::get_setting(&self.db, &backfill_epoch_marker_key(org_id))
            .map_err(|e| SyncLedgerError::Runtime(e.to_string()))?
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        Ok(marker >= current)
    }
}
