// ============ File: scale.rs - Check the bundled source and live authorization against the N5 corpus ============

use super::reader::{ReadSet, Viewer};
use super::{query, refresh, Pending};
use crate::addon::collab_exports::tests::with_notes_wasm;
use crate::db::repository;
use crate::services::{knowledge::addon_source::GrantScope, org::DEFAULT_ORG_ID};
use rusqlite::params;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tentaflow_sdk_spec::protocol::knowledge::{
    KnowledgeFilter, KnowledgeGrantInput, KnowledgeViewInput, KnowledgeViewKind,
};

#[derive(serde::Deserialize)]
struct Row {
    doc_id: String,
    owner: usize,
    title: String,
    content: String,
    grants: Mixed<Vec<Grant>>,
    readers: Mixed<String>,
}

#[derive(serde::Deserialize)]
struct Mixed<T> {
    mixed: T,
}

#[derive(serde::Deserialize)]
struct Grant {
    principal: String,
    valid: bool,
    revoked: bool,
}

#[test]
#[ignore = "Uses scripts/notes-n5-corpus.py and a process-wide sync identity. Run in isolation."]
fn signed_organization_search_and_revocation() {
    const VIEWERS: [usize; 3] = [0, 57, 199];
    let path = std::env::var_os("NOTES_N5_CORPUS").expect("uncompressed N5 corpus");
    let rows = BufReader::new(std::fs::File::open(path).unwrap());
    with_notes_wasm(|rt, manager, addon, first, pool| {
        let db = &manager.db;
        let groups: Vec<_> = (0..20)
            .map(|i| repository::create_group(db, &format!("corpus-{i}"), "").unwrap())
            .collect();
        repository::add_user_to_group(db, &groups[0], first).unwrap();
        let mut users = vec![first.to_owned()];
        for i in 1..200 {
            let name = format!("reader-{i}");
            users.push(
                repository::create_user_account_with_rights(
                    db,
                    &repository::NewUserAccount {
                        username: &name,
                        password_hash: "hash",
                        display_name: &name,
                        email: &format!("{name}@example.org"),
                        role: "user",
                    },
                    std::slice::from_ref(&groups[i / 10]),
                )
                .unwrap(),
            );
        }
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO addon_permission_defaults (addon_id,permission_id,grant_mode)
                 VALUES (?1,'knowledge.read','allow'),(?1,'sql.read','allow')",
                [addon],
            )
            .unwrap();
        manager.permission_checker().refresh_all();
        let identity = Arc::new(
            crate::mesh::security::MeshSecurity::new(
                db.clone(),
                Arc::new(crate::crypto::SettingsCipher::new(&[8; 32])),
            )
            .unwrap(),
        );
        crate::sync::runtime::init(db.clone(), identity.clone()).unwrap();
        assert!(crate::sync::runtime::knowledge_identity(db).is_some());
        let mut allowed = VIEWERS.map(|_| BTreeSet::new());
        let mut conn = pool.get().unwrap();
        let started = Instant::now();
        let tx = conn.transaction().unwrap();
        {
            let mut note = tx
                .prepare(
                    "INSERT INTO notes(id,org_id,owner_user_id,title,content,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,1,1)",
                )
                .unwrap();
            let mut grant = tx.prepare(
                r#"INSERT INTO note_shares(note_id,subject_type,subject_id,created_by,created_at,share_ms,share_by,"grant")
                   VALUES(?1,?2,?3,?4,1,1,?4,?5)"#,
            ).unwrap();
            let mut count = 0;
            for line in rows.lines() {
                let row: Row = serde_json::from_str(&line.unwrap()).unwrap();
                let owner = &users[row.owner];
                note.execute(params![
                    row.doc_id,
                    DEFAULT_ORG_ID,
                    owner,
                    row.title,
                    row.content
                ])
                .unwrap();
                for g in row.grants.mixed {
                    assert!(g.valid && !g.revoked);
                    let (kind, subject_kind, subject_id) = match g.principal.split_once('/') {
                        Some(("user", i)) => ("user", 1, &users[i.parse::<usize>().unwrap()][..]),
                        Some(("group", i)) => {
                            ("group", 2, &groups[i.parse::<usize>().unwrap()][..])
                        }
                        None if g.principal == "org" => ("org", 3, ""),
                        _ => panic!("unexpected principal"),
                    };
                    let proof = GrantScope {
                        org: DEFAULT_ORG_ID,
                        addon,
                        owner,
                        identity: &identity,
                    }
                    .sign(&KnowledgeGrantInput {
                        source: "notes".into(),
                        doc_id: row.doc_id.clone(),
                        subject_kind,
                        subject_id: subject_id.into(),
                        stamp_ms: 1,
                        collection: false,
                    })
                    .unwrap();
                    grant
                        .execute(params![
                            row.doc_id,
                            kind,
                            subject_id,
                            owner,
                            minicbor::to_vec(proof).unwrap()
                        ])
                        .unwrap();
                }
                let bits = hex::decode(row.readers.mixed).unwrap();
                for (i, seen) in VIEWERS.iter().copied().zip(&mut allowed) {
                    if bits[bits.len() - 1 - i / 8] & (1 << (i % 8)) != 0 {
                        seen.insert(row.doc_id.clone());
                    }
                }
                count += 1;
            }
            assert_eq!(count, 200_000);
        }
        tx.commit().unwrap();
        eprintln!("Seed with 40,000 signed grants in {:?}", started.elapsed());
        let mut times = Vec::new();
        for (i, expected) in VIEWERS.into_iter().zip(allowed) {
            let viewer = Viewer {
                peer: None,
                org: DEFAULT_ORG_ID.into(),
                user: users[i].clone(),
                addon: addon.into(),
                source: "notes".into(),
            };
            let grants = viewer.grants(&manager, false).unwrap();
            let scan = |shared| {
                let scope = viewer.scope(shared);
                let started = Instant::now();
                refresh(
                    &manager,
                    &scope,
                    &viewer.user,
                    Pending {
                        scan: true,
                        ..Default::default()
                    },
                    Duration::from_secs(5),
                )
                .unwrap();
                let count: i64 = scope
                    .read_db()
                    .unwrap()
                    .query_row("SELECT count(*) FROM kn_text_documents", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(count, if shared { 40_000 } else { 800 });
                eprintln!("Viewer {i}, scan {count} in {:?}", started.elapsed());
            };
            scan(false);
            scan(true);
            let started = Instant::now();
            let docs = ReadSet::open(
                &manager,
                &viewer,
                &grants,
                &KnowledgeFilter::default(),
                false,
                None,
                &[],
            )
            .unwrap()
            .documents;
            assert_eq!(expected.len(), 5800);
            assert_eq!(docs.len(), expected.len());
            assert!(docs.keys().eq(expected.iter()));
            eprintln!(
                "Viewer {i}, authorized snapshot of {} in {:?}",
                docs.len(),
                started.elapsed()
            );
            let find = |key: &str| {
                let request = KnowledgeViewInput {
                    source: "notes".into(),
                    kind: KnowledgeViewKind::Search,
                    query: format!("znacznik{key}"),
                    center: None,
                    depth: 0,
                    limit: 50,
                    federate: false,
                    filter: KnowledgeFilter::default(),
                };
                let (hits, _, _) = rt
                    .block_on(query::retrieve(
                        &manager,
                        &viewer,
                        &grants,
                        &request,
                        Vec::new(),
                        &[],
                        &Default::default(),
                    ))
                    .unwrap();
                hits.into_iter()
                    .map(|hit| hit.result.doc_id.unwrap())
                    .collect::<Vec<_>>()
            };
            for slot in [4, 824, 953, 997] {
                for owner in (0..200).step_by(10).chain([i, (i + 199) % 200]) {
                    let key = format!("{owner:03}{slot:03}");
                    let id = format!("n{key}");
                    let started = Instant::now();
                    let actual = find(&key);
                    times.push(started.elapsed());
                    let wanted: Vec<_> = expected.get(&id).cloned().into_iter().collect();
                    assert_eq!(actual, wanted, "reader {i}, {id}");
                }
            }
            if i == 199 {
                // Leave both stores stale to check enforcement at the actual read boundary.
                assert_eq!(find("198824"), ["n198824"]);
                assert_eq!(conn.execute(
                    r#"UPDATE note_shares SET revoked=1,"grant"=NULL,share_ms=2 WHERE note_id='n198824'"#, []
                ).unwrap(), 1);
                assert!(find("198824").is_empty());
                assert_eq!(find("198825"), ["n198825"]);
            }
        }
        times.sort();
        for p in [50, 95, 99] {
            eprintln!(
                "{} literal queries p{p} {:?}",
                times.len(),
                times[(times.len() * p).div_ceil(100) - 1]
            );
        }
    });
}
