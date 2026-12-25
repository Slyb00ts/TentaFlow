// ===== File: dispatch/s3/places_tests.rs - a block of a flow and a bucket of an instance that runs =====
//
// A "File" block writes and reads its file in a real bucket as the person who chose the
// bucket, whoever runs the flow. A flow is saved with a bucket only by somebody the data
// storage lets read it, or write it, and the server, never the author, writes down who.
// Once that person may no longer use the bucket, the save of somebody who may names them.

use super::live::Live;
use super::objects_tests::call;
use super::tests::ctx_in;
use super::*;
use crate::dispatch::handlers::settle_file_places;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue};
use crate::flow_engine::node_adapter::test_support::stub_ctx;
use crate::flow_engine::node_adapters::files;
use crate::flow_engine::places::{self, Grant, Place, PlaceError};
use crate::s3::access_log::{page_of_file, PageQuery};

const B: &str = "wyniki-laboratorium";
const FLOW: &str = "przeplyw-wyniki";

fn in_bucket(l: &Live, prefix: &str) -> Place {
    Place::Bucket {
        instance: l.inst.clone(),
        bucket: B.into(),
        prefix: prefix.into(),
    }
}

/// The bucket used for `by`, by a block of [`FLOW`]. The cipher is the test's own: the
/// one of the process belongs to whichever test set it last.
fn as_person<'a>(l: &'a Live, by: &'a str) -> Option<Grant<'a>> {
    Some(Grant {
        db: &l.state.db,
        by,
        flow: FLOW,
        cipher: Some(&l.state.settings_cipher),
    })
}

/// A flow with one "File" block that does `action` in `place`, under `name`.
fn flow_named(action: &str, place: &Place, name: &str) -> serde_json::Value {
    serde_json::json!({
        "nodes": [
            { "id": "t", "type": "trigger", "config": {} },
            { "id": "f", "type": "file", "label": "Wynik do pliku",
              "config": { "action": action, "place": place, "name": name } },
        ],
        "edges": [{ "from": "t", "to": "f", "from_port": "text", "to_port": "in" }]
    })
}

fn flow(action: &str, place: &Place) -> String {
    flow_named(action, place, "wynik-{payload.numer}.json").to_string()
}

