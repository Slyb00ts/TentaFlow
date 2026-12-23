// ===== File: collab/tests.rs - room and service tests: access, revoke, convergence, durability =====

use crate::addon::storage_sql_exec::StorageSqlError;
use std::collections::HashMap;
use std::sync::Arc;

use tentaflow_sdk_spec::{
    CollabAccess, CollabApplyMode, CollabApplyStatus, CollabCloseReason, CollabFrame,
    CollabOpenRefusal, CollabTaskError,
};
use yrs::updates::decoder::Decode;
use yrs::{Transact, Update};

use super::handles::{BrowserOpens, Origin, PanelRef};
use super::store::UpdateKind;
use super::{
    global, CollabError, CollabStoreDecl, OpenRequest, RoomKey, WriteContent, WriteRequest,
};
use crate::addon::storage_sql::AddonDbPool;

pub(super) fn with_tmp_home<F: FnOnce()>(f: F) {
    let _guard = crate::addon::fs_sandbox::test_home_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().expect("tempdir");
    let prev = std::env::var_os("HOME");
    let prev_tf = std::env::var_os("TENTAFLOW_HOME");
    std::env::set_var("HOME", tmp.path());
    std::env::set_var("TENTAFLOW_HOME", tmp.path());
    f();
    match prev {
        Some(p) => std::env::set_var("HOME", p),
        None => std::env::remove_var("HOME"),
    }
    match prev_tf {
        Some(p) => std::env::set_var("TENTAFLOW_HOME", p),
        None => std::env::remove_var("TENTAFLOW_HOME"),
    }
}

pub(crate) fn decl() -> Arc<CollabStoreDecl> {
    Arc::new(CollabStoreDecl {
        name: "docs".into(),
        parent_table: "docs".into(),
        updates_table: "doc_updates".into(),
        doc_column: "doc_id".into(),
        file_store: None,
        stt_alias: None,
        versions_table: Some("doc_versions".into()),
    })
}

/// An addon database with a collab store, and the key of one document.
pub(crate) fn addon(prefix: &str) -> (AddonDbPool, RoomKey) {
    let addon_id = crate::addon::fs_sandbox::unique_test_addon_id(prefix);
    let pool = addon_db("org-default", &addon_id);
    let key = RoomKey {
        org_id: "org-default".into(),
        addon_id,
        doc_id: "d1".into(),
    };
    (pool, key)
}

/// The collab store schema of `addon_id` in the database of `org_id`.
fn addon_db(org_id: &str, addon_id: &str) -> AddonDbPool {
    let pool = crate::addon::storage_sql::open_addon_db(org_id, addon_id).expect("db");
    pool.get()
        .expect("conn")
        .execute_batch(
            "CREATE TABLE docs (id TEXT PRIMARY KEY);
             CREATE TABLE doc_updates (id TEXT PRIMARY KEY, doc_id TEXT NOT NULL, kind INTEGER,
               data BLOB, author_user_id TEXT, node_id TEXT, created_at INTEGER);
             CREATE TABLE doc_versions (id TEXT PRIMARY KEY, doc_id TEXT NOT NULL, kind INTEGER NOT NULL,
               snapshot BLOB NOT NULL, authors BLOB NOT NULL, ins_chars INTEGER NOT NULL,
               del_chars INTEGER NOT NULL, restored_from TEXT, name TEXT,
               name_ms INTEGER NOT NULL DEFAULT 0, name_by TEXT NOT NULL DEFAULT '',
               node_id TEXT NOT NULL, created_at INTEGER NOT NULL);",
        )
        .expect("schema");
    pool.set_collab_tables(&["doc_updates".to_string(), "doc_versions".to_string()])
        .expect("collab tables");
    pool
}

fn connection_id() -> u64 {
    super::random_id()
}

/// The panel every test handle is opened from.
fn panel(key: &RoomKey) -> PanelRef {
    PanelRef {
        addon_id: key.addon_id.clone(),
        panel_id: "main".into(),
        epoch: 1,
    }
}

/// Registers a connection of `user` whose session has the test panel of
/// `key`'s addon open with its shell committed.
fn register(connection: u64, user: &str, key: &RoomKey) {
    global().register_connection(connection, user);
    let opens = BrowserOpens::new(connection);
    {
        let mut mirror = opens.lock();
        mirror.panel_opening(&key.addon_id, "main", 1);
        mirror.commit_ready(&key.addon_id, "main", 1);
    }
    let org = key.org_id.clone();
    global().attach_browser(
        connection,
        opens,
        Arc::new(|_, _| Err(CollabCloseReason::Revoked)),
        Arc::new(move || Some(org.clone())),
    );
}

/// Opens a handle for `user` on a fresh connection of that user.
pub(super) fn open(key: &RoomKey, user: &str, access: CollabAccess) -> (u64, u64, u64) {
    let connection = connection_id();
    register(connection, user, key);
    let (handle, client_id) = global()
        .open(OpenRequest {
            key: key.clone(),
            decl: decl(),
            user_id: user.into(),
            name: user.into(),
            connection_id: connection,
            panel: panel(&key),
            accept_opening: false,
            access,
            create_row: None,
        })
        .expect("open");
    confirm(handle, Some(access));
    (connection, handle, client_id)
}

/// Runs the confirmation of a pending handle with the addon answering
/// `grant` for its user.
fn confirm(handle: u64, grant: Option<CollabAccess>) {
    let handle = global().handles.get(handle).expect("handle");
    let exports = TaskExports {
        grant,
        ..TaskExports::with(&[])
    };
    super::hooks::confirm_handle(&exports, &handle);
}

pub(super) fn frames(connection: u64) -> Vec<CollabFrame> {
    global()
        .connection(connection)
        .expect("connection")
        .outbox
        .drain()
}

/// The canonical markdown a fresh load of the store gives.
pub(crate) fn stored_markdown(key: &RoomKey) -> String {
    let loaded = super::store::load(key, &decl()).expect("load");
    let txn = loaded.doc.transact();
    super::room::markdown_of(&txn).expect("markdown").0
}

/// A client document of `client_id` that applied `base`.
pub(super) fn client(client_id: u64, base: &[Vec<u8>]) -> yrs::Doc {
    let doc = tentaflow_richdoc::new_ydoc(Some(client_id));
    let mut txn = doc.transact_mut();
    for data in base {
        txn.apply_update(Update::decode_v1(data).expect("decode"))
            .expect("apply");
    }
    drop(txn);
    doc
}

fn append(doc: &yrs::Doc, text: &str) -> Vec<u8> {
    let mut txn = doc.transact_mut();
    tentaflow_richdoc::apply_markdown(&mut txn, tentaflow_richdoc::MarkdownEdit::Append(text))
        .expect("append");
    txn.encode_update_v1()
}

pub(crate) fn create(doc: &yrs::Doc, text: &str) -> Vec<u8> {
    let mut txn = doc.transact_mut();
    tentaflow_richdoc::to_ydoc(
        &mut txn,
        "",
        &tentaflow_richdoc::parse(text),
        tentaflow_richdoc::Order::LastFirst,
    );
    txn.encode_update_v1()
}

/// A read handle that sends an update is closed and the document keeps
/// nothing of it.
#[test]
fn a_read_handle_cannot_write() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-read");
        let (connection, handle, client_id) = open(&key, "u1", CollabAccess::Read);
        frames(connection);
        let data = create(&client(client_id, &[]), "secret");
        global()
            .on_frame(
                connection,
                CollabFrame::Update {
                    handle,
                    seq: 1,
                    data,
                    epoch: 0,
                },
            )
            .expect("frame");
        assert!(frames(connection).iter().any(|f| matches!(
            f,
            CollabFrame::Closed { handle: h, reason: CollabCloseReason::Invalid } if *h == handle
        )));
        assert!(global().handle_of(connection, handle).is_none());
        global().release(&key);
        assert_eq!(stored_markdown(&key), "");
    });
}

/// A handle is minted only for the user its connection belongs to.
#[test]
fn open_on_another_users_connection_is_refused() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-conn");
        let connection = connection_id();
        register(connection, "u1", &key);
        let refused = global().open(OpenRequest {
            key: key.clone(),
            decl: decl(),
            user_id: "u2".into(),
            name: "u2".into(),
            connection_id: connection,
            panel: panel(&key),
            accept_opening: false,
            access: CollabAccess::Write,
            create_row: None,
        });
        assert!(matches!(refused, Err(CollabError::NotUiCall)));
    });
}

/// A new handle gets nothing of the document before its access is read
/// again: lowered meanwhile, it closes without a `Hello`; confirmed, it is
/// greeted.
#[test]
fn a_handle_gets_the_document_only_after_its_access_is_confirmed() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-confirm");
        let (writer, _, _) = open(&key, "u1", CollabAccess::Write);
        assert!(frames(writer)
            .iter()
            .any(|f| matches!(f, CollabFrame::Hello { state: Some(_), .. })));
        let open_raw = |user: &str| {
            let connection = connection_id();
            register(connection, user, &key);
            let (handle, _) = global()
                .open(OpenRequest {
                    key: key.clone(),
                    decl: decl(),
                    user_id: user.into(),
                    name: user.into(),
                    connection_id: connection,
                    panel: panel(&key),
                    accept_opening: false,
                    access: CollabAccess::Write,
                    create_row: None,
                })
                .expect("open");
            (connection, handle)
        };
        let (lowered, h) = open_raw("u2");
        assert!(frames(lowered).is_empty(), "a pending handle got frames");
        confirm(h, Some(CollabAccess::Read));
        let got = frames(lowered);
        assert!(
            got.iter().all(|f| matches!(f, CollabFrame::Closed { .. })),
            "{got:?}"
        );
        assert!(got.iter().any(|f| matches!(f, CollabFrame::Closed { .. })));

        let (kept, h) = open_raw("u3");
        confirm(h, Some(CollabAccess::Write));
        assert!(frames(kept)
            .iter()
            .any(|f| matches!(f, CollabFrame::Hello { .. })));
        global().release(&key);
    });
}

/// Regression (P9 E2E): the first room load after a start met a database
/// busy with other writers, and the handle was closed `not_found` - the
/// editor took an existing note for deleted. A passing store failure is
/// retried and the handle is greeted.
#[test]
fn a_busy_store_on_load_is_retried_not_reported_missing() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-load-busy");
        super::store::injected_failures::set(
            &key.addon_id,
            super::store::injected_failures::Op::Load,
            2,
        );
        let (connection, _, _) = open(&key, "u1", CollabAccess::Write);
        let got = frames(connection);
        assert!(
            got.iter().any(|f| matches!(f, CollabFrame::Hello { .. })),
            "{got:?}"
        );
        assert!(
            !got.iter().any(|f| matches!(f, CollabFrame::Closed { .. })),
            "{got:?}"
        );
        global().release(&key);
    });
}

/// Regression (P9): renaming a tag on more notes than the instance's room
/// cap stopped at the cap, because a room opened only for a write stayed
/// for the idle delay. Such a room goes once the write is stored, and at
/// the cap an idle room makes space for a new one.
#[test]
fn a_bulk_write_does_not_stop_at_the_room_cap() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-bulk");
        let doc = |i: usize, prefix: &str| RoomKey {
            doc_id: format!("{prefix}{i}"),
            ..key.clone()
        };
        let write = |key: RoomKey| {
            global().write(WriteRequest {
                key,
                decl: decl(),
                author: "u1".into(),
                kind: UpdateKind::Edit,
                content: WriteContent::Markdown { text: "tag".into() },
                mode: CollabApplyMode::Create,
                base_sha256: None,
                create_row: None,
                title: None,
                insert_at: None,
                selection: None,
                receipt: None,
                via: None,
                dictated: false,
                version: None,
            })
        };
        for i in 0..=super::MAX_ROOMS_PER_INSTANCE {
            write(doc(i, "w")).expect("write");
            assert!(global().room_for_test(&doc(i, "w")).is_none());
        }
        for i in 0..super::MAX_ROOMS_PER_INSTANCE {
            global().room(&doc(i, "idle"), &decl()).expect("room");
        }
        write(doc(0, "past-cap")).expect("write at the cap");
        assert_eq!(stored_markdown(&doc(0, "past-cap")).trim(), "tag");
        for i in 0..super::MAX_ROOMS_PER_INSTANCE {
            global().release(&doc(i, "idle"));
        }
    });
}

/// Regression (P9): a materialization whose rows the store could not read
/// (locked by an indexing writer) was dropped until the next instance start.
#[test]
fn a_busy_store_on_materialize_is_read_again() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-mat-busy");
        super::hooks::set_exports(Arc::new(TaskExports::with(&[])));
        super::store::injected_failures::set(
            &key.addon_id,
            super::store::injected_failures::Op::Load,
            1,
        );
        super::materialize::schedule(&key, &decl(), std::time::Duration::ZERO);
        assert!(super::materialize::is_pending(&key));
        super::materialize::run_all_now();
        super::hooks::clear_exports();
        assert!(!super::materialize::is_pending(&key));
    });
}

/// Regression (round 3): a materialization reached the addon without its
/// document's org, so the addon's running executor stored the view of
/// another org's document, or refused it and the pending mark was lost
/// with it. Each document goes to an executor of its own org; one the
/// addon refuses keeps its durable mark for a later attempt.
#[test]
fn a_materialization_goes_to_its_documents_org_and_a_refusal_keeps_the_mark() {
    use super::store::{pending_mark, persist, NewRow};
    with_tmp_home(|| {
        let (_pool_a, a) = addon("collab-mat-org");
        let _pool_b = addon_db("org-b", &a.addon_id);
        let b = RoomKey {
            org_id: "org-b".into(),
            ..a.clone()
        };
        let rows = [NewRow {
            kind: UpdateKind::Edit,
            data: create(&client(77, &[]), "Notatka"),
        }];
        persist(&a, &decl(), &[("u1", &rows)], None, None, None).expect("org A row");
        persist(&b, &decl(), &[("u1", &rows)], None, None, None).expect("org B row");
        assert!(pending_mark(&a).expect("mark").is_some());
        assert!(pending_mark(&b).expect("mark").is_some());
        super::hooks::set_exports(Arc::new(TaskExports {
            serves_org: Some("org-b"),
            ..TaskExports::with(&[])
        }));
        let later = std::time::Duration::from_secs(600);
        super::materialize::schedule(&a, &decl(), later);
        super::materialize::schedule(&b, &decl(), later);
        super::materialize::run_all_now();
        super::hooks::clear_exports();
        assert!(
            pending_mark(&b).expect("mark").is_none(),
            "org B's document was not stored by org B's executor"
        );
        assert!(
            pending_mark(&a).expect("mark").is_some(),
            "a refused materialization dropped its pending mark"
        );
    });
}

/// Regression: updates held for a missing one go over budget while an
/// earlier update waits in the queue after a transient write failure. No
/// load is installed before that update is stored: a read taken before the
/// save, then a plain flush storing the queue, then the install of that
/// read finds it stale and reads again, so the rebuilt room and the store
/// both hold the update.
#[test]
fn a_rebuild_reads_the_document_only_after_the_queue_is_stored() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-rebuild");
        let (connection, handle, client_id) = open(&key, "u1", CollabAccess::Write);
        let update = |seq: u64, data: Vec<u8>, epoch: u64| {
            global()
                .on_frame(
                    connection,
                    CollabFrame::Update {
                        handle,
                        seq,
                        data,
                        epoch,
                    },
                )
                .expect("frame");
        };
        super::store::injected_failures::set(
            &key.addon_id,
            super::store::injected_failures::Op::Persist,
            2,
        );
        let first = create(&client(client_id, &[]), "Zapisane przed odbudowa");
        update(1, first.clone(), 0);
        let room = global().room_of_key(&key).expect("room");
        assert!(
            room.has_queued(),
            "the failed write keeps the update queued"
        );
        frames(connection);
        // Appended after the other client's paragraph, which never arrives.
        let missing = append(&client(client_id ^ 1, &[first.clone()]), "Brakujaca");
        let held = append(
            &client(client_id, &[first, missing]),
            &"h".repeat(1_100_000),
        );
        update(2, held, 0);
        assert!(frames(connection)
            .iter()
            .any(|f| matches!(f, CollabFrame::Reset { .. })));
        assert!(!room.is_loaded(), "loaded without the queued update");
        let (early, token) = global().load(&room).expect("load");
        global().flush(room.clone(), None);
        assert!(!room.has_queued());
        assert!(
            global().install(&room, early, token),
            "an early read installed"
        );
        assert!(room.is_loaded());
        let hello = frames(connection).into_iter().find_map(|f| match f {
            CollabFrame::Hello {
                epoch, client_id, ..
            } => Some((epoch, client_id)),
            _ => None,
        });
        // The tab dropped its copy on `Reset`: the new one gets a new id, or
        // it would repeat (client, clock) pairs of the structs it gets back.
        let (epoch, renewed) = hello.expect("hello");
        assert_eq!(epoch, 1);
        assert_ne!(renewed, client_id);
        let rebuilt = client(1, &[room.snapshot().expect("snapshot").state]);
        let text = super::room::markdown_of(&rebuilt.transact())
            .expect("markdown")
            .0;
        assert!(text.contains("Zapisane przed odbudowa"));
        global().release(&key);
        assert!(stored_markdown(&key).contains("Zapisane przed odbudowa"));
    });
}

