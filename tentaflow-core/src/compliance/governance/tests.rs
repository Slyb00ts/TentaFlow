// ============ File: tests.rs - Verify the isolation and persistence of register links and task evidence. ============

use super::*;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use crate::services::rbac::resolve_org_context;
use std::sync::Arc;
use tentaflow_protocol::compliance::{
    AssetAssessment, MessagesRead, RegisterDetails, RegisterEntry, TaskInput, TaskPrivacy,
};

const ORG: &str = "org-default";
const NODE: &str = "node-one";

fn open() -> (DbPool, OrgContext) {
    let conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    crate::db::migrations::run(&conn).unwrap();
    conn.execute(
        "INSERT INTO user_accounts(id,username,password_hash) VALUES ('u','Opiekun','x')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
        SELECT ?1,'u',role_id,?2,'test' FROM roles WHERE name='dpo'",
        params![ORG, now()],
    )
    .unwrap();
    let db = Arc::new(crate::db::Db::from_connection(conn));
    let scope = resolve_org_context(&db, "u", Some(ORG)).unwrap();
    (db, scope)
}

fn asset(db: &DbPool, key: &str, v: &str) -> TaskInput {
    catalog::register(
        db,
        ORG,
        catalog::Source {
            kind: "file",
            namespace: "project-a",
            native_id: key,
            name: key,
            source_version: v,
            digest: &digest(v.as_bytes()),
            manifest: &serde_json::json!({"version":v}),
            owner: Some("u"),
        },
    )
    .unwrap()
}

const EMAIL: &str = "EMAIL_ADDRESS";

fn decision(input: &TaskInput, status: &str, categories: &[&str], at: String) -> AssetAssessment {
    let manual = matches!(status, "confirmed" | "excluded");
    AssetAssessment {
        assessment_id: id(),
        version_id: input.version_id.clone(),
        status: status.into(),
        categories: categories.iter().map(|&category| category.into()).collect(),
        reason: "full_text".into(),
        detector: (!manual).then(|| "d".into()),
        task_id: None,
        actor_id: "u".into(),
        created_at: at,
    }
}

/// Assesses the version of `input` and returns it as the next call would choose it.
fn assess(db: &DbPool, input: &TaskInput, status: &str, categories: &[&str]) -> TaskInput {
    let decision = decision(input, status, categories, now());
    commit(db, |tx| {
        let basis = catalog::input(tx, ORG, &input.asset_id, &input.version_id, "")?;
        catalog::assess(tx, ORG, &basis, decision, None)?;
        catalog::input(tx, ORG, &input.asset_id, &input.version_id, "")
    })
    .unwrap()
}

/// An assessment made on a node that knew of no other, as it reaches this one, and the input of a
/// call that node made with it.
fn arrives(
    db: &DbPool,
    input: &TaskInput,
    status: &str,
    categories: &[&str],
    at: &str,
) -> TaskInput {
    let assessment = decision(input, status, categories, at.into());
    let known = TaskInput {
        assessment_id: Some(assessment.assessment_id.clone()),
        ..input.clone()
    };
    let asset = input.asset_id.clone();
    commit(db, |tx| {
        let change = replication::Change::Assessment { asset, assessment };
        replication::write(tx, ORG, None, change)
    })
    .unwrap();
    known
}

/// The declaration a form of the task opens with.
fn opened(db: &DbPool, scope: &OrgContext, task: &jobs::Trace) -> TaskPrivacy {
    let get = DataAction::GetTask {
        task_id: task.task_id.clone(),
        offset: 0,
    };
    match execute(db, scope, NODE, get).unwrap() {
        DataResult::Task { row, .. } => row.privacy,
        _ => panic!(),
    }
}

fn entry(kind: RegisterKind, asset: &TaskInput) -> RegisterEntry {
    let mut details = RegisterDetails::default();
    let status = match kind {
        RegisterKind::Breach => {
            details.source = "Zgłoszenie".to_owned();
            details.detected_at = now();
            details.severity = "high".to_owned();
            "open"
        }
        RegisterKind::Activity => "active",
    };
    RegisterEntry {
        kind,
        entry_id: String::new(),
        revision: 0,
        title: "=1+1".into(),
        description: "Treść\nz opisem".into(),
        status: status.into(),
        owner_id: Some("u".into()),
        asset_ids: vec![asset.asset_id.clone()],
        details,
    }
}

#[test]
fn an_asset_names_only_members_of_the_readers_organization() {
    let (db, user) = open();
    db.write()
        .unwrap()
        .execute(
            "INSERT INTO user_accounts(id,username,password_hash) VALUES ('w','Spoza','x')",
            [],
        )
        .unwrap();
    for (key, owner, expected) in [
        ("own.pdf", "u", vec![("u".to_owned(), "Opiekun".to_owned())]),
        ("foreign.pdf", "w", vec![]),
    ] {
        let input = catalog::register(
            &db,
            ORG,
            catalog::Source {
                kind: "file",
                namespace: "project-a",
                native_id: key,
                name: key,
                source_version: "1",
                digest: &digest(key.as_bytes()),
                manifest: &serde_json::json!({}),
                owner: Some(owner),
            },
        )
        .unwrap();
        let get = DataAction::GetAsset {
            asset_id: input.asset_id,
            version_id: String::new(),
            offset: 0,
        };
        let DataResult::Asset { asset, people, .. } = execute(&db, &user, NODE, get).unwrap()
        else {
            panic!()
        };
        assert_eq!(asset.owner_id.as_deref(), Some(owner));
        assert_eq!(people, expected);
    }
}

#[test]
fn a_source_list_learns_only_the_assets_of_its_own_items_and_organization() {
    let (db, user) = open();
    db.write()
        .unwrap()
        .execute(
            "INSERT INTO organizations(org_id,name,slug,status,created_at)
             VALUES ('org-two','Druga','druga','active','2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
    let register = |org: &str, namespace: &str, key: &str, version: &str| {
        catalog::register(
            &db,
            org,
            catalog::Source {
                kind: "file",
                namespace,
                native_id: key,
                name: key,
                source_version: version,
                digest: &digest(version.as_bytes()),
                manifest: &serde_json::json!({}),
                owner: None,
            },
        )
        .unwrap()
    };
    register(ORG, "project-a", "listed", "1");
    let current = register(ORG, "project-a", "listed", "2");
    register(ORG, "project-a", "unasked", "1");
    register(ORG, "project-b", "listed", "3");
    register("org-two", "project-a", "foreign", "1");
    let ask = DataAction::SourceAssets {
        kind: "file".into(),
        namespace_id: "project-a".into(),
        native_ids: vec!["listed".into(), "foreign".into(), "unknown".into()],
    };
    let DataResult::Assets { rows, .. } = execute(&db, &user, NODE, ask.clone()).unwrap() else {
        panic!()
    };
    let found: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                &*r.native_id,
                &*r.version_id,
                &*r.source_version,
                &*r.status,
            )
        })
        .collect();
    assert_eq!(found, [("listed", &*current.version_id, "2", "pending")]);
    let mut blind = user;
    blind.permissions.remove("compliance.catalog.read");
    assert!(matches!(
        execute(&db, &blind, NODE, ask),
        Err(Error::Denied)
    ));
}

#[test]
fn a_former_version_is_found_by_the_id_its_source_gave_it() {
    let (db, user) = open();
    let register = |version: &str, content: &str| {
        catalog::register(
            &db,
            ORG,
            catalog::Source {
                kind: "s3_object",
                namespace: "bucket",
                native_id: "object/report.txt",
                name: "report.txt",
                source_version: version,
                digest: &digest(content.as_bytes()),
                manifest: &serde_json::json!({}),
                owner: None,
            },
        )
        .unwrap()
    };
    // One write whose content could be read only the second time.
    register("write-1", "its description");
    let read = register("write-1", "its content");
    for n in 2..30 {
        register(&format!("write-{n}"), "its content");
    }
    let get = DataAction::GetAsset {
        asset_id: read.asset_id,
        version_id: "write-1".into(),
        offset: 0,
    };
    let DataResult::Asset { versions, .. } = execute(&db, &user, NODE, get).unwrap() else {
        panic!()
    };
    assert_eq!(versions[0].version_id, read.version_id);
    assert_eq!(versions[0].source_version, "write-1");
}

#[test]
fn register_links_history_revocation_and_reverse_order_replication() {
    let (db, user) = open();
    let a = asset(&db, "report.pdf", "7");
    let b = asset(&db, "table.xlsx", "4");
    let mut limited = user.clone();
    limited.permissions.remove("compliance.links.read");
    let mut catalog_only = user.clone();
    catalog_only
        .permissions
        .retain(|p| p == "compliance.catalog.read");
    let run = |action| execute(&db, &user, NODE, action).unwrap();
    for kind in [RegisterKind::Activity, RegisterKind::Breach] {
        let save = |entry| DataAction::SaveRecord {
            entry,
            reason: "Zmiana zakresu".into(),
        };
        let DataResult::Saved { id, revision: 1 } = run(save(entry(kind, &a))) else {
            panic!()
        };
        let get = DataAction::GetRecord {
            kind,
            entry_id: id.clone(),
            offset: 0,
        };
        assert!(matches!(
            execute(&db, &catalog_only, NODE, get.clone()),
            Err(Error::Denied)
        ));
        let DataResult::Record { mut row, .. } = run(get.clone()) else {
            panic!()
        };
        let before = row.entry.clone();
        let mut bad = before.clone();
        bad.asset_ids.push("foreign".to_owned());
        assert!(matches!(
            execute(&db, &user, NODE, save(bad)),
            Err(Error::Invalid(_))
        ));
        row.entry.asset_ids.push(b.asset_id.clone());
        assert!(matches!(
            run(save(row.entry)),
            DataResult::Saved { revision: 2, .. }
        ));
        assert!(matches!(
            execute(&db, &user, NODE, save(before)),
            Err(Error::Conflict)
        ));
        let DataResult::Record { row, history, .. } =
            execute(&db, &limited, NODE, get.clone()).unwrap()
        else {
            panic!()
        };
        assert!(row.entry.asset_ids.is_empty());
        assert!(history
            .iter()
            .flat_map(|h| h.fields.iter())
            .all(|d| d.field != "asset_ids"));
        let by_asset = DataAction::ListRecords {
            kind,
            filter: DataFilter {
                asset_id: b.asset_id.clone(),
                ..Default::default()
            },
        };
        assert!(matches!(
            execute(&db, &limited, NODE, by_asset.clone()),
            Err(Error::Denied)
        ));
        assert!(matches!(
            run(by_asset),
            DataResult::Records { total: 1, .. }
        ));
        let DataResult::Record { row, history, .. } = run(get) else {
            panic!()
        };
        assert_eq!(row.entry.asset_ids.len(), 2);
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].fields[0].field, "asset_ids");
    }
    let changes = db
        .read()
        .unwrap()
        .prepare("SELECT change_id,body FROM compliance_changes ORDER BY rowid DESC")
        .unwrap()
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let (replica, scope) = open();
    let export = DataAction::Export {
        kind: "breach".into(),
        filter: DataFilter::default(),
    };
    for (index, (key, body)) in changes.iter().enumerate() {
        commit(&replica, |tx| replication::receive(tx, ORG, key, body)).unwrap();
        if index == 0 {
            assert!(matches!(
                execute(&replica, &scope, "two", export.clone()),
                Err(Error::Unavailable)
            ));
        }
    }
    let (key, body) = &changes[0];
    assert_eq!(
        commit(&replica, |tx| replication::receive(tx, ORG, key, body)).unwrap(),
        0
    );
    assert!(matches!(
        commit(&replica, |tx| replication::receive(tx, "other", key, body)),
        Err(Error::Denied)
    ));
    let DataResult::File {
        ticket: Some(ticket),
        ..
    } = execute(&replica, &scope, "two", export.clone()).unwrap()
    else {
        panic!()
    };
    let download = DataAction::Download { ticket };
    let DataResult::File {
        data, ticket: None, ..
    } = execute(&replica, &scope, "two", download.clone()).unwrap()
    else {
        panic!()
    };
    assert!(data.contains(&a.asset_id) && data.contains(&b.asset_id) && data.contains("'=1+1"));
    assert!(matches!(
        execute(&replica, &scope, "two", download),
        Err(Error::Denied)
    ));
    let DataResult::File {
        ticket: Some(ticket),
        ..
    } = run(export)
    else {
        panic!()
    };
    db.write()
        .unwrap()
        .execute("DELETE FROM org_memberships WHERE user_id='u'", [])
        .unwrap();
    assert!(matches!(
        execute(&db, &user, NODE, DataAction::Download { ticket }),
        Err(Error::Denied)
    ));
}