/// Who the stored graph says chose the bucket of its "File" block.
fn granted_by(graph: &str) -> Option<String> {
    let graph: serde_json::Value = serde_json::from_str(graph).unwrap();
    let block = graph["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == "f");
    block.unwrap()["config"]["granted_by"]
        .as_str()
        .map(str::to_string)
}

/// The same graph with `granted_by` in the block, as an author could send it.
fn claiming(graph: &str, by: &str) -> String {
    let mut graph: serde_json::Value = serde_json::from_str(graph).unwrap();
    for node in graph["nodes"].as_array_mut().unwrap() {
        if node["id"] == "f" {
            node["config"]["granted_by"] = by.into();
        }
    }
    graph.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_writes_a_file_whole_in_a_bucket_as_the_person_who_chose_it() {
    let l = Live::start("places");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let reader = l.user("reader", &["s3.read", "s3.write"]);
    let stranger = l.user("stranger", &["s3.read", "s3.write"]);
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &reader), "read", "allow");
    let place = in_bucket(&l, "fhir/");
    let resource =
        br#"{"resourceType":"Observation","valueQuantity":{"value":1.50,"unit":"mmol/L"}}"#;

    places::write(
        &place,
        "wynik-1.json",
        resource.to_vec(),
        as_person(&l, &owner),
    )
    .await
    .unwrap();
    let read = places::read(
        &place,
        "wynik-1.json",
        places::LARGEST,
        as_person(&l, &owner),
    )
    .await;
    assert_eq!(read.unwrap(), resource);
    // A program reading the bucket with a key finds the same bytes under the folder.
    let key = l.key(&owner);
    let got = l
        .s3(&key, call("GET", B, "fhir/wynik-1.json", &[], &[]), &[])
        .await;
    assert!(got.ok(), "{got:?}");
    assert_eq!(got.body, resource);

    // Written again, the file is replaced whole.
    places::write(
        &place,
        "wynik-1.json",
        b"{}".to_vec(),
        as_person(&l, &owner),
    )
    .await
    .unwrap();
    let read = places::read(
        &place,
        "wynik-1.json",
        places::LARGEST,
        as_person(&l, &owner),
    )
    .await;
    assert_eq!(read.unwrap(), b"{}");
    // A file in a folder of the name lands under the prefix of the block.
    places::write(
        &place,
        "2026/12/wynik-2.json",
        resource.to_vec(),
        as_person(&l, &owner),
    )
    .await
    .unwrap();
    let got = l
        .s3(
            &key,
            call("GET", B, "fhir/2026/12/wynik-2.json", &[], &[]),
            &[],
        )
        .await;
    assert!(got.ok(), "{got:?}");

    let missing = places::read(&place, "brak.json", places::LARGEST, as_person(&l, &owner)).await;
    assert_eq!(missing, Err(PlaceError::Missing));
    let large = places::read(&place, "2026/12/wynik-2.json", 10, as_person(&l, &owner)).await;
    assert_eq!(large, Err(PlaceError::TooLarge(10)));
    for name in ["../wynik-1.json", "/fhir/wynik-1.json", "a/../../b"] {
        let out = places::write(&place, name, vec![1], as_person(&l, &owner)).await;
        assert_eq!(out, Err(PlaceError::Name), "{name}");
    }

    // Who chose the bucket only to read it reads there and writes nothing.
    let read = places::read(
        &place,
        "wynik-1.json",
        places::LARGEST,
        as_person(&l, &reader),
    );
    assert_eq!(read.await.unwrap(), b"{}");
    let write = places::write(&place, "wynik-3.json", vec![1], as_person(&l, &reader));
    assert_eq!(write.await, Err(PlaceError::Grantor));
    let may = places::still_allowed(&place, "wynik-1.json", false, as_person(&l, &reader));
    assert_eq!(may.await, Ok(()));
    let may = places::still_allowed(&place, "wynik-1.json", true, as_person(&l, &reader));
    assert_eq!(may.await, Err(PlaceError::Grantor));
    // Somebody without a right to the bucket, and nobody, use nothing there.
    for grant in [as_person(&l, &stranger), None] {
        let read = places::read(&place, "wynik-1.json", places::LARGEST, grant);
        assert_eq!(read.await, Err(PlaceError::Grantor));
        let write = places::write(&place, "wynik-1.json", vec![1], grant);
        assert_eq!(write.await, Err(PlaceError::Grantor));
    }
    // A bucket this node does not keep is said to be so.
    let elsewhere = Place::Bucket {
        instance: "s3-ktorego-nie-ma".into(),
        bucket: B.into(),
        prefix: String::new(),
    };
    let away = places::read(
        &elsewhere,
        "wynik-1.json",
        places::LARGEST,
        as_person(&l, &owner),
    );
    assert_eq!(away.await, Err(PlaceError::NoBucket));

    // The access log names the person and the flow of every request of a block.
    let run = l.run();
    run.log.flush();
    let query = PageQuery {
        limit: 500,
        ..Default::default()
    };
    let records = page_of_file(run.log.path(), &query).unwrap();
    let ours = |r: &&crate::s3::access_log::StoredRecord| {
        r.user_agent.as_deref() == Some("TentaFlow flow przeplyw-wyniki")
    };
    let with_key = records
        .iter()
        .find(|r| !ours(r) && r.operation.as_deref() == Some("GetObject"))
        .unwrap();
    let by_block: Vec<_> = records.iter().filter(ours).collect();
    let written = by_block
        .iter()
        .filter(|r| r.operation.as_deref() == Some("PutObject") && r.status == 200);
    let written: Vec<_> = written.collect();
    assert_eq!(written.len(), 3, "{by_block:#?}");
    assert!(written.iter().all(|r| r.principal == with_key.principal));
    let refused = by_block
        .iter()
        .find(|r| r.operation.as_deref() == Some("PutObject") && r.status == 403);
    assert!(refused.is_some_and(|r| r.principal != with_key.principal));

    // An account that is closed uses the bucket no more.
    let closed = "UPDATE user_accounts SET is_active = 0 WHERE id = ?1";
    l.state
        .db
        .write()
        .unwrap()
        .execute(closed, [&owner])
        .unwrap();
    let read = places::read(
        &place,
        "wynik-1.json",
        places::LARGEST,
        as_person(&l, &owner),
    );
    assert_eq!(read.await, Err(PlaceError::Grantor));
}