/// Regression: a local update held because a stored row came before its
/// predecessor is written once the predecessor arrives by catch-up, not on
/// the next local update.
#[test]
fn a_held_update_is_queued_when_a_stored_row_fills_the_gap() {
    use super::handles::Handle;
    use super::room::{NoteSize, Room};
    use std::time::Instant;

    let key = RoomKey {
        org_id: "org-default".into(),
        addon_id: "collab-held".into(),
        doc_id: "d1".into(),
    };
    let room = Room::new(key.clone(), decl());
    let loaded = super::store::LoadedDoc {
        doc: client(1, &[]),
        upto_rowid: 0,
        state_stale: false,
        newest: None,
        epoch: 0,
        initial_written: false,
    };
    let _ = room.install(loaded, 0, NoteSize::default(), &HashMap::new());
    let origin = Origin::Addon(panel(&key));
    let handle = Arc::new(Handle::new(
        11,
        "a".into(),
        "a".into(),
        11,
        key,
        origin,
        CollabAccess::Write,
        11,
    ));
    room.add_handle(handle.clone(), None).expect("add");
    room.activate(11).expect("activate");
    let first = create(&client(500, &[]), "Jeden");
    let second = append(&client(500, &[first.clone()]), "Dwa");
    room.catch_up(vec![("r2".into(), second)], 2);
    let local = append(&client(11, &[]), "Lokalne");
    room.client_update(&handle, 1, local, 0, Instant::now());
    assert!(
        !room.has_queued(),
        "held while a stored row misses its predecessor"
    );
    let fx = room.catch_up(vec![("r1".into(), first)], 3);
    assert!(room.has_queued(), "the held update was not released");
    assert!(fx.flush_now || fx.flush_later);
}

/// Regression: two documents given identical update bytes (an imported
/// deletion of their first character) get a row each; a row id holding
/// another document's bytes is never taken as this document's stored row.
#[test]
fn identical_updates_of_two_documents_are_both_stored() {
    use super::store::{persist, row_id, NewRow};
    with_tmp_home(|| {
        let (pool, a) = addon("collab-rowid");
        let b = RoomKey {
            doc_id: "d2".into(),
            ..a.clone()
        };
        let data = create(&client(42, &[]), "Ten sam tekst");
        let rows = [NewRow {
            kind: UpdateKind::Edit,
            data: data.clone(),
        }];
        persist(&a, &decl(), &[("u1", &rows)], None, None, None).expect("first document");
        persist(&b, &decl(), &[("u1", &rows)], None, None, None).expect("second document");
        let count = |doc: &str| -> i64 {
            pool.get()
                .expect("conn")
                .query_row(
                    "SELECT COUNT(*) FROM doc_updates WHERE doc_id = ?1",
                    [doc],
                    |r| r.get(0),
                )
                .expect("count")
        };
        assert_eq!((count("d1"), count("d2")), (1, 1));
        let c = RoomKey {
            doc_id: "d3".into(),
            ..a.clone()
        };
        pool.get()
            .expect("conn")
            .execute(
                "INSERT INTO doc_updates (id, doc_id, kind, data) VALUES (?1, 'd1', 1, x'00')",
                [row_id("d3", &data)],
            )
            .expect("forged row");
        assert!(persist(&c, &decl(), &[("u1", &rows)], None, None, None).is_err());
    });
}

/// Regression: a load read a stored row without its predecessor, which
/// arrived while the load ran; the feed that came meanwhile found the room
/// not loaded. The install reads the rows past its load, so the document
/// misses nothing.
#[test]
fn rows_stored_during_a_load_reach_the_installed_document() {
    use super::store::{persist, NewRow};
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-feed");
        let first = create(&client(500, &[]), "Jeden");
        let second = append(&client(500, &[first.clone()]), "Dwa");
        let row = |data: &Vec<u8>| {
            [NewRow {
                kind: UpdateKind::Edit,
                data: data.clone(),
            }]
        };
        persist(&key, &decl(), &[("u1", &row(&second))], None, None, None).expect("second");
        let room = global().room(&key, &decl()).expect("room");
        let (loaded, token) = global().load(&room).expect("load");
        persist(&key, &decl(), &[("u1", &row(&first))], None, None, None).expect("first");
        global().feed(&room);
        assert!(!global().install(&room, loaded, token));
        let rebuilt = client(1, &[room.snapshot().expect("snapshot").state]);
        let text = super::room::markdown_of(&rebuilt.transact())
            .expect("markdown")
            .0;
        assert!(text.contains("Jeden") && text.contains("Dwa"), "{text}");
        global().release(&key);
    });
}

/// Rows reaching the store while the room still loads (backfill, a peer's
/// replica) schedule the view: the load may already see them, and then
/// neither it nor `feed` finds anything new to materialize.
#[test]
fn rows_arriving_during_a_load_schedule_the_view() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-arrive");
        let room = global().room(&key, &decl()).expect("room");
        assert!(!room.is_loaded());
        super::hooks::rows_arrived(&key, &decl(), super::materialize::LEDGER_DELAY);
        assert!(super::materialize::is_pending(&key));
        global().release(&key);
    });
}

fn replace(doc: &yrs::Doc, text: &str) -> Vec<u8> {
    let mut txn = doc.transact_mut();
    tentaflow_richdoc::apply_markdown(&mut txn, tentaflow_richdoc::MarkdownEdit::Replace(text))
        .expect("replace");
    txn.encode_update_v1()
}

/// The body markdown of a version state.
fn version_text(state: &[u8]) -> String {
    let doc = client(1, &[state.to_vec()]);
    let text = super::room::markdown_of(&doc.transact())
        .expect("markdown")
        .0;
    text
}

/// The encoded snapshot (deletions and state vector) of a client document,
/// as the browser sends it with a restore.
fn base_of(doc: &yrs::Doc) -> Vec<u8> {
    yrs::updates::encoder::Encode::encode_v1(&yrs::ReadTxn::snapshot(&doc.transact()))
}

/// The versions a frame lists, newest first.
fn listed(frames: Vec<CollabFrame>) -> (u32, Vec<tentaflow_sdk_spec::VersionEntry>) {
    frames
        .into_iter()
        .rev()
        .find_map(|f| match f {
            CollabFrame::Versions { head, entries, .. } => Some((head, entries)),
            _ => None,
        })
        .expect("versions")
}

#[test]
fn merged_version_credits_the_concurrent_older_edit_but_not_a_later_unrelated_row() {
    use super::versions::{self, NewVersion};
    use yrs::ReadTxn;
    with_tmp_home(|| {
        let (pool, key) = addon("version-authors");
        let a = create(&client(11, &[]), "A");
        let b = create(&client(22, &[]), "B");
        let c = create(&client(33, &[]), "C");
        let record = |updates: &[Vec<u8>]| {
            let doc = client(44, updates);
            let snapshot = doc.transact().snapshot();
            assert!(versions::record(
                &key,
                &decl(),
                &snapshot,
                NewVersion {
                    kind: tentaflow_sdk_spec::VersionKind::Session,
                    restored_from: None,
                    name: None,
                    actor: None,
                },
                None,
            )
            .unwrap());
        };
        let insert = |author: &str, data: &[u8], ms: i64| {
            pool.get().unwrap().execute(
                "INSERT INTO doc_updates (id, doc_id, kind, data, author_user_id, node_id, created_at) VALUES (?1, ?2, 1, ?3, ?1, ?1, ?4)",
                rusqlite::params![author, key.doc_id, data, ms],
            ).unwrap();
        };
        insert("bob", &b, 9);
        record(std::slice::from_ref(&b));
        insert("alice", &a, 1);
        insert("carol", &c, i64::MAX);
        record(&[a, b]);
        let bytes: Vec<u8> = pool
            .get()
            .unwrap()
            .query_row(
                "SELECT authors FROM doc_versions ORDER BY created_at DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(minicbor::decode::<Vec<String>>(&bytes).unwrap(), ["alice"]);
    });
}

/// A named version keeps its moment: a restore writes back its structure
/// (empty paragraphs and hard breaks a markdown round trip would drop) and
/// title over the live document as a new `Restore` version, the text it
/// replaced stays in the history as a version of its own, and a restore
/// from a copy that missed a later change - of the title, or a deletion
/// alone - is `Stale`.
#[test]
fn a_version_restores_past_text() {
    use tentaflow_richdoc::model::{Block, Inline};
    with_tmp_home(|| {
        let (pool, key) = addon("collab-restore");
        let (connection, handle, client_id) = open(&key, "u1", CollabAccess::Write);
        frames(connection);
        let send = |frame| global().on_frame(connection, frame).expect("frame");
        let tab = client(client_id, &[]);
        let text = |t: &str| Inline::Text {
            text: t.into(),
            marks: Default::default(),
        };
        let body = tentaflow_richdoc::Doc {
            blocks: vec![
                Block::Paragraph(vec![text("Pierwsza wersja notatki")]),
                Block::Paragraph(Vec::new()),
                Block::Paragraph(Vec::new()),
                Block::Paragraph(vec![
                    text("A"),
                    Inline::HardBreak,
                    Inline::HardBreak,
                    text("B"),
                ]),
            ],
        };
        let first = {
            let mut txn = tab.transact_mut();
            tentaflow_richdoc::to_ydoc(
                &mut txn,
                "Tytuł",
                &body,
                tentaflow_richdoc::Order::LastFirst,
            );
            txn.encode_update_v1()
        };
        send(CollabFrame::Update {
            handle,
            seq: 1,
            data: first,
            epoch: 0,
        });
        send(CollabFrame::MarkVersion {
            handle,
            seq: 2,
            name: "Szkic".into(),
        });
        let edit = replace(&tab, "Zupełnie inny tekst");
        send(CollabFrame::Update {
            handle,
            seq: 3,
            data: edit,
            epoch: 0,
        });
        frames(connection);
        send(CollabFrame::ListVersions { handle, seq: 4 });
        let (head, entries) = listed(frames(connection));
        assert_eq!(head, 1);
        assert_eq!(entries[0].name.as_deref(), Some("Szkic"));
        let draft = entries[0].id.clone();
        let before_title = base_of(&tab);
        let retitle = {
            let mut txn = tab.transact_mut();
            tentaflow_richdoc::set_title(&mut txn, "Inny tytuł");
            txn.encode_update_v1()
        };
        send(CollabFrame::Update {
            handle,
            seq: 5,
            data: retitle,
            epoch: 0,
        });
        send(CollabFrame::RestoreVersion {
            handle,
            seq: 6,
            version_id: draft.clone(),
            base: before_title,
        });
        assert!(frames(connection).iter().any(|f| matches!(
            f,
            CollabFrame::Written {
                seq: 6,
                error: Some(CollabTaskError::Stale),
                ..
            }
        )));
        // A deletion alone leaves the state vector as it was: the base
        // covers deletions too.
        let before_delete = base_of(&tab);
        let delete = {
            let mut txn = tab.transact_mut();
            let title = yrs::WriteTxn::get_or_insert_text(&mut txn, tentaflow_richdoc::TITLE);
            yrs::Text::remove_range(&title, &mut txn, 0, 1);
            txn.encode_update_v1()
        };
        send(CollabFrame::Update {
            handle,
            seq: 7,
            data: delete,
            epoch: 0,
        });
        send(CollabFrame::RestoreVersion {
            handle,
            seq: 8,
            version_id: draft.clone(),
            base: before_delete,
        });
        assert!(frames(connection).iter().any(|f| matches!(
            f,
            CollabFrame::Written {
                seq: 8,
                error: Some(CollabTaskError::Stale),
                ..
            }
        )));
        // A failure writing the history must leave the same base valid
        // for retry, with no restore update in the durable log.
        let count = || {
            pool.get()
                .unwrap()
                .query_row("SELECT count(*) FROM doc_updates", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap()
        };
        let updates = count();
        pool.get()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER refuse_restore BEFORE INSERT ON doc_versions
             WHEN NEW.restored_from IS NOT NULL BEGIN SELECT RAISE(ABORT, 'restore'); END;",
            )
            .unwrap();
        send(CollabFrame::RestoreVersion {
            handle,
            seq: 9,
            version_id: draft.clone(),
            base: base_of(&tab),
        });
        assert!(frames(connection).iter().any(|f| matches!(
            f,
            CollabFrame::Written {
                seq: 9,
                error: Some(_),
                ..
            }
        )));
        assert_eq!(count(), updates);
        pool.get()
            .unwrap()
            .execute_batch("DROP TRIGGER refuse_restore")
            .unwrap();
        send(CollabFrame::RestoreVersion {
            handle,
            seq: 10,
            version_id: draft.clone(),
            base: base_of(&tab),
        });
        assert!(frames(connection).iter().any(|f| matches!(
            f,
            CollabFrame::Written {
                seq: 10,
                error: None,
                ..
            }
        )));
        let room = global().room_of_key(&key).expect("room");
        let live = client(1, &[room.snapshot().expect("snapshot").state]);
        let (title, restored) = tentaflow_richdoc::from_ydoc(&live.transact()).expect("read");
        assert_eq!(title, "Tytuł");
        assert_eq!(restored, body);
        send(CollabFrame::ListVersions { handle, seq: 11 });
        let (head, entries) = listed(frames(connection));
        assert_eq!(head, 3);
        let restore = &entries[0];
        assert_eq!(restore.kind, tentaflow_sdk_spec::VersionKind::Restore);
        assert_eq!(restore.restored_from, Some(1));
        assert_eq!(restore.authors.len(), 1);
        assert_eq!(restore.authors[0].user_id, "u1");
        // The text the restore replaced is a version, rebuilt from the
        // stored updates although the live document dropped it.
        send(CollabFrame::GetVersion {
            handle,
            seq: 12,
            version_id: entries[1].id.clone(),
        });
        let replaced = frames(connection)
            .into_iter()
            .find_map(|f| match f {
                CollabFrame::VersionState { seq: 12, state, .. } => state,
                _ => None,
            })
            .expect("state");
        assert!(version_text(&replaced).contains("Zupełnie inny tekst"));
        global().release(&key);
        assert!(stored_markdown(&key).contains("Pierwsza wersja notatki"));
    });
}

/// History is for editors: a `Read` handle learns how many versions there
/// are and nothing else, and a restore through it closes it.
#[test]
fn history_needs_a_write_handle() {
    with_tmp_home(|| {
        let (pool, key) = addon("collab-history");
        let (writer, w, client_id) = open(&key, "u1", CollabAccess::Write);
        let (reader, r, _) = open(&key, "u2", CollabAccess::Read);
        frames(writer);
        frames(reader);
        global()
            .on_frame(
                writer,
                CollabFrame::Update {
                    handle: w,
                    seq: 1,
                    data: create(&client(client_id, &[]), "Tajny plan"),
                    epoch: 0,
                },
            )
            .expect("update");
        global()
            .on_frame(
                writer,
                CollabFrame::MarkVersion {
                    handle: w,
                    seq: 2,
                    name: "Plan".into(),
                },
            )
            .expect("mark");
        assert_eq!(listed(frames(writer)).1.len(), 1);
        // The version reached the reader as a count only.
        assert_eq!(listed(frames(reader)), (1, Vec::new()));
        global()
            .on_frame(reader, CollabFrame::ListVersions { handle: r, seq: 3 })
            .expect("list");
        assert_eq!(listed(frames(reader)), (1, Vec::new()));
        let (_, entries) = {
            global()
                .on_frame(writer, CollabFrame::ListVersions { handle: w, seq: 4 })
                .expect("list");
            listed(frames(writer))
        };
        let id = entries[0].id.clone();
        global()
            .on_frame(
                reader,
                CollabFrame::GetVersion {
                    handle: r,
                    seq: 5,
                    version_id: id.clone(),
                },
            )
            .expect("get");
        assert!(frames(reader).iter().any(|f| matches!(
            f,
            CollabFrame::VersionState {
                seq: 5,
                state: None,
                error: Some(CollabTaskError::Denied),
                ..
            }
        )));
        global()
            .on_frame(
                reader,
                CollabFrame::RestoreVersion {
                    handle: r,
                    seq: 6,
                    version_id: id,
                    base: base_of(&client(client_id, &[])),
                },
            )
            .expect("restore");
        assert!(frames(reader).iter().any(|f| matches!(
            f,
            CollabFrame::Closed { handle, reason: CollabCloseReason::Invalid } if *handle == r
        )));
        let queued = global().handle_of(writer, w).unwrap();
        let room = global().room_of(&queued).unwrap();
        global().revoke(&key, Some("u1"));
        assert_eq!(
            global().mark_version(&room, &queued, "Late"),
            Err(CollabTaskError::Denied)
        );
        let name: String = pool
            .get()
            .unwrap()
            .query_row("SELECT name FROM doc_versions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(name, "Plan");
        global().release(&key);
    });
}

/// A crash bumps the instance's crash counter before any of its rooms is
/// greeted, so every document comes back at a new generation, also one the
/// crashed process never opened again, and each further crash raises it
/// again. An orderly stop keeps the generation.
#[test]
fn every_document_comes_back_at_a_new_generation_after_a_crash() {
    with_tmp_home(|| {
        let (pool, a) = addon("collab-crash");
        let b = RoomKey {
            doc_id: "d2".into(),
            ..a.clone()
        };
        let hello_epoch = |key: &RoomKey| {
            let (connection, _, _) = open(key, "u1", CollabAccess::Write);
            frames(connection).iter().find_map(|f| match f {
                CollabFrame::Hello { epoch, .. } => Some(*epoch),
                _ => None,
            })
        };
        let restart = || global().restart_instance_for_test(&a.org_id, &a.addon_id);
        let running = || -> i64 {
            pool.get()
                .expect("conn")
                .query_row("SELECT COUNT(*) FROM __tentaflow_collab_running", [], |r| {
                    r.get(0)
                })
                .expect("count")
        };
        // The mark of a previous process that never cleared it.
        pool.get()
            .expect("conn")
            .execute("INSERT INTO __tentaflow_collab_running (id) VALUES (1)", [])
            .expect("mark");
        assert_eq!(hello_epoch(&b), Some(1 << 32));
        assert!(global().stop_instance(&a.org_id, &a.addon_id));
        assert_eq!(running(), 0);
        restart();
        assert_eq!(hello_epoch(&a), Some(1 << 32));
        restart();
        assert_eq!(hello_epoch(&a), Some(2 << 32));
        restart();
        assert_eq!(hello_epoch(&a), Some(3 << 32));
        assert!(global().stop_instance(&a.org_id, &a.addon_id));
        restart();
    });
}

/// Revoking a user's access closes that user's handles at once, and only
/// theirs; a closed handle's further updates are not applied.
#[test]
fn revoke_closes_the_users_handles() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-revoke");
        let (c1, h1, id1) = open(&key, "u1", CollabAccess::Write);
        let (c2, h2, _) = open(&key, "u2", CollabAccess::Write);
        frames(c1);
        frames(c2);
        assert_eq!(global().revoke(&key, Some("u1")), 1);
        assert!(frames(c1).iter().any(|f| matches!(
            f,
            CollabFrame::Closed { handle, reason: CollabCloseReason::Revoked } if *handle == h1
        )));
        assert!(global().handle_of(c2, h2).is_some());
        let data = create(&client(id1, &[]), "late");
        global()
            .on_frame(
                c1,
                CollabFrame::Update {
                    handle: h1,
                    seq: 1,
                    data,
                    epoch: 0,
                },
            )
            .expect("frame");
        global().release(&key);
        assert_eq!(stored_markdown(&key), "");
    });
}