/// Readings of one topic follow each other within a second, and only the messages tell them apart.
#[test]
fn messages_are_numbered_only_where_every_reading_agrees_on_one_range() {
    let (db, scope) = open();
    // `(partition, first, last, how many)`
    let read = |topic: &str, ranges: &[(u32, u64, u64, u64)]| {
        let place = format!("{ranges:?}");
        let mut input = catalog::register(
            &db,
            ORG,
            catalog::Source {
                kind: "bus_records",
                namespace: "bus",
                native_id: topic,
                name: topic,
                source_version: &place,
                digest: &digest(place.as_bytes()),
                manifest: &serde_json::json!({}),
                owner: None,
            },
        )
        .unwrap();
        input.selection = serde_json::json!({
            "kind": "bus_records", "group": "secret-readers", "partitions": ranges.len(),
            "records": ranges.iter().map(|range| range.3).sum::<u64>(), "ranges": ranges, "sha256": "",
        })
        .to_string();
        input
    };
    type Told = Option<(u64, Option<(u32, u64, u64)>)>;
    // The attempts of one task in each run, by what each was given.
    let runs: [(&str, Vec<Vec<TaskInput>>, Told); 6] = [
        (
            "batch",
            vec![vec![read("a", &[(0, 0, 3, 4)])]],
            Some((4, Some((0, 0, 3)))),
        ),
        (
            "changed",
            vec![
                vec![read("a", &[(0, 0, 0, 1)])],
                vec![read("a", &[(0, 1, 1, 1)])],
            ],
            None,
        ),
        (
            "gap",
            vec![vec![read("a", &[(0, 0, 3, 3)])]],
            Some((3, None)),
        ),
        (
            "partitions",
            vec![vec![read("a", &[(0, 0, 1, 2), (1, 0, 0, 1)])]],
            Some((3, None)),
        ),
        (
            "retried",
            vec![vec![read("a", &[(0, 3, 3, 1)])]; 2],
            Some((1, Some((0, 3, 3)))),
        ),
        (
            "topics",
            vec![vec![read("a", &[(0, 0, 0, 1)]), read("b", &[(0, 0, 0, 1)])]],
            None,
        ),
    ];
    let mut expected = vec![];
    for (run, attempts, told) in runs {
        let trace = jobs::Trace::resolve(
            &db,
            NODE,
            Some(ORG),
            &FlowActor::user("u"),
            FlowOrigin::Chat,
            &jobs::Lineage {
                run_id: Some(run.into()),
                ..Default::default()
            },
        )
        .unwrap();
        for inputs in attempts {
            let evidence = jobs::Evidence {
                operation_id: "generate".into(),
                parent_operation: None,
                kind: "chat".into(),
                model: "test".into(),
                version: "1".into(),
                version_source: "provider".into(),
                role: "primary".into(),
                node: NODE.into(),
                inputs,
                personal: "no".into(),
            };
            jobs::Attempt::begin(&db, &trace, evidence)
                .unwrap()
                .finish("completed")
                .unwrap();
        }
        expected.push((run.to_owned(), told));
    }
    let told = |messages: Option<MessagesRead>| -> Told {
        messages.map(|m| (m.count, m.range.map(|r| (r.partition, r.first, r.last))))
    };
    let labels = DataAction::RunLabels {
        run_ids: expected.iter().map(|(run, _)| run.clone()).collect(),
    };
    let DataResult::Sources { runs } = execute(&db, &scope, NODE, labels.clone()).unwrap() else {
        panic!()
    };
    assert!(!format!("{runs:?}").contains("secret-readers"));
    let runs: Vec<_> = runs
        .into_iter()
        .map(|run| (run.run_id, told(run.messages)))
        .collect();
    assert_eq!(runs, expected);

    let DataResult::Tasks { rows, subjects, .. } =
        execute(&db, &scope, NODE, DataAction::ListTasks(Default::default())).unwrap()
    else {
        panic!()
    };
    let mut tasks: Vec<_> = subjects
        .into_iter()
        .map(|subject| {
            let row = rows.iter().find(|row| row.task_id == subject.task_id);
            (row.unwrap().run_id.clone().unwrap(), told(subject.messages))
        })
        .collect();
    tasks.sort();
    assert_eq!(tasks, expected);

    let mut blind = scope.clone();
    blind.permissions.remove("compliance.catalog.read");
    assert!(matches!(
        execute(&db, &blind, NODE, labels),
        Err(Error::Denied)
    ));
}

/// The card of a task and its file used to tell which messages it was given, and through which
/// consumer group, to a reader whose lists keep that back.
#[test]
fn only_a_reader_of_the_catalogue_is_told_which_messages_a_task_was_given() {
    let (db, scope) = open();
    let (content, page_content) = (digest(b"messages"), digest(b"page"));
    let mut read = asset(&db, "orders", "1");
    read.selection = serde_json::json!({
        "kind": "bus_records", "group": "secret-readers", "partitions": 1, "records": 4,
        "ranges": [[0, 10, 13, 4]], "sha256": content,
    })
    .to_string();
    let mut page = asset(&db, "contract", "1");
    page.selection =
        serde_json::json!({"kind": "page", "page": 3, "sha256": page_content}).to_string();
    let actor = FlowActor::user("u");
    let line = jobs::Lineage::default();
    let trace =
        jobs::Trace::resolve(&db, NODE, Some(ORG), &actor, FlowOrigin::Chat, &line).unwrap();
    let evidence = jobs::Evidence {
        operation_id: "generate".into(),
        parent_operation: None,
        kind: "chat".into(),
        model: "test".into(),
        version: "1".into(),
        version_source: "provider".into(),
        role: "primary".into(),
        node: NODE.into(),
        inputs: vec![read.clone(), page.clone()],
        personal: "no".into(),
    };
    jobs::Attempt::begin(&db, &trace, evidence)
        .unwrap()
        .finish("completed")
        .unwrap();
    let told = |scope: &OrgContext| {
        let run = |action| execute(&db, scope, NODE, action).unwrap();
        let DataResult::Task { attempts, .. } = run(DataAction::GetTask {
            task_id: trace.task_id.clone(),
            offset: 0,
        }) else {
            panic!()
        };
        let DataResult::File {
            ticket: Some(ticket),
            ..
        } = run(DataAction::Export {
            kind: "jobs".into(),
            filter: Default::default(),
        })
        else {
            panic!()
        };
        let DataResult::File { data, .. } = run(DataAction::Download { ticket }) else {
            panic!()
        };
        (attempts[0].inputs.clone(), data)
    };

    let (inputs, file) = told(&scope);
    assert_eq!(inputs, [read.clone(), page.clone()]);
    assert!(file.contains("secret-readers") && file.contains(&content));

    let mut blind = scope.clone();
    blind.permissions.remove("compliance.catalog.read");
    let (inputs, file) = told(&blind);
    let closed = TaskInput {
        selection: r#"{"kind":"bus_records"}"#.into(),
        ..read.clone()
    };
    assert_eq!(inputs, [closed, page]);
    // The evidence still names the version, and data of other kinds is told as before.
    for kept in [&read.asset_id, &read.version_id, &page_content] {
        assert!(file.contains(kept));
    }
    for withheld in ["secret-readers", "ranges", &content] {
        assert!(!file.contains(withheld), "{withheld}");
    }
}

