// ===== File: prompts/tests.rs - versions, places and texts of the prompt library =====

use super::store::{self, Author, Draft, Prompt, WriteError};
use super::usage::{Place, Pointers};
use super::{LATEST, MEETING_NOTES};
use crate::db::DbPool;

const ANNA: Author<'static> = Author {
    user_id: Some("anna"),
    node_id: "here",
};

fn db() -> DbPool {
    let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
    add_anna(&db);
    db
}

/// The change log names only accounts of its own server.
pub(crate) fn add_anna(db: &DbPool) {
    db.write()
        .unwrap()
        .execute(
            "INSERT INTO user_accounts (id, username, password_hash) VALUES ('anna', 'anna', 'x')",
            [],
        )
        .unwrap();
}

fn draft<'a>(content: &'a str, note: &'a str) -> Draft<'a> {
    Draft {
        name: "Streszczenie",
        description: "",
        content,
        note,
    }
}

fn numbers(db: &DbPool, id: &str) -> Vec<i64> {
    let versions = store::versions(db, id).unwrap();
    versions.iter().map(|version| version.version).collect()
}

fn flow(db: &DbPool, id: &str, status: &str, config: serde_json::Value) {
    let graph = serde_json::json!({
        "nodes": [{"id": "n1", "type": "llm", "label": "Odpowiedź", "config": config}], "edges": []
    });
    db.write()
        .unwrap()
        .execute(
            "INSERT INTO flows (id, name, flow_json, status) VALUES (?1, ?1, ?2, ?3)",
            [id, graph.to_string().as_str(), status],
        )
        .unwrap();
}

/// A published process whose copy of a flow points at `prompt`, in two versions of it.
pub(crate) fn publish_process(db: &DbPool, prompt: &Prompt) {
    let config = serde_json::json!({"library_prompt_id": prompt.id, "library_prompt_version": prompt.version_id});
    let graph =
        serde_json::json!({"nodes": [{"id": "n1", "type": "llm", "config": config}], "edges": []});
    let snapshots = serde_json::json!([{"info": {}, "graph_json": graph.to_string()}]).to_string();
    let conn = db.write().unwrap();
    conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    conn.execute(
        "INSERT INTO bpmn_definitions (definition_id, org_id, owner_user_id, name, description, \
             draft_revision, model_json, published_version, created_at_ms, updated_at_ms) \
         VALUES ('p1', 'org-default', 'anna', 'Reklamacje', '', 1, '{}', 2, 0, 0)",
        [],
    )
    .unwrap();
    for version in [1, 2] {
        conn.execute(
            "INSERT INTO bpmn_versions (definition_id, version, model_json, model_sha256, \
                 service_snapshots_json, published_at_ms, published_by) \
             VALUES ('p1', ?1, '{}', '', ?2, 0, 'anna')",
            rusqlite::params![version, snapshots],
        )
        .unwrap();
    }
}

fn places(db: &DbPool, prompt: &Prompt) -> Vec<(Place, Option<String>)> {
    Pointers::read(&db.read().unwrap())
        .unwrap()
        .of(prompt)
        .into_iter()
        .map(|found| (found.place, found.version_id))
        .collect()
}

#[test]
fn every_save_is_a_new_version_and_an_older_one_comes_back_as_the_newest() {
    let db = db();
    let first = store::create(&db, draft("jeden", ""), ANNA).unwrap();
    let second = store::update(
        &db,
        &first.id,
        &first.version_id,
        draft("dwa", "krócej"),
        ANNA,
    )
    .unwrap();
    assert_eq!((second.version, second.content.as_str()), (2, "dwa"));

    // Written from a version that is no longer the newest: nothing is saved.
    match store::update(&db, &first.id, &first.version_id, draft("trzy", ""), ANNA) {
        Err(WriteError::Outdated(latest)) => assert_eq!(latest.info.id, second.version_id),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        store::update(
            &db,
            &first.id,
            &second.version_id,
            draft("dwa", "to samo"),
            ANNA
        ),
        Err(WriteError::Unchanged)
    ));
    assert_eq!(numbers(&db, &first.id), [2, 1]);

    let back = store::restore(&db, &first.id, &first.version_id, &second.version_id, ANNA).unwrap();
    assert_eq!((back.version, back.content.as_str()), (3, "jeden"));
    let history = store::versions(&db, &first.id).unwrap();
    assert_eq!(
        history[0].restored_from.as_deref(),
        Some(&*first.version_id)
    );
    assert_eq!(history[1].note, "krócej");
    assert_eq!(history[1].created_by.as_deref(), Some("anna"));
}

#[test]
fn a_fixed_version_keeps_its_text_and_a_missing_one_is_never_replaced() {
    let db = db();
    let first = store::create(&db, draft("jeden", ""), ANNA).unwrap();
    store::update(
        &db,
        &first.id,
        &first.version_id,
        draft("dwa", "zmiana"),
        ANNA,
    )
    .unwrap();
    let text = |version| store::text(&db, &first.id, version).unwrap();
    assert_eq!(text(Some(&first.version_id)).as_deref(), Some("jeden"));
    assert_eq!(text(Some(LATEST)).as_deref(), Some("dwa"));
    assert_eq!(text(None).as_deref(), Some("dwa"));
    assert!(store::text(&db, &first.id, Some("elsewhere")).is_err());
    assert_eq!(store::text(&db, "deleted", None).unwrap(), None);
}