/// Disabling an addon closes every handle of it on a live connection with
/// `Closed{revoked}` (taking their grants and recordings along); a later
/// frame of a closed handle writes nothing.
#[test]
fn disabling_the_addon_closes_its_handles() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-disable");
        let mut other_doc = key.clone();
        other_doc.doc_id = "d2".into();
        let (c1, h1, _) = open(&key, "u1", CollabAccess::Write);
        let (c2, h2, _) = open(&other_doc, "u2", CollabAccess::Read);
        frames(c1);
        frames(c2);
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let _enter = rt.enter();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        conn.execute(
            "INSERT INTO addons (addon_id, name, version, is_enabled) VALUES (?1, 'n', '1', 1)",
            [&key.addon_id],
        )
        .unwrap();
        let db: crate::db::DbPool = Arc::new(crate::db::Db::from_connection(conn));
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
        let manager = crate::addon::AddonManager::new(db, cipher).expect("addon manager");
        assert!(manager
            .write_enabled(&key.addon_id, false)
            .expect("disable"));
        for (c, h) in [(c1, h1), (c2, h2)] {
            assert!(frames(c).iter().any(|f| matches!(
                f,
                CollabFrame::Closed { handle, reason: CollabCloseReason::Revoked } if *handle == h
            )));
            assert!(global().handle_of(c, h).is_none());
        }
        // A UI call still running after the disable opens nothing; the
        // addon enabled again opens as before.
        let late = connection_id();
        register(late, "u1", &key);
        let request = || OpenRequest {
            key: key.clone(),
            decl: decl(),
            user_id: "u1".into(),
            name: "u1".into(),
            connection_id: late,
            panel: panel(&key),
            accept_opening: false,
            access: CollabAccess::Write,
            create_row: None,
        };
        assert!(matches!(
            global().open(request()),
            Err(CollabError::Refused("addon_closed"))
        ));
        manager.write_enabled(&key.addon_id, true).expect("enable");
        global().open(request()).expect("open after enable");
        // A disable that lost a race to an enable left the marker set while
        // the flag says enabled: writing the same value again reconciles it.
        global().close_addon(&key.addon_id);
        manager
            .write_enabled(&key.addon_id, true)
            .expect("enable again");
        global().open(request()).expect("open after the same value");
        global().release(&key);
        global().release(&other_doc);
    });
}

#[test]
fn storage_epoch_change_revokes_only_moved_documents_and_blocks_queued_writes() {
    with_tmp_home(|| {
        let (pool, key) = addon("collab-move");
        let mut other = key.clone();
        other.doc_id.push('2');
        let owner = connection_id();
        register(owner, "u1", &key);
        let (handle, client_id) = global()
            .open(OpenRequest {
                key: key.clone(),
                decl: decl(),
                user_id: "u1".into(),
                name: "u1".into(),
                connection_id: owner,
                panel: panel(&key),
                accept_opening: false,
                access: CollabAccess::Write,
                create_row: Some(super::store::CreateRow {
                    query: "INSERT INTO docs (id) VALUES (?)".into(),
                    params: vec![key.doc_id.clone().into()],
                }),
            })
            .unwrap();
        confirm(handle, None);
        frames(owner);
        let room = global().room_of_key(&key).unwrap();
        let writer = global().handle_of(owner, handle).unwrap();
        let queued = room.client_update(
            &writer,
            1,
            create(&client(client_id, &[]), "Moved"),
            0,
            std::time::Instant::now(),
        );
        assert!(queued.flush_later || queued.flush_now);
        let (reader, read, _) = open(&other, "u2", CollabAccess::Read);
        let rooms = global().rooms_of(&key.org_id, &key.addon_id);
        let mut checks = super::hooks::StorageChecks::default();
        let now = std::time::Instant::now();
        checks.check(&TaskExports::with(&["collab"]), &rooms, now);
        let moved = Arc::new(TaskExports {
            remote_doc: Some(key.doc_id.clone()),
            ..TaskExports::with(&["collab"])
        });
        super::hooks::set_exports(moved.clone());
        let effects = super::write_batch(&room);
        super::hooks::clear_exports();
        assert!(!effects.reload && !effects.materialize && !effects.retry);
        global().apply(&room, effects);
        assert_eq!(
            frames(owner),
            [CollabFrame::Closed {
                handle,
                reason: CollabCloseReason::RemoteStorage
            }]
        );
        assert!(global().handle_of(owner, handle).is_none());
        assert!(global().room_of_key(&key).is_none());
        let epochs: i64 = pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM __tentaflow_collab_epochs", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(epochs, 0);
        let count: i64 = pool
            .get()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM doc_updates", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        assert!(!super::store::parent_exists(&key, &decl()).unwrap());
        let (other_owner, idle, _) = open(&key, "u1", CollabAccess::Write);
        let rooms = global().rooms_of(&key.org_id, &key.addon_id);
        checks.check(&*moved, &rooms, now);
        assert!(global().handle_of(other_owner, idle).is_none());
        assert!(frames(other_owner)
            .into_iter()
            .any(|frame| matches!(frame, CollabFrame::Closed {
            handle, reason: CollabCloseReason::RemoteStorage
        } if handle == idle)));
        assert!(global().handle_of(reader, read).is_some());
        global().revoke(&other, None);
        global().release(&key);
        global().release(&other);
    });
}

/// An access re-check after a replicated write of any document must not
/// end an unsaved draft: it has no row the addon could answer for, yet its
/// owner keeps the handle. Another user in the same room is closed. Once
/// the parent row exists (here: replicated), the exemption is gone.
#[test]
fn an_access_recheck_keeps_the_owners_draft() {
    with_tmp_home(|| {
        let (pool, key) = addon("collab-draft-acl");
        let owner = connection_id();
        register(owner, "u1", &key);
        let (draft, _) = global()
            .open(OpenRequest {
                key: key.clone(),
                decl: decl(),
                user_id: "u1".into(),
                name: "u1".into(),
                connection_id: owner,
                panel: panel(&key),
                accept_opening: false,
                access: CollabAccess::Write,
                create_row: Some(super::store::CreateRow {
                    query: "INSERT INTO docs (id) VALUES (?)".into(),
                    params: vec![key.doc_id.clone().into()],
                }),
            })
            .expect("open draft");
        // The owner of an unsaved draft is confirmed without an answer.
        confirm(draft, None);
        let (other, other_handle, _) = open(&key, "u2", CollabAccess::Write);
        frames(owner);
        frames(other);
        // The addon answers nobody (no row): only the non-owner goes.
        let closed = super::hooks::recheck_access(
            &TaskExports::with(&[]),
            &decl(),
            &key.org_id,
            &key.addon_id,
        );
        assert_eq!(closed, 1);
        assert!(global().handle_of(owner, draft).is_some());
        assert!(global().handle_of(other, other_handle).is_none());
        // The parent row arrives by another path (replication): the draft
        // ends, and its owner is checked like anyone else.
        pool.get()
            .expect("conn")
            .execute("INSERT INTO docs (id) VALUES (?1)", [&key.doc_id])
            .expect("parent row");
        let closed = super::hooks::recheck_access(
            &TaskExports::with(&[]),
            &decl(),
            &key.org_id,
            &key.addon_id,
        );
        assert_eq!(closed, 1);
        assert!(global().handle_of(owner, draft).is_none());
        global().release(&key);
    });
}

/// Updates of three authors delivered in shuffled orders with duplicates
/// (some ahead of their predecessors) converge to the same document in the
/// room and in the store, and every participant ends equal to it.
#[test]
fn shuffled_and_duplicated_updates_converge() {
    with_tmp_home(|| {
        for seed in 1..=6u64 {
            let (_pool, mut key) = addon("collab-converge");
            key.doc_id = format!("d{seed}");
            let (ca, ha, ida) = open(&key, "ua", CollabAccess::Write);
            let (cb, hb, idb) = open(&key, "ub", CollabAccess::Write);
            let (cc, hc, idc) = open(&key, "uc", CollabAccess::Write);
            let a = client(ida, &[]);
            let u0 = create(&a, "Początek");
            let b = client(idb, std::slice::from_ref(&u0));
            let c = client(idc, std::slice::from_ref(&u0));
            let ub1 = append(&b, "zdanie b1");
            let ub2 = append(&b, "zdanie b2");
            let uc1 = append(&c, "zdanie c1");
            let ua1 = append(&a, "zdanie a1");
            let mut sends = vec![
                (ca, ha, u0.clone()),
                (ca, ha, ua1.clone()),
                (cb, hb, ub1.clone()),
                (cb, hb, ub2.clone()),
                (cc, hc, uc1.clone()),
                (cb, hb, ub2.clone()),
                (ca, ha, u0.clone()),
            ];
            // Deterministic Fisher-Yates over an LCG.
            let mut state = seed;
            for i in (1..sends.len()).rev() {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                sends.swap(i, (state >> 33) as usize % (i + 1));
            }
            for (seq, (connection, handle, data)) in sends.into_iter().enumerate() {
                global()
                    .on_frame(
                        connection,
                        CollabFrame::Update {
                            handle,
                            seq: seq as u64,
                            data,
                            epoch: 0,
                        },
                    )
                    .expect("frame");
            }
            for connection in [ca, cb, cc] {
                assert!(!frames(connection)
                    .iter()
                    .any(|f| matches!(f, CollabFrame::Closed { .. })));
            }
            let reference = client(0x1234, &[u0, ua1, ub1, ub2, uc1]);
            let expected = super::room::markdown_of(&reference.transact())
                .expect("md")
                .0;
            let room = global().room_for_test(&key).expect("room");
            assert_eq!(room.text(), expected, "seed {seed}");
            global().release(&key);
            assert_eq!(stored_markdown(&key), expected, "seed {seed}");
        }
    });
}

/// A room that goes away right after the last keystroke - before its
/// author's 300 ms batch is due - still leaves the text in the store, and
/// nothing was written per keystroke before that.
#[test]
fn closing_the_room_before_the_batch_is_due_keeps_the_text() {
    with_tmp_home(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let (_pool, key) = addon("collab-durable");
        rt.block_on(async {
            let (connection, handle, client_id) = open(&key, "u1", CollabAccess::Write);
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            while !global().room_for_test(&key).expect("room").is_loaded() {
                assert!(tokio::time::Instant::now() < deadline, "room never loaded");
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let doc = client(client_id, &[]);
            let first = create(&doc, "Pierwszy akapit");
            let second = append(&doc, "Drugi akapit");
            for (seq, data) in [first, second].into_iter().enumerate() {
                global()
                    .on_frame(
                        connection,
                        CollabFrame::Update {
                            handle,
                            seq: seq as u64,
                            data,
                            epoch: 0,
                        },
                    )
                    .expect("frame");
            }
            let (rows, _) =
                super::store::read_after(&key, &decl(), 0, &Default::default()).expect("rows");
            assert!(rows.is_empty(), "written before the batch was due");
            let key = key.clone();
            tokio::task::spawn_blocking(move || global().release(&key))
                .await
                .expect("release");
        });
        drop(rt);
        assert_eq!(stored_markdown(&key), "Pierwszy akapit\n\nDrugi akapit\n");
    });
}

/// A write without a client builds on keystrokes the room still holds in
/// its batch: those are stored first, so every prefix of the stored rows is
/// a complete document and a load right after the write misses nothing.
#[test]
fn a_write_stores_the_held_batch_before_its_own_row() {
    with_tmp_home(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let (_pool, key) = addon("collab-ordered");
        rt.block_on(async {
            let (connection, handle, client_id) = open(&key, "u1", CollabAccess::Write);
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
            while !global().room_for_test(&key).expect("room").is_loaded() {
                assert!(tokio::time::Instant::now() < deadline, "room never loaded");
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            let doc = client(client_id, &[]);
            let typed = create(&doc, "Wpisane");
            global()
                .on_frame(
                    connection,
                    CollabFrame::Update {
                        handle,
                        seq: 0,
                        data: typed,
                        epoch: 0,
                    },
                )
                .expect("frame");
            let k = key.clone();
            tokio::task::spawn_blocking(move || {
                global()
                    .write(WriteRequest {
                        key: k,
                        decl: decl(),
                        author: "u2".into(),
                        kind: UpdateKind::Edit,
                        content: WriteContent::Markdown {
                            text: "Dopisane".into(),
                        },
                        mode: CollabApplyMode::Append,
                        base_sha256: None,
                        create_row: None,
                        title: None,
                        insert_at: None,
                        selection: None,
                        receipt: None,
                        via: None,
                        dictated: false,
                        version: None,
                    })
                    .expect("write")
            })
            .await
            .expect("join");
            let (rows, _) =
                super::store::read_after(&key, &decl(), 0, &Default::default()).expect("rows");
            assert_eq!(rows.len(), 2);
            let first = client(904, std::slice::from_ref(&rows[0].1));
            let txn = first.transact();
            assert!(yrs::ReadTxn::store(&txn).pending_update().is_none());
            assert_eq!(super::room::markdown_of(&txn).expect("md").0, "Wpisane\n");
            drop(txn);
            assert_eq!(stored_markdown(&key), "Wpisane\n\nDopisane\n");
            let key = key.clone();
            tokio::task::spawn_blocking(move || global().release(&key))
                .await
                .expect("release");
        });
    });
}

/// A batch the store refuses for good takes the document with it at once
/// and tells every tab to drop its copy (`Reset`). An update built on the
/// refused one is never confirmed; the others are kept, also one that the
/// room queued before the update it builds on, and a participant whose
/// earlier edit is stored keeps its handle when the room is rebuilt.
#[test]
fn a_refused_batch_confirms_nothing_built_on_it() {
    use super::handles::Handle;
    use super::room::{Installed, NoteSize, Room};
    use std::time::Instant;

    let key = RoomKey {
        org_id: "org-default".into(),
        addon_id: "collab-refused".into(),
        doc_id: "d1".into(),
    };
    let loaded = |rows: &[Vec<u8>]| super::store::LoadedDoc {
        doc: client(1, rows),
        upto_rowid: 0,
        state_stale: false,
        newest: None,
        epoch: 0,
        initial_written: false,
    };
    let room = Room::new(key.clone(), decl());
    let _ = room.install(loaded(&[]), 0, NoteSize::default(), &HashMap::new());
    let handle = |id: u64, user: &str| {
        let h = Arc::new(Handle::new(
            id,
            user.into(),
            user.into(),
            id,
            key.clone(),
            Origin::Addon(panel(&key)),
            CollabAccess::Write,
            id,
        ));
        room.add_handle(h.clone(), None).expect("add");
        room.activate(id).expect("activate");
        h
    };
    let (a, b, c, d, e) = (
        handle(11, "a"),
        handle(12, "b"),
        handle(13, "c"),
        handle(14, "d"),
        handle(15, "e"),
    );
    let now = Instant::now;
    let earlier = create(&client(13, &[]), "Zapisane");
    room.client_update(&c, 0, earlier.clone(), 0, now());
    let batch = room.take_batch().expect("batch");
    room.finish_batch(batch, Ok(()));

    let refused = append(&client(11, &[earlier.clone()]), "Odrzucone");
    room.client_update(&a, 0, refused.clone(), 0, now());
    let batch = room.take_batch().expect("batch");
    let built_on = append(&client(12, &[earlier.clone(), refused]), "Zalezne");
    room.client_update(&b, 0, built_on, 0, now());
    // d builds on e's update, which reaches the room after it: the room
    // holds d's until e's comes and queues d's first.
    let base = append(&client(15, &[earlier.clone()]), "Podstawa");
    let next = append(&client(14, &[earlier.clone(), base.clone()]), "Dalej");
    room.client_update(&d, 0, next, 0, now());
    room.client_update(&e, 0, base, 0, now());

    let fx = room.finish_batch(batch, Err(CollabError::Refused("missing_parent")));
    assert!(fx.reload);
    assert!(room.snapshot().is_none(), "the refused content stayed");
    assert!(!fx
        .frames
        .iter()
        .any(|(_, f)| matches!(f, CollabFrame::Saved { .. })));
    let reset = fx
        .frames
        .iter()
        .filter(|(_, f)| matches!(f, CollabFrame::Reset { .. }))
        .count();
    assert_eq!(reset, 5, "every tab drops its copy");
    assert_eq!(
        room.unsaved_epoch(),
        Some(1),
        "the rebuild generation is raised"
    );

    // Nobody is greeted with a generation the store has not taken, and a
    // load read before the document was dropped is not installed.
    // The service issues new client ids for the tabs that dropped their
    // copies; an install that greets nobody hands none of them over, or the
    // next one would greet those tabs with nothing to wait for.
    let token = room.load_token();
    let fresh: HashMap<u64, u64> = room
        .needing_client()
        .iter()
        .map(|h| (h.id, h.id + 100))
        .collect();
    assert_eq!(fresh.len(), 5);
    assert!(matches!(
        room.install(
            loaded(&[earlier.clone()]),
            token,
            NoteSize::default(),
            &fresh
        ),
        Installed::Refused
    ));
    room.epoch_stored(1);
    assert!(matches!(
        room.install(
            loaded(&[earlier.clone()]),
            token - 1,
            NoteSize::default(),
            &fresh
        ),
        Installed::Stale
    ));
    assert_eq!(
        room.needing_client().len(),
        5,
        "an unaccepted install took an id"
    );
    let Installed::Done(fx) = room.install(
        loaded(&[earlier.clone()]),
        token,
        NoteSize::default(),
        &fresh,
    ) else {
        panic!("not installed");
    };
    assert!(fx.closed.is_empty(), "closed: {:?}", fx.closed);
    let greetings: Vec<&CollabFrame> = fx.greetings.iter().flat_map(|(_, f)| f).collect();
    let greeted: Vec<u64> = greetings
        .iter()
        .filter_map(|f| match f {
            CollabFrame::Hello { client_id, .. } => Some(*client_id),
            _ => None,
        })
        .collect();
    assert!(greeted.len() == 5 && greeted.iter().all(|id| *id > 100));
    assert!(greetings
        .iter()
        .all(|f| !matches!(f, CollabFrame::Hello { epoch, .. } if *epoch != 1)));
    let kept = room.take_batch().expect("independent updates kept");
    let authors: Vec<&str> = kept.runs.iter().map(|r| r.author.as_str()).collect();
    assert_eq!(authors, vec!["d", "e"]);

    // A tab that missed the reset joins and writes on its old copy: it gets
    // a new Hello, never a difference, and its update is not taken.
    let empty = yrs::updates::encoder::Encode::encode_v1(&yrs::StateVector::default());
    let fx = room.join(&b, &empty, 1, 0, None);
    assert!(fx.batches.is_empty(), "a difference reached an old copy");
    assert!(fx
        .frames
        .iter()
        .any(|(_, f)| matches!(f, CollabFrame::Hello { epoch: 1, .. })));
    let stale = append(&client(12, &[earlier.clone()]), "Stara kopia");
    let fx = room.client_update(&b, 1, stale, 0, now());
    assert!(fx.frames.is_empty() && !room.has_queued());

    // Updates held for a missing one past their budget were fanned out
    // already: dropping them is a rebuild like a refusal.
    let missing = create(&client(16, &[]), "Brakujaca");
    let held = append(&client(13, &[earlier, missing]), &"h".repeat(1_100_000));
    let fx = room.client_update(&c, 1, held, 1, now());
    assert!(fx.reload, "held updates over budget");
    let (fx, reload) = room.unload();
    assert!(reload);
    assert_eq!(room.unsaved_epoch(), Some(2));
    assert!(fx
        .frames
        .iter()
        .all(|(_, f)| matches!(f, CollabFrame::Reset { .. })));
}