/// The block of a saved flow stops when the person who chose its bucket may no longer
/// use it, and goes on with them while they may, whoever runs the flow; a trial in the
/// editor runs a saved graph the same way.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_stops_when_the_person_who_chose_its_bucket_lost_the_right() {
    let l = Live::start("place-grantor");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let reader = l.user("reader", &["s3.read", "s3.write"]);
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &reader), "read", "allow");
    let place = in_bucket(&l, "fhir/");
    let mut ctx = stub_ctx();
    ctx.flow_id = FLOW.into();
    // Whoever runs it: the administrator here, nobody in a schedule.
    ctx.user_id = Some(l.admin.clone());
    let input = FlowEnvelope::with_payload(FlowValue::Json(
        serde_json::json!({ "numer": 7, "wynik": "1.50" }),
    ));
    let block = |by: &str| {
        serde_json::json!({ "action": "write", "place": place, "name": "wynik-{payload.numer}.json",
            "granted_by": by })
    };

    files::run_with(
        &l.state.db,
        &l.state.settings_cipher,
        &block(&owner),
        &input,
        &ctx,
    )
    .await
    .unwrap();
    let key = l.key(&owner);
    let got = l
        .s3(&key, call("GET", B, "fhir/wynik-7.json", &[], &[]), &[])
        .await;
    assert!(got.ok(), "{got:?}");

    let Err((code, sentence)) = files::run_with(
        &l.state.db,
        &l.state.settings_cipher,
        &block(&reader),
        &input,
        &ctx,
    )
    .await
    else {
        panic!("a block wrote as somebody who may only read the bucket");
    };
    assert_eq!(code, "grantor");
    assert!(
        sentence.contains(&format!("account {reader}")),
        "{sentence}"
    );
    let closed = "UPDATE user_accounts SET is_active = 0 WHERE id = ?1";
    l.state
        .db
        .write()
        .unwrap()
        .execute(closed, [&owner])
        .unwrap();
    let Err((code, _)) = files::run_with(
        &l.state.db,
        &l.state.settings_cipher,
        &block(&owner),
        &input,
        &ctx,
    )
    .await
    else {
        panic!("a block wrote as a closed account");
    };
    assert_eq!(code, "grantor");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_flow_names_a_bucket_only_when_its_author_may_use_it() {
    let l = Live::start("place-rights");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let reader = l.user("reader", &["s3.read", "s3.write"]);
    let stranger = l.user("stranger", &["s3.read", "s3.write"]);
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &reader), "read", "allow");
    let author = |user: &str| ctx_in(&l.state, user, false, "org-1", Some("power_user"));
    let place = in_bucket(&l, "fhir/");

    assert!(person_may(&author(&owner), &l.inst, B, "fhir/", true).unwrap());
    assert!(person_may(&author(&reader), &l.inst, B, "fhir/", false).unwrap());
    assert!(!person_may(&author(&reader), &l.inst, B, "fhir/", true).unwrap());
    assert!(!person_may(&author(&stranger), &l.inst, B, "fhir/", false).unwrap());
    assert!(!person_may(&author(&owner), &l.inst, "nie-ma-takiego", "", false).unwrap());

    // The server writes down who chose the bucket; what the author sent is not taken.
    let saved = settle_file_places(&author(&owner), &flow("write", &place), None).unwrap();
    assert_eq!(granted_by(&saved).as_deref(), Some(owner.as_str()));
    let sent = claiming(&flow("write", &place), &stranger);
    let saved = settle_file_places(&author(&owner), &sent, None).unwrap();
    assert_eq!(granted_by(&saved).as_deref(), Some(owner.as_str()));
    let read = settle_file_places(&author(&reader), &flow("read", &place), None).unwrap();
    assert_eq!(granted_by(&read).as_deref(), Some(reader.as_str()));

    let refused = settle_file_places(&author(&reader), &flow("write", &place), None).unwrap_err();
    assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
    assert_eq!(
        refused.message,
        format!("block 'Wynik do pliku': you may not write files to the bucket '{B}'")
    );
    let refused = settle_file_places(&author(&stranger), &flow("read", &place), None).unwrap_err();
    assert_eq!(
        refused.message,
        format!("block 'Wynik do pliku': you may not read files from the bucket '{B}'")
    );
    // Claiming the person who may is no way in either.
    let sent = claiming(&flow("read", &place), &owner);
    assert!(settle_file_places(&author(&stranger), &sent, None).is_err());

    // A block kept as it was saved keeps who chose it, whoever saves the rest of the flow,
    // with what they send about it or without; another name of the file changes nothing.
    let stored = saved;
    let again = settle_file_places(&author(&stranger), &flow("write", &place), Some(&stored));
    assert_eq!(granted_by(&again.unwrap()).as_deref(), Some(owner.as_str()));
    let sent = claiming(&flow("write", &place), &stranger);
    let again = settle_file_places(&author(&stranger), &sent, Some(&stored)).unwrap();
    assert_eq!(granted_by(&again).as_deref(), Some(owner.as_str()));
    let renamed = flow_named("write", &place, "2026/wynik-{payload.numer}.json").to_string();
    let again = settle_file_places(&author(&stranger), &renamed, Some(&stored)).unwrap();
    assert_eq!(granted_by(&again).as_deref(), Some(owner.as_str()));

    // Another folder in the bucket, or writing where the block read, is chosen anew: only
    // by somebody who may, and from then on as them.
    let elsewhere = in_bucket(&l, "inne/");
    let moved = flow("write", &elsewhere);
    assert!(settle_file_places(&author(&stranger), &moved, Some(&stored)).is_err());
    let moved = settle_file_places(&author(&owner), &flow("read", &elsewhere), Some(&stored));
    assert_eq!(granted_by(&moved.unwrap()).as_deref(), Some(owner.as_str()));
    let was_read = settle_file_places(&author(&owner), &flow("read", &place), None).unwrap();
    let refused =
        settle_file_places(&author(&reader), &flow("write", &place), Some(&was_read)).unwrap_err();
    assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
    let by_reader =
        settle_file_places(&author(&reader), &flow("read", &elsewhere), Some(&was_read));
    assert_eq!(
        granted_by(&by_reader.unwrap()).as_deref(),
        Some(reader.as_str())
    );
    // The same block under another id is another block.
    let other_id = flow("write", &place).replace("\"id\":\"f\"", "\"id\":\"g\"");
    assert!(other_id.contains("\"g\""));
    assert!(settle_file_places(&author(&stranger), &other_id, Some(&stored)).is_err());

    // A dictionary of codes of a FHIR block is read from the bucket as its chooser.
    let fhir = |dictionary: serde_json::Value| {
        serde_json::json!({
            "nodes": [{ "id": "r", "type": "fhir_resource", "label": "Sprawdź wynik",
                "config": { "action": "check", "dictionaries": [dictionary] } }],
            "edges": []
        })
        .to_string()
    };
    let sent =
        fhir(serde_json::json!({ "place": place, "name": "loinc.csv", "granted_by": owner }));
    let saved = settle_file_places(&author(&reader), &sent, None).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    let dictionary = &saved["nodes"][0]["config"]["dictionaries"][0];
    assert_eq!(dictionary["granted_by"].as_str(), Some(reader.as_str()));
    let refused = settle_file_places(&author(&stranger), &sent, None).unwrap_err();
    assert_eq!(
        refused.message,
        format!("block 'Sprawdź wynik': you may not read files from the bucket '{B}'")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_whose_chooser_lost_the_bucket_is_named_anew_by_somebody_who_may() {
    let l = Live::start("place-chooser");
    let owner = l.user("owner", &["s3.read", "s3.write"]);
    let reader = l.user("reader", &["s3.read", "s3.write"]);
    let keeper = l.user("keeper", &["s3.read", "s3.write"]);
    let stranger = l.user("stranger", &["s3.read", "s3.write"]);
    l.bucket(B, &owner, false).await;
    l.acl(B, ("user", &reader), "read", "allow");
    l.acl(B, ("user", &keeper), "write", "allow");
    let author = |user: &str| ctx_in(&l.state, user, false, "org-1", Some("power_user"));
    let place = in_bucket(&l, "fhir/");
    let read = flow("read", &place);
    let stored = settle_file_places(&author(&reader), &read, None).unwrap();
    assert_eq!(granted_by(&stored).as_deref(), Some(reader.as_str()));

    // While the person who chose the bucket may still use it, the block stays theirs.
    assert!(grantor_may(&author(&owner), &reader, &l.inst, B, "fhir/", false).unwrap());
    let again = settle_file_places(&author(&owner), &read, Some(&stored)).unwrap();
    assert_eq!(granted_by(&again).as_deref(), Some(reader.as_str()));

    // Their right taken, the same block is named by the next person who may use it and
    // saves the flow; somebody who may not leaves it as it was.
    l.acl(B, ("user", &reader), "read", "deny");
    repo::bump_s3_generation();
    assert!(!grantor_may(&author(&owner), &reader, &l.inst, B, "fhir/", false).unwrap());
    let again = settle_file_places(&author(&stranger), &read, Some(&stored)).unwrap();
    assert_eq!(granted_by(&again).as_deref(), Some(reader.as_str()));
    let again = settle_file_places(&author(&reader), &read, Some(&stored)).unwrap();
    assert_eq!(granted_by(&again).as_deref(), Some(reader.as_str()));
    let again = settle_file_places(&author(&owner), &read, Some(&stored)).unwrap();
    assert_eq!(granted_by(&again).as_deref(), Some(owner.as_str()));

    // So too when their account is closed.
    let written = flow("write", &place);
    let stored = settle_file_places(&author(&keeper), &written, None).unwrap();
    assert_eq!(granted_by(&stored).as_deref(), Some(keeper.as_str()));
    let closed = "UPDATE user_accounts SET is_active = 0 WHERE id = ?1";
    l.state
        .db
        .write()
        .unwrap()
        .execute(closed, [&keeper])
        .unwrap();
    repo::bump_s3_generation();
    assert!(!grantor_may(&author(&owner), &keeper, &l.inst, B, "fhir/", true).unwrap());
    let again = settle_file_places(&author(&stranger), &written, Some(&stored)).unwrap();
    assert_eq!(granted_by(&again).as_deref(), Some(keeper.as_str()));
    let again = settle_file_places(&author(&owner), &written, Some(&stored)).unwrap();
    assert_eq!(granted_by(&again).as_deref(), Some(owner.as_str()));
}