#[test]
fn task_filters_bind_to_one_attempt_and_preserve_original_inputs() {
    let (db, scope) = open();
    let a = asset(&db, "one", "7");
    let b = asset(&db, "two", "4");
    let trace = jobs::Trace::resolve(
        &db,
        NODE,
        Some(ORG),
        &FlowActor::user("u"),
        FlowOrigin::Chat,
        &jobs::Lineage {
            run_id: Some("selected-run".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let begin = |key: &str, inputs| {
        jobs::Attempt::begin(
            &db,
            &trace,
            jobs::Evidence {
                operation_id: "generate".into(),
                parent_operation: None,
                kind: "chat".into(),
                model: "test".into(),
                version: key.into(),
                version_source: "provider".into(),
                role: "primary".into(),
                node: NODE.into(),
                inputs,
                personal: "yes".into(),
            },
        )
        .unwrap()
    };
    begin("X3", vec![a.clone()]).finish("failed").unwrap();
    begin("Y8", vec![a.clone(), b.clone()])
        .finish("completed")
        .unwrap();
    asset(&db, "one", "8");
    let run = |action| execute(&db, &scope, NODE, action).unwrap();
    assert!(matches!(
        run(DataAction::RunLabels { run_ids: vec!["selected-run".into(), "absent".into()] }),
        DataResult::Sources { runs } if matches!(&runs[..], [found] if found.run_id == "selected-run"
            && found.total == 2 && found.messages.is_none()
            && found.assets == [("one".to_owned(), "file".to_owned()), ("two".to_owned(), "file".to_owned())])
    ));
    let filter = |version: &str| DataFilter {
        actor_id: "u".into(),
        model_version: version.into(),
        asset_id: b.asset_id.clone(),
        missing: true,
        ..Default::default()
    };
    assert!(matches!(
        run(DataAction::ListTasks(filter("X3"))),
        DataResult::Tasks { total: 0, .. }
    ));
    let wrong_version = DataFilter {
        version_id: a.version_id.clone(),
        ..filter("Y8")
    };
    assert!(matches!(
        run(DataAction::ListTasks(wrong_version)),
        DataResult::Tasks { total: 0, .. }
    ));
    assert!(
        matches!(run(DataAction::TaskChoices {field:"version".into(),query:"Y".into()}),
        DataResult::Choices {options} if options.len()==1 && options[0].0=="Y8" && options[0].1=="test")
    );
    let DataResult::Tasks {
        rows,
        versions,
        subjects,
        total: 1,
        ..
    } = run(DataAction::ListTasks(filter("Y8")))
    else {
        panic!()
    };
    // The list names what a task worked on only to a reader of the catalog.
    assert_eq!(
        subjects
            .iter()
            .map(|s| (&*s.task_id, &*s.name, s.assets))
            .collect::<Vec<_>>(),
        [(&*rows[0].task_id, "one", 2)]
    );
    // Of two inputs with one name the list always names the same one, whichever came first.
    db.write()
        .unwrap()
        .execute("UPDATE data_assets SET name='one' WHERE name='two'", [])
        .unwrap();
    let DataResult::Tasks {
        subjects: twins, ..
    } = run(DataAction::ListTasks(filter("Y8")))
    else {
        panic!()
    };
    assert_eq!(twins[0].asset_id, *a.asset_id.as_str().min(&b.asset_id));
    let mut blind = scope.clone();
    blind.permissions.remove("compliance.catalog.read");
    assert!(matches!(
        execute(&db, &blind, NODE, DataAction::ListTasks(Default::default())).unwrap(),
        DataResult::Tasks { rows, subjects, .. } if rows.len() == 1 && subjects.is_empty()
    ));
    assert_eq!(versions.len(), 1);
    assert_eq!(
        (versions[0].0.as_str(), versions[0].1.as_str()),
        ("test", "Y8")
    );
    assert_eq!(
        (rows[0].attempts, rows[0].matching, rows[0].status.as_str()),
        (2, 1, "completed")
    );
    // Two attempts of one call are one call and one retry, not two calls.
    assert_eq!((rows[0].calls, rows[0].checks, rows[0].retries), (1, 0, 1));
    assert_eq!(
        rows[0].models,
        [("test".to_owned(), "Y8".to_owned(), "primary".to_owned())]
    );
    let DataResult::File {
        ticket: Some(ticket),
        entries: 1,
        rows: 1,
        ..
    } = run(DataAction::Export {
        kind: "jobs".into(),
        filter: filter("Y8"),
    })
    else {
        panic!()
    };
    let DataResult::File { data, .. } = run(DataAction::Download { ticket }) else {
        panic!()
    };
    assert!(
        data.contains("Y8")
            && !data.contains("X3")
            && data.contains(&a.version_id)
            && data.contains(&b.version_id)
    );
    let privacy = TaskPrivacy {
        personal: "yes".into(),
        purpose: "Obsługa spraw".into(),
        activity_id: None,
        external_ref: Some("RCP/2".into()),
    };
    run(DataAction::UpdateTask {
        task_id: trace.task_id.clone(),
        revision: 0,
        shown: opened(&db, &scope, &trace),
        privacy,
        reason: String::new(),
    });
    assert!(matches!(
        run(DataAction::ListTasks(filter("Y8"))),
        DataResult::Tasks { total: 0, .. }
    ));
    let DataResult::Task {
        attempts, history, ..
    } = run(DataAction::GetTask {
        task_id: trace.task_id,
        offset: 0,
    })
    else {
        panic!()
    };
    assert_eq!(history.len(), 1);
    assert!(attempts.iter().all(|e| e.inputs.contains(&a)));
}

/// Generating an answer again used to be registered as another question. Every node tells
/// which execution of the question made a task.
#[test]
fn both_executions_of_a_question_stay_registered_under_it() {
    let (db, _) = open();
    for run in ["run-1", "run-2"] {
        let line = jobs::Lineage {
            run_id: Some(run.into()),
            turn: Some(crate::flow_engine::chat_turn::ChatTurn::for_test(
                run, "run-1",
            )),
            ..Default::default()
        };
        let actor = FlowActor::user("u");
        let trace =
            jobs::Trace::resolve(&db, NODE, Some(ORG), &actor, FlowOrigin::Chat, &line).unwrap();
        jobs::Attempt::begin(
            &db,
            &trace,
            jobs::Evidence {
                operation_id: "generate".into(),
                parent_operation: None,
                kind: "chat".into(),
                model: "test".into(),
                version: "1".into(),
                version_source: "provider".into(),
                role: "primary".into(),
                node: NODE.into(),
                inputs: vec![],
                personal: "no".into(),
            },
        )
        .unwrap()
        .finish("completed")
        .unwrap();
    }

    let (replica, reader) = open();
    let changes = db
        .read()
        .unwrap()
        .prepare("SELECT change_id,body FROM compliance_changes ORDER BY change_id")
        .unwrap()
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    for (key, body) in &changes {
        commit(&replica, |tx| replication::receive(tx, ORG, key, body)).unwrap();
    }
    let of_question = DataAction::ListTasks(DataFilter {
        query: "run-1".into(),
        ..Default::default()
    });
    let DataResult::Tasks { mut rows, .. } = execute(&replica, &reader, NODE, of_question).unwrap()
    else {
        panic!()
    };
    rows.sort_by(|a, b| a.run_id.cmp(&b.run_id));
    assert_eq!(
        rows.iter()
            .map(|row| (row.run_id.as_deref(), &*row.question_id, row.repeat))
            .collect::<Vec<_>>(),
        [
            (Some("run-1"), "run-1", false),
            (Some("run-2"), "run-1", true)
        ]
    );
}

#[test]
fn process_recovery_does_not_invent_response_or_cancel_another_node() {
    let (db, scope) = open();
    let trace = jobs::Trace::resolve(
        &db,
        NODE,
        Some(ORG),
        &FlowActor::user("u"),
        FlowOrigin::Chat,
        &Default::default(),
    )
    .unwrap();
    let begin = |key: &str| {
        jobs::Attempt::begin(
            &db,
            &trace,
            jobs::Evidence {
                operation_id: key.into(),
                parent_operation: None,
                kind: "chat".into(),
                model: "test".into(),
                version: "7".into(),
                version_source: "provider".into(),
                role: "primary".into(),
                node: "worker".into(),
                inputs: vec![],
                personal: "no".into(),
            },
        )
        .unwrap()
    };
    drop(begin("dropped"));
    let pending = begin("pending");
    assert_eq!(jobs::recover(&db, "worker").unwrap(), 0);
    assert_eq!(jobs::recover(&db, NODE).unwrap(), 1);
    assert!(pending.finish("completed").is_err());
    let DataResult::Task { attempts, row, .. } = execute(
        &db,
        &scope,
        NODE,
        DataAction::GetTask {
            task_id: trace.task_id,
            offset: 0,
        },
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(row.status, "unknown");
    assert!(attempts.iter().any(|e| e.status == "cancelled"));
}

#[test]
fn retiring_an_activity_disables_defaults_without_changing_past_evidence() {
    use tentaflow_protocol::compliance::PurposeDefault;
    let (db, _) = open();
    db.write().unwrap().execute("UPDATE org_memberships SET role_id=(SELECT role_id FROM roles WHERE name='org_admin') WHERE user_id='u'",[]).unwrap();
    let scope = resolve_org_context(&db, "u", Some(ORG)).unwrap();
    let run = |action| execute(&db, &scope, NODE, action).unwrap();
    let asset = asset(&db, "document", "v1");
    let mut activity = entry(RegisterKind::Activity, &asset);
    let DataResult::Saved { id, revision } = run(DataAction::SaveRecord {
        entry: activity.clone(),
        reason: String::new(),
    }) else {
        panic!()
    };
    activity.revision = revision;
    activity.entry_id = id.clone();
    run(DataAction::SetPolicy {
        revision: 0,
        enforcement: "local".into(),
        models: vec![],
        releases: vec![],
        purposes: vec![PurposeDefault {
            origin: "chat".into(),
            operation: "chat".into(),
            purpose: "Obsługa".into(),
            activity_id: Some(id.clone()),
            external_ref: None,
        }],
    });
    let infer = || {
        let trace = jobs::Trace::resolve(
            &db,
            NODE,
            Some(ORG),
            &FlowActor::user("u"),
            FlowOrigin::Chat,
            &Default::default(),
        )
        .unwrap();
        for kind in ["privacy.input", "chat"] {
            jobs::Attempt::begin(
                &db,
                &trace,
                jobs::Evidence {
                    operation_id: kind.into(),
                    parent_operation: None,
                    kind: kind.into(),
                    model: "test".into(),
                    version: "1".into(),
                    version_source: "provider".into(),
                    role: "primary".into(),
                    node: NODE.into(),
                    inputs: vec![asset.clone()],
                    personal: "yes".into(),
                },
            )
            .unwrap()
            .finish("completed")
            .unwrap();
        }
        trace.task_id
    };
    let before = infer();
    activity.status = "retired".into();
    run(DataAction::SaveRecord {
        entry: activity,
        reason: "Koniec procesu".into(),
    });
    let after = infer();
    let DataResult::Task { row, .. } = run(DataAction::GetTask {
        task_id: before,
        offset: 0,
    }) else {
        panic!()
    };
    assert_eq!(
        (row.privacy.activity_id, row.purpose_revision),
        (Some(id), Some(1))
    );
    let DataResult::Tasks { rows, .. } = run(DataAction::ListTasks(DataFilter {
        missing: true,
        ..Default::default()
    })) else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_id, after);
}

#[test]
fn a_consent_for_an_external_service_names_the_service_as_it_is_now() {
    use tentaflow_protocol::compliance::ReleaseProfile;
    let (db, _) = open();
    let place = |address: &str| {
        let config = serde_json::json!({"name": "Laboratorium", "base_url": address}).to_string();
        db.write()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO external_services VALUES ('lab',?1,'rest',?2,NULL,1,1)",
                params![ORG, config],
            )
            .unwrap();
    };
    db.write()
        .unwrap()
        .execute(
            "UPDATE org_memberships SET role_id=(SELECT role_id FROM roles WHERE name='org_admin')
             WHERE user_id='u'",
            [],
        )
        .unwrap();
    let scope = resolve_org_context(&db, "u", Some(ORG)).unwrap();
    let rule = |service: &str, address: &str| ReleaseProfile {
        destination: "external_service".into(),
        scope: service.into(),
        target: address.into(),
        format: "text".into(),
        private_fields: vec![],
        public_fields: vec![],
        purpose: "badania".into(),
        recipient: "laboratorium".into(),
        risk_assessment: "none".into(),
        enabled: true,
    };
    let set = |revision, releases| {
        execute(
            &db,
            &scope,
            NODE,
            DataAction::SetPolicy {
                revision,
                enforcement: "local".into(),
                models: vec![],
                releases,
                purposes: vec![],
            },
        )
    };
    let refused = |answer: Result<DataResult>| {
        assert!(
            matches!(answer, Err(Error::Invalid("external service address"))),
            "{answer:?}"
        );
    };
    let (first, second) = ("https://lab.example.test/api", "https://nowy.example.test");
    place(first);
    refused(set(0, vec![rule("inna", first)]));
    refused(set(0, vec![rule("lab", second)]));
    set(0, vec![rule("lab", first)]).unwrap();
    let approved = |address: &str| {
        let conn = db.read().unwrap();
        policy::release(&conn, ORG, "external_service", "lab", address)
            .unwrap()
            .is_some()
    };
    assert!(approved(first));

    // The service moved. The former consent stays on the list and gives nothing at the new address.
    place(second);
    assert!(!approved(second));
    set(1, vec![rule("lab", first), rule("lab", second)]).unwrap();
    assert!(approved(second));
    let DataResult::Policy { services, .. } =
        execute(&db, &scope, NODE, DataAction::Policy).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        services,
        [("lab".into(), "Laboratorium".into(), second.into())]
    );
}

/// Older databases hold the entries the system prepared in force, with nobody
/// responsible and no data named.
#[test]
fn a_new_reference_needs_a_finished_activity_and_hidden_links_stay_untold() {
    use tentaflow_protocol::compliance::PurposeDefault;
    let (db, _) = open();
    db.write()
        .unwrap()
        .execute_batch(
            "UPDATE org_memberships SET role_id=(SELECT role_id FROM roles WHERE name='org_admin')
              WHERE user_id='u';
             UPDATE compliance_processing_activities SET status='active';",
        )
        .unwrap();
    let scope = resolve_org_context(&db, "u", Some(ORG)).unwrap();
    let mut limited = scope.clone();
    limited.permissions.remove("compliance.links.read");
    let save = |who: &OrgContext, entry| {
        let reason = String::new();
        execute(&db, who, NODE, DataAction::SaveRecord { entry, reason })
    };
    let asset = asset(&db, "document", "v1");
    let DataResult::Saved { id: finished, .. } =
        save(&scope, entry(RegisterKind::Activity, &asset)).unwrap()
    else {
        panic!()
    };
    let rule = |operation: &str, activity: &str| PurposeDefault {
        origin: "chat".into(),
        operation: operation.into(),
        purpose: "Obsługa".into(),
        activity_id: Some(activity.into()),
        external_ref: None,
    };
    let set = |who: &OrgContext, revision, purposes| {
        execute(
            &db,
            who,
            NODE,
            DataAction::SetPolicy {
                revision,
                enforcement: "local".into(),
                models: vec![],
                releases: vec![],
                purposes,
            },
        )
    };
    let refused =
        |answer: Result<DataResult>| matches!(answer, Err(Error::Invalid("activity entry")));
    assert!(refused(set(&scope, 0, vec![rule("chat", "act-core-ai")])));
    set(&scope, 0, vec![rule("chat", &finished)]).unwrap();
    db.write()
        .unwrap()
        .execute(
            "UPDATE compliance_processing_activities SET status='retired' WHERE activity_id=?1",
            [&finished],
        )
        .unwrap();
    set(&scope, 1, vec![rule("chat", &finished)]).unwrap();
    assert!(refused(set(
        &scope,
        2,
        vec![rule("chat", &finished), rule("ocr", &finished)]
    )));

    let unfinished = |who: &OrgContext| {
        let filter = DataFilter {
            missing: true,
            ..Default::default()
        };
        let kind = RegisterKind::Activity;
        let list = DataAction::ListRecords { kind, filter };
        let DataResult::Records { total, .. } = execute(&db, who, NODE, list).unwrap() else {
            panic!()
        };
        total
    };
    let all = unfinished(&scope);
    assert_eq!((all > 0, unfinished(&limited)), (true, all));
    let get = DataAction::GetRecord {
        kind: RegisterKind::Activity,
        entry_id: "act-core-ai".into(),
        offset: 0,
    };
    let DataResult::Record { row, .. } = execute(&db, &limited, NODE, get).unwrap() else {
        panic!()
    };
    let mut owned = row.entry;
    owned.owner_id = Some("u".into());
    save(&limited, owned).unwrap();
    assert_eq!((unfinished(&scope), unfinished(&limited)), (all, all - 1));
    assert!(refused(set(&limited, 2, vec![rule("chat", "act-core-ai")])));
    let mut fresh = entry(RegisterKind::Activity, &asset);
    fresh.asset_ids.clear();
    assert!(matches!(
        save(&limited, fresh),
        Err(Error::Invalid("unfinished entry"))
    ));
}

#[test]
fn retrieval_does_not_attribute_old_or_external_text_to_the_current_file() {
    use crate::project_studio::knowledge::KnowledgeHit;
    use passages::Passage;
    let (db, _) = open();
    let version = |v: &str| {
        catalog::register(
            &db,
            ORG,
            catalog::Source {
                kind: "project_file",
                namespace: "project-a",
                native_id: "doc",
                name: "doc.txt",
                owner: Some("u"),
                source_version: &digest(v.as_bytes()),
                digest: &digest(v.as_bytes()),
                manifest: &serde_json::json!({}),
            },
        )
        .unwrap()
    };
    let old = version("7");
    passages::index(&db, ORG, &old, [(9, "Treść dokumentu")].into_iter()).unwrap();
    let current = version("8");
    passages::index(&db, ORG, &current, [(9, "Nowa treść")].into_iter()).unwrap();
    let summarize = |v: &str| {
        passages::indexed_input(
            &db,
            ORG,
            "project_file",
            "project-a",
            "doc",
            &digest(v.as_bytes()),
            &[(9, "Treść dokumentu".into())],
        )
    };
    assert_eq!(summarize("7").unwrap().version_id, old.version_id);
    assert!(matches!(
        summarize("8"),
        Err(Error::Review("index_version_conflict"))
    ));
    let mut hit = KnowledgeHit {
        handle: "project:project-a".into(),
        file_id: "doc".into(),
        chunk_index: 9,
        text: "Treść dokumentu".into(),
        score: 0.9,
        author: String::new(),
        source_id: String::new(),
        source_name: String::new(),
        source_kind: String::new(),
        file_path: String::new(),
        location: String::new(),
        project_name: String::new(),
        project_id: "project-a".into(),
    };
    let reads = [Passage::selected(&hit, "Treść")].into_iter().collect();
    let results = passages::resolve(&db, ORG, &reads, vec![]).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].asset_id, current.asset_id);
    assert_eq!(results[0].version_id, old.version_id);
    assert_ne!(results[0].version_id, current.version_id);
    let slice: serde_json::Value = serde_json::from_str(&results[0].selection).unwrap();
    assert_eq!(slice["characters"], 5);
    assert_eq!(slice["sha256"], digest("Treść".as_bytes()));
    assert!(!results[0].selection.contains("Treść"));
    hit.handle = "addon:project-a".into();
    let external = Passage::whole(&hit);
    hit.handle = "project:project-a".into();
    hit.text = "Inna wersja".into();
    let reads = [external, Passage::whole(&hit)].into_iter().collect();
    let other = passages::resolve(&db, ORG, &reads, vec![]).unwrap();
    assert_eq!(other.len(), 2);
    assert_ne!(other[0].asset_id, other[1].asset_id);
    assert!(other.iter().all(|i| i.asset_id != current.asset_id));
}