/// Regression (round 3, item 3): a batch the execution budget cut short, or
/// (round 6) one that failed with an unclassified error, went back to the head of the queue on every attempt and held every later
/// edit of the room behind it forever. Past the bound it is dropped like a
/// refused batch and the tabs resync; a busy store is still retried.
/// Round 4, item 2: a retry took the whole queue, so another author's edit
/// queued before the last attempt was dropped with the batch on its first
/// attempt. A retried batch keeps its boundary.
#[test]
fn a_batch_past_the_execution_budget_is_not_retried_forever() {
    use super::handles::Handle;
    use super::room::{NoteSize, Room, MAX_BATCH_FAILURE_RETRIES};
    use std::time::Instant;

    let key = RoomKey {
        org_id: "org-default".into(),
        addon_id: "collab-timeout".into(),
        doc_id: "d1".into(),
    };
    let room = Room::new(key.clone(), decl());
    let _ = room.install(
        super::store::LoadedDoc {
            doc: client(1, &[]),
            upto_rowid: 0,
            state_stale: false,
            newest: None,
            epoch: 0,
            initial_written: false,
        },
        0,
        NoteSize::default(),
        &HashMap::new(),
    );
    let handle = |id: u64, user: &str| {
        let h = Arc::new(Handle::new(
            id,
            user.into(),
            user.into(),
            id,
            key.clone(),
            Origin::Addon(panel(&key)),
            CollabAccess::Write,
            id,
        ));
        room.add_handle(h.clone(), None).expect("add");
        room.activate(id).expect("activate");
        h
    };
    let (a, b) = (handle(11, "a"), handle(12, "b"));
    room.client_update(&a, 0, create(&client(11, &[]), "Tekst"), 0, Instant::now());

    let attempt = |error: StorageSqlError| {
        let batch = room.take_batch().expect("the batch is still queued");
        room.finish_batch(batch, Err(CollabError::Write(error)))
    };
    for _ in 0..2 * MAX_BATCH_FAILURE_RETRIES {
        assert!(attempt(StorageSqlError::Unavailable).retry);
    }
    assert!(attempt(StorageSqlError::Timeout).retry);
    for _ in 1..MAX_BATCH_FAILURE_RETRIES {
        assert!(attempt(StorageSqlError::Internal("unclassified".into())).retry);
    }
    room.client_update(&b, 0, create(&client(12, &[]), "Inny"), 0, Instant::now());
    let batch = room.take_batch().expect("the batch is still queued");
    let authors: Vec<&str> = batch.runs.iter().map(|r| r.author.as_str()).collect();
    assert_eq!(authors, vec!["a"], "a later edit joined the retried batch");
    let unclassified = StorageSqlError::Internal("unclassified".into());
    let fx = room.finish_batch(batch, Err(CollabError::Write(unclassified)));
    assert!(!fx.retry, "a batch past the budget is retried without end");
    assert!(fx.reload);
    assert!(fx
        .frames
        .iter()
        .any(|(_, f)| matches!(f, CollabFrame::Reset { .. })));
    assert!(room.has_queued(), "the other author's edit was dropped");
}

/// Regression (round 5): a retried batch is written alone, and the edit
/// queued behind it stayed in the queue when the room went right after (a
/// release, a shutdown), so it was never stored.
#[test]
fn an_edit_queued_behind_a_retried_batch_is_stored_when_the_room_goes() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-retry-tail");
        let (connection, handle, client_id) = open(&key, "u1", CollabAccess::Write);
        let update = |seq: u64, data: Vec<u8>| {
            global()
                .on_frame(
                    connection,
                    CollabFrame::Update {
                        handle,
                        seq,
                        data,
                        epoch: 0,
                    },
                )
                .expect("frame");
        };
        super::store::injected_failures::set(
            &key.addon_id,
            super::store::injected_failures::Op::Persist,
            1,
        );
        let first = create(&client(client_id, &[]), "Pierwsza");
        update(1, first.clone());
        // Queued behind the failed batch, which waits for its retry.
        update(2, append(&client(client_id, &[first]), "Druga"));
        let room = global().room_of_key(&key).expect("room");
        assert!(
            room.has_queued(),
            "the failed write keeps its update queued"
        );
        {
            let _first = room.first_write_lock();
            let (fx, stored) = super::persist_queue(&room);
            assert!(stored && !room.has_queued(), "the tail stayed queued");
            // Round 6: the first batch's flush for that tail outlived it.
            assert!(
                !fx.flush_now && !fx.flush_later,
                "a flush with nothing left"
            );
        }
        assert!(global().release(&key), "something stayed unwritten");
        let stored = stored_markdown(&key);
        assert!(
            stored.contains("Pierwsza") && stored.contains("Druga"),
            "{stored}"
        );
    });
}

/// Regression (rounds 4 to 6): a draft's parent-row statement that does
/// not fit its parameters or the table fails the same way on every attempt,
/// but it was classified as an internal store error and its batch retried
/// forever.
#[test]
fn a_parent_row_statement_that_cannot_run_is_not_retried() {
    use super::store::{persist, CreateRow, NewRow};
    with_tmp_home(|| {
        let (pool, key) = addon("collab-create-params");
        pool.get()
            .expect("conn")
            .execute_batch("ALTER TABLE docs ADD COLUMN title TEXT")
            .expect("title");
        let rows = [NewRow {
            kind: UpdateKind::Edit,
            data: create(&client(5, &[]), "Tekst"),
        }];
        for (query, params) in [
            (
                "INSERT INTO docs (id) VALUES (?1)",
                vec![key.doc_id.clone().into(), "extra".into()],
            ),
            (
                "INSERT INTO docs (id, missing) VALUES (?1, ?2)",
                vec![key.doc_id.clone().into(), "extra".into()],
            ),
            (
                "INSERT INTO docs (id) VALUES (?1) ON CONFLICT(title) DO NOTHING",
                vec![key.doc_id.clone().into()],
            ),
        ] {
            let create_row = CreateRow {
                query: query.into(),
                params,
            };
            let error = persist(
                &key,
                &decl(),
                &[("u1", &rows)],
                Some(&create_row),
                None,
                None,
            )
            .expect_err("the statement cannot run");
            assert!(!error.is_retryable(), "{query} retried: {}", error.kind());
        }
    });
}

#[test]
fn a_lost_authority_response_never_repeats_an_append() {
    use tentaflow_sdk_spec::{CollabApplyInput, CollabContent, TraceId};
    with_tmp_home(|| {
        let (pool, key) = addon("collab-receipt");
        pool.get()
            .unwrap()
            .execute("INSERT INTO docs(id) VALUES (?1)", [&key.doc_id])
            .unwrap();
        let apply = |id, text: &str| {
            let input = CollabApplyInput {
                doc_id: key.doc_id.clone(),
                content: CollabContent::Markdown {
                    text: text.to_owned(),
                },
                mode: CollabApplyMode::Append,
                base_sha256: None,
                create_row: None,
                title: None,
            };
            let receipt =
                super::store::Receipt::new("peer", "u1", TraceId([id; 16]), &input, 0).unwrap();
            crate::addon::host_functions::collab::apply_input(
                key.clone(),
                decl(),
                "u1".into(),
                input,
                Some(receipt),
            )
        };
        let first = apply(1, "Saved once").unwrap();
        assert_eq!(first.0, CollabApplyStatus::Applied);
        assert!(global().release(&key));
        let later = apply(2, "Later edit").unwrap();
        assert_ne!(later.1, first.1);
        assert_eq!(apply(1, "Saved once").unwrap(), first);
        assert!(matches!(
            apply(1, "Different operation"),
            Err(CollabError::Invalid)
        ));
        assert_eq!(stored_markdown(&key).matches("Saved once").count(), 1);
        assert!(stored_markdown(&key).contains("Later edit"));
        let clients: i64 = pool
            .get()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM __tentaflow_collab_clients WHERE doc_id = ?1",
                [&key.doc_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(clients, 2, "a replay never reserves another client id");
        global().release(&key);
        let now = chrono::Utc::now().timestamp_millis();
        pool.get()
            .unwrap()
            .execute(
                "UPDATE __tentaflow_collab_receipts SET created_at_ms = 0",
                [],
            )
            .unwrap();
        super::store::prune_clients(
            &key.org_id,
            &key.addon_id,
            &decl(),
            &std::collections::HashSet::new(),
            now,
        )
        .unwrap();
        let count: i64 = pool
            .get()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM __tentaflow_collab_receipts",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    });
}

/// A write without a client against a base the document moved past is
/// stale and writes nothing; against the current base it lands.
#[test]
fn replace_on_a_stale_base_writes_nothing() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-apply");
        let write = |mode, text: &str, base| {
            global().write(WriteRequest {
                key: key.clone(),
                decl: decl(),
                author: "u1".into(),
                kind: UpdateKind::Write,
                content: WriteContent::Markdown { text: text.into() },
                mode,
                base_sha256: base,
                create_row: None,
                title: None,
                insert_at: None,
                selection: None,
                receipt: None,
                via: None,
                dictated: false,
                version: None,
            })
        };
        let (status, created) = write(CollabApplyMode::Create, "Ala", None).expect("create");
        assert_eq!(status, CollabApplyStatus::Applied);
        let (status, _) = write(CollabApplyMode::Create, "Ola", None).expect("second create");
        assert_eq!(status, CollabApplyStatus::Stale);
        let (status, replaced) =
            write(CollabApplyMode::Replace, "Ala ma kota", Some(created)).expect("replace");
        assert_eq!(status, CollabApplyStatus::Applied);
        let (status, current) =
            write(CollabApplyMode::Replace, "Inny tekst", Some(created)).expect("stale");
        assert_eq!((status, current), (CollabApplyStatus::Stale, replaced));
        global().release(&key);
        assert_eq!(stored_markdown(&key), "Ala ma kota\n");
    });
}

/// Regression: the first `InsertMarkdown` into an empty draft names a
/// position in a `body` the document does not hold yet; it lands instead of
/// answering Resync.
#[test]
fn insert_into_an_empty_draft_lands() {
    use yrs::updates::encoder::Encode;
    use yrs::{Assoc, IndexedSequence, WriteTxn};
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-insert");
        let position = {
            let doc = tentaflow_richdoc::new_ydoc(None);
            let mut txn = doc.transact_mut();
            let body = txn.get_or_insert_xml_fragment(tentaflow_richdoc::BODY);
            body.sticky_index(&mut txn, 0, Assoc::Before)
                .expect("position")
                .encode_v1()
        };
        let (status, _) = global()
            .write(WriteRequest {
                key: key.clone(),
                decl: decl(),
                author: "u1".into(),
                kind: UpdateKind::Edit,
                content: WriteContent::Markdown {
                    text: "Podyktowane".into(),
                },
                mode: CollabApplyMode::Append,
                base_sha256: None,
                create_row: None,
                title: None,
                insert_at: Some(position),
                selection: None,
                receipt: None,
                via: None,
                dictated: false,
                version: None,
            })
            .expect("insert");
        assert_eq!(status, CollabApplyStatus::Applied);
        global().release(&key);
        assert_eq!(stored_markdown(&key), "Podyktowane\n");
    });
}

/// A note from before collaborative editing, edited before the backfill
/// reached it, keeps its old text: the room starts from it, and the backfill
/// then has nothing left to write.
#[test]
fn a_legacy_note_edited_before_the_backfill_keeps_its_text() {
    with_tmp_home(|| {
        let (pool, key) = addon("collab-legacy");
        pool.get()
            .expect("conn")
            .execute_batch(
                "ALTER TABLE docs ADD COLUMN title TEXT;
                 ALTER TABLE docs ADD COLUMN content TEXT;
                 INSERT INTO docs (id, title, content) VALUES ('d1', 'Stara', 'Stary tekst');",
            )
            .expect("legacy row");
        global()
            .write(WriteRequest {
                key: key.clone(),
                decl: decl(),
                author: "u1".into(),
                kind: UpdateKind::Edit,
                content: WriteContent::Markdown {
                    text: "Nowy akapit".into(),
                },
                mode: CollabApplyMode::Append,
                base_sha256: None,
                create_row: None,
                title: None,
                insert_at: None,
                selection: None,
                receipt: None,
                via: None,
                dictated: false,
                version: None,
            })
            .expect("edit");
        global().release(&key);
        let written =
            super::store::backfill_initial(&key.org_id, &key.addon_id, &decl()).expect("backfill");
        assert_eq!(written, 0);
        assert_eq!(stored_markdown(&key), "Stary tekst\n\nNowy akapit\n");
    });
}

