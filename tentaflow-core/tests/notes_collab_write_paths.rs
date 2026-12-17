// =============================================================================
// File: tests/notes_collab_write_paths.rs
// Purpose: the Notes addon's real migrations (001-007, through
//          apply_migrations) on Core's four write paths: exec_for_addon,
//          transaction_for_addon, apply_replicated_write and the
//          accept_remote resolution. Checks the N4 invariants of migration
//          007: the node-local note_view keeps the word-search index and its
//          own clock; a write to it is never captured; a replicated update
//          that arrives before its note row waits as an ordering gap; a purge
//          drops the document and the view and tombstones the attachments.
//          Plus Core's collab hooks on two databases standing for two nodes
//          (P4b): the deterministic first update, divergent first updates,
//          materialization of a row that came only through the ledger, and
//          accept_remote of a note that already has updates.
// Example: cargo test -p tentaflow-core --test notes_collab_write_paths
// =============================================================================

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};
use tentaflow_core::addon::lifecycle::parse_manifest_toml;
use tentaflow_core::addon::migrations::apply_migrations;
use tentaflow_core::addon::storage_sql::{
    close_addon_db, open_addon_db, set_addon_collab_tables, set_addon_local_tables, AddonDbPool,
};
use tentaflow_core::addon::storage_sql_exec::{
    apply_replicated_write, exec_for_addon, record_sync_conflict, resolve_sync_conflict,
    transaction_for_addon, StorageSqlError, SyncConflictResolution,
};
use tentaflow_core::collab::hooks::{register_store, set_exports, AddonExports};
use tentaflow_core::collab::{
    self, materialize, CollabStoreDecl, RoomKey, WriteContent, WriteRequest,
};
use tentaflow_core::sync::ledger::OperationId;
use tentaflow_core::sync::runtime::{SqlWriteAction, SqlWriteCapture};
use tentaflow_sdk_spec::{
    CollabAccessInput, CollabAccessOutput, CollabApplyMode, CollabMaterializeInput,
};

const ORG: &str = "org-default";
const ADDON: &str = "notes-collab-paths";

/// Points the addon data directory at a temporary home for one test.
struct TmpHome {
    _tmp: tempfile::TempDir,
    prev: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

/// Tests of this file share the process environment.
fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

impl TmpHome {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        // TENTAFLOW_HOME too: the home lookup prefers the repo's .runtime/.
        let prev = ["HOME", "TENTAFLOW_HOME"]
            .into_iter()
            .map(|k| {
                let old = std::env::var_os(k);
                std::env::set_var(k, tmp.path());
                (k, old)
            })
            .collect();
        Self { _tmp: tmp, prev }
    }
}