#[test]
fn a_shared_version_and_the_accounts_of_the_system_are_told_apart() {
    let (db, scope) = open();
    let input = asset(&db, "invoice", "one");
    for (component, origin, model) in [
        ("project_studio", FlowOrigin::Project, "chat"),
        ("catalog.project_files", FlowOrigin::Project, "vectors"),
        ("cam-hall", FlowOrigin::Camera, "chat"),
    ] {
        let trace = jobs::Trace::resolve(
            &db,
            NODE,
            Some(ORG),
            &FlowActor::system_component(component),
            origin,
            &Default::default(),
        )
        .unwrap();
        jobs::Attempt::begin(
            &db,
            &trace,
            jobs::Evidence {
                operation_id: id(),
                parent_operation: None,
                kind: "chat".into(),
                model: model.into(),
                version: "shared".into(),
                version_source: "provider".into(),
                role: "primary".into(),
                node: NODE.into(),
                inputs: vec![input.clone()],
                personal: "no".into(),
            },
        )
        .unwrap()
        .finish("completed")
        .unwrap();
    }
    let offered = |field: &str, query: &str| {
        let action = DataAction::TaskChoices {
            field: field.into(),
            query: query.into(),
        };
        let DataResult::Choices { options } = execute(&db, &scope, NODE, action).unwrap() else {
            panic!()
        };
        options
            .into_iter()
            .map(|(id, name, ..)| (id, name))
            .collect::<Vec<_>>()
    };
    let pair = |id: &str, name: &str| (id.to_owned(), name.to_owned());
    assert_eq!(
        offered("version", ""),
        [pair("shared", "chat"), pair("shared", "vectors")]
    );
    assert_eq!(
        offered("actor", "Kamera"),
        [
            pair("system/camera", "camera"),
            pair("catalog.project_files", "project"),
            pair("system/project", "project")
        ]
    );
    let total = |filter: DataFilter| {
        let DataResult::Tasks { total, .. } =
            execute(&db, &scope, NODE, DataAction::ListTasks(filter)).unwrap()
        else {
            panic!()
        };
        total
    };
    let shared = |model: &str, actor: &str| DataFilter {
        model_id: model.into(),
        model_version: "shared".into(),
        actor_id: actor.into(),
        ..Default::default()
    };
    assert_eq!(total(shared("", "")), 3);
    assert_eq!(total(shared("vectors", "")), 1);
    assert_eq!(total(shared("", "system/project")), 1);
    assert_eq!(total(shared("vectors", "system/project")), 0);
    assert_eq!(total(shared("vectors", "catalog.project_files")), 1);
}