#[test]
fn legacy_batches_commit_each_authors_capture_and_pending_mark_or_neither() {
    with_tmp_home(|| {
        let (pool, key) = addon("collab-legacy-group");
        let conn = pool.get().expect("conn");
        conn.execute_batch(
            "ALTER TABLE docs ADD COLUMN title TEXT;
             ALTER TABLE docs ADD COLUMN content TEXT;
             ALTER TABLE docs ADD COLUMN owner_user_id TEXT;
             INSERT INTO docs VALUES ('d1','One','First','a'), ('d2','Two','Second','b');
             CREATE UNIQUE INDEX conflict ON doc_updates(kind);",
        )
        .expect("legacy rows");
        let migrate = |remote_doc| {
            // Without a runtime, rows_arrived materializes synchronously.
            // Keep this org's executor offline to inspect the durable marks.
            super::hooks::set_exports(Arc::new(TaskExports {
                serves_org: Some("org-b"),
                remote_doc,
                ..TaskExports::with(&[])
            }));
            let result = super::store::backfill_initial(&key.org_id, &key.addon_id, &decl());
            super::hooks::clear_exports();
            result
        };
        let counts = || {
            conn.query_row(
                "SELECT (SELECT count(*) FROM doc_updates),
                    (SELECT count(*) FROM __tentaflow_collab_pending),
                    (SELECT count(*) FROM __tentaflow_sync_captures)",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .expect("stored rows")
        };
        assert!(migrate(None).is_err());
        assert_eq!(counts(), (0, 0, 0));
        conn.execute_batch("DROP INDEX conflict").unwrap();
        assert_eq!(migrate(None).unwrap(), 2);
        assert_eq!(counts(), (2, 2, 2));
        let attributed: i64 = conn
            .query_row(
                "SELECT count(*) FROM __tentaflow_sync_captures c
             JOIN doc_updates u ON u.rowid = c.last_insert_id
             JOIN docs d ON d.id = u.doc_id
             JOIN __tentaflow_collab_pending p ON p.doc_id = d.id
             WHERE u.author_user_id = d.owner_user_id AND c.actor_user_id = d.owner_user_id",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(attributed, 2);

        conn.execute_batch(
            "INSERT INTO docs VALUES ('d3','Local','Here','c'), ('d4','Remote','Elsewhere','d')",
        )
        .unwrap();
        assert_eq!(migrate(Some("d4".into())).unwrap(), 1);
        assert_eq!(counts(), (3, 3, 3));
        assert_eq!(
            super::store::initial_rows(
                &RoomKey {
                    doc_id: "d4".into(),
                    ..key
                },
                &decl()
            )
            .unwrap(),
            0
        );
    });
}

/// Two nodes migrated one note with different text, and the first one's
/// update reached the second before its own backfill: the second node's
/// text still enters the document, beside the first one's.
#[test]
fn a_peers_first_update_does_not_hide_this_nodes_legacy_text() {
    use crate::addon::storage_sql_exec::{transaction_for_collab, CollabStatement};
    with_tmp_home(|| {
        let (pool, key) = addon("collab-legacy-peer");
        pool.get()
            .expect("conn")
            .execute_batch(
                "ALTER TABLE docs ADD COLUMN title TEXT;
                 ALTER TABLE docs ADD COLUMN content TEXT;
                 INSERT INTO docs (id, title, content) VALUES ('d1', 'Stara', 'Tekst tego węzła');",
            )
            .expect("legacy row");
        let peer = tentaflow_richdoc::initial_update("d1", "Stara", "Tekst drugiego węzła");
        let replicated = CollabStatement {
            query: "INSERT INTO doc_updates (id, doc_id, kind, data, author_user_id, node_id, created_at) \
                    VALUES (?1, 'd1', 0, ?2, 'u1', '', 0)"
                .into(),
            params: vec![
                serde_json::json!(peer.row_id),
                serde_json::json!({ "$bytes": base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &peer.data
                ) }),
            ],
            actor: None,
            skip_check: None,
        };
        transaction_for_collab(&key.org_id, &key.addon_id, None, &[replicated], None, None)
            .expect("peer row");
        let written =
            super::store::backfill_initial(&key.org_id, &key.addon_id, &decl()).expect("backfill");
        assert_eq!(written, 1);
        let text = stored_markdown(&key);
        assert!(text.contains("Tekst tego węzła"), "{text}");
        assert!(text.contains("Tekst drugiego węzła"), "{text}");
    });
}

/// The node at `path` below the body (child indices).
fn node_at(txn: &yrs::TransactionMut, path: &[u32]) -> yrs::XmlOut {
    use yrs::{ReadTxn, XmlFragment, XmlOut};
    let body = txn.get_xml_fragment(tentaflow_richdoc::BODY).expect("body");
    let mut node = body.get(txn, path[0]).expect("block");
    for &i in &path[1..] {
        node = match node {
            XmlOut::Element(element) => element.get(txn, i).expect("child"),
            _ => panic!("no children"),
        };
    }
    node
}

/// A Yjs relative position at `index` of the text run or element at `path`,
/// as y-prosemirror encodes a selection end there.
fn position(txn: &mut yrs::TransactionMut, path: &[u32], index: u32) -> Vec<u8> {
    use yrs::updates::encoder::Encode;
    use yrs::{Assoc, IndexedSequence, XmlOut};
    let sticky = match node_at(txn, path) {
        XmlOut::Text(text) => text.sticky_index(txn, index, Assoc::After),
        XmlOut::Element(element) => element.sticky_index(txn, index, Assoc::After),
        XmlOut::Fragment(_) => None,
    };
    sticky.expect("position").encode_v1()
}

type Edit<'a> = &'a dyn Fn(&mut yrs::TransactionMut);

/// Pastes "- pasted" before top-level block `index` of a note created from
/// `markdown`, over the selection `from`..`to` (path of a run or element,
/// index) of a tab that saw the note after `before`; `remote` is another
/// tab's edit Core applies after the selection was made and before the
/// paste. Returns the stored markdown.
fn paste_over(
    markdown: &str,
    before: Option<Edit>,
    from: (&[u32], u32),
    to: (&[u32], u32),
    remote: Option<Edit>,
    index: u32,
) -> String {
    use yrs::updates::encoder::Encode;
    use yrs::{Assoc, IndexedSequence, ReadTxn, WriteTxn};
    let (_pool, key) = addon("collab-paste");
    let write = |mode, content, insert_at, selection| {
        global().write(WriteRequest {
            key: key.clone(),
            decl: decl(),
            author: "u1".into(),
            kind: UpdateKind::Edit,
            content,
            mode,
            base_sha256: None,
            create_row: None,
            title: None,
            insert_at,
            selection,
            receipt: None,
            via: None,
            dictated: false,
            version: None,
        })
    };
    write(
        CollabApplyMode::Create,
        WriteContent::Markdown {
            text: markdown.into(),
        },
        None,
        None,
    )
    .expect("create");
    let stored = || {
        let loaded = super::store::load(&key, &decl()).expect("load");
        let txn = loaded.doc.transact();
        txn.encode_state_as_update_v1(&yrs::StateVector::default())
    };
    let edit = |client_id: u64, f: Edit| {
        let doc = client(client_id, &[stored()]);
        let mut txn = doc.transact_mut();
        f(&mut txn);
        let data = txn.encode_update_v1();
        drop(txn);
        write(
            CollabApplyMode::Append,
            WriteContent::Update { data },
            None,
            None,
        )
        .expect("edit");
    };
    if let Some(f) = before {
        edit(900, f);
    }
    // The pasting tab: its selection, the place of the pasted blocks and
    // what it had seen.
    let (selection, at) = {
        let doc = client(901, &[stored()]);
        let mut txn = doc.transact_mut();
        let selection = super::PasteSelection {
            anchor: position(&mut txn, from.0, from.1),
            head: position(&mut txn, to.0, to.1),
            seen: txn.state_vector(),
        };
        let body = txn.get_or_insert_xml_fragment(tentaflow_richdoc::BODY);
        let at = body
            .sticky_index(&mut txn, index, Assoc::Before)
            .expect("at")
            .encode_v1();
        (selection, at)
    };
    if let Some(f) = remote {
        edit(902, f);
    }
    let (status, _) = write(
        CollabApplyMode::Append,
        WriteContent::Markdown {
            text: "- pasted".into(),
        },
        Some(at),
        Some(selection),
    )
    .expect("paste");
    assert_eq!(status, CollabApplyStatus::Applied);
    global().release(&key);
    let loaded = super::store::load(&key, &decl()).expect("load");
    tentaflow_richdoc::check_schema(&loaded.doc.transact()).expect("schema-valid");
    stored_markdown(&key)
}

fn text_edit(
    path: &'static [u32],
    f: fn(&mut yrs::TransactionMut, &yrs::XmlTextRef),
) -> impl Fn(&mut yrs::TransactionMut) {
    move |txn| match node_at(txn, path) {
        yrs::XmlOut::Text(text) => f(txn, &text),
        _ => panic!("text run"),
    }
}

/// A paste deletes on the live document what the pasting tab saw between
/// its selection ends: a block another tab wrote into meanwhile stays, a
/// table keeps its cells, a list item its first paragraph and sublist, and
/// paragraphs selected whole go while the partly selected ends keep the rest.
#[test]
fn a_paste_deletes_only_what_the_selection_held() {
    use yrs::Text;
    with_tmp_home(|| {
        // (a) An empty middle paragraph receives text from another tab
        // before Core applies the paste: that text stays.
        let empty = text_edit(&[1, 0], |txn, t| t.remove_range(txn, 0, 4));
        let remote = text_edit(&[1, 0], |txn, t| t.insert(txn, 0, "REMOTE"));
        assert_eq!(
            paste_over(
                "aaaa\n\nbbbb\n\ncccc\n",
                Some(&empty),
                (&[0, 0], 2),
                (&[2, 0], 2),
                Some(&remote),
                1
            ),
            "aa\n\n- pasted\n\nREMOTE\n\ncc\n"
        );
        // (e) Several paragraphs, both ends partly selected.
        assert_eq!(
            paste_over(
                "aaaa\n\nbbbb\n\ncccc\n\ndddd\n",
                None,
                (&[0, 0], 2),
                (&[3, 0], 2),
                None,
                1
            ),
            "aa\n\n- pasted\n\ndd\n"
        );
        // (d) Into a list item with a nested sublist.
        assert_eq!(
            paste_over(
                "aaaa\n\n- bbbb\n  - NESTED\n- cccc\n",
                None,
                (&[0, 0], 2),
                (&[1, 0, 0, 0], 4),
                None,
                1
            ),
            "aa\n\n- pasted\n\n*\n  - NESTED\n* cccc\n"
        );
        // (f) The whole content of a blockquote: it keeps an empty
        // paragraph, never an empty `block+` container.
        assert_eq!(
            paste_over(
                "> aaaa\n\nbbbb\n",
                None,
                (&[0, 0, 0], 0),
                (&[1, 0], 2),
                None,
                1
            ),
            ">\n\n- pasted\n\nbb\n"
        );
        // (c) Into the first cell of a table [c1 | empty].
        assert_eq!(
            paste_over(
                "xxxx\n\n| c1 |  |\n|---|---|\n",
                None,
                (&[0, 0], 2),
                (&[1, 0, 0, 0, 0], 1),
                None,
                1
            ),
            "xx\n\n- pasted\n\n| 1 |  |\n| --- | --- |\n"
        );
    });
}

/// A paste is computed on a snapshot off the room lock. When another tab
/// writes into a paragraph the paste deletes whole meanwhile, the write
/// computed on the old document is not committed: it is computed again on
/// the live one, and the other tab's text stays. A `seen` clock past what
/// the room holds is refused.
#[test]
fn an_update_arriving_during_a_paste_merges_with_it() {
    use yrs::updates::encoder::Encode;
    use yrs::{Assoc, IndexedSequence, ReadTxn, Text, WriteTxn};
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-order");
        let request = |content, mode, insert_at, selection| WriteRequest {
            key: key.clone(),
            decl: decl(),
            author: "u1".into(),
            kind: UpdateKind::Edit,
            content,
            mode,
            base_sha256: None,
            create_row: None,
            title: None,
            insert_at,
            selection,
            receipt: None,
            via: None,
            dictated: false,
            version: None,
        };
        global()
            .write(request(
                WriteContent::Markdown {
                    text: "aaaa\n\nbbbb\n\ncccc\n".into(),
                },
                CollabApplyMode::Create,
                None,
                None,
            ))
            .expect("create");
        // The write released its room: this one is loaded for the snapshot.
        let room = global().room(&key, &decl()).expect("room");
        let (loaded, token) = global().load(&room).expect("load");
        global().install(&room, loaded, token);
        let state = room.snapshot().expect("loaded").state;
        let tab = client(901, std::slice::from_ref(&state));
        let paste = {
            let mut txn = tab.transact_mut();
            let selection = super::PasteSelection {
                anchor: position(&mut txn, &[0, 0], 2),
                head: position(&mut txn, &[2, 0], 2),
                seen: txn.state_vector(),
            };
            let body = txn.get_or_insert_xml_fragment(tentaflow_richdoc::BODY);
            let at = body
                .sticky_index(&mut txn, 1, Assoc::Before)
                .expect("at")
                .encode_v1();
            request(
                WriteContent::Markdown {
                    text: "- pasted".into(),
                },
                CollabApplyMode::Append,
                Some(at),
                Some(selection),
            )
        };
        let remote = {
            let other = client(902, std::slice::from_ref(&state));
            let mut txn = other.transact_mut();
            text_edit(&[1, 0], |txn, t| t.insert(txn, 4, "REMOTE"))(&mut txn);
            txn.encode_update_v1()
        };
        let stale = match super::prepare_write(&room, 77, &paste, false).expect("paste") {
            super::Prepared::Ready(ready) => ready,
            super::Prepared::Unchanged(..) => panic!("the paste changes the note"),
        };
        drop(room.catch_up(vec![("remote".into(), remote)], 0));
        assert!(!room.begin_commit(Some(stale.revision)));
        let first = room.first_write_lock();
        let mut fx = super::room::Effects::default();
        let written = super::write_locked(&room, 77, &paste, None, &mut fx);
        drop(first);
        assert!(matches!(written, Ok((CollabApplyStatus::Applied, _))));
        assert_eq!(room.text(), "aa\n\n- pasted\n\nREMOTE\n\ncc\n");
        // A tab cannot claim to have seen more than the room holds.
        let forged = {
            let mut txn = tab.transact_mut();
            let mut seen = txn.state_vector();
            seen.set_max(yrs::ClientID::new(4242), 9);
            let selection = super::PasteSelection {
                anchor: position(&mut txn, &[0, 0], 0),
                head: position(&mut txn, &[0, 0], 1),
                seen,
            };
            request(
                WriteContent::Markdown { text: "- x".into() },
                CollabApplyMode::Append,
                None,
                Some(selection),
            )
        };
        let snapshot = room.snapshot().expect("loaded");
        assert!(matches!(
            super::compute_write(&snapshot, 78, &forged, false),
            Err(CollabError::Invalid)
        ));
        global().release(&key);
    });
}

/// A document larger than the unfinished message a browser holds (8 MiB of
/// parts), written as one paragraph, is stored in rows of at most
/// `ROW_MAX_BYTES` and syncs as updates of at most `SYNC_PIECE_BYTES` that
/// rebuild it. A frame queued behind that sync (an edit of another writer) does not
/// overflow the connection: nothing makes the browser join again.
#[test]
fn a_document_over_the_part_budget_syncs_in_pieces() {
    use yrs::updates::encoder::Encode;
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-large");
        let write = |i: usize, text: String| {
            global()
                .write(WriteRequest {
                    key: key.clone(),
                    decl: decl(),
                    author: "u1".into(),
                    kind: UpdateKind::Edit,
                    content: WriteContent::Markdown { text },
                    mode: if i == 0 {
                        CollabApplyMode::Create
                    } else {
                        CollabApplyMode::Append
                    },
                    base_sha256: None,
                    create_row: None,
                    title: None,
                    insert_at: None,
                    selection: None,
                    receipt: None,
                    via: None,
                    dictated: false,
                    version: None,
                })
                .expect("write");
        };
        // One paragraph: a single text struct over every budget on the way.
        write(0, "ż".repeat(4_500_000));
        let (rows, _) =
            super::store::read_after(&key, &decl(), 0, &Default::default()).expect("rows");
        assert!(rows.len() > 2);
        assert!(rows
            .iter()
            .all(|(_, d)| d.len() <= super::room::ROW_MAX_BYTES));
        let (connection, handle, _) = open(&key, "u1", CollabAccess::Write);
        assert!(frames(connection)
            .iter()
            .any(|frame| matches!(frame, CollabFrame::Hello { state: None, .. })));
        global()
            .on_frame(
                connection,
                CollabFrame::Join {
                    handle,
                    state_vector: yrs::StateVector::default().encode_v1(),
                    prior_client_id: None,
                    schema: tentaflow_richdoc::SCHEMA_VERSION,
                    prior_client_ids: vec![],
                    epoch: 0,
                },
            )
            .expect("join");
        write(18, "after the sync".into());
        let mut receiver = super::validate::PartAssembler::new(
            tentaflow_sdk_spec::protocol::collab::COLLAB_PART_PENDING_MAX_BYTES,
        );
        let browser = client(903, &[]);
        let mut updates = 0;
        for frame in frames(connection) {
            let frame = match frame {
                CollabFrame::Part {
                    msg,
                    index,
                    total,
                    data,
                } => match receiver
                    .push(msg, index, total, data)
                    .expect("within budget")
                {
                    Some(bytes) => minicbor::decode(&bytes).expect("frame"),
                    None => continue,
                },
                other => other,
            };
            match frame {
                CollabFrame::RemoteUpdate { data, .. } => {
                    assert!(data.len() <= super::room::SYNC_PIECE_BYTES);
                    updates += 1;
                    browser
                        .transact_mut()
                        .apply_update(Update::decode_v1(&data).expect("update"))
                        .expect("apply");
                }
                CollabFrame::Closed { .. } | CollabFrame::Resync { .. } => panic!("{frame:?}"),
                _ => {}
            }
        }
        assert!(updates > 8, "{updates} updates");
        let txn = browser.transact();
        assert!(yrs::ReadTxn::store(&txn).pending_update().is_none());
        let synced = super::room::markdown_of(&txn).expect("markdown").0;
        drop(txn);
        global().release(&key);
        assert!(synced.len() > tentaflow_sdk_spec::protocol::collab::COLLAB_PART_PENDING_MAX_BYTES);
        assert_eq!(synced, stored_markdown(&key));
    });
}