#[test]
fn a_prompt_somebody_uses_is_not_deleted() {
    let db = db();
    let prompt = store::create(&db, draft("jeden", ""), ANNA).unwrap();
    let pinned = serde_json::json!({"library_prompt_id": prompt.id, "library_prompt_version": prompt.version_id});
    flow(
        &db,
        "Skargi",
        "active",
        serde_json::json!({"library_prompt_id": prompt.id, "library_prompt_version": LATEST}),
    );
    flow(&db, "Zapas", "draft", pinned);
    // Neither a text typed into a block nor the key of older blocks names a prompt.
    flow(
        &db,
        "Inny",
        "active",
        serde_json::json!({"system_prompt": prompt.id, "prompt_id": prompt.id}),
    );
    let place = |name: &str, active| Place::Flow {
        id: name.into(),
        name: name.into(),
        active,
        block: "Odpowiedź".into(),
    };
    assert_eq!(
        places(&db, &prompt),
        [
            (place("Skargi", true), None),
            (place("Zapas", false), Some(prompt.version_id.clone())),
        ]
    );
    match store::delete(&db, &prompt.id, None) {
        Err(WriteError::InUse { uses, .. }) => assert_eq!(uses.len(), 2),
        other => panic!("{other:?}"),
    }

    db.write()
        .unwrap()
        .execute("DELETE FROM flows WHERE id IN ('Skargi', 'Zapas')", [])
        .unwrap();
    publish_process(&db, &prompt);
    let process = Place::Process {
        id: "p1".into(),
        name: "Reklamacje".into(),
        owner: "anna".into(),
        block: String::new(),
    };
    assert_eq!(
        places(&db, &prompt),
        [(process, Some(prompt.version_id.clone()))]
    );
    assert!(matches!(
        store::delete(&db, &prompt.id, None),
        Err(WriteError::InUse { .. })
    ));

    db.write()
        .unwrap()
        .execute("UPDATE bpmn_definitions SET published_version = NULL", [])
        .unwrap();
    store::delete(&db, &prompt.id, None).unwrap();
    assert!(store::get(&db, &prompt.id).unwrap().is_none());
    assert!(numbers(&db, &prompt.id).is_empty());
}

#[test]
fn an_edited_factory_prompt_is_not_overwritten_by_the_next_start() {
    let db = db();
    let shipped = store::find(&db, MEETING_NOTES, "en").unwrap().unwrap();
    let seed = |content: &str| {
        let conn = db.write().unwrap();
        store::seed(
            &conn,
            MEETING_NOTES,
            "en",
            &shipped.name,
            &shipped.description,
            content,
        )
        .unwrap();
    };
    // A new release brings a new text while nobody has touched the prompt.
    seed("a better text");
    let newer = store::get(&db, &shipped.id).unwrap().unwrap();
    assert_eq!(
        (newer.version, newer.content.as_str()),
        (2, "a better text")
    );
    assert!(newer.is_system);

    let mine = store::update(
        &db,
        &newer.id,
        &newer.version_id,
        draft("mine", "my text"),
        ANNA,
    )
    .unwrap();
    seed("an even better text");
    assert_eq!(store::get(&db, &shipped.id).unwrap().unwrap(), mine);
    assert_eq!(numbers(&db, &shipped.id), [3, 2, 1]);
    assert!(places(&db, &mine).contains(&(Place::MeetingNotes, None)));
}

/// An entry nobody can read must not take the whole library away, and must not be
/// taken for one that uses no prompt either.
#[test]
fn an_unreadable_flow_or_process_stops_only_the_deletion() {
    let db = db();
    let prompt = store::create(&db, draft("jeden", ""), ANNA).unwrap();
    let write = |sql: &str| db.write().unwrap().execute(sql, []).unwrap();
    let refused = || match store::delete(&db, &prompt.id, None) {
        Err(WriteError::InUse { uses, unread }) if uses.is_empty() => unread
            .into_iter()
            .map(|place| match place {
                Place::Flow { name, .. } | Place::Process { name, .. } => name,
                Place::MeetingNotes => "meeting notes".into(),
            })
            .collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    publish_process(&db, &prompt);
    write("UPDATE bpmn_versions SET service_snapshots_json = '[{\"prompt\": 1}]'");
    assert_eq!(places(&db, &prompt), []);
    assert_eq!(refused(), ["Reklamacje"]);

    write("DELETE FROM bpmn_versions");
    write("INSERT INTO flows (id, name, flow_json) VALUES ('f1', 'Uszkodzony', '{\"prompt')");
    assert_eq!(places(&db, &prompt), []);
    assert_eq!(refused(), ["Uszkodzony"]);

    write("DELETE FROM flows WHERE id = 'f1'");
    store::delete(&db, &prompt.id, None).unwrap();
}
