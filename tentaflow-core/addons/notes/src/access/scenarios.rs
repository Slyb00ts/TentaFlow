// ============ File: scenarios.rs - Differential Notes ACL checks and the reproducible N5 organization benchmark ============

use super::{access_stmt, Pair, PAIRS_PER_STMT};
use crate::db::{self, UserCtx};
use crate::feed::{self, Entry, ReaderFilter};
use crate::links::Reader;
use crate::{index, knowledge, testdb};
use rusqlite::{params, params_from_iter, Connection};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};
use tentaflow_addon_sdk::{CollabMaterialized, Hash32, KnowledgeFetchInput, SqlValue};

fn user(id: usize, group: usize, project: usize) -> UserCtx {
    UserCtx {
        user_id: format!("u{id}"),
        display_name: format!("u{id}"),
        group_ids: vec![group.to_string()],
        project_ids: vec![project.to_string()],
    }
}

fn folder(db: &Connection, owner: usize, project: usize) {
    let owner = format!("u{owner}");
    db.execute(
        "INSERT INTO folders (id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
         VALUES (?1,'org',?2,NULL,'Project','a',1,1),(?3,'org',?2,?1,'Subfolder','a',1,1)",
        params![format!("root-{owner}"),owner,format!("sub-{owner}")],
    ).unwrap();
    db.execute(
        "INSERT INTO folder_shares(folder_id,subject_type,subject_id,access,created_by,created_at,revoked,share_ms,share_by,[grant])
         VALUES (?,'project',?,'write',?,1,0,1,'node',X'01')",
        params![format!("root-{owner}"),project.to_string(),owner],
    ).unwrap();
}

fn grant(db: &Connection, id: &str, owner: usize, kind: &str, subject: String, write: bool) {
    db.prepare_cached(
        "INSERT INTO note_shares(note_id,subject_type,subject_id,access,created_by,created_at,[grant])
         VALUES (?,?,?,?,?,1,X'01')"
    ).unwrap().execute(params![id,kind,subject,if write {"write"} else {"read"},format!("u{owner}")]).unwrap();
}

fn pair(ctx: &UserCtx, id: &str) -> Pair {
    Pair {
        user_id: ctx.user_id.clone(),
        groups: ctx.group_ids.clone(),
        projects: ctx.project_ids.clone(),
        doc_id: id.to_string(),
    }
}

fn reader(db: &Connection, ctx: &UserCtx, filter: ReaderFilter) -> feed::ReaderRows {
    feed::parse_reader_rows(&testdb::rows(db, &feed::reader_stmt(ctx, filter, 10_000))).unwrap()
}