/// A note stays within `COLLAB_NOTE_MAX_BYTES` of markdown: a write and a
/// keystroke that would take it past are refused with `note_full` (the
/// keystroke's tab hears `Refused` and the room's `DocState` turns full),
/// while one that does not grow it still lands.
#[test]
fn a_note_cannot_grow_past_its_limit() {
    use tentaflow_sdk_spec::protocol::collab::COLLAB_NOTE_MAX_BYTES;
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-full");
        let write = |mode, text: String| {
            global().write(WriteRequest {
                key: key.clone(),
                decl: decl(),
                author: "u1".into(),
                kind: UpdateKind::Edit,
                content: WriteContent::Markdown { text },
                mode,
                base_sha256: None,
                create_row: None,
                title: None,
                insert_at: None,
                selection: None,
                receipt: None,
                via: None,
                dictated: false,
                version: None,
            })
        };
        assert!(matches!(
            write(
                CollabApplyMode::Create,
                "a".repeat(COLLAB_NOTE_MAX_BYTES + 1)
            ),
            Err(CollabError::NoteFull)
        ));
        write(
            CollabApplyMode::Create,
            "a".repeat(COLLAB_NOTE_MAX_BYTES - 1000),
        )
        .expect("create");
        assert!(matches!(
            write(CollabApplyMode::Append, "b".repeat(2000)),
            Err(CollabError::NoteFull)
        ));
        let (connection, handle, client_id) = open(&key, "u1", CollabAccess::Write);
        let state = global()
            .room_for_test(&key)
            .expect("room")
            .snapshot()
            .expect("loaded")
            .state;
        frames(connection);
        let tab = client(client_id, &[state]);
        global()
            .on_frame(
                connection,
                CollabFrame::Update {
                    handle,
                    seq: 1,
                    data: append(&tab, &"c".repeat(2000)),
                    epoch: 0,
                },
            )
            .expect("frame");
        let sent = frames(connection);
        assert!(sent.iter().any(|f| matches!(
            f,
            CollabFrame::Refused {
                seq: 1,
                error: CollabTaskError::NoteFull,
                ..
            }
        )));
        assert!(sent
            .iter()
            .any(|f| matches!(f, CollabFrame::DocState { full: true, .. })));
        // The tab sets its copy aside and joins with a new one: Core greets
        // it with a new client id.
        global()
            .on_frame(
                connection,
                CollabFrame::Join {
                    handle,
                    state_vector: yrs::updates::encoder::Encode::encode_v1(
                        &yrs::StateVector::default(),
                    ),
                    prior_client_id: None,
                    schema: tentaflow_richdoc::SCHEMA_VERSION,
                    prior_client_ids: vec![],
                    epoch: 0,
                },
            )
            .expect("join");
        let renewed = frames(connection).into_iter().find_map(|f| match f {
            CollabFrame::Hello { client_id, .. } => Some(client_id),
            _ => None,
        });
        assert!(renewed.is_some_and(|id| id != client_id));
        write(CollabApplyMode::Append, "d".repeat(100)).expect("still room for this");
        global().release(&key);
        let stored = stored_markdown(&key);
        assert!(!stored.contains('c') && stored.ends_with("d\n"));
    });
}

// -----------------------------------------------------------------------------
// Room tasks (P4c): attachments, external images, dictation
// -----------------------------------------------------------------------------

/// Exports of a room task: grants exactly `perms`, counts transcriptions;
/// the STT alias is bound unless `unbound`.
pub(super) struct TaskExports {
    remote_doc: Option<String>,
    perms: Vec<&'static str>,
    transcribed: std::sync::Mutex<u32>,
    unbound: bool,
    /// What `on_collab_access` answers for every query; `None` fails the call.
    grant: Option<CollabAccess>,
    /// The only org whose materializations are stored, as an addon running
    /// for one org stores only that org's; `None` stores every one.
    serves_org: Option<&'static str>,
}

impl TaskExports {
    pub(super) fn with(perms: &[&'static str]) -> Self {
        Self {
            remote_doc: None,
            perms: perms.to_vec(),
            transcribed: std::sync::Mutex::new(0),
            unbound: false,
            grant: None,
            serves_org: None,
        }
    }
}

impl super::hooks::AddonExports for TaskExports {
    fn prepare_storage(&self, org_id: &str, addon_id: &str) -> anyhow::Result<()> {
        let pool = crate::addon::storage_sql::open_addon_db(org_id, addon_id)
            .map_err(|error| anyhow::anyhow!("open authority store: {error:?}"))?;
        anyhow::ensure!(!pool.collab_tables().is_empty(), "missing room store");
        Ok(())
    }

    fn storage_epoch(&self, _org_id: &str) -> Option<u64> {
        Some(u64::from(self.remote_doc.is_some()))
    }

    fn backfill_epoch(&self, _org_id: &str, _addon_id: &str) -> Option<u64> {
        self.remote_doc.is_none().then_some(0)
    }

    fn local_store(
        &self,
        key: &RoomKey,
        decl: &CollabStoreDecl,
        transaction: Option<rusqlite::Transaction<'_>>,
        _authorization_epoch: Option<u64>,
    ) -> std::result::Result<(), StorageSqlError> {
        if self.remote_doc.as_deref() == Some(key.doc_id.as_str()) {
            if let Some(tx) = transaction {
                assert!(super::store::parent_rowid(&tx, decl, &key.doc_id)
                    .unwrap()
                    .is_some());
            }
            return Err(StorageSqlError::RemoteStorage);
        }
        if let Some(tx) = transaction {
            tx.commit().unwrap();
        }
        Ok(())
    }

    fn collab_store(&self, _addon_id: &str) -> Option<CollabStoreDecl> {
        None
    }
    fn materialize(
        &self,
        _addon_id: &str,
        org_id: &str,
        _input: &tentaflow_sdk_spec::CollabMaterializeInput,
    ) -> anyhow::Result<()> {
        match self.serves_org {
            Some(org) if org != org_id => anyhow::bail!("no executor of {org_id}"),
            _ => Ok(()),
        }
    }
    fn access(
        &self,
        _addon_id: &str,
        _org_id: &str,
        input: &tentaflow_sdk_spec::CollabAccessInput,
    ) -> anyhow::Result<tentaflow_sdk_spec::CollabAccessOutput> {
        let Some(access) = self.grant else {
            anyhow::bail!("no access answer");
        };
        Ok(tentaflow_sdk_spec::CollabAccessOutput {
            answers: input
                .queries
                .iter()
                .map(|q| tentaflow_sdk_spec::CollabAccessAnswer {
                    doc_id: q.doc_id.clone(),
                    user_id: q.user_id.clone(),
                    access: Some(access),
                })
                .collect(),
        })
    }
    fn file_access(
        &self,
        _addon_id: &str,
        _org_id: &str,
        _input: &tentaflow_sdk_spec::FileAccessInput,
    ) -> anyhow::Result<tentaflow_sdk_spec::FileAccessOutput> {
        anyhow::bail!("not used")
    }
    fn permitted(
        &self,
        _addon_id: &str,
        _org_id: &str,
        _user_id: &str,
        permissions: &[&str],
    ) -> anyhow::Result<bool> {
        Ok(!permissions.is_empty() && permissions.iter().all(|p| self.perms.contains(p)))
    }
    fn file_quota(&self, _addon_id: &str) -> Option<u64> {
        None
    }
    fn stt_bound(&self, _addon_id: &str, _alias: &str) -> bool {
        !self.unbound
    }
    fn transcribe(
        &self,
        _addon_id: &str,
        _org_id: &str,
        _user_id: &str,
        _audio: Vec<u8>,
        _mime: &str,
        model: &str,
    ) -> anyhow::Result<String> {
        *self.transcribed.lock().unwrap() += 1;
        Ok(format!("tekst z {model}"))
    }
    fn audit(&self, _: &str, _: &str, _: &str, _: &str, _: &str, _: Option<&str>) {}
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

fn task_handle(
    addon_id: &str,
    doc_id: &str,
    user: &str,
    access: CollabAccess,
) -> super::handles::Handle {
    let key = RoomKey {
        org_id: crate::addon::files::testing::ORG.into(),
        addon_id: addon_id.into(),
        doc_id: doc_id.into(),
    };
    let origin = Origin::Addon(panel(&key));
    super::handles::Handle::new(super::random_id(), user.into(), user.into(), 7, key, origin, access, 1)
}

fn task_decl() -> CollabStoreDecl {
    CollabStoreDecl {
        file_store: Some("attachments".into()),
        stt_alias: Some("notes-stt".into()),
        ..(*decl()).clone()
    }
}

fn granted(frame: CollabFrame) -> bool {
    match frame {
        CollabFrame::Attachment { grant, name, .. } => {
            assert_eq!(name.is_some(), grant.is_some());
            grant.is_some()
        }
        other => panic!("{other:?}"),
    }
}

/// An attachment is readable only through a handle on the note it belongs
/// to, by a user holding "file.read": another note's file, an unknown id and
/// a user without the permission all get no grant; a granted read is bound
/// to the handle's connection and user.
#[test]
fn attachment_read_needs_a_handle_on_its_note() {
    use crate::addon::files::testing::{commit_as, instance, stage, with_home};
    with_home(|_| {
        let addon_id = instance("collab-att");
        let own = commit_as(
            &addon_id,
            &stage(&addon_id, "u1", "a", b"png-1"),
            "d1",
            "u1",
        )
        .expect("commit");
        let other = commit_as(
            &addon_id,
            &stage(&addon_id, "u1", "b", b"png-2"),
            "d2",
            "u1",
        )
        .expect("commit");
        let decl = task_decl();
        let reader = TaskExports::with(&["file.read"]);
        let h = task_handle(&addon_id, "d1", "u2", CollabAccess::Read);

        let frame = super::tasks::read_attachment(&reader, &h, &decl, own.clone());
        let CollabFrame::Attachment {
            grant: Some(grant),
            name: Some(name),
            ..
        } = frame
        else {
            panic!("own note's attachment refused: {frame:?}");
        };
        assert_eq!(name, "a.png");
        assert!(crate::addon::files::access::resolve(&grant, 7, "u2").is_some());
        assert!(crate::addon::files::access::resolve(&grant, 8, "u2").is_none());
        // A handle that closed (Leave, revoke, disconnect) takes its grants
        // with it, and mints none afterwards.
        h.close();
        super::tasks::handle_closed(h.id);
        assert!(crate::addon::files::access::resolve(&grant, 7, "u2").is_none());
        assert!(!granted(super::tasks::read_attachment(
            &reader,
            &h,
            &decl,
            own.clone()
        )));
        let h = task_handle(&addon_id, "d1", "u2", CollabAccess::Read);

        assert!(!granted(super::tasks::read_attachment(
            &reader, &h, &decl, other
        )));
        assert!(!granted(super::tasks::read_attachment(
            &reader,
            &h,
            &decl,
            "f-missing".into()
        )));
        let no_read = TaskExports::with(&[]);
        assert!(!granted(super::tasks::read_attachment(
            &no_read, &h, &decl, own
        )));
    });
}

/// A loaded or saved external image never comes from a private, LAN or
/// loopback address (J13), and saving one needs a Write handle.
#[test]
fn external_images_from_private_addresses_are_refused() {
    let exports = TaskExports::with(&["file.write"]);
    let decl = task_decl();
    let h = task_handle("collab-img", "d1", "u1", CollabAccess::Write);
    for url in [
        "http://127.0.0.1/a.png",
        "http://10.0.0.7/a.png",
        "http://192.168.1.2/a.png",
        "http://100.64.0.1/a.png",
        "http://[::1]/a.png",
    ] {
        let frame = super::tasks::fetch_image(&exports, &h, &decl, 1, url, false);
        assert!(
            matches!(
                frame,
                CollabFrame::FetchedImage {
                    error: Some(tentaflow_sdk_spec::CollabTaskError::PrivateAddress),
                    data: None,
                    ..
                }
            ),
            "{url}: {frame:?}"
        );
    }
    let reader = task_handle("collab-img", "d1", "u1", CollabAccess::Read);
    let frame = super::tasks::fetch_image(
        &exports,
        &reader,
        &decl,
        2,
        "https://example.com/a.png",
        true,
    );
    assert!(matches!(
        frame,
        CollabFrame::FetchedImage {
            error: Some(tentaflow_sdk_spec::CollabTaskError::Denied),
            ..
        }
    ));
}

/// Dictation runs only for an open Write handle of a user holding both
/// "audio.capture" and "stt" in the addon, through a bound alias; a
/// refused recording is dropped unread and a transcribed one is gone after.
#[test]
fn transcription_needs_audio_capture_and_stt() {
    use super::tasks::{accept_recording_chunk, transcribe, RecordingRefusal};
    let decl = task_decl();
    let now = std::time::Instant::now();
    let writer = task_handle("collab-stt", "d1", "u1", CollabAccess::Write);
    let record = |exports: &TaskExports, h: &super::handles::Handle, upload: &str| {
        accept_recording_chunk(exports, h, &decl, upload, 0, 1, "audio/webm", b"voice", now)
    };
    let error_of = |frame: CollabFrame| match frame {
        CollabFrame::Transcript { error, .. } => error,
        other => panic!("{other:?}"),
    };
    for perms in [&["stt"][..], &["audio.capture"][..]] {
        assert_eq!(
            record(&TaskExports::with(perms), &writer, "r1"),
            Err(RecordingRefusal::Denied)
        );
    }
    let both = TaskExports::with(&["audio.capture", "stt"]);
    let reader = task_handle("collab-stt", "d1", "u1", CollabAccess::Read);
    assert_eq!(record(&both, &reader, "r2"), Err(RecordingRefusal::Denied));

    // Permission withdrawn between the upload and `Transcribe`.
    let reference = record(&both, &writer, "r3")
        .expect("accepted")
        .expect("finished");
    let no_capture = TaskExports::with(&["stt"]);
    assert_eq!(
        error_of(transcribe(
            &no_capture,
            &writer,
            &decl,
            &reference,
            1,
            true,
            now
        )),
        Some(CollabTaskError::Denied)
    );
    assert_eq!(
        error_of(transcribe(&both, &writer, &decl, &reference, 2, true, now)),
        Some(CollabTaskError::NotFound)
    );

    // An alias without a live target never falls back to another service.
    let reference = record(&both, &writer, "r4")
        .expect("accepted")
        .expect("finished");
    let unbound = TaskExports {
        unbound: true,
        ..TaskExports::with(&["audio.capture", "stt"])
    };
    assert_eq!(
        error_of(transcribe(
            &unbound, &writer, &decl, &reference, 3, true, now
        )),
        Some(CollabTaskError::Denied)
    );
    assert_eq!(
        *both.transcribed.lock().unwrap() + *unbound.transcribed.lock().unwrap(),
        0
    );

    let reference = record(&both, &writer, "r5")
        .expect("accepted")
        .expect("finished");
    let frame = transcribe(&both, &writer, &decl, &reference, 4, true, now);
    assert!(
        matches!(&frame, CollabFrame::Transcript { text, error: None, .. } if text == "tekst z notes-stt"),
        "{frame:?}"
    );
    assert_eq!(
        error_of(transcribe(&both, &writer, &decl, &reference, 5, true, now)),
        Some(CollabTaskError::NotFound)
    );
}

/// A version's id and stored bytes depend on the snapshot alone, never on
/// the order its clients were seen in: yrs encodes the state vector in hash
/// map order, which differs between nodes holding the same document.
#[test]
fn a_version_id_does_not_depend_on_client_order() {
    use yrs::{ClientID, IdSet, Snapshot, StateVector, ID};
    let clients: Vec<u64> = (1..=64).map(|c| c * 7_919 + (c % 5) * 1_000_003).collect();
    let snapshot_of = |order: &mut dyn Iterator<Item = &u64>| {
        let mut sv = StateVector::default();
        let mut ds = IdSet::new();
        for &c in order {
            sv.set_max(ClientID::new(c), (c % 97) as u32 + 10);
            ds.insert(ID::new(ClientID::new(c), (c % 3) as u32), 2);
        }
        Snapshot::new(sv, ds)
    };
    let forward = snapshot_of(&mut clients.iter());
    let backward = snapshot_of(&mut clients.iter().rev());
    assert_eq!(forward, backward);
    let bytes = super::versions::canonical_v1(&forward);
    assert_eq!(bytes, super::versions::canonical_v1(&backward));
    assert_eq!(
        super::versions::version_id("d1", &bytes),
        super::versions::version_id("d1", &super::versions::canonical_v1(&backward))
    );
    assert_eq!(
        yrs::updates::decoder::Decode::decode_v1(&bytes).ok(),
        Some(forward)
    );
}

/// A browser connection whose session has the test panel of `key`'s addon
/// open; its gate lets the addon's documents open when `allowed`. Returns
/// the session's opens registry.
fn register_browser(connection: u64, user: &str, key: &RoomKey, allowed: bool) -> Arc<BrowserOpens> {
    global().register_connection(connection, user);
    let opens = BrowserOpens::new(connection);
    {
        let mut mirror = opens.lock();
        mirror.panel_opening(&key.addon_id, "main", 1);
        mirror.commit_ready(&key.addon_id, "main", 1);
    }
    let (org, session_org) = (key.org_id.clone(), key.org_id.clone());
    global().attach_browser(
        connection,
        opens.clone(),
        Arc::new(move |_, _| {
            allowed
                .then(|| (decl(), org.clone(), None))
                .ok_or(CollabCloseReason::Revoked)
        }),
        Arc::new(move || Some(session_org.clone())),
    );
    opens
}

fn browser_open(connection: u64, key: &RoomKey, request_id: u32, doc_id: &str) {
    global()
        .on_frame(
            connection,
            CollabFrame::Open {
                request_id,
                addon_id: key.addon_id.clone(),
                panel_id: "main".into(),
                panel_epoch: 1,
                doc_id: doc_id.into(),
                want: CollabAccess::Write,
            },
        )
        .expect("open frame");
}

/// A browser `Open` is answered once: nothing before the addon confirmed
/// access, then `Opened` ahead of the document's `Hello`; a refusal or a
/// panel closed meanwhile resolve it by `OpenRefused`, never by `Closed`.
#[test]
fn a_browser_open_is_answered_once_by_opened_or_open_refused() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-browser-open");
        let connection = connection_id();
        let opens = register_browser(connection, "u1", &key, true);
        let pending = |known: &[u64]| -> u64 {
            global()
                .handles
                .of_connection(connection)
                .into_iter()
                .find(|h| !known.contains(h))
                .expect("pending handle")
        };

        browser_open(connection, &key, 1, "d1");
        let granted = pending(&[]);
        assert!(frames(connection).is_empty(), "frames before the confirmation");
        confirm(granted, Some(CollabAccess::Write));
        let sent = frames(connection);
        let opened = sent.iter().position(|f| {
            matches!(f, CollabFrame::Opened { request_id: 1, handle, access: CollabAccess::Write } if *handle == granted)
        });
        let hello = sent
            .iter()
            .position(|f| matches!(f, CollabFrame::Hello { .. }));
        assert!(opened.is_some() && opened < hello, "{sent:?}");