/// A person is one account whether they or their key called, a key of nobody is another one
/// even under the same name, and each account finds the same tasks in the list and in the file.
#[test]
fn an_account_is_one_choice_with_the_same_tasks_in_the_list_and_the_file() {
    let (db, scope) = open();
    let change = |sql: &str| db.write().unwrap().execute_batch(sql).unwrap();
    change(
        "INSERT INTO user_accounts(id,username,password_hash) VALUES ('k','Tylko klucz','x');
         INSERT INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
           SELECT org_id,'k',role_id,granted_at,granted_by FROM org_memberships WHERE user_id='u';
         INSERT INTO api_keys(uid,key_verifier,key_prefix,name,key_type,subject_id) VALUES
           ('key-u','v1','p1','Skrypt','user','u'),('key-k','v2','p2','Import','user','k'),
           ('key-s','v3','p3','Opiekun','general',NULL);",
    );
    let bound = |key: &str, user: &str| FlowActor::api_key(key, Some(user.into()));
    let part = FlowActor::system_component;
    for (actor, origin) in [
        (bound("key-u", "u"), FlowOrigin::Api),
        (FlowActor::user("u"), FlowOrigin::Chat),
        (bound("key-u", "u"), FlowOrigin::Api),
        (bound("key-k", "k"), FlowOrigin::Api),
        (FlowActor::api_key("key-s", None), FlowOrigin::Api),
        (part("catalog.project_files"), FlowOrigin::Project),
        (part("project_studio"), FlowOrigin::Project),
        (part("catalog.ml_studio"), FlowOrigin::Dashboard),
        (FlowActor::system(), FlowOrigin::Dashboard),
        (part("catalog.s3_objects"), FlowOrigin::System),
        (FlowActor::system(), FlowOrigin::System),
    ] {
        let line = jobs::Lineage::default();
        let trace = jobs::Trace::resolve(&db, NODE, Some(ORG), &actor, origin, &line).unwrap();
        let evidence = jobs::Evidence {
            operation_id: id(),
            parent_operation: None,
            kind: "chat".into(),
            model: "test".into(),
            version: "1".into(),
            version_source: "provider".into(),
            role: "primary".into(),
            node: NODE.into(),
            inputs: vec![],
            personal: "no".into(),
        };
        let attempt = jobs::Attempt::begin(&db, &trace, evidence).unwrap();
        attempt.finish("completed").unwrap();
    }
    let run = |action| execute(&db, &scope, NODE, action).unwrap();
    let offered = |query: &str| {
        let action = DataAction::TaskChoices {
            field: "actor".into(),
            query: query.into(),
        };
        let DataResult::Choices { options } = run(action) else {
            panic!()
        };
        options
    };
    // The account, whose it is and how many tasks it has.
    let expected = [
        ("k", "user", 1),
        ("key-s", "api_key", 1),
        ("u", "user", 3),
        ("catalog.ml_studio", "system", 1),
        ("system/dashboard", "system", 1),
        ("catalog.project_files", "system", 1),
        ("system/project", "system", 1),
        ("catalog.s3_objects", "system", 1),
        ("system/system", "system", 1),
    ];
    let check = || {
        let mut found: Vec<_> = offered("").into_iter().map(|o| (o.0, o.2)).collect();
        let mut wanted: Vec<_> = expected
            .map(|(id, kind, _)| (id.to_owned(), kind.to_owned()))
            .into();
        found.sort();
        wanted.sort();
        assert_eq!(found, wanted);
        for (account, kind, tasks) in expected {
            let filter = DataFilter {
                actor_id: account.into(),
                ..Default::default()
            };
            let DataResult::Tasks { rows, total, .. } = run(DataAction::ListTasks(filter.clone()))
            else {
                panic!()
            };
            assert_eq!((rows.len(), total), (tasks, tasks as u64), "{account}");
            assert!(rows.iter().all(|row| row.account_kind == kind), "{account}");
            let export = DataAction::Export {
                kind: "jobs".into(),
                filter,
            };
            let DataResult::File {
                ticket: Some(ticket),
                entries,
                ..
            } = run(export)
            else {
                panic!()
            };
            let DataResult::File { data, .. } = run(DataAction::Download { ticket }) else {
                panic!()
            };
            assert_eq!(entries, total, "{account}");
            // The file keeps what was recorded: the key a person used still shows there.
            assert!(rows.iter().all(|row| data.contains(&format!(
                r#""{}";"{}";"{}";"#,
                row.task_id, row.actor_kind, row.actor_id
            ))));
        }
    };
    check();
    // What the query finds comes before the accounts only the browser can compare with it.
    assert_eq!(offered("tylko")[0].0, "k");
    // Without the account, the call that names the key still tells it from the person.
    change("DELETE FROM user_accounts WHERE id='k'");
    check();
}