/// The oracle below uses only owner and viewer numbers. It does not consult
/// any ACL helper, generated SQL, directory lookup or computed share view.
#[test]
fn differential_acl_covers_every_owner_viewer_pair_and_both_delivery_paths() {
    const USERS: usize = 10;
    let db = testdb::migrated();
    let mut ids = Vec::new();
    for owner in 0..USERS {
        folder(&db, owner, owner % 3);
        for slot in 0..10 {
            let id = format!("n{owner}-{slot}");
            testdb::insert_note(
                &db,
                &id,
                &format!("u{owner}"),
                &id,
                &format!("private marker {id}"),
            );
            let adjacent = format!("u{}", (owner + 1) % USERS);
            match slot {
                1 => grant(&db, &id, owner, "user", adjacent, true),
                2 => grant(&db, &id, owner, "group", (owner / 2).to_string(), false),
                3 | 9 => {
                    db.execute(
                        "UPDATE notes SET folder_id=? WHERE id=?",
                        params![format!("sub-u{owner}"), id],
                    )
                    .unwrap();
                    if slot == 3 {
                        grant(&db, &id, owner, "user", adjacent, false);
                    } else {
                        db.execute("UPDATE notes SET folder_id=NULL WHERE id=?", [&id])
                            .unwrap();
                    }
                }
                4..=6 => {
                    grant(&db, &id, owner, "org", String::new(), false);
                    if slot >= 5 {
                        db.execute("UPDATE notes SET deleted_at=2 WHERE id=?", [&id])
                            .unwrap();
                    }
                    if slot == 6 {
                        db.execute("UPDATE notes SET purged_at=3 WHERE id=?", [&id])
                            .unwrap();
                    }
                }
                7 => {
                    grant(&db, &id, owner, "user", adjacent, true);
                    db.execute(
                        "UPDATE note_shares SET revoked=1,[grant]=NULL WHERE note_id=?",
                        [&id],
                    )
                    .unwrap();
                }
                8 => grant(&db, &id, owner, "project", (owner % 3).to_string(), false),
                _ => {}
            }
            ids.push((id, owner, slot));
        }
    }
    let directory = (0..USERS)
        .map(|id| Reader {
            id: format!("u{id}"),
            groups: vec![(id / 2).to_string()],
            projects: vec![(id % 3).to_string()],
        })
        .collect::<Vec<_>>();
    let mut snapshots = super::Access::new();
    for owner in 0..USERS {
        let owned = ids
            .iter()
            .filter(|(_, o, _)| *o == owner)
            .map(|(id, _, _)| id.clone())
            .collect::<Vec<_>>();
        let rows = testdb::rows(&db, &crate::links::shares_stmt(&owned));
        snapshots.extend(owned.into_iter().map(|id| (id, BTreeMap::new())));
        super::apply_grants(&mut snapshots, &rows, &directory, &format!("u{owner}")).unwrap();
    }
    let shares = testdb::rows(
        &db,
        &("SELECT note_id,subject_type,subject_id,access FROM effective_note_shares WHERE revoked=0", vec![]),
    )
    .into_iter()
    .map(|r| feed::Share {
        note_id: r[0].as_str().unwrap().into(),
        subject_type: r[1].as_str().unwrap().into(),
        subject_id: r[2].as_str().unwrap().into(),
        access: r[3].as_str().unwrap().into(),
    })
    .collect::<Vec<_>>();
    let (batch, _) = feed::parse_fanout(
        &testdb::rows(&db, &feed::fanout_stmt(0, 10000, 256)),
        10000,
        256,
    )
    .unwrap();
    let (deliveries, _) = feed::plan_fan_out(
        &batch,
        batch.len(),
        &shares,
        &[],
        &directory,
        &Default::default(),
    );
    for viewer in 0..USERS {
        let ctx = user(viewer, viewer / 2, viewer % 3);
        let mut expected = BTreeMap::new();
        for (id, owner, slot) in &ids {
            let mine = *owner == viewer;
            let direct = viewer == (owner + 1) % USERS;
            let team = viewer / 2 == owner / 2;
            let project = viewer % 3 == owner % 3;
            let role = match slot {
                6 => None,
                5 => mine.then_some(false),
                _ if mine => Some(true),
                1 => direct.then_some(true),
                2 => team.then_some(false),
                3 => (project || direct).then_some(project),
                4 => Some(false),
                8 => project.then_some(false),
                _ => None,
            };
            let granted = snapshots[id]
                .get(&ctx.user_id)
                .copied()
                .flatten()
                .map(|access| access == tentaflow_addon_sdk::CollabAccess::Write);
            assert_eq!(
                granted,
                if mine { None } else { role },
                "snapshot {id}, {viewer}"
            );
            if let Some(write) = role {
                expected.insert(id.clone(), write);
            }
        }
        let pairs = ids
            .iter()
            .map(|(id, _, _)| pair(&ctx, id))
            .collect::<Vec<_>>();
        let mut actual = BTreeMap::new();
        for r in testdb::rows(&db, &access_stmt(&pairs)) {
            if let Some(write) = r[1].as_i64() {
                actual.insert(
                    pairs[r[0].as_i64().unwrap() as usize].doc_id.clone(),
                    write == 1,
                );
            }
        }
        assert_eq!(actual, expected, "document ACL, viewer {viewer}");
        let mut params = db::acl_params(&ctx);
        params.extend(db::acl_params(&ctx));
        params.push(SqlValue::String(ctx.user_id.clone()));
        let sql = format!(
            "SELECT n.id,n.deleted_at IS NULL AND {} FROM notes n
             WHERE n.purged_at IS NULL AND ((n.deleted_at IS NULL AND {}) OR n.owner_user_id=?)",
            db::acl_write_clause(1),
            db::acl_read_clause(1)
        );
        let list = testdb::rows(&db, &(sql, params))
            .into_iter()
            .map(|r| (r[0].as_str().unwrap().to_string(), r[1].as_i64() == Some(1)))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(list, expected, "read/write clauses, viewer {viewer}");
        for filter in [
            ReaderFilter::All,
            ReaderFilter::After(0),
            ReaderFilter::Own(0, &[]),
        ] {
            let items = reader(&db, &ctx, filter)
                .notes
                .into_iter()
                .filter(|n| n.2)
                .map(|(n, w, _)| (n.id, w))
                .collect::<BTreeMap<_, _>>();
            assert_eq!(items, expected, "collection, viewer {viewer}");
        }
        let pushed = deliveries
            .iter()
            .filter(|g| g.users.contains(&ctx.user_id))
            .flat_map(|g| g.entries.iter())
            .filter_map(|e| match e {
                Entry::Upsert { row, access } => Some((batch[*row].id.clone(), access.can_write)),
                _ => None,
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(pushed, expected, "live delivery, viewer {viewer}");
    }
}

const USERS: usize = 200;
const NOTES: usize = 1000;
const START_MS: i64 = 1_790_000_000_000;

#[derive(serde::Deserialize)]
struct Document {
    owner: usize,
    doc_id: String,
    title: String,
    content: String,
    readers: BTreeMap<String, String>,
}

fn stamp(ms: i64) -> db::Stamp {
    db::Stamp {
        ms,
        node: "seed-501".into(),
    }
}

fn seed(conn: &Connection) -> Vec<Vec<usize>> {
    let path = std::env::var_os("NOTES_N5_CORPUS")
        .expect("NOTES_N5_CORPUS must point to the verified, uncompressed N5 JSONL corpus");
    let source = BufReader::new(std::fs::File::open(path).unwrap());
    let mut input = source.lines();
    let mut expected = vec![Vec::<usize>::new(); USERS];
    for owner in 0..USERS {
        let tx = conn.unchecked_transaction().unwrap();
        folder(&tx, owner, owner / 10);
        let name = format!("u{owner}");
        let sub = format!("sub-{name}");
        for slot in 0..NOTES {
            let doc: Document = serde_json::from_str(&input.next().unwrap().unwrap()).unwrap();
            let id = &doc.doc_id;
            let number = owner * NOTES + slot;
            assert_eq!(doc.owner, owner);
            assert_eq!(id, &format!("n{number:06}"));
            let inherited = (940..980).contains(&slot);
            let insert = db::insert_note_stmt(
                id,
                "org",
                &name,
                inherited.then_some(&sub),
                "{}",
                &stamp(START_MS + number as i64),
            );
            let view = index::provisional_view_stmt(id, &doc.title, &doc.content);
            for (sql, p) in [insert, view] {
                tx.prepare_cached(&sql)
                    .unwrap()
                    .execute(params_from_iter(testdb::bind(&p)))
                    .unwrap();
            }
            // Half of the team grants follow an ancestor of the note's
            // folder. The projects and the teams have identical membership.
            match slot {
                800..=899 => grant(
                    &tx,
                    id,
                    owner,
                    "user",
                    format!("u{}", (owner + 1) % USERS),
                    false,
                ),
                900..=939 => grant(&tx, id, owner, "group", (owner / 10).to_string(), false),
                980..=999 => grant(&tx, id, owner, "org", String::new(), false),
                _ => {}
            }
            for (offset, mut byte) in hex::decode(&doc.readers["mixed"])
                .unwrap()
                .into_iter()
                .rev()
                .enumerate()
            {
                while byte > 0 {
                    expected[offset * 8 + byte.trailing_zeros() as usize].push(number);
                    byte &= byte - 1;
                }
            }
        }
        tx.commit().unwrap();
    }
    assert!(input.next().is_none());
    assert_eq!(
        testdb::scalar_i64(
            conn,
            "SELECT count(*) FROM effective_note_shares WHERE revoked=0"
        ),
        40_000
    );
    assert_eq!(
        testdb::scalar_i64(conn, "SELECT count(*) FROM note_inherited_shares"),
        8_000
    );
    expected
}

#[derive(Default)]
struct Timings(BTreeMap<&'static str, Vec<Duration>>);
impl Timings {
    fn record<T>(&mut self, label: &'static str, run: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let value = run();
        self.0.entry(label).or_default().push(start.elapsed());
        value
    }

    fn print(self) {
        for (name, mut times) in self.0 {
            times.sort_unstable();
            let percentile =
                |p: usize| times[(times.len() * p).div_ceil(100) - 1].as_secs_f64() * 1000.;
            println!(
                "N5 {name} n={} p50_ms={:.4} p95_ms={:.4} p99_ms={:.4}",
                times.len(),
                percentile(50),
                percentile(95),
                percentile(99)
            );
        }
    }
}

fn clock(db: &Connection) -> i64 {
    testdb::scalar_i64(db, "SELECT seq FROM note_feed_clock WHERE id=1")
}

fn observe_writes(db: &Connection, owner: usize, times: &mut Timings) {
    let id = format!("n{owner:03}007");
    let editor = user(owner, owner / 10, owner / 10);
    let colleague = user(owner / 10 * 10 + (owner + 1) % 10, owner / 10, owner / 10);
    let ms = START_MS + 1_000_000 + owner as i64;
    let before = clock(db);
    testdb::exec(db, &feed::mark_stmt(feed::MARK_FANOUT, before));
    let target = testdb::rows(db, &db::write_target_stmt(&editor, &id));
    let markdown = format!("{}\n\nKorekta #pomiar", target[0][1].as_str().unwrap());
    let doc = CollabMaterialized {
        doc_id: id.clone(),
        title: format!("Korekta {owner}"),
        state_vector: vec![1, 1, 1],
        content_sha256: Hash32::from_bytes(Sha256::digest(markdown.as_bytes()).into()),
        word_count: markdown.split_whitespace().count() as u32,
        markdown,
        schema: 1,
        materialized_ms: ms,
        authored_here: true,
        edited: true,
        edited_ms: ms,
        update_count: 1,
    };
    times.record("edit_view", || testdb::exec(db, &index::view_stmt(&doc)));
    let changed = times.record("edit_delta", || {
        reader(
            db,
            &editor,
            ReaderFilter::Own(before, std::slice::from_ref(&id)),
        )
    });
    assert_eq!(changed.notes.len(), 1);
    assert_eq!(changed.notes[0].0.id, id);
    let pending = times.record("index_pending", || {
        testdb::rows(db, &index::pending_stmt(before, index::INDEX_BATCH))
    });
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0][1].as_str(), Some(id.as_str()));
    times.record("index_apply", || {
        let (stmts, _, _) = index::batch_stmts(&mut pending.as_slice());
        testdb::exec_all(db, &stmts);
    });
    let updated = clock(db);
    let batch = times.record("fanout_one", || {
        testdb::rows(db, &feed::fanout_stmt(before, updated, feed::FANOUT_BATCH))
    });
    assert_eq!(
        feed::parse_fanout(&batch, updated, feed::FANOUT_BATCH)
            .unwrap()
            .0
            .len(),
        1
    );
    let sub = format!("sub-u{owner}");
    for (i, dest) in [Some(sub.as_str()), None].into_iter().enumerate() {
        let from = clock(db);
        let stmt = db::lww_update_stmt(
            &id,
            &[db::Field::Folder(dest)],
            &stamp(ms + i as i64),
            ms / 1000,
        );
        times.record(
            if i == 0 {
                "move_to_project"
            } else {
                "move_to_private"
            },
            || testdb::exec(db, &stmt),
        );
        let changes = times.record("move_delta", || {
            reader(db, &colleague, ReaderFilter::After(from))
        });
        assert_eq!(changes.notes.len(), usize::from(i == 0));
        if i == 0 {
            assert_eq!(changes.notes[0].0.id, id);
            assert!(changes.notes[0].1);
        } else {
            let lost = feed::parse_lost(&testdb::rows(
                db,
                &feed::removals_stmt(&colleague, from, changes.clock, 10),
            ));
            assert_eq!(lost.notes.into_iter().collect::<Vec<_>>(), [id.clone()]);
        }
    }
}

#[test]
#[ignore = "200,000 real Notes rows; see docs/robocze/notatki-n4/n5-acl.md"]
fn organization_200_by_1000() {
    // An empty SQLite filename gives the connection a private temporary
    // file which is automatically deleted when the connection is closed.
    let db = Connection::open("").unwrap();
    db.execute_batch("PRAGMA cache_size=-65536; PRAGMA synchronous=NORMAL;")
        .unwrap();
    testdb::migrate(&db, None, None);
    let start = Instant::now();
    let expected = seed(&db);
    println!(
        "N5 sqlite={} debug={} seeded={} seconds={:.2} bytes={}",
        rusqlite::version(),
        cfg!(debug_assertions),
        USERS * NOTES,
        start.elapsed().as_secs_f64(),
        testdb::scalar_i64(
            &db,
            "SELECT page_size*page_count FROM pragma_page_size,pragma_page_count"
        )
    );
    let mut times = Timings::default();
    for (viewer, oracle) in expected.iter().enumerate() {
        let ctx = user(viewer, viewer / 10, viewer / 10);
        let all = times.record("list_5800", || reader(&db, &ctx, ReaderFilter::All));
        assert_eq!(oracle.len(), 5800);
        let mut visible = Vec::with_capacity(all.notes.len());
        for (r, write, shown) in all.notes {
            let n = r.id[1..].parse::<usize>().unwrap();
            assert!(shown);
            assert_eq!(
                write,
                n / NOTES == viewer || (940..980).contains(&(n % NOTES))
            );
            visible.push(n);
        }
        visible.sort_unstable();
        assert_eq!(&visible, oracle, "viewer {viewer}");
        let target = format!("n{viewer:03}007");
        let read = times.record("open_one", || {
            testdb::rows(&db, &db::write_target_stmt(&ctx, &target))
        });
        assert_eq!(read[0][8].as_i64(), Some(1));
        let queries = (0..PAIRS_PER_STMT)
            .map(|k| {
                let owner = (viewer + k) % USERS;
                let slot = [10, 805, 915, 960, 990][k % 5];
                pair(&ctx, &format!("n{owner:03}{slot:03}"))
            })
            .collect::<Vec<_>>();
        let answers = times.record("acl_192", || testdb::rows(&db, &access_stmt(&queries)));
        assert_eq!(answers.len(), queries.len());
        for row in answers {
            let n = queries[row[0].as_i64().unwrap() as usize].doc_id[1..]
                .parse::<usize>()
                .unwrap();
            assert_eq!(row[1].as_i64().is_some(), oracle.binary_search(&n).is_ok());
        }
        for shared in [false, true] {
            let after = format!("n{viewer:03}{}", if shared { "939" } else { "000" });
            let page = times.record(
                if shared {
                    "manifest_shared"
                } else {
                    "manifest_private"
                },
                || {
                    testdb::rows(
                        &db,
                        &knowledge::manifest_stmt(&ctx.user_id, &after, 16, shared),
                    )
                },
            );
            assert_eq!(page.len(), 16);
            let mut request = KnowledgeFetchInput {
                shared,
                source: index::COLLAB_STORE.into(),
                owner: ctx.user_id.clone(),
                doc_ids: page
                    .iter()
                    .map(|r| r[0].as_str().unwrap().to_string())
                    .collect(),
            };
            let checked = times.record(
                if shared {
                    "check_shared"
                } else {
                    "check_private"
                },
                || testdb::rows(&db, &knowledge::check_stmt(&request)),
            );
            assert_eq!(checked.len(), page.len());
            for (revision, check) in page.iter().zip(&checked) {
                assert_eq!(revision.len(), 3);
                assert_eq!(revision[0].as_str(), check[0].as_str());
                assert_eq!(revision[1].as_i64(), check[2].as_i64());
            }
            // Match AddonSource's full-scan batches. Shared rows also
            // carry a signed grant, so Core halves the document count.
            request.doc_ids.truncate(if shared { 4 } else { 8 });
            let fetched = times.record(
                if shared {
                    "fetch_shared"
                } else {
                    "fetch_private"
                },
                || testdb::rows(&db, &knowledge::fetch_stmt(&request)),
            );
            assert_eq!(fetched.len(), 8);
            let docs = knowledge::fetched_documents(fetched).unwrap().documents;
            assert_eq!(docs.len(), request.doc_ids.len());
            // The manifest bounds each batch by UTF-8 bytes before Core
            // has the document bodies. Verify the estimate on both paths.
            for doc in docs {
                let revision = page
                    .iter()
                    .find(|row| row[0].as_str() == Some(&doc.doc_id))
                    .unwrap();
                assert_eq!(
                    revision[2].as_i64(),
                    Some((doc.title.len() + doc.body.len()) as i64)
                );
            }
        }
    }
    for owner in 0..USERS {
        observe_writes(&db, owner, &mut times);
    }
    times.print();
}