        browser_open(connection, &key, 2, "d2");
        let refused = pending(&[granted]);
        confirm(refused, None);
        let sent = frames(connection);
        assert!(sent.iter().any(|f| matches!(
            f,
            CollabFrame::OpenRefused { request_id: 2, reason: CollabOpenRefusal::Unavailable }
        )));
        assert!(!sent.iter().any(|f| matches!(f, CollabFrame::Closed { .. })), "{sent:?}");

        browser_open(connection, &key, 3, "d3");
        global().close_panel_handles(&opens, &key.addon_id, "main");
        let sent = frames(connection);
        assert!(sent.iter().any(|f| matches!(
            f,
            CollabFrame::OpenRefused { request_id: 3, reason: CollabOpenRefusal::Cancelled }
        )));
        assert!(!sent
            .iter()
            .any(|f| matches!(f, CollabFrame::Closed { handle, .. } if *handle != granted)));
        assert!(global().handles.of_connection(connection).is_empty());
        global().drop_connection(connection);
        global().release(&RoomKey { doc_id: "d1".into(), ..key.clone() });
    });
}

/// §2.10: a receiver that never reads while the page opens 100 entries:
/// the answers it owes are bounded, the 65th closes its collab socket with
/// 4009 instead of growing the queue, and after the reconnect every entry
/// is recovered, at most 8 opens pending at a time.
#[test]
fn owed_answers_past_the_ledger_close_the_connection() {
    use super::handles::{COLLAB_CONTROL_MAX, OPENS_PENDING_MAX};
    with_tmp_home(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _runtime = rt.enter();
        let (_pool, key) = addon("collab-ledger");
        let connection = connection_id();
        register_browser(connection, "u1", &key, false);
        let outbox = global().connection(connection).expect("connection").outbox.clone();
        let entries: Vec<String> = (0..100).map(|i| format!("d{i}")).collect();
        let mut sent = 0;
        for (i, doc) in entries.iter().enumerate() {
            if outbox.close_code().is_some() {
                break;
            }
            browser_open(connection, &key, i as u32 + 1, doc);
            sent += 1;
        }
        assert_eq!(sent, COLLAB_CONTROL_MAX + 1, "closed after the 65th answer owed");
        assert_eq!(
            outbox.close_code(),
            Some((
                super::handles::COLLAB_CONTROL_CLOSE_CODE,
                super::handles::COLLAB_CONTROL_CLOSE_REASON
            ))
        );
        global().drop_connection(connection);

        // The new connection reads; the page reopens every entry it holds.
        // The maintenance tick closes the handles of a user without `collab`.
        super::hooks::set_exports(Arc::new(TaskExports {
            grant: Some(CollabAccess::Write),
            ..TaskExports::with(&["collab"])
        }));
        let connection = connection_id();
        register_browser(connection, "u1", &key, true);
        let mut queue: std::collections::VecDeque<&String> = entries.iter().collect();
        let mut in_flight: HashMap<u32, &String> = HashMap::new();
        let mut recovered = std::collections::HashSet::new();
        let mut request_id = 1_000u32;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while recovered.len() < entries.len() {
            assert!(std::time::Instant::now() < deadline, "{} recovered", recovered.len());
            while in_flight.len() < OPENS_PENDING_MAX {
                let Some(doc) = queue.pop_front() else { break };
                request_id += 1;
                in_flight.insert(request_id, doc);
                browser_open(connection, &key, request_id, doc);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            for frame in frames(connection) {
                match frame {
                    CollabFrame::Opened { request_id, handle, .. } => {
                        let doc = in_flight.remove(&request_id).expect("one answer per open");
                        recovered.insert(doc.clone());
                        global()
                            .on_frame(connection, CollabFrame::Leave { handle })
                            .expect("leave");
                    }
                    CollabFrame::OpenRefused {
                        request_id,
                        reason: CollabOpenRefusal::RateLimited,
                    } => {
                        let doc = in_flight.remove(&request_id).expect("one answer per open");
                        queue.push_back(doc);
                    }
                    CollabFrame::OpenRefused { request_id, reason } => {
                        panic!("entry of open {request_id} refused: {reason:?}")
                    }
                    _ => {}
                }
            }
        }
        super::hooks::clear_exports();
        assert_eq!(
            global().connection(connection).expect("connection").outbox.close_code(),
            None
        );
        global().drop_connection(connection);
    });
}

/// `collab_open_v1` from a call whose panel closed meanwhile registers
/// nothing; the panel's own open may open before its shell is committed.
#[test]
fn an_addon_open_needs_its_panel_epoch() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-addon-epoch");
        let connection = connection_id();
        global().register_connection(connection, "u1");
        let opens = BrowserOpens::new(connection);
        opens.lock().panel_opening(&key.addon_id, "main", 1);
        let org = key.org_id.clone();
        global().attach_browser(
            connection,
            opens.clone(),
            Arc::new(|_, _| Err(CollabCloseReason::Revoked)),
            Arc::new(move || Some(org.clone())),
        );
        let request = |accept_opening: bool| OpenRequest {
            key: key.clone(),
            decl: decl(),
            user_id: "u1".into(),
            name: "u1".into(),
            connection_id: connection,
            panel: panel(&key),
            accept_opening,
            access: CollabAccess::Write,
            create_row: None,
        };
        assert!(matches!(global().open(request(false)), Err(CollabError::NotUiCall)));
        global().open(request(true)).expect("open from on_panel_open");
        global().close_panel_handles(&opens, &key.addon_id, "main");
        assert!(global().handles.of_connection(connection).is_empty());
        assert!(matches!(global().open(request(true)), Err(CollabError::NotUiCall)));
        global().drop_connection(connection);
        global().release(&key);
    });
}

/// Regression (round 3): a handle an addon opened in its executor's
/// org was bound to a connection whose session is of another org, so that
/// org's user edited this org's document. The room's org must be the
/// session's.
#[test]
fn an_addon_open_needs_a_session_of_the_rooms_org() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-addon-org");
        let connection = connection_id();
        global().register_connection(connection, "u1");
        let opens = BrowserOpens::new(connection);
        opens.lock().panel_opening(&key.addon_id, "main", 1);
        global().attach_browser(
            connection,
            opens,
            Arc::new(|_, _| Err(CollabCloseReason::Revoked)),
            Arc::new(|| Some("org-b".to_string())),
        );
        let refused = global().open(OpenRequest {
            key: key.clone(),
            decl: decl(),
            user_id: "u1".into(),
            name: "u1".into(),
            connection_id: connection,
            panel: panel(&key),
            accept_opening: true,
            access: CollabAccess::Write,
            create_row: None,
        });
        assert!(matches!(refused, Err(CollabError::NotUiCall)));
        assert!(global().handles.of_connection(connection).is_empty());
        global().drop_connection(connection);
        global().release(&key);
    });
}

fn hello_frame(handle: u64) -> CollabFrame {
    CollabFrame::Hello {
        handle,
        doc_id: "d1".into(),
        access: CollabAccess::Write,
        client_id: 1,
        state_vector: Vec::new(),
        state: None,
        epoch: 0,
    }
}

/// Fills an outbox with frames that owe nothing, up to its frame limit.
fn fill(outbox: &super::handles::CollabOutbox) {
    use super::handles::OutboxPush;
    while outbox.push(&CollabFrame::Resync { handle: 999 }) == OutboxPush::Queued {}
}

/// The unpublished handle of a connection not in `known`.
fn pending_handle(connection: u64, known: &[u64]) -> u64 {
    global()
        .handles
        .of_connection(connection)
        .into_iter()
        .find(|h| !known.contains(h))
        .expect("pending handle")
}

/// Every handshake frame an overflow drops - `OpenRefused`, `Opened`, the
/// first `Hello` and a `Closed` of a batch - comes back with the rebuild,
/// and nothing of the backlog does.
#[test]
fn every_handshake_frame_an_overflow_drops_comes_back_with_the_rebuild() {
    use super::handles::{CollabOutbox, OutboxKind, OutboxPush};
    let refused = CollabFrame::OpenRefused {
        request_id: 1,
        reason: CollabOpenRefusal::Unavailable,
    };
    let opened = CollabFrame::Opened {
        request_id: 2,
        handle: 7,
        access: CollabAccess::Write,
    };
    for frame in [refused, opened] {
        let outbox = CollabOutbox::new();
        fill(&outbox);
        assert_eq!(outbox.push(&frame), OutboxPush::Overflow);
        outbox.rebuild(&[]);
        assert_eq!(outbox.drain(), vec![frame]);
    }

    let outbox = CollabOutbox::new();
    fill(&outbox);
    assert_eq!(outbox.push(&hello_frame(8)), OutboxPush::Overflow);
    assert!(outbox.rebuild(&[]), "the rehello task starts");
    assert!(outbox.drain().is_empty());
    assert!(matches!(outbox.take_rehello().as_slice(), [(8, _)]));

    let outbox = CollabOutbox::new();
    outbox.push(&hello_frame(9));
    outbox.drain();
    fill(&outbox);
    let closed = CollabFrame::Closed {
        handle: 9,
        reason: CollabCloseReason::Revoked,
    };
    assert_eq!(
        outbox.push_batch(std::slice::from_ref(&closed), OutboxKind::Regular),
        OutboxPush::Overflow
    );
    outbox.rebuild(&[]);
    assert_eq!(outbox.drain(), vec![closed]);
}

/// A debt is paid only by the frame of its own version: an older `Hello`
/// leaving after a newer debt keeps it, two overflows keep one owed
/// `Hello`, and a rehello replaced by a newer `Hello` (the install after a
/// `Reset`) queues nothing.
#[test]
fn a_debt_is_paid_only_by_its_own_version() {
    use super::handles::{CollabOutbox, OutboxPush};
    let hellos = |frames: Vec<CollabFrame>| {
        frames
            .iter()
            .filter(|f| matches!(f, CollabFrame::Hello { .. }))
            .count()
    };
    let outbox = CollabOutbox::new();
    outbox.push(&hello_frame(5));
    outbox.push(&CollabFrame::Closed {
        handle: 5,
        reason: CollabCloseReason::Revoked,
    });
    outbox.pop();
    assert_eq!(outbox.debts(), 1, "the newer Closed is still owed");
    outbox.pop();
    assert_eq!(outbox.debts(), 0);

    let outbox = CollabOutbox::new();
    fill(&outbox);
    assert_eq!(outbox.push(&hello_frame(6)), OutboxPush::Overflow);
    assert!(outbox.rebuild(&[]));
    fill(&outbox);
    assert_eq!(
        outbox.push(&CollabFrame::Resync { handle: 6 }),
        OutboxPush::Overflow
    );
    assert!(!outbox.rebuild(&[]), "one rehello task per connection");
    let owed = outbox.take_rehello();
    let [(6, version)] = owed.as_slice() else {
        panic!("{owed:?}");
    };
    outbox.drain();
    outbox.push_rehello(6, *version, hello_frame(6), None);
    assert_eq!(hellos(outbox.drain()), 1);
    assert_eq!(outbox.debts(), 0);
    assert!(outbox.take_rehello().is_empty());

    fill(&outbox);
    assert_eq!(outbox.push(&hello_frame(6)), OutboxPush::Overflow);
    assert!(outbox.rebuild(&[]));
    outbox.drain();
    outbox.push(&hello_frame(6));
    let owed = outbox.take_rehello();
    let [(6, version)] = owed.as_slice() else {
        panic!("{owed:?}");
    };
    outbox.push_rehello(6, *version, hello_frame(6), None);
    assert_eq!(hellos(outbox.drain()), 1, "the newer Hello replaced the debt");
}

/// Regression (round 3): a rehello task that ran between a handle's
/// removal from the registry and its `Closed` forgot the handle, so the
/// `Closed` queued next was no debt and the next overflow dropped it; the
/// browser kept a handle the server had closed. Only the close path
/// settles the ledger.
#[test]
fn a_rehello_between_removal_and_closed_keeps_the_closed_owed() {
    use super::handles::OutboxPush;
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-rehello-closed");
        let (connection, handle, _) = open(&key, "u1", CollabAccess::Write);
        let outbox = global().connection(connection).expect("connection").outbox.clone();
        outbox.drain();
        fill(&outbox);
        assert_eq!(outbox.push(&hello_frame(handle)), OutboxPush::Overflow);
        assert!(outbox.rebuild(&[]), "a Hello is owed again");
        outbox.drain();
        global().handles.remove(handle).expect("registered");
        global().rehello(connection);
        let closed = CollabFrame::Closed {
            handle,
            reason: CollabCloseReason::Revoked,
        };
        assert_eq!(outbox.push(&closed), OutboxPush::Queued);
        fill(&outbox);
        outbox.rebuild(&[]);
        assert!(
            outbox.drain().contains(&closed),
            "the Closed was dropped by the overflow"
        );
        global().drop_connection(connection);
        global().release(&key);
    });
}

/// An overflow in the middle of a delivery records the item that
/// overflowed once and the items it skipped once; `push_to` rebuilds the
/// same way.
#[test]
fn a_skipped_delivery_and_push_to_rebuild_from_the_ledger() {
    let connection = connection_id();
    let outbox = global().register_connection(connection, "u1");
    let refused = |request_id| CollabFrame::OpenRefused {
        request_id,
        reason: CollabOpenRefusal::Unavailable,
    };
    fill(&outbox);
    global().deliver(
        &[(connection, refused(1)), (connection, refused(2))],
        &[],
    );
    assert_eq!(outbox.drain(), vec![refused(1), refused(2)]);

    fill(&outbox);
    global().push_to(connection, &outbox, &[refused(3)]);
    assert_eq!(outbox.drain(), vec![refused(3)]);
    global().drop_connection(connection);
}

/// A tab that joins with a new copy while its queue is full still gets
/// the `Hello` carrying its new client id, from the rehello task.
#[test]
fn a_renewed_client_is_greeted_again_after_an_overflow() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-rehello-join");
        let (connection, handle, old_client) = open(&key, "u1", CollabAccess::Write);
        let epoch = frames(connection)
            .iter()
            .find_map(|f| match f {
                CollabFrame::Hello { epoch, .. } => Some(*epoch),
                _ => None,
            })
            .expect("first Hello");
        global().handles.get(handle).expect("handle").mark_needs_client();
        let outbox = global().connection(connection).expect("connection").outbox.clone();
        fill(&outbox);
        global()
            .on_frame(
                connection,
                CollabFrame::Join {
                    handle,
                    state_vector: yrs::updates::encoder::Encode::encode_v1(
                        &yrs::StateVector::default(),
                    ),
                    prior_client_id: None,
                    schema: u32::MAX,
                    prior_client_ids: Vec::new(),
                    epoch,
                },
            )
            .expect("join");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let greeted = loop {
            let found = outbox.drain().into_iter().find_map(|f| match f {
                CollabFrame::Hello { client_id, .. } => Some(client_id),
                _ => None,
            });
            if let Some(client_id) = found {
                break client_id;
            }
            assert!(std::time::Instant::now() < deadline, "no Hello after the overflow");
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_ne!(greeted, old_client);
        assert_eq!(
            Some(greeted),
            global().handles.get(handle).map(|h| h.client_id())
        );
        global().drop_connection(connection);
        global().release(&key);
    });
}

/// A handle that left owes the browser nothing more: no `Hello` an
/// overflow dropped, no `Closed`, and the panel mirror no longer names it.
#[test]
fn a_handle_that_left_owes_nothing() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-leave");
        let connection = connection_id();
        let opens = register_browser(connection, "u1", &key, true);
        browser_open(connection, &key, 1, "d1");
        let handle = pending_handle(connection, &[]);
        confirm(handle, Some(CollabAccess::Write));
        let outbox = global().connection(connection).expect("connection").outbox.clone();
        outbox.drain();
        fill(&outbox);
        outbox.push(&hello_frame(handle));
        outbox.rebuild(&[]);
        outbox.drain();
        assert_eq!(outbox.debts(), 1);

        global()
            .on_frame(connection, CollabFrame::Leave { handle })
            .expect("leave");
        assert_eq!(outbox.debts(), 0, "the dropped Hello is owed no more");
        assert!(outbox.take_rehello().is_empty());
        outbox.push(&CollabFrame::Closed {
            handle,
            reason: CollabCloseReason::Revoked,
        });
        assert_eq!(outbox.debts(), 0, "a Closed of a handle that left owes nothing");
        let removed = opens
            .lock()
            .remove_panel(&key.addon_id, "main")
            .expect("panel");
        assert!(!removed.handles.contains(&handle));
        global().drop_connection(connection);
        global().release(&key);
    });
}