#[test]
fn classification_worker_is_audited_without_inventing_a_user_account() {
    let (db, _) = open();
    let input = asset(&db, "invoice", "one");
    let worker = "catalog.ml_studio";
    let trace = jobs::Trace::resolve(
        &db,
        NODE,
        Some(ORG),
        &FlowActor::system_component(worker),
        FlowOrigin::Dashboard,
        &Default::default(),
    )
    .unwrap();
    jobs::Attempt::begin(
        &db,
        &trace,
        jobs::Evidence {
            operation_id: id(),
            parent_operation: None,
            kind: "document_classification".into(),
            model: tentaflow_privacy::REPOSITORY.into(),
            version: tentaflow_privacy::REVISION.into(),
            version_source: "revision".into(),
            role: "privacy".into(),
            node: NODE.into(),
            inputs: vec![input.clone()],
            personal: "unknown".into(),
        },
    )
    .unwrap()
    .finish_detection("completed", Some(true))
    .unwrap();
    let decision = tentaflow_protocol::compliance::AssetAssessment {
        assessment_id: id(),
        version_id: input.version_id.clone(),
        status: "detected".into(),
        categories: vec!["PERSON_NAME".to_owned()],
        reason: "full_text".into(),
        detector: Some(tentaflow_privacy::REVISION.into()),
        task_id: Some(trace.task_id.clone()),
        actor_id: trace.actor_id,
        created_at: now(),
    };
    commit(&db, |tx| {
        catalog::assess(tx, ORG, &input, decision, trace.actor_user_id.as_deref())
    })
    .unwrap();
    let conn = db.read().unwrap();
    let jobs:i64=conn.query_row(
        "SELECT count(*) FROM ml_jobs j JOIN data_assessments a ON a.org_id=j.org_id AND a.task_id=j.task_id
         WHERE j.org_id=?1 AND j.actor_id=?2 AND a.actor_id=?2 AND j.personal='yes' AND a.status='detected'",
        params![ORG,worker],|r|r.get(0)).unwrap();
    assert_eq!(jobs, 1);
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM __tentaflow_core_sync_captures WHERE actor_user_id=?1",
            params![worker],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn data_handed_straight_to_a_model_is_versioned_by_content_order_and_boundaries() {
    use crate::api::openai::types::EmbeddingRequest;
    use crate::compliance::privacy::inspection::Finding;
    use crate::services::runtime::protection::Payload;
    use jobs::{Lineage, Trace};
    use material::{Handed, Kind, Part};
    use serde_json::json;
    let (db, scope) = open();
    let own = Lineage::default();
    let actor = FlowActor::user("u");
    let trace = Trace::resolve(&db, NODE, Some(ORG), &actor, FlowOrigin::Api, &own).unwrap();
    let hand =
        |line: &Lineage, parts: Vec<Part<'_>>| material::bind(&db, &trace, line, parts).unwrap();
    let embed = |line: &Lineage, input: Value| {
        let request: EmbeddingRequest =
            serde_json::from_value(json!({"model": "m", "input": input})).unwrap();
        hand(line, request.material(line.texts))
    };
    let version = |set: &[Handed]| set[0].input.version_id.clone();

    let first = embed(&own, json!(["Anna Kowalska", "Umowa"]));
    for other in [
        json!(["Umowa", "Anna Kowalska"]),
        json!(["Anna Kowalsk", "aUmowa"]),
        json!(["Anna KowalskaUmowa"]),
        json!(["Anna Kowalska", "Umowy"]),
    ] {
        assert_ne!(version(&embed(&own, other)), version(&first));
    }
    let again = embed(&own, json!(["Anna Kowalska", "Umowa"]));
    assert_eq!(version(&again), version(&first));
    assert!(embed(&own, json!("Kto podpisał umowę?")).is_empty());

    // A version tells its count and size, and no other source is taken for such a set.
    let get = DataAction::GetAsset {
        asset_id: first[0].input.asset_id.clone(),
        version_id: version(&first),
        offset: 0,
    };
    let DataResult::Asset { versions, .. } = execute(&db, &scope, NODE, get).unwrap() else {
        panic!()
    };
    let told = versions[0].extent.as_ref().unwrap();
    assert_eq!((told.elements, told.bytes), (2, 18));
    assert_eq!(material::extent(r#"["csv",2,18]"#), None);

    // What has a source of its own is not registered again, and what is left keeps its place.
    let mut sourced = Lineage {
        quoted: [digest("Anna Kowalska".as_bytes())].into(),
        ..Default::default()
    };
    let rest = embed(&sourced, json!(["Anna Kowalska", "Nowy dokument"]));
    sourced.inputs.push(first[0].input.clone());
    let answer = hand(
        &sourced,
        vec![Part::text("Umowa"), Part::answer("Wynik".into())],
    );
    assert_eq!(answer.len(), 1);
    let image = hand(&own, vec![Part::file(Kind::Image, &b"PNG"[..])]);

    let decided = |input: &TaskInput| -> (String, String, String) {
        db.read()
            .unwrap()
            .query_row(
                "SELECT status,reason,categories FROM data_assessments WHERE assessment_id=?1",
                [input.assessment_id.as_ref().unwrap()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
    };
    let check = |set: &[Handed], outcome: Result<()>| {
        let named = Finding {
            categories: ["PERSON_NAME".to_owned()].into(),
            ..Default::default()
        };
        let found = [(Kind::Text, vec![named, Finding::default()])].into();
        decided(&material::assess(&db, &trace, set, found, &outcome).unwrap()[0])
    };
    assert_eq!(decided(&image[0].input).0, "unreadable");
    assert_eq!(check(&first, Err(Error::Unavailable)).0, "failed");
    let detected = check(&first, Ok(()));
    assert_eq!(detected.0, "detected");
    assert_eq!(detected.1, "material_scanned");
    assert!(detected.2.contains("PERSON_NAME"));
    assert_eq!(check(&first, Err(Error::Unavailable)), detected);
    assert_eq!(check(&answer, Err(Error::Review("secret"))).0, "partial");
    assert_eq!(check(&rest, Ok(())).0, "not_detected");

    let (assets, stored): (i64, String) = db
        .read()
        .unwrap()
        .query_row(
            "SELECT (SELECT count(*) FROM data_assets),
                    (SELECT group_concat(name) FROM data_assets)
                    || (SELECT group_concat(manifest) FROM data_versions)
                    || (SELECT group_concat(body) FROM compliance_changes)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(assets, 3);
    for private in ["Kowalska", "Umowa", "Nowy dokument", &digest(b"Umowa")] {
        assert!(!stored.contains(private));
    }
}

#[test]
fn every_attached_file_is_known_by_its_content_whoever_sends_it() {
    use crate::compliance::privacy::inspection::Finding;
    use attachments::Attachments;
    use jobs::{Attempt, Evidence, Lineage, Trace};
    use material::Kind;
    use tentaflow_protocol::ChatAttachment;

    let (db, _) = open();
    {
        let conn = db.write().unwrap();
        conn.execute_batch(
            "INSERT INTO organizations(org_id,name,slug,status,created_at)
               VALUES ('org-two','Druga','druga','active','2026-01-01T00:00:00Z');
             INSERT INTO user_accounts(id,username,password_hash) VALUES ('v','Druga osoba','x');",
        )
        .unwrap();
        for org in [ORG, "org-two"] {
            conn.execute(
                "INSERT INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
                 SELECT ?1,'v',role_id,?2,'test' FROM roles WHERE name='dpo'",
                params![org, now()],
            )
            .unwrap();
        }
    }
    let trace = |org: &str, user: &str| {
        let actor = FlowActor::user(user);
        let line = Lineage::default();
        Trace::resolve(&db, NODE, Some(org), &actor, FlowOrigin::Chat, &line).unwrap()
    };
    let file = |name: &str, content: &str| ChatAttachment {
        name: name.into(),
        content: content.into(),
    };
    let clients = "imię i nazwisko;PESEL\nJan Kowalski;44051401359\n".repeat(4);
    let plan = file("notatki.md", "Plan prac");

    let mine = trace(ORG, "u");
    let sent = [file("Jan Kowalski.csv", &clients), plan];
    let (text, mut known) = Attachments::compose("porównaj", &sent).unwrap();
    let handed = material::attached(&db, &mine, &known.held(&[&text])).unwrap();
    let [table, notes] = handed.as_slice() else {
        panic!()
    };
    assert_ne!(table.input.asset_id, notes.input.asset_id);

    // A call is given only the files that its request still holds, and a part as a part.
    let used = |known: &Attachments, text: &str| {
        let handed = material::attached(&db, &mine, &known.held(&[text])).unwrap();
        handed.into_iter().map(|set| set.input).collect::<Vec<_>>()
    };
    assert!(used(&known, "a co z tym planem?").is_empty());
    assert_eq!(
        used(&known, &text),
        [table.input.clone(), notes.input.clone()]
    );
    let head = known.head(&text, 60);
    let [part]: [TaskInput; 1] = used(&known, &head).try_into().unwrap();
    assert_eq!(part.version_id, table.input.version_id);
    assert!(part.selection.contains("file_part"));

    // The same file from a colleague, under a name of theirs, is the same entry. Another
    // organization has one of its own.
    let colleague = [trace(ORG, "v"), trace("org-two", "v")].map(|trace| {
        let (text, known) =
            Attachments::compose("sprawdź", &[file("kopia.txt", &clients)]).unwrap();
        let mut handed = material::attached(&db, &trace, &known.held(&[text])).unwrap();
        (trace, handed.remove(0).input)
    });
    assert_eq!(colleague[0].1, table.input);
    assert_ne!(colleague[1].1.asset_id, table.input.asset_id);
    for (trace, input) in [(&mine, &table.input), (&colleague[0].0, &colleague[0].1)] {
        let evidence = Evidence {
            operation_id: id(),
            parent_operation: None,
            kind: "chat".into(),
            model: "test".into(),
            version: "1".into(),
            version_source: "provider".into(),
            role: "primary".into(),
            node: NODE.into(),
            inputs: vec![input.clone()],
            personal: "yes".into(),
        };
        let attempt = Attempt::begin(&db, trace, evidence).unwrap();
        attempt.finish("completed").unwrap();
    }

    // Every file gets the answer that the reading of that very file gave.
    let judge = |found: Vec<Finding>, outcome: Result<()>| {
        let found = [(Kind::File, found)].into();
        let judged = material::assess(&db, &mine, &handed, found, &outcome).unwrap();
        let conn = db.read().unwrap();
        let status = |input: &TaskInput| -> String {
            conn.query_row(
                "SELECT status FROM data_assessments WHERE assessment_id=?1",
                [input.assessment_id.as_ref().unwrap()],
                |r| r.get(0),
            )
            .unwrap()
        };
        judged.iter().map(status).collect::<Vec<_>>()
    };
    let named = || Finding {
        categories: ["PERSON_NAME".to_owned()].into(),
        whole: true,
        ..Default::default()
    };
    let clean = || Finding {
        whole: true,
        ..Default::default()
    };
    let nothing = Finding::default;
    assert_eq!(judge(vec![], Err(Error::Unavailable)), ["failed", "failed"]);
    let stopped = || Err(Error::Review("secret"));
    assert_eq!(
        judge(vec![named(), nothing()], stopped()),
        ["detected", "partial"]
    );
    assert_eq!(
        judge(vec![nothing(), clean()], stopped()),
        ["detected", "not_detected"]
    );

    let conn = db.read().unwrap();
    let read = |sql: &str| -> String { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        read(
            "SELECT group_concat(name,'|') FROM
             (SELECT name FROM data_assets WHERE org_id='org-default' AND kind='chat_file' ORDER BY name)"
        ),
        format!("Plik z czatu · CSV · {} B|Plik z czatu · MD · 9 B", clients.len())
    );
    let initiators: i64 = conn
        .query_row(
            "SELECT count(DISTINCT j.actor_id) FROM ml_job_inputs i
             JOIN ml_jobs j ON j.org_id=i.org_id AND j.task_id=i.task_id WHERE i.asset_id=?1",
            [&table.input.asset_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(initiators, 2);
    let stored = read("SELECT group_concat(name) FROM data_assets")
        + &read("SELECT group_concat(manifest) FROM data_versions")
        + &read("SELECT group_concat(body) FROM compliance_changes");
    for private in [
        "Kowalski",
        "44051401359",
        "notatki",
        "kopia",
        &digest(b"Plan prac"),
    ] {
        assert!(!stored.contains(private), "{private}");
    }
}

#[test]
fn a_page_sent_to_a_model_is_tied_to_the_document_it_was_rendered_from() {
    use jobs::{Lineage, Trace};
    use material::{Kind, Original, Part};
    const PDF: &str = "%PDF scan";
    let (db, _) = open();
    let actor = FlowActor::user("u");
    let mut line = Lineage::default();
    let trace = Trace::resolve(&db, NODE, Some(ORG), &actor, FlowOrigin::Api, &line).unwrap();
    let original = Arc::new(Original::of(PDF.as_bytes()));
    line.pages.add(&original, 0, digest(b"first"));
    line.pages.add(&original, 1, digest(b"second"));
    let picture = |data: &'static [u8]| {
        let mut part = Part::file(Kind::Image, data);
        part.as_page();
        part
    };
    let hand = |line: &Lineage, parts: Vec<Part<'static>>| {
        let set = material::bind(&db, &trace, line, parts).unwrap();
        let used = material::assess(&db, &trace, &set, Default::default(), &Ok(())).unwrap();
        (set, used)
    };

    // With no source of its own, the document is registered once and as itself.
    let whole = Part::file(Kind::Page, PDF.as_bytes());
    let (_, whole) = hand(&Lineage::default(), vec![whole]);
    let (_, read) = hand(
        &line,
        vec![picture(b"first"), picture(b"second"), picture(b"first")],
    );
    assert_eq!(read.len(), 2);
    for (input, (number, data)) in read.iter().zip([(1, &b"first"[..]), (2, &b"second"[..])]) {
        assert_eq!(input.version_id, whole[0].version_id);
        assert_eq!(
            serde_json::from_str::<Value>(&input.selection).unwrap(),
            serde_json::json!({"kind": "page", "page": number, "sha256": digest(data)})
        );
    }

    // Given the file, the work read a page of that version, and never of another file.
    let other = asset(&db, "other.pdf", "%PDF other");
    let file = asset(&db, "scan.pdf", PDF);
    line.inputs = vec![other.clone(), file.clone()];
    let (set, used) = hand(&line, vec![picture(b"second"), picture(b"unknown")]);
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].version_id, file.version_id);
    assert!(set[0].is_page_of(&file) && !set[0].is_page_of(&other));
    line.inputs.pop();
    assert!(hand(&line, vec![picture(b"second")]).1.is_empty());
}

#[test]
fn the_work_itself_names_the_purpose_of_a_task_on_every_node() {
    use tentaflow_protocol::compliance::PurposeDefault;
    let (db, _) = open();
    db.write().unwrap().execute("UPDATE org_memberships SET role_id=(SELECT role_id FROM roles WHERE name='org_admin') WHERE user_id='u'",[]).unwrap();
    let scope = resolve_org_context(&db, "u", Some(ORG)).unwrap();
    let run = |action| execute(&db, &scope, NODE, action).unwrap();
    let rule = |operation: &str, reference: &str| PurposeDefault {
        origin: "chat".into(),
        operation: operation.into(),
        purpose: format!("Cel {operation}"),
        activity_id: None,
        external_ref: Some(reference.into()),
    };
    run(DataAction::SetPolicy {
        revision: 0,
        enforcement: "local".into(),
        models: vec![],
        releases: vec![],
        purposes: vec![
            rule("pseudonymize", "RCP/1"),
            rule("chat", "RCP/2"),
            rule("image.generate", "RCP/3"),
        ],
    });
    let call = |trace: &jobs::Trace, kind: &str| {
        jobs::Attempt::begin(
            &db,
            trace,
            jobs::Evidence {
                operation_id: kind.into(),
                parent_operation: None,
                kind: kind.into(),
                model: "test".into(),
                version: "1".into(),
                version_source: "provider".into(),
                role: "primary".into(),
                node: NODE.into(),
                inputs: vec![],
                personal: "yes".into(),
            },
        )
        .unwrap()
        .finish("completed")
        .unwrap();
    };
    let work = |kinds: &[&str]| {
        let trace = jobs::Trace::resolve(
            &db,
            NODE,
            Some(ORG),
            &FlowActor::user("u"),
            FlowOrigin::Chat,
            &Default::default(),
        )
        .unwrap();
        kinds.iter().for_each(|kind| call(&trace, kind));
        trace
    };
    let answer = work(&["pseudonymize", "privacy.input", "chat", "privacy.output"]);
    let block = work(&["pseudonymize"]);
    let disputed = work(&["chat", "image.generate"]);
    let corrected = work(&["pseudonymize", "chat"]);
    run(DataAction::UpdateTask {
        task_id: corrected.task_id.clone(),
        revision: 0,
        shown: opened(&db, &scope, &corrected),
        privacy: TaskPrivacy {
            personal: "yes".into(),
            purpose: "Reklamacja".into(),
            activity_id: None,
            external_ref: Some("RCP/9".into()),
        },
        reason: String::new(),
    });
    call(&corrected, "image.generate");

    type Settled = (String, String, String, Option<String>, Option<i64>);
    let settled = |db: &DbPool| {
        let conn = db.read().unwrap();
        let mut statement = conn
            .prepare(
                "SELECT task_id,operation,purpose,external_ref,purpose_revision
                 FROM ml_jobs ORDER BY task_id",
            )
            .unwrap();
        let rows: Vec<Settled> = statement
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows
    };
    let expect =
        |trace: &jobs::Trace, operation: &str, purpose: &str, reference: Option<&str>, revision| {
            (
                trace.task_id.clone(),
                operation.to_owned(),
                purpose.to_owned(),
                reference.map(str::to_owned),
                revision,
            )
        };
    let expected = [
        expect(&answer, "chat", "Cel chat", Some("RCP/2"), Some(1)),
        expect(
            &block,
            "pseudonymize",
            "Cel pseudonymize",
            Some("RCP/1"),
            Some(1),
        ),
        expect(&disputed, "chat", "", None, Some(0)),
        expect(&corrected, "chat", "Reklamacja", Some("RCP/9"), None),
    ];
    assert_eq!(settled(&db), expected);
    let DataResult::Tasks { rows, .. } = run(DataAction::ListTasks(DataFilter {
        missing: true,
        ..Default::default()
    })) else {
        panic!()
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_id, disputed.task_id);

    let changes = db
        .read()
        .unwrap()
        .prepare("SELECT change_id,body FROM compliance_changes ORDER BY change_id DESC")
        .unwrap()
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let (replica, _) = open();
    for (key, body) in &changes {
        commit(&replica, |tx| replication::receive(tx, ORG, key, body)).unwrap();
    }
    assert!(!replication::incomplete(&replica.read().unwrap(), ORG).unwrap());
    assert_eq!(settled(&replica), expected);
}

/// A document was read while its detector was still at work, and its task was left undecided for
/// good. What is learnt of the version a call was given marks the task, whichever came first on a
/// node, and takes nothing back from a person.
#[test]
fn a_later_assessment_of_the_used_version_marks_its_task_on_every_node() {
    use tentaflow_protocol::compliance::PurposeDefault;
    let (db, _) = open();
    db.write().unwrap().execute("UPDATE org_memberships SET role_id=(SELECT role_id FROM roles WHERE name='org_admin') WHERE user_id='u'",[]).unwrap();
    let scope = resolve_org_context(&db, "u", Some(ORG)).unwrap();
    let run = |action| execute(&db, &scope, NODE, action).unwrap();
    let begin = |trace: &jobs::Trace, kind: &str, inputs: Vec<TaskInput>| {
        let evidence = jobs::Evidence {
            operation_id: kind.into(),
            parent_operation: None,
            kind: kind.into(),
            model: "test".into(),
            version: "1".into(),
            version_source: "provider".into(),
            role: "primary".into(),
            node: NODE.into(),
            inputs,
            personal: "no".into(),
        };
        jobs::Attempt::begin(&db, trace, evidence).unwrap()
    };
    let read = |input: &TaskInput, status: &str| {
        let actor = FlowActor::user("u");
        let line = Default::default();
        let trace =
            jobs::Trace::resolve(&db, NODE, Some(ORG), &actor, FlowOrigin::Chat, &line).unwrap();
        begin(&trace, "document.parse", vec![input.clone()])
            .finish(status)
            .unwrap();
        trace
    };
    let edit = |trace: &jobs::Trace, personal: &str, purpose: &str| {
        run(DataAction::UpdateTask {
            task_id: trace.task_id.clone(),
            revision: 0,
            shown: opened(&db, &scope, trace),
            privacy: TaskPrivacy {
                personal: personal.into(),
                purpose: purpose.into(),
                activity_id: None,
                external_ref: Some("RCP/1".into()),
            },
            reason: "Sprawdzono".into(),
        });
    };

    let used = asset(&db, "scan", "1");
    let failed = read(&used, "failed");
    let done = read(&used, "completed");
    let described = read(&used, "completed");
    edit(&described, "unknown", "Reklamacja");
    let decided = read(&used, "completed");
    edit(&decided, "no", "Reklamacja");
    let newer = read(&asset(&db, "scan", "2"), "completed");
    let clean = asset(&db, "form", "1");
    let corrected = read(&assess(&db, &clean, "not_detected", &[]), "completed");
    let blank = asset(&db, "blank", "1");
    let overturned = read(&assess(&db, &blank, "excluded", &[]), "completed");
    let known = asset(&db, "form", "2");
    assess(&db, &known, "detected", &[EMAIL]);
    let excluded = read(&assess(&db, &known, "excluded", &[EMAIL]), "completed");
    // The detector of a node cut off from the others had not heard of the decision of a person.
    let confirmed = asset(&db, "letter", "1");
    assess(&db, &confirmed, "confirmed", &[]);
    let unaware = arrives(&db, &confirmed, "not_detected", &[], &now());
    let apart = read(&unaware, "completed");
    run(DataAction::SetPolicy {
        revision: 0,
        enforcement: "local".into(),
        models: vec![],
        releases: vec![],
        purposes: vec![PurposeDefault {
            origin: "chat".into(),
            operation: "document.parse".into(),
            purpose: "Digitalizacja".into(),
            activity_id: None,
            external_ref: Some("RCP/2".into()),
        }],
    });

    assess(&db, &used, "detected", &[EMAIL]);
    assess(&db, &clean, "confirmed", &[]);
    // Found before the exclusion on a node that could not say so in time.
    arrives(
        &db,
        &blank,
        "detected",
        &[EMAIL],
        "2020-01-01T00:00:00.000000Z",
    );
    arrives(&db, &known, "detected", &[EMAIL], &now());
    // Its data was chosen before the assessment and the call recorded after it.
    let ready = read(&used, "completed");
    begin(&done, "privacy.output", vec![])
        .finish_detection("completed", Some(false))
        .unwrap();

    type Mark = (String, String, String, String);
    let marks = |db: &DbPool| -> Vec<Mark> {
        let conn = db.read().unwrap();
        let mut statement = conn
            .prepare(
                "SELECT task_id,personal,personal_source,purpose FROM ml_jobs ORDER BY task_id",
            )
            .unwrap();
        let rows = statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows
    };
    let mut expected: Vec<Mark> = [
        (&failed, "yes", "metadata", ""),
        (&done, "yes", "metadata", ""),
        (&described, "yes", "metadata", "Reklamacja"),
        (&decided, "no", "manual", "Reklamacja"),
        (&newer, "unknown", "metadata", ""),
        (&corrected, "yes", "metadata", ""),
        (&overturned, "yes", "metadata", ""),
        (&excluded, "no", "metadata", ""),
        (&apart, "yes", "metadata", ""),
        (&ready, "yes", "metadata", "Digitalizacja"),
    ]
    .map(|(trace, personal, source, purpose)| -> Mark {
        let task = trace.task_id.clone();
        (task, personal.into(), source.into(), purpose.into())
    })
    .into();
    expected.sort();
    assert_eq!(marks(&db), expected);

    let gaps = DataFilter {
        missing: true,
        ..Default::default()
    };
    let DataResult::Tasks { rows, .. } = run(DataAction::ListTasks(gaps.clone())) else {
        panic!()
    };
    let mut listed: Vec<_> = rows.into_iter().map(|row| row.task_id).collect();
    listed.sort();
    let mut incomplete =
        [&failed, &done, &corrected, &overturned, &apart].map(|trace| trace.task_id.clone());
    incomplete.sort();
    assert_eq!(listed, incomplete);

    // The call still shows what it knew, and the change of the mark is told apart from an edit.
    let detail = |trace: &jobs::Trace| {
        let task_id = trace.task_id.clone();
        match run(DataAction::GetTask { task_id, offset: 0 }) {
            DataResult::Task {
                attempts, history, ..
            } => (attempts, history),
            _ => panic!(),
        }
    };
    let (attempts, history) = detail(&failed);
    assert_eq!(attempts[0].inputs, [used.clone()]);
    assert_eq!(used.assessment_id, None);
    assert_eq!((history.len(), history[0].revision), (1, 0));
    let change = &history[0].fields[0];
    assert_eq!((&*change.before, &*change.after), ("unknown", "yes"));
    let (_, history_of_edited) = detail(&described);
    let numbers = history_of_edited.iter().map(|change| change.revision);
    assert_eq!(numbers.collect::<Vec<_>>(), [0, 1]);
    assert_eq!(detail(&decided).1.len(), 1);
    let known: i64 = db
        .read()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM ml_job_attempts WHERE personal='yes'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(known, 0);

    let DataResult::File {
        ticket: Some(ticket),
        entries: 5,
        ..
    } = run(DataAction::Export {
        kind: "jobs".into(),
        filter: gaps,
    })
    else {
        panic!()
    };
    let DataResult::File { data, .. } = run(DataAction::Download { ticket }) else {
        panic!()
    };
    let line = data.lines().find(|line| line.contains(&failed.task_id));
    assert!(line
        .unwrap()
        .ends_with(&format!("\"{}\"", history[0].changed_at)));

    // Another node may hold the assessments before it hears of the calls.
    let mut changes = db
        .read()
        .unwrap()
        .prepare("SELECT change_id,body FROM compliance_changes ORDER BY change_id")
        .unwrap()
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let about_data = |body: &str| body.starts_with("{\"Asse");
    changes.sort_by_key(|(_, body)| !about_data(body));
    assert!(about_data(&changes[0].1) && !about_data(&changes.last().unwrap().1));
    let (replica, _) = open();
    for (key, body) in &changes {
        commit(&replica, |tx| replication::receive(tx, ORG, key, body)).unwrap();
    }
    assert!(!replication::incomplete(&replica.read().unwrap(), ORG).unwrap());
    assert_eq!(marks(&replica), expected);

    // Tasks stored before marks followed assessments get theirs at the next start.
    db.write()
        .unwrap()
        .execute(
            "UPDATE ml_jobs SET personal='unknown' WHERE personal='yes'",
            [],
        )
        .unwrap();
    assert_eq!(jobs::recover(&db, NODE).unwrap(), 0);
    assert_eq!(marks(&db), expected);
}

/// Nodes that cannot hear each other assess one version at the same time. Whatever the order in
/// which they learn of it later, they show the same assessment, and one that only a person made is
/// replaced by nothing but another person or a finding that person had not seen.
#[test]
fn every_node_and_every_list_chooses_the_same_assessment_of_a_version() {
    let (db, scope) = open();
    let person = "PERSON_NAME";
    let rows: [(&str, &[&str], &str, &str); 10] = [
        ("detected", &[EMAIL], "2030-01-09", "detected"),
        ("not_detected", &[], "2030-01-10", "not_detected"),
        ("excluded", &[EMAIL], "2030-01-11", "excluded"),
        ("failed", &[], "2030-01-12", "excluded"),
        ("detected", &[EMAIL], "2030-01-13", "excluded"),
        ("detected", &[EMAIL, person], "2030-01-08", "detected"),
        ("not_detected", &[], "2030-01-14", "detected"),
        ("confirmed", &[], "2030-01-15", "confirmed"),
        ("not_detected", &[], "2030-01-16", "confirmed"),
        ("excluded", &[EMAIL, person], "2030-01-17", "excluded"),
    ];
    let read = |input: &TaskInput| {
        let by_id = DataFilter {
            asset_id: input.asset_id.clone(),
            ..Default::default()
        };
        let list = execute(&db, &scope, NODE, DataAction::ListAssets(by_id)).unwrap();
        let get = DataAction::GetAsset {
            asset_id: input.asset_id.clone(),
            version_id: String::new(),
            offset: 0,
        };
        let detail = execute(&db, &scope, NODE, get).unwrap();
        let (DataResult::Assets { rows, .. }, DataResult::Asset { versions, .. }) = (list, detail)
        else {
            panic!()
        };
        let conn = db.read().unwrap();
        let chosen = catalog::input(&conn, ORG, &input.asset_id, &input.version_id, "").unwrap();
        let history = versions[0].assessments.clone();
        assert_eq!(
            chosen.assessment_id.as_ref(),
            Some(&history[0].assessment_id)
        );
        assert_eq!(rows[0].status, history[0].status);
        (rows[0].clone(), history)
    };
    for count in 1..=rows.len() {
        let expected = rows[count - 1].3;
        for turn in 0..count {
            let input = asset(&db, &format!("{count}-{turn}"), "1");
            let mut known = rows[..count].to_vec();
            known.rotate_left(turn);
            for (status, categories, day, _) in known.into_iter().rev() {
                arrives(
                    &db,
                    &input,
                    status,
                    categories,
                    &format!("{day}T00:00:00.000000Z"),
                );
            }
            let (row, history) = read(&input);
            assert_eq!(
                (history.len(), &*row.status),
                (count, expected),
                "{count}-{turn}"
            );
            assert_eq!(row.categories.is_empty(), expected != "detected");
        }
    }

    // Here a person has confirmed, and no check of the same bytes adds anything to that.
    let input = asset(&db, "8-0", "1");
    let checks: [(&str, &[&str]); 3] = [
        ("not_detected", &[]),
        ("failed", &[]),
        ("detected", &["IBAN"]),
    ];
    for (status, categories) in checks {
        assess(&db, &input, status, categories);
    }
    let (row, history) = read(&input);
    assert_eq!((&*row.status, history.len()), ("confirmed", 8));

    // An exclusion covers what its author saw. It counts although this clock is years behind.
    let exclude = |shown: &[&str]| {
        let review = DataAction::ReviewAsset {
            asset_id: input.asset_id.clone(),
            version_id: input.version_id.clone(),
            assessment_id: history[0].assessment_id.clone(),
            shown: shown.iter().map(|&category| category.into()).collect(),
            personal: false,
            reason: "Dane fikcyjne".into(),
        };
        execute(&db, &scope, NODE, review)
    };
    assert!(matches!(exclude(&[EMAIL]), Err(Error::Conflict)));
    exclude(&[person, EMAIL]).unwrap();
    assess(&db, &input, "detected", &[person]);
    let (row, history) = read(&input);
    assert_eq!((&*row.status, history.len()), ("excluded", 9));
    assert_eq!(history[0].categories, [EMAIL, person]);
    // Another detector finds something new. That is asked of a person once, not after every check.
    for _ in 0..2 {
        assess(&db, &input, "detected", &["IBAN", person]);
        let (row, history) = read(&input);
        assert_eq!((&*row.status, history.len()), ("detected", 10));
    }
}

/// A mark raised by the evidence of a task leaves its revision alone, so a form opened earlier
/// could take the mark back unseen. It is refused whatever the rights and the reason, and the same
/// choice stands once it is made over the mark as it is now.
#[test]
fn a_form_opened_before_its_mark_was_raised_is_refused() {
    let (db, _) = open();
    db.write().unwrap().execute("UPDATE org_memberships SET role_id=(SELECT role_id FROM roles WHERE name='org_admin') WHERE user_id='u'",[]).unwrap();
    let scope = resolve_org_context(&db, "u", Some(ORG)).unwrap();
    let used = asset(&db, "scan", "1");
    let actor = FlowActor::user("u");
    let line = Default::default();
    let trace =
        jobs::Trace::resolve(&db, NODE, Some(ORG), &actor, FlowOrigin::Chat, &line).unwrap();
    let evidence = jobs::Evidence {
        operation_id: "read".into(),
        parent_operation: None,
        kind: "document.parse".into(),
        model: "test".into(),
        version: "1".into(),
        version_source: "provider".into(),
        role: "primary".into(),
        node: NODE.into(),
        inputs: vec![used.clone()],
        personal: "no".into(),
    };
    let attempt = jobs::Attempt::begin(&db, &trace, evidence).unwrap();
    attempt.finish("completed").unwrap();
    let save = |shown: &TaskPrivacy, personal: &str| {
        let privacy = TaskPrivacy {
            personal: personal.into(),
            purpose: "Digitalizacja".into(),
            activity_id: None,
            external_ref: Some("RCP/1".into()),
        };
        let update = DataAction::UpdateTask {
            task_id: trace.task_id.clone(),
            revision: 0,
            shown: shown.clone(),
            privacy,
            reason: "Sprawdzono".into(),
        };
        execute(&db, &scope, NODE, update)
    };

    let form = opened(&db, &scope, &trace);
    assert_eq!(form.personal, "unknown");
    assess(&db, &used, "detected", &[EMAIL]);
    let current = opened(&db, &scope, &trace);
    assert_eq!(current.personal, "yes");
    for personal in ["unknown", "no"] {
        assert!(matches!(save(&form, personal), Err(Error::Conflict)));
    }
    assert_eq!(opened(&db, &scope, &trace), current);

    assert!(matches!(
        save(&current, "no"),
        Ok(DataResult::Saved { revision: 1, .. })
    ));
    assert_eq!(opened(&db, &scope, &trace).personal, "no");
}

/// A call names the addon that made it beside the account it is made for, and never instead of
/// it. Only what nobody asked for is the work of the addon or of the schedule.
#[test]
fn the_performer_of_a_call_stands_beside_its_initiator() {
    use crate::addon::AddonCallProvenance;
    const ADDON: &str = "notes-7f3a";
    let (db, scope) = open();
    db.write()
        .unwrap()
        .execute_batch(
            "INSERT INTO addons(addon_id,name,display_name,version) VALUES ('notes-7f3a','notes','Notatki','1');",
        )
        .unwrap();
    let call = |provenance: AddonCallProvenance| {
        let mut line = jobs::Lineage::default();
        provenance.caller(ADDON).mark(&mut line);
        let actor = provenance.actor_for(ADDON);
        let trace =
            jobs::Trace::resolve(&db, NODE, Some(ORG), &actor, provenance.origin, &line).unwrap();
        jobs::Attempt::begin(
            &db,
            &trace,
            jobs::Evidence {
                operation_id: "generate".into(),
                parent_operation: None,
                kind: "chat".into(),
                model: "test".into(),
                version: "1".into(),
                version_source: "provider".into(),
                role: "primary".into(),
                node: NODE.into(),
                inputs: vec![],
                personal: "no".into(),
            },
        )
        .unwrap()
        .finish("completed")
        .unwrap();
        trace.task_id
    };
    let job = |id: &str, behalf: fn(String) -> jobs::Behalf| {
        call(AddonCallProvenance::scheduler(id).working_for(Some(behalf("u".into()))))
    };
    let asked = call(AddonCallProvenance::addon().on_behalf_of(Some("u")));
    let tasks = [
        (&asked, "user", "u", "Opiekun"),
        (&job("job-2", jobs::Behalf::Request), "user", "u", "Opiekun"),
        (
            &call(AddonCallProvenance::addon()),
            "addon",
            ADDON,
            "Notatki",
        ),
        (
            &job("job-1", jobs::Behalf::Schedule),
            "system",
            "job-1",
            "job-1",
        ),
    ];
    let shown = |db: &DbPool, scope: &OrgContext, task: &str| {
        let action = DataAction::GetTask {
            task_id: task.into(),
            offset: 0,
        };
        let DataResult::Task { row, attempts, .. } = execute(db, scope, NODE, action).unwrap()
        else {
            panic!()
        };
        let by = attempts[0]
            .performer
            .clone()
            .map(|p| (p.kind, p.id, p.name));
        ((row.actor_kind, row.actor_id, row.actor_name), by)
    };
    let of = |kind: &str, id: &str, name: &str| (kind.to_owned(), id.to_owned(), name.to_owned());
    for (task, kind, id, name) in tasks {
        let expected = (of(kind, id, name), Some(of("addon", ADDON, "Notatki")));
        assert_eq!(shown(&db, &scope, task), expected);
    }

    // The other node does not have the addon. A change from before performers were recorded
    // says nothing about one, and nothing is made up for it.
    let (replica, reader) = open();
    let changes = db
        .read()
        .unwrap()
        .prepare("SELECT change_id,body FROM compliance_changes ORDER BY change_id")
        .unwrap()
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    for (key, body) in &changes {
        let mut body: serde_json::Value = serde_json::from_str(body).unwrap();
        let prepared = body.pointer_mut("/Job/Prepare/trace");
        if let Some(trace) = prepared.filter(|trace| trace["task_id"] == asked.as_str()) {
            assert!(trace.as_object_mut().unwrap().remove("performer").is_some());
        }
        commit(&replica, |tx| {
            replication::receive(tx, ORG, key, &body.to_string())
        })
        .unwrap();
    }
    assert_eq!(
        shown(&replica, &reader, &asked),
        (of("user", "u", "Opiekun"), None)
    );
    for (task, kind, id, name) in &tasks[1..] {
        let expected = (of(kind, id, name), Some(of("addon", ADDON, "Notatki")));
        assert_eq!(shown(&replica, &reader, task), expected);
    }

    let run = |action| execute(&replica, &reader, NODE, action).unwrap();
    let DataResult::File {
        ticket: Some(ticket),
        rows: 4,
        ..
    } = run(DataAction::Export {
        kind: "jobs".into(),
        filter: Default::default(),
    })
    else {
        panic!()
    };
    let DataResult::File { data, .. } = run(DataAction::Download { ticket }) else {
        panic!()
    };
    let line = |of: &str| data.lines().find(|line| line.contains(of)).unwrap();
    assert!(line("performer_kind").ends_with(
        r#""node_id";"performer_kind";"performer_id";"performer_name";"personal_assessed_at""#
    ));
    assert!(line(&asked).ends_with(r#""node-one";"";"";"";"""#));
    assert!(line("job-1").ends_with(r#""node-one";"addon";"notes-7f3a";"Notatki";"""#));
}

/// A person who is not, or no longer, an active member is refused before the model, whatever
/// started the addon under their account. The refusal leaves no task behind, least of all one of
/// the addon or of the schedule.
#[tokio::test]
async fn an_addon_reaches_no_model_for_someone_outside_the_organization() {
    use crate::addon::AddonCallProvenance;
    use crate::services::runtime::protection::{prepare_external, ServiceInput};
    use crate::services::runtime::{ExecutionContext, ExecutorError};
    let (db, _) = open();
    let change = |sql: &str| db.write().unwrap().execute_batch(sql).unwrap();
    change(
        "INSERT INTO settings(key,value) VALUES ('sync_local_node_id','node-one');
         INSERT INTO user_accounts(id,username,password_hash) VALUES ('stranger','Obcy','x');",
    );
    let call = |provenance: AddonCallProvenance| {
        let actor = provenance.actor_for("notes");
        let mut ctx = ExecutionContext::new(None, provenance.origin, actor)
            .with_addon_identity(Some("notes".into()), Some(ORG.into()));
        ctx.join_run(None, Some(&provenance.caller("notes")));
        let text = "hello".to_owned();
        let input = ServiceInput { text, frame: None };
        let db = db.clone();
        async move {
            match prepare_external(db, ctx, "service".into(), "model".into(), input).await {
                Err(ExecutorError::Protection(code)) => code,
                _ => panic!("nobody approved this service"),
            }
        }
    };
    let recorded = || -> i64 {
        let conn = db.read().unwrap();
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM ml_jobs)+(SELECT COUNT(*) FROM ml_job_attempts)",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let under = |user: &str| {
        let asked = AddonCallProvenance::addon().on_behalf_of(Some(user));
        let left_running = asked.lasting_behalf();
        let job = |behalf: jobs::Behalf| {
            AddonCallProvenance::scheduler("job-1").working_for(Some(behalf))
        };
        [
            asked,
            AddonCallProvenance::addon().working_for(left_running),
            AddonCallProvenance::process("step-1").on_behalf_of(Some(user)),
            job(jobs::Behalf::Request(user.into())),
            job(jobs::Behalf::Schedule(user.into())),
        ]
    };

    // The service itself is not approved, which a member learns only after their task is on
    // record. Someone from outside does not get that far.
    for provenance in under("u") {
        assert_eq!(call(provenance).await, "model_version_required");
    }
    assert_eq!(recorded(), 10);
    for (user, before) in [
        ("stranger", ""),
        ("no-such-account", ""),
        ("", ""),
        ("u", "UPDATE user_accounts SET is_active=0 WHERE id='u'"),
        (
            "u",
            "UPDATE user_accounts SET is_active=1 WHERE id='u';
             DELETE FROM org_memberships WHERE user_id='u'",
        ),
    ] {
        change(before);
        for provenance in under(user) {
            let shown = format!("{user:?} {before} {provenance:?}");
            assert_eq!(call(provenance).await, "access_denied", "{shown}");
        }
    }
    assert_eq!(recorded(), 10);

    // What runs under nobody's account has no membership to lose.
    for provenance in [
        AddonCallProvenance::addon(),
        AddonCallProvenance::scheduler("job-1"),
    ] {
        assert_eq!(call(provenance).await, "model_version_required");
    }
    assert_eq!(recorded(), 14);
}