impl Drop for TmpHome {
    fn drop(&mut self) {
        for (k, v) in self.prev.drain(..) {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn notes_manifest() -> tentaflow_core::addon::AddonManifest {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("addons/notes");
    parse_manifest_toml(&std::fs::read_to_string(root.join("manifest.toml")).expect("manifest"))
        .expect("parse manifest")
}

/// The Notes database as an install leaves it: local tables recorded from
/// the manifest, then every real migration.
fn notes_db() -> AddonDbPool {
    notes_db_of(ADDON)
}

fn notes_db_of(addon: &str) -> AddonDbPool {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("addons/notes");
    let manifest = notes_manifest();
    assert!(manifest.local_tables.iter().any(|t| t == "note_view"));
    set_addon_local_tables(ORG, addon, &manifest.local_tables).expect("local tables");
    let core = tentaflow_core::db::init(Path::new(":memory:")).expect("core db");
    apply_migrations(addon, &manifest.version, "migrations", &root, &core, ORG)
        .expect("notes migrations");
    open_addon_db(ORG, addon).expect("pool")
}

fn int(pool: &AddonDbPool, sql: &str) -> i64 {
    pool.get()
        .expect("conn")
        .query_row(sql, [], |r| r.get(0))
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// Notes the word-search index finds for `term`.
fn fts(pool: &AddonDbPool, term: &str) -> Vec<String> {
    let conn = pool.get().expect("conn");
    let mut stmt = conn
        .prepare("SELECT note_id FROM note_fts WHERE note_fts MATCH ?1 ORDER BY note_id")
        .expect("fts");
    stmt.query_map([format!("\"{term}\"*")], |r| r.get(0))
        .expect("fts rows")
        .map(|r| r.expect("row"))
        .collect()
}

fn captured(pool: &AddonDbPool) -> Vec<String> {
    let conn = pool.get().expect("conn");
    let mut stmt = conn
        .prepare("SELECT table_name FROM __tentaflow_sync_captures ORDER BY rowid")
        .expect("captures");
    stmt.query_map([], |r| r.get(0))
        .expect("capture rows")
        .map(|r| r.expect("row"))
        .collect()
}

/// A capture as a peer would send it.
fn remote(table: &str, action: SqlWriteAction, query: &str, params: Vec<Value>) -> SqlWriteCapture {
    SqlWriteCapture {
        capture_id: format!("remote-{table}-{}", params.len()),
        org_id: ORG.to_string(),
        addon_id: ADDON.to_string(),
        table_name: table.to_string(),
        action,
        resource_type: table.to_string(),
        resource_id: "remote".to_string(),
        query: query.to_string(),
        params,
        rows_affected: 1,
        last_insert_id: 0,
        actor_user_id: Some("u1".to_string()),
        created_at_ms: 1,
    }
}

const INSERT_NOTE: &str =
    "INSERT INTO notes (id, org_id, owner_user_id, title, content, created_at, updated_at) \
     VALUES (?1, 'org', 'u1', ?2, ?3, 1, 1)";
const INSERT_UPDATE: &str = "INSERT OR IGNORE INTO note_updates \
     (id, note_id, kind, data, author_user_id, node_id, created_at) VALUES (?1, ?2, 1, ?3, 'u1', 'node-b', 2)";
/// What the addon writes from on_collab_materialize (index.rs view_stmt).
const MATERIALIZE: &str =
    "INSERT INTO note_view (note_id, title, content, content_state, content_sha256, \
       word_count, schema_version, materialized_ms) VALUES (?1, ?2, ?3, ?4, ?5, 1, 1, ?6) \
     ON CONFLICT(note_id) DO UPDATE SET title = excluded.title, content = excluded.content, \
       content_state = excluded.content_state, content_sha256 = excluded.content_sha256, \
       word_count = excluded.word_count, schema_version = excluded.schema_version, \
       materialized_ms = excluded.materialized_ms \
     WHERE excluded.materialized_ms >= note_view.materialized_ms";

fn bytes(b: &[u8]) -> Value {
    use base64::Engine;
    json!({ "$bytes": base64::engine::general_purpose::STANDARD.encode(b) })
}

#[test]
fn collab_view_and_tables_hold_on_every_write_path() {
    let _env = env_lock();
    let _home = TmpHome::new();
    let pool = notes_db();
    let op = |n: u8| OperationId::from_hash([n; 32]);

    // exec_for_addon: a note row (replicated) mirrors its text into the view
    // until Core materializes the document.
    exec_for_addon(
        ORG,
        ADDON,
        INSERT_NOTE,
        &[json!("n1"), json!("Plan"), json!("umowa najmu")],
        None,
    )
    .expect("insert note");
    assert_eq!(fts(&pool, "umowa"), ["n1"]);
    assert_eq!(captured(&pool), ["notes"]);

    // exec_for_addon of the materialization: local, never captured; the index
    // follows the view and the view's own clock moves past the row's.
    exec_for_addon(
        ORG,
        ADDON,
        MATERIALIZE,
        &[
            json!("n1"),
            json!("Plan"),
            json!("faktura łódź"),
            bytes(&[1]),
            bytes(&[7; 32]),
            json!(10),
        ],
        None,
    )
    .expect("materialize");
    assert_eq!(captured(&pool), ["notes"]);
    assert!(fts(&pool, "umowa").is_empty());
    assert_eq!(fts(&pool, "lodz"), ["n1"]);
    assert!(
        int(
            &pool,
            "SELECT v.feed_seq > n.feed_seq FROM notes n JOIN note_view v ON v.note_id = n.id"
        ) == 1
    );
    // A pre-N4 text write no longer reaches a materialized document.
    exec_for_addon(
        ORG,
        ADDON,
        "UPDATE notes SET content = 'stare' WHERE id = 'n1'",
        &[],
        None,
    )
    .expect("legacy write");
    assert_eq!(fts(&pool, "faktura"), ["n1"]);

    // transaction_for_addon: local and replicated statements side by side,
    // only the replicated one captured; trash drops the index row.
    transaction_for_addon(
        ORG,
        ADDON,
        &[
            (
                "UPDATE note_view SET title = 'Plan 2' WHERE note_id = 'n1'".into(),
                vec![],
            ),
            (
                "UPDATE notes SET deleted_at = 5 WHERE id = 'n1'".into(),
                vec![],
            ),
        ],
        None,
    )
    .expect("transaction");
    assert_eq!(captured(&pool), ["notes", "notes", "notes"]);
    assert!(fts(&pool, "faktura").is_empty());

    // apply_replicated_write: a restore rebuilds the row from the view.
    let restore = remote(
        "notes",
        SqlWriteAction::Update,
        "UPDATE notes SET deleted_at = NULL WHERE id = ?1",
        vec![json!("n1")],
    );
    apply_replicated_write(&restore, op(1)).expect("restore");
    assert_eq!(fts(&pool, "plan"), ["n1"]);

    // An update ahead of its note row waits; it applies once the row came.
    let early = remote(
        "note_updates",
        SqlWriteAction::Insert,
        INSERT_UPDATE,
        vec![json!("upd-a"), json!("n2"), bytes(&[1, 2])],
    );
    let err = apply_replicated_write(&early, op(2)).expect_err("note row missing");
    assert!(matches!(err, StorageSqlError::OrderingGap(_)), "{err:?}");
    let note2 = remote(
        "notes",
        SqlWriteAction::Insert,
        INSERT_NOTE,
        vec![json!("n2"), json!("Druga"), json!("budżet")],
    );
    apply_replicated_write(&note2, op(3)).expect("note row");
    assert_eq!(apply_replicated_write(&early, op(4)).expect("update"), 1);
    let attach = remote(
        "attachments",
        SqlWriteAction::Insert,
        "INSERT OR IGNORE INTO attachments \
         (id, note_id, sha256, size, mime, mode, origin_node_id, author_user_id, created_at) \
         VALUES ('att-1', 'n2', 'ab', 3, 'image/png', 0, 'node-b', 'u1', 2)",
        vec![],
    );
    apply_replicated_write(&attach, op(5)).expect("attachment");
    assert_eq!(fts(&pool, "budzet"), ["n2"]);

    // A purge (replicated) drops the document, the view and the index row
    // and tombstones the attachments; an update arriving after it leaves
    // nothing behind.
    let purge = remote(
        "note_purges",
        SqlWriteAction::Insert,
        "INSERT OR IGNORE INTO note_purges (note_id, deleted_at, purged_at) VALUES ('n2', 7, 8)",
        vec![],
    );
    apply_replicated_write(&purge, op(6)).expect("purge");
    let late = remote(
        "note_updates",
        SqlWriteAction::Insert,
        INSERT_UPDATE,
        vec![json!("upd-b"), json!("n2"), bytes(&[3])],
    );
    apply_replicated_write(&late, op(7)).expect("late update");
    for table in ["note_updates", "note_view"] {
        assert_eq!(
            int(
                &pool,
                &format!("SELECT COUNT(*) FROM {table} WHERE note_id = 'n2'")
            ),
            0,
            "{table}"
        );
    }
    assert_eq!(
        int(
            &pool,
            "SELECT deleted_at FROM attachments WHERE id = 'att-1'"
        ),
        8
    );
    assert!(fts(&pool, "budzet").is_empty());

    // accept_remote replaces the note row (delete, then insert); the
    // materialized view survives and the index row comes back from it. The
    // note already has a document update referencing it: the foreign key
    // holds across the replacement instead of failing the resolution.
    let doc_row = remote(
        "note_updates",
        SqlWriteAction::Insert,
        INSERT_UPDATE,
        vec![json!("upd-n1"), json!("n1"), bytes(&[9])],
    );
    apply_replicated_write(&doc_row, op(9)).expect("update of n1");
    let clash = remote(
        "notes",
        SqlWriteAction::Insert,
        "INSERT INTO notes (id, org_id, owner_user_id, title, content, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        vec![
            json!("n1"),
            json!("org"),
            json!("u1"),
            json!("Obca"),
            json!("obca treść"),
            json!(1),
            json!(1),
        ],
    );
    let err = apply_replicated_write(&clash, op(8)).expect_err("row exists");
    assert_eq!(err.kind(), "sql_constraint");
    record_sync_conflict(&clash, op(8), "node-b", &err).expect("conflict");
    resolve_sync_conflict(ORG, ADDON, op(8), SyncConflictResolution::AcceptRemote)
        .expect("accept remote");
    assert_eq!(fts(&pool, "faktura"), ["n1"]);
    assert!(fts(&pool, "obca").is_empty());
    assert_eq!(
        int(
            &pool,
            "SELECT COUNT(*) FROM note_updates WHERE note_id = 'n1'"
        ),
        1
    );

    drop(pool);
    close_addon_db(ORG, ADDON);
}

// -----------------------------------------------------------------------------
// Two nodes (P4b)
// -----------------------------------------------------------------------------

/// The addon side of the collab exports: keeps the last materialization
/// per (addon, document) and allows every access.
#[derive(Default)]
struct Addon {
    views: Mutex<HashMap<(String, String), String>>,
}

impl AddonExports for Addon {
    fn collab_store(&self, _addon_id: &str) -> Option<CollabStoreDecl> {
        None
    }

    fn materialize(
        &self,
        addon_id: &str,
        _org_id: &str,
        input: &CollabMaterializeInput,
    ) -> anyhow::Result<()> {
        let mut views = self.views.lock().unwrap();
        for doc in &input.docs {
            views.insert(
                (addon_id.to_string(), doc.doc_id.clone()),
                doc.markdown.clone(),
            );
        }
        Ok(())
    }

    fn access(
        &self,
        _addon_id: &str,
        _org_id: &str,
        _input: &CollabAccessInput,
    ) -> anyhow::Result<CollabAccessOutput> {
        Ok(CollabAccessOutput {
            answers: Vec::new(),
        })
    }

    fn file_access(
        &self,
        _addon_id: &str,
        _org_id: &str,
        _input: &tentaflow_sdk_spec::FileAccessInput,
    ) -> anyhow::Result<tentaflow_sdk_spec::FileAccessOutput> {
        Ok(tentaflow_sdk_spec::FileAccessOutput {
            answers: Vec::new(),
        })
    }
    fn permitted(&self, _addon_id: &str, _user_id: &str, _permission: &str) -> bool {
        false
    }

    fn file_quota(&self, _addon_id: &str) -> Option<u64> {
        None
    }

    fn stt_bound(&self, _addon_id: &str, _alias: &str) -> bool {
        false
    }

    fn transcribe(
        &self,
        _addon_id: &str,
        _user_id: &str,
        _audio: Vec<u8>,
        _mime: &str,
        _model: &str,
    ) -> anyhow::Result<String> {
        anyhow::bail!("no transcription in this test")
    }

    fn audit(
        &self,
        _addon_id: &str,
        _org_id: &str,
        _user_id: &str,
        _action: &str,
        _result: &str,
        _detail: Option<&str>,
    ) {
    }

    fn user_name(&self, user_id: &str) -> String {
        user_id.to_string()
    }

    fn notify(
        &self,
        _addon_id: &str,
        _org_id: &str,
        _event: &tentaflow_sdk_spec::EventDelivery,
    ) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Analysis results go out behind the node-local `analysis_publish` guard
/// (Notes `analysis.rs`, `Run::guard`), on the real transaction path: a
/// current run writes, a run another job or an edit replaced writes nothing,
/// and the cleanup of a deleted note passes only while the note is deleted.
#[test]
fn analysis_publish_guard_holds_on_the_real_transaction_path() {
    let _env = env_lock();
    let _home = TmpHome::new();
    const ADDON: &str = "notes-analysis-guard";
    let pool = notes_db_of(ADDON);
    const GUARD: &str =
        "INSERT OR REPLACE INTO analysis_publish (note_id, job, feed_seq) VALUES (?, ?, ?)";
    const CHUNKS: &str = "INSERT OR REPLACE INTO note_chunks \
         (note_id, chunk_count, max_chunk_count, updated_at) VALUES ('n1', ?, ?, 1)";
    exec_for_addon(
        ORG,
        ADDON,
        INSERT_NOTE,
        &[json!("n1"), json!("Plan"), json!("a")],
        None,
    )
    .expect("insert note");
    exec_for_addon(
        ORG,
        ADDON,
        "INSERT INTO analysis_queue (note_id, enqueued_at, job) VALUES ('n1', 1, 'j1')",
        &[],
        None,
    )
    .expect("enqueue");
    let seq = int(&pool, "SELECT feed_seq FROM note_view WHERE note_id = 'n1'");
    let publish = |job: &str, seq: Value, chunks: i64| {
        transaction_for_addon(
            ORG,
            ADDON,
            &[
                (GUARD.into(), vec![json!("n1"), json!(job), seq]),
                (CHUNKS.into(), vec![json!(chunks), json!(chunks)]),
            ],
            None,
        )
    };
    let chunks = || {
        int(
            &pool,
            "SELECT COALESCE(MAX(chunk_count), 0) FROM note_chunks",
        )
    };

    publish("j1", json!(seq), 3).expect("a current run publishes");
    assert_eq!(chunks(), 3);
    assert!(publish("j0", json!(seq), 5).is_err(), "another job");
    exec_for_addon(
        ORG,
        ADDON,
        "UPDATE notes SET content = 'b' WHERE id = 'n1'",
        &[],
        None,
    )
    .expect("edit");
    assert!(publish("j1", json!(seq), 5).is_err(), "the text changed");
    assert!(
        publish("j1", Value::Null, 0).is_err(),
        "cleanup of a live note"
    );
    assert_eq!(chunks(), 3, "a refused run wrote nothing");
    // The worker's dequeue goes behind the same guard: after an edit back to
    // the same text the job string is the same, but the old run's dequeue
    // must not take the row of the run that follows.
    const DEQUEUE: &str = "DELETE FROM analysis_queue WHERE note_id = 'n1' AND job = ?";
    let dequeue = |job: &str, seq: Value| {
        transaction_for_addon(
            ORG,
            ADDON,
            &[
                (GUARD.into(), vec![json!("n1"), json!(job), seq]),
                (DEQUEUE.into(), vec![json!(job)]),
            ],
            None,
        )
    };
    exec_for_addon(
        ORG,
        ADDON,
        "UPDATE notes SET content = 'a' WHERE id = 'n1'",
        &[],
        None,
    )
    .expect("edit back");
    assert!(dequeue("j1", json!(seq)).is_err(), "a stale run");
    let queued = || int(&pool, "SELECT COUNT(*) FROM analysis_queue");
    assert_eq!(queued(), 1, "the newer run keeps its row");
    // So does its failure (Notes `failure_stmt`): the stale run spends no
    // attempt of the run that follows.
    const FAILURE: &str = "INSERT INTO analysis_queue \
         (note_id, job, enqueued_at, attempts, last_error, failures, next_attempt_at) \
         SELECT note_id, job, enqueued_at, ?, ?, ?, ? FROM analysis_queue \
         WHERE note_id = ? AND job = ? AND attempts = ? AND failures = ? \
         ON CONFLICT(note_id) DO UPDATE SET attempts = excluded.attempts, \
         last_error = excluded.last_error, failures = excluded.failures, \
         next_attempt_at = excluded.next_attempt_at";
    let failed = transaction_for_addon(
        ORG,
        ADDON,
        &[
            (GUARD.into(), vec![json!("n1"), json!("j1"), json!(seq)]),
            (
                FAILURE.into(),
                vec![
                    json!(1),
                    json!("e"),
                    json!(1),
                    json!(60),
                    json!("n1"),
                    json!("j1"),
                    json!(0),
                    json!(0),
                ],
            ),
        ],
        None,
    );
    assert!(failed.is_err(), "a stale run's failure");
    assert_eq!(
        int(
            &pool,
            "SELECT attempts FROM analysis_queue WHERE note_id = 'n1'"
        ),
        0
    );
    exec_for_addon(
        ORG,
        ADDON,
        "UPDATE notes SET deleted_at = 9 WHERE id = 'n1'",
        &[],
        None,
    )
    .expect("trash");
    publish("j1", Value::Null, 0).expect("cleanup of a deleted note");
    assert_eq!(chunks(), 0);
    dequeue("j1", Value::Null).expect("the finished cleanup dequeues");
    assert_eq!(queued(), 0);
}

fn addon_exports() -> &'static Arc<Addon> {
    static ADDON_EXPORTS: OnceLock<Arc<Addon>> = OnceLock::new();
    ADDON_EXPORTS.get_or_init(|| {
        let exports = Arc::new(Addon::default());
        set_exports(exports.clone());
        exports
    })
}

fn view(addon: &str, doc: &str) -> String {
    addon_exports()
        .views
        .lock()
        .unwrap()
        .get(&(addon.to_string(), doc.to_string()))
        .cloned()
        .unwrap_or_default()
}

/// A node: the Notes database under its own addon id, with the collab store
/// declared as an enabled instance declares it.
fn node(addon: &str) -> (AddonDbPool, Arc<CollabStoreDecl>) {
    addon_exports();
    let pool = notes_db_of(addon);
    let decl = notes_manifest().collab_store.expect("[[collab_store]]");
    let core: Vec<String> = decl.core_tables().map(str::to_string).collect();
    set_addon_collab_tables(ORG, addon, &core).expect("collab tables");
    register_store(ORG, addon, Some(decl.clone()));
    (pool, Arc::new(decl))
}

fn note(addon: &str, id: &str, title: &str, content: &str) {
    exec_for_addon(
        ORG,
        addon,
        INSERT_NOTE,
        &[json!(id), json!(title), json!(content)],
        None,
    )
    .expect("note");
}

/// Delivers every captured update row of `from` to `to` the way the ledger
/// does; returns the rows that applied.
fn ship_updates(from: &AddonDbPool, to: &str) -> u64 {
    let captures: Vec<(String, String, String)> = {
        let conn = from.get().expect("conn");
        let mut stmt = conn
            .prepare(
                "SELECT capture_id, query, params_json FROM __tentaflow_sync_captures \
                 WHERE table_name = 'note_updates' ORDER BY rowid",
            )
            .expect("captures");
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("rows")
            .map(|r| r.expect("row"))
            .collect()
    };
    let mut applied = 0;
    for (capture_id, query, params) in captures {
        let mut capture = remote(
            "note_updates",
            SqlWriteAction::Insert,
            &query,
            serde_json::from_str(&params).expect("params"),
        );
        capture.addon_id = to.to_string();
        capture.capture_id = capture_id.clone();
        let mut id = [0u8; 32];
        for (i, b) in format!("{capture_id}>{to}").bytes().enumerate() {
            id[i % 32] ^= b;
        }
        applied += apply_replicated_write(&capture, OperationId::from_hash(id))
            .expect("replicated update");
    }
    applied
}

fn key(addon: &str, doc: &str) -> RoomKey {
    RoomKey {
        org_id: ORG.to_string(),
        addon_id: addon.to_string(),
        doc_id: doc.to_string(),
    }
}

/// The same notes migrated on two nodes give one first update per note
/// (same row id, same bytes): the copy from the other node applies nothing
/// and the materialized text is not doubled.
#[test]
fn migration_007_on_two_nodes_yields_one_init() {
    let _env = env_lock();
    let _home = TmpHome::new();
    let (a, decl) = node("collab-node-a");
    let (b, _) = node("collab-node-b");
    for addon in ["collab-node-a", "collab-node-b"] {
        note(addon, "n1", "Plan", "Umowa najmu lokalu.\n");
        note(addon, "n2", "Lista", "- jeden\n- dwa\n");
    }
    for addon in ["collab-node-a", "collab-node-b"] {
        let written = collab::store::backfill_initial(ORG, addon, &decl).expect("backfill");
        assert_eq!(written, 2);
    }
    assert_eq!(ship_updates(&a, "collab-node-b"), 0);
    assert_eq!(ship_updates(&b, "collab-node-a"), 0);
    let rows = |pool: &AddonDbPool| -> Vec<(String, String, Vec<u8>)> {
        let conn = pool.get().expect("conn");
        let mut stmt = conn
            .prepare("SELECT note_id, id, data FROM note_updates WHERE kind = 0 ORDER BY note_id")
            .expect("rows");
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("rows")
            .map(|r| r.expect("row"))
            .collect()
    };
    let (on_a, on_b) = (rows(&a), rows(&b));
    assert_eq!(on_a.len(), 2);
    assert_eq!(on_a, on_b);
    // Run again: nothing left to backfill.
    assert_eq!(
        collab::store::backfill_initial(ORG, "collab-node-a", &decl).expect("again"),
        0
    );
    materialize::run_all_now();
    for addon in ["collab-node-a", "collab-node-b"] {
        assert_eq!(view(addon, "n1"), "Umowa najmu lokalu.\n");
        assert_eq!(view(addon, "n2"), "- jeden\n- dwa\n");
    }
    for (pool, addon) in [(a, "collab-node-a"), (b, "collab-node-b")] {
        drop(pool);
        close_addon_db(ORG, addon);
    }
}

/// Two nodes that migrated with different text of one note write two first
/// updates under different ids; after the exchange both nodes hold both
/// texts side by side, the same document, never a corrupt one.
#[test]
fn divergent_init_never_corrupts() {
    let _env = env_lock();
    let _home = TmpHome::new();
    let (a, decl) = node("collab-div-a");
    let (b, _) = node("collab-div-b");
    note("collab-div-a", "n1", "Plan", "Wersja z węzła A.\n");
    note("collab-div-b", "n1", "Plan", "Wersja z węzła B.\n");
    for addon in ["collab-div-a", "collab-div-b"] {
        collab::store::backfill_initial(ORG, addon, &decl).expect("backfill");
    }
    assert_eq!(ship_updates(&a, "collab-div-b"), 1);
    assert_eq!(ship_updates(&b, "collab-div-a"), 1);
    for addon in ["collab-div-a", "collab-div-b"] {
        assert_eq!(
            collab::store::initial_rows(&key(addon, "n1"), &decl).expect("count"),
            2
        );
        assert!(materialize::is_pending(&key(addon, "n1")));
    }
    materialize::run_all_now();
    let (on_a, on_b) = (view("collab-div-a", "n1"), view("collab-div-b", "n1"));
    assert_eq!(on_a, on_b);
    assert!(
        on_a.contains("Wersja z węzła A.") && on_a.contains("Wersja z węzła B."),
        "{on_a}"
    );
    for (pool, addon) in [(a, "collab-div-a"), (b, "collab-div-b")] {
        drop(pool);
        close_addon_db(ORG, addon);
    }
}

/// A batch written on one node reaches another node only through the
/// ledger; with no room open there, the replicated row alone schedules the
/// materialization and the addon gets the new text.
#[test]
fn materialization_follows_a_batch_delivered_only_through_the_ledger() {
    let _env = env_lock();
    let _home = TmpHome::new();
    let (a, decl) = node("collab-ledger-a");
    let (b, _) = node("collab-ledger-b");
    for addon in ["collab-ledger-a", "collab-ledger-b"] {
        note(addon, "n1", "Plan", "Pierwszy akapit.\n");
        collab::store::backfill_initial(ORG, addon, &decl).expect("backfill");
    }
    materialize::run_all_now();
    collab::global()
        .write(WriteRequest {
            key: key("collab-ledger-a", "n1"),
            decl: decl.clone(),
            author: "u1".into(),
            kind: collab::store::UpdateKind::Write,
            content: WriteContent::Markdown {
                text: "Dopisek z węzła A.".into(),
            },
            mode: CollabApplyMode::Append,
            base_sha256: None,
            create_row: None,
            title: None,
            insert_at: None,
            selection: None,
            via: None,
            dictated: false,
            version: None,
        })
        .expect("write on A");
    assert_eq!(view("collab-ledger-b", "n1"), "Pierwszy akapit.\n");
    assert_eq!(ship_updates(&a, "collab-ledger-b"), 1);
    assert!(materialize::is_pending(&key("collab-ledger-b", "n1")));
    materialize::run_all_now();
    assert_eq!(
        view("collab-ledger-b", "n1"),
        "Pierwszy akapit.\n\nDopisek z węzła A.\n"
    );
    collab::global().release(&key("collab-ledger-a", "n1"));
    for (pool, addon) in [(a, "collab-ledger-a"), (b, "collab-ledger-b")] {
        drop(pool);
        close_addon_db(ORG, addon);
    }
}