/// The answers to a browser `Open` in the order of §2.2: no access and a
/// missing document alike `Unavailable`, an owner's draft is no exception,
/// a read answer downgrades `Write`, a full room (an addon handle waiting
/// for its confirmation counts) is `Busy` only once the addon said yes,
/// and a room that fails to load refuses `Unavailable`.
#[test]
fn browser_open_refusals_follow_the_spec() {
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-open-refusals");
        let connection = connection_id();
        register_browser(connection, "u1", &key, true);
        let mut known = Vec::new();
        let mut answer = |request_id: u32, doc_id: &str, grant: Option<CollabAccess>| {
            browser_open(connection, &key, request_id, doc_id);
            let handle = pending_handle(connection, &known);
            known.push(handle);
            assert!(
                frames(connection).is_empty(),
                "nothing answers before the addon"
            );
            confirm(handle, grant);
            frames(connection)
                .into_iter()
                .find(|f| {
                    matches!(f, CollabFrame::Opened { request_id: r, .. }
                        | CollabFrame::OpenRefused { request_id: r, .. } if *r == request_id)
                })
                .expect("answer")
        };
        let refused = |request_id, reason| CollabFrame::OpenRefused { request_id, reason };

        assert_eq!(answer(1, "d1", None), refused(1, CollabOpenRefusal::Unavailable));
        assert_eq!(
            answer(2, "no-such-doc", None),
            refused(2, CollabOpenRefusal::Unavailable)
        );
        assert!(matches!(
            answer(3, "d1", Some(CollabAccess::Read)),
            CollabFrame::Opened { request_id: 3, access: CollabAccess::Read, .. }
        ));

        let owner = connection_id();
        register(owner, "u1", &key);
        let draft = RoomKey {
            doc_id: "draft".into(),
            ..key.clone()
        };
        let (draft_handle, _) = global()
            .open(OpenRequest {
                key: draft.clone(),
                decl: decl(),
                user_id: "u1".into(),
                name: "u1".into(),
                connection_id: owner,
                panel: panel(&key),
                accept_opening: false,
                access: CollabAccess::Write,
                create_row: Some(super::store::CreateRow {
                    query: "INSERT INTO docs (id) VALUES (?)".into(),
                    params: vec!["draft".into()],
                }),
            })
            .expect("open draft");
        confirm(draft_handle, None);
        assert_eq!(answer(4, "draft", None), refused(4, CollabOpenRefusal::Unavailable));

        let full = RoomKey {
            doc_id: "full".into(),
            ..key.clone()
        };
        // 63 participants and one addon handle still waiting for its
        // confirmation fill the room: the waiting handle holds its place.
        let mut participants: Vec<u64> = (0..super::room::MAX_HANDLES_PER_ROOM - 1)
            .map(|i| open(&full, &format!("p{i}"), CollabAccess::Write).0)
            .collect();
        let waiting = connection_id();
        register(waiting, "waiting", &key);
        global()
            .open(OpenRequest {
                key: full.clone(),
                decl: decl(),
                user_id: "waiting".into(),
                name: "waiting".into(),
                connection_id: waiting,
                panel: panel(&key),
                accept_opening: false,
                access: CollabAccess::Write,
                create_row: None,
            })
            .expect("pending addon handle");
        participants.push(waiting);
        assert_eq!(answer(5, "full", None), refused(5, CollabOpenRefusal::Unavailable));
        assert_eq!(
            answer(6, "full", Some(CollabAccess::Write)),
            refused(6, CollabOpenRefusal::Busy)
        );
        for participant in participants {
            global().drop_connection(participant);
        }
        global().drop_connection(owner);
        global().drop_connection(connection);
        for doc_id in ["d1", "no-such-doc", "draft", "full"] {
            global().release(&RoomKey {
                doc_id: doc_id.into(),
                ..key.clone()
            });
        }

        let (pool, broken) = addon("collab-open-load");
        pool.get()
            .expect("conn")
            .execute_batch("DROP TABLE doc_updates;")
            .expect("drop");
        let connection = connection_id();
        register_browser(connection, "u1", &broken, true);
        browser_open(connection, &broken, 1, "d1");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let sent = frames(connection);
            if sent.contains(&refused(1, CollabOpenRefusal::Unavailable)) {
                break;
            }
            assert!(
                !sent.iter().any(|f| matches!(f, CollabFrame::Closed { .. } | CollabFrame::Opened { .. })),
                "{sent:?}"
            );
            assert!(std::time::Instant::now() < deadline, "no refusal after the failed load");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        global().drop_connection(connection);
        global().release(&broken);
    });
}

/// Publication, a panel close, the room's install and a `restrict` racing
/// on one browser `Open` always end, and the browser hears one answer in
/// order: `Opened` before anything of its handle, or `OpenRefused` and
/// nothing of it at all.
#[test]
fn a_racing_open_is_answered_once_in_order() {
    with_tmp_home(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _runtime = rt.enter();
        let (_pool, key) = addon("collab-open-race");
        for round in 0..20 {
            let doc = RoomKey {
                doc_id: format!("r{round}"),
                ..key.clone()
            };
            let connection = connection_id();
            let opens = register_browser(connection, "u1", &key, true);
            browser_open(connection, &key, 1, &doc.doc_id);
            let handle = pending_handle(connection, &[]);
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let workers: Vec<Box<dyn FnOnce() + Send>> = vec![
                Box::new(move || {
                    // The panel close may have taken the handle already.
                    if let Some(h) = global().handles.get(handle) {
                        let exports = TaskExports {
                            grant: Some(CollabAccess::Write),
                            ..TaskExports::with(&[])
                        };
                        super::hooks::confirm_handle(&exports, &h);
                    }
                }),
                Box::new({
                    let (opens, addon_id) = (opens.clone(), key.addon_id.clone());
                    move || global().close_panel_handles(&opens, &addon_id, "main")
                }),
                Box::new({
                    let doc = doc.clone();
                    move || {
                        global().restrict(&doc, "u1", Some(CollabAccess::Read));
                    }
                }),
            ];
            for work in workers {
                let done = done_tx.clone();
                std::thread::spawn(move || {
                    work();
                    let _ = done.send(());
                });
            }
            for _ in 0..3 {
                done_rx
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .expect("every racer ends");
            }
            let settle = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while global().room_of_key(&doc).is_some_and(|r| r.is_loading()) {
                assert!(std::time::Instant::now() < settle, "the load ends");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let sent = frames(connection);
            let answers: Vec<usize> = sent
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    matches!(f, CollabFrame::Opened { request_id: 1, .. }
                        | CollabFrame::OpenRefused { request_id: 1, .. })
                })
                .map(|(i, _)| i)
                .collect();
            assert_eq!(answers.len(), 1, "{sent:?}");
            let of_handle = |f: &CollabFrame| match f {
                CollabFrame::Hello { handle: h, .. }
                | CollabFrame::Closed { handle: h, .. }
                | CollabFrame::Resync { handle: h }
                | CollabFrame::Reset { handle: h } => *h == handle,
                _ => false,
            };
            match &sent[answers[0]] {
                CollabFrame::Opened { .. } => {
                    assert!(!sent[..answers[0]].iter().any(of_handle), "{sent:?}")
                }
                _ => assert!(!sent.iter().any(of_handle), "{sent:?}"),
            }
            global().drop_connection(connection);
            global().release(&doc);
        }
    });
}

/// A `Closed` ending a handle the browser was greeted with is owed even
/// with `NotFound` (a draft whose first write was refused); one naming a
/// number the connection never held owes nothing.
#[test]
fn a_greeted_handle_closed_not_found_survives_an_overflow() {
    use super::handles::{CollabOutbox, OutboxPush};
    let outbox = CollabOutbox::new();
    outbox.push(&hello_frame(4));
    outbox.drain();
    fill(&outbox);
    let ended = CollabFrame::Closed {
        handle: 4,
        reason: CollabCloseReason::NotFound,
    };
    assert_eq!(outbox.push(&ended), OutboxPush::Overflow);
    let stray = CollabFrame::Closed {
        handle: 77,
        reason: CollabCloseReason::NotFound,
    };
    assert_eq!(outbox.push(&stray), OutboxPush::Overflow);
    outbox.rebuild(&[]);
    assert_eq!(outbox.drain(), vec![ended]);
    assert_eq!(outbox.debts(), 0);
}

/// A rebuild between a handle's publication and its `Opened` tells it
/// nothing: `Resync` only goes to a handle the browser already heard of,
/// so it can never overtake the `Opened`.
#[test]
fn a_rebuild_never_resyncs_a_handle_ahead_of_its_opened() {
    use super::handles::CollabOutbox;
    let outbox = CollabOutbox::new();
    outbox.push(&hello_frame(3));
    outbox.drain();
    fill(&outbox);
    outbox.rebuild(&[3, 5]);
    assert_eq!(outbox.drain(), vec![CollabFrame::Resync { handle: 3 }]);
    let opened = CollabFrame::Opened {
        request_id: 1,
        handle: 5,
        access: CollabAccess::Write,
    };
    outbox.push(&opened);
    fill(&outbox);
    outbox.rebuild(&[3, 5]);
    let sent = outbox.drain();
    assert_eq!(sent.first(), Some(&opened), "{sent:?}");
    assert!(sent.contains(&CollabFrame::Resync { handle: 5 }), "{sent:?}");
}

/// The answer a browser `Open` got, by its request id.
fn open_answer(frame: &CollabFrame) -> Option<u32> {
    match frame {
        CollabFrame::Opened { request_id, .. } | CollabFrame::OpenRefused { request_id, .. } => {
            Some(*request_id)
        }
        _ => None,
    }
}

/// §2.10: an editor opening a document every 100 ms for 20 s, with the
/// addon confirming access asynchronously, gets exactly one answer to every
/// `Open`, the document opened, and never `RateLimited`; only a burst past
/// the bucket is limited.
#[test]
fn two_hundred_opens_in_twenty_seconds_are_answered() {
    with_tmp_home(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _runtime = rt.enter();
        let (_pool, key) = addon("collab-open-rate");
        super::hooks::set_exports(Arc::new(TaskExports {
            grant: Some(CollabAccess::Write),
            ..TaskExports::with(&["collab"])
        }));
        let connection = connection_id();
        register_browser(connection, "u1", &key, true);
        let mut answers: HashMap<u32, Vec<CollabFrame>> = HashMap::new();
        // The page leaves each document it switched away from, as `DocStore`
        // does, so the handles of one connection never pile up.
        let collect = |answers: &mut HashMap<u32, Vec<CollabFrame>>| {
            for frame in frames(connection) {
                if let CollabFrame::Opened { handle, .. } = &frame {
                    global()
                        .on_frame(connection, CollabFrame::Leave { handle: *handle })
                        .expect("leave");
                }
                if let Some(request_id) = open_answer(&frame) {
                    answers.entry(request_id).or_default().push(frame);
                }
            }
        };
        let start = std::time::Instant::now();
        for i in 0..200u32 {
            let at = start + std::time::Duration::from_millis(100 * u64::from(i));
            if let Some(wait) = at.checked_duration_since(std::time::Instant::now()) {
                std::thread::sleep(wait);
            }
            browser_open(connection, &key, i + 1, &format!("d{}", i % 5));
            collect(&mut answers);
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while answers.len() < 200 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            collect(&mut answers);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        collect(&mut answers);
        super::hooks::clear_exports();
        assert_eq!(answers.len(), 200, "an open was never answered");
        assert!(
            answers.values().all(|a| a.len() == 1),
            "an open was answered twice"
        );
        let refused: Vec<&CollabFrame> = answers
            .values()
            .flatten()
            .filter(|f| matches!(f, CollabFrame::OpenRefused { .. }))
            .collect();
        assert!(
            !refused.iter().any(|f| matches!(
                f,
                CollabFrame::OpenRefused {
                    reason: CollabOpenRefusal::RateLimited,
                    ..
                }
            )),
            "an open was limited: {refused:?}"
        );
        assert!(refused.len() <= 10, "most opens must open: {refused:?}");
        assert_eq!(
            global().connection(connection).expect("connection").outbox.close_code(),
            None
        );
        global().drop_connection(connection);

        // A burst on a receiver that does not read, smaller than the
        // ledger, so it is limited rather than closed with 4009.
        let burst = connection_id();
        register_browser(burst, "u1", &key, false);
        for i in 0..60u32 {
            browser_open(burst, &key, 1_000 + i, "d1");
        }
        let limited = frames(burst)
            .iter()
            .filter(|f| {
                matches!(
                    f,
                    CollabFrame::OpenRefused {
                        reason: CollabOpenRefusal::RateLimited,
                        ..
                    }
                )
            })
            .count();
        assert!(limited > 0);
        global().drop_connection(burst);
    });
}

/// §2.10: a receiver that stopped reading while Core opens and closes
/// documents in its panel (revocations, panel closes, at most 32 handles at
/// a time) owes a `Closed` per handle; past the ledger the connection
/// closes with 4009 instead of growing the debt.
#[test]
fn closes_owed_to_a_stalled_receiver_end_in_4009() {
    use super::handles::{
        COLLAB_CONTROL_CLOSE_CODE, COLLAB_CONTROL_CLOSE_REASON, COLLAB_CONTROL_MAX,
    };
    with_tmp_home(|| {
        let (_pool, key) = addon("collab-stalled");
        let connection = connection_id();
        register(connection, "u1", &key);
        let opens = global()
            .connection(connection)
            .and_then(|c| c.opens())
            .expect("opens");
        let outbox = global().connection(connection).expect("connection").outbox.clone();
        let doc = |i: usize| RoomKey {
            doc_id: format!("d{i}"),
            ..key.clone()
        };
        let mut epoch = 1;
        let mut cycles = 0;
        while outbox.close_code().is_none() {
            cycles += 1;
            assert!(cycles <= 4 * COLLAB_CONTROL_MAX, "the ledger never closed the connection");
            let panel = PanelRef {
                addon_id: key.addon_id.clone(),
                panel_id: "main".into(),
                epoch,
            };
            for i in 0..32 {
                let Ok((handle, _)) = global().open(OpenRequest {
                    key: doc(i),
                    decl: decl(),
                    user_id: "u1".into(),
                    name: "u1".into(),
                    connection_id: connection,
                    panel: panel.clone(),
                    accept_opening: false,
                    access: CollabAccess::Write,
                    create_row: None,
                }) else {
                    break;
                };
                confirm(handle, Some(CollabAccess::Write));
            }
            assert!(global().handles.of_connection(connection).len() <= 32);
            if cycles % 2 == 1 {
                for i in 0..32 {
                    global().restrict(&doc(i), "u1", None);
                }
            } else {
                global().close_panel_handles(&opens, &key.addon_id, "main");
                epoch += 1;
                let mut mirror = opens.lock();
                mirror.panel_opening(&key.addon_id, "main", epoch);
                mirror.commit_ready(&key.addon_id, "main", epoch);
            }
        }
        assert_eq!(
            outbox.close_code(),
            Some((COLLAB_CONTROL_CLOSE_CODE, COLLAB_CONTROL_CLOSE_REASON))
        );
        global().drop_connection(connection);
        for i in 0..32 {
            global().release(&doc(i));
        }
    });
}

/// Regression (round 3): a disable closed the addon's documents before its
/// panels, so a document open in a panel closed `Revoked` (which starts the
/// revocation flow and shelves unsaved edits) and a pending browser `Open`
/// heard `Unavailable`. The panels close first: `Expired` and `Cancelled`.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[test]
fn a_disable_closes_panel_documents_expired_and_pending_opens_cancelled() {
    with_tmp_home(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _runtime = rt.enter();
        let state = crate::dispatch::state::AppState::for_test();
        let addon_id = crate::addon::fs_sandbox::unique_test_addon_id("collab-disable");
        crate::addon::deadline_fixture::install(&state.db, &addon_id);
        let _pool = addon_db("org-default", &addon_id);
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
        let manager =
            crate::addon::AddonManager::new(state.db.clone(), cipher).expect("addon manager");
        let registry = crate::addon::ui_session::global_registry().expect("registry");
        let connection = connection_id();
        registry.register(
            connection,
            "u1",
            false,
            crate::addon::ui_session::SessionRegistry::test_org(),
        );
        let epoch = registry.open_panel(connection, &addon_id, "main").unwrap();
        let opens = registry.opens(connection).expect("opens");
        opens.lock().commit_ready(&addon_id, "main", epoch);
        let outbox = global().register_connection(connection, "u1");
        global().attach_browser(
            connection,
            opens,
            Arc::new(|_, _| Ok((decl(), "org-default".to_string(), None))),
            Arc::new(|| Some("org-default".to_string())),
        );
        let key = |doc: &str| RoomKey {
            org_id: "org-default".into(),
            addon_id: addon_id.clone(),
            doc_id: doc.into(),
        };
        let (handle, _) = global()
            .open(OpenRequest {
                key: key("d1"),
                decl: decl(),
                user_id: "u1".into(),
                name: "u1".into(),
                connection_id: connection,
                panel: PanelRef {
                    addon_id: addon_id.clone(),
                    panel_id: "main".into(),
                    epoch,
                },
                accept_opening: false,
                access: CollabAccess::Write,
                create_row: None,
            })
            .expect("addon open");
        confirm(handle, Some(CollabAccess::Write));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !outbox
            .drain()
            .iter()
            .any(|f| matches!(f, CollabFrame::Hello { handle: h, .. } if *h == handle))
        {
            assert!(std::time::Instant::now() < deadline, "no Hello");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // No addon answers the browser's access question: its open waits.
        global()
            .on_frame(
                connection,
                CollabFrame::Open {
                    request_id: 7,
                    addon_id: addon_id.clone(),
                    panel_id: "main".into(),
                    panel_epoch: epoch,
                    doc_id: "d2".into(),
                    want: CollabAccess::Write,
                },
            )
            .expect("open frame");
        assert!(outbox.drain().is_empty(), "the open waits for the addon");

        assert!(manager.write_enabled(&addon_id, false).unwrap());
        let sent = outbox.drain();
        assert!(
            sent.contains(&CollabFrame::Closed {
                handle,
                reason: CollabCloseReason::Expired,
            }),
            "{sent:?}"
        );
        assert!(
            sent.contains(&CollabFrame::OpenRefused {
                request_id: 7,
                reason: CollabOpenRefusal::Cancelled,
            }),
            "{sent:?}"
        );
        assert!(
            !sent.iter().any(|f| matches!(
                f,
                CollabFrame::Closed {
                    reason: CollabCloseReason::Revoked,
                    ..
                } | CollabFrame::OpenRefused {
                    reason: CollabOpenRefusal::Unavailable,
                    ..
                }
            )),
            "{sent:?}"
        );
        registry.remove(connection);
        global().drop_connection(connection);
        global().release(&key("d1"));
        global().release(&key("d2"));
    });
}
