// ===== File: dispatch/flow_apps_tests.rs - filling in the form of an application and reading its result =====

use super::*;

use std::time::Duration;

use tentaflow_protocol::documents::DocumentsPayload;
use tentaflow_protocol::message_body::AddonUiPayload;
use tentaflow_protocol::SessionAuth;

use crate::db::repository::{resource_permissions, NewUserAccount};
use crate::dispatch::state::AppState;
use crate::dispatch::{dispatch, test_handler_context};
use FlowAppsPayload as P;

/// A flow that gives back what it got.
fn echo(fields: Value) -> String {
    json!({
        "nodes": [
            {"id": "t", "type": "trigger", "config": {}},
            {"id": "r", "type": "flow_result", "config": {}},
        ],
        "edges": [{"from": "t", "to": "r", "from_port": "text", "to_port": "in"}],
        "app": {"fields": fields},
    })
    .to_string()
}

fn state(fields: Value) -> Arc<AppState> {
    flow_jobs::tests::start_for_tests();
    let state = AppState::for_test();
    let insert = "INSERT INTO flows (id, name, description, flow_json, status) \
                  VALUES ('f', 'Ryzyko', 'Ocena ryzyka', ?1, 'active')";
    let conn = state.db.write().unwrap();
    conn.execute(insert, [echo(fields)]).unwrap();
    drop(conn);
    state
}

fn person(state: &Arc<AppState>, name: &str, may_use: bool) -> HandlerContext {
    let account = NewUserAccount {
        username: name,
        password_hash: "hash",
        display_name: name,
        email: &format!("{name}@example.test"),
        role: "user",
    };
    let id = repository::create_user_account_with_rights(&state.db, &account, &[]).unwrap();
    if may_use {
        resource_permissions::set(&state.db, "flow", "f", "user", &id, "allow").unwrap();
    }
    let mut ctx = test_handler_context(state.clone(), Some("user"), None);
    ctx.session = SessionAuth::UserSession {
        user_id: uuid::Uuid::parse_str(&id).unwrap().into_bytes(),
        role: Some("user".into()),
    };
    ctx
}

async fn ask(ctx: &HandlerContext, request: P) -> Result<P, ProtocolError> {
    match dispatch(&MessageBody::FlowAppsBody(request), ctx).await {
        (MessageBody::FlowAppsBody(answer), false) => Ok(answer),
        (MessageBody::Error(e), _) => Err(e),
        other => panic!("{other:?}"),
    }
}

async fn start(ctx: &HandlerContext, values: Value, files: Vec<AppFile>) -> Result<AppRun, String> {
    let request = P::StartRequest {
        id: "f".into(),
        values: values.to_string(),
        files,
    };
    match ask(ctx, request).await {
        Ok(P::StartResponse { run }) => Ok(run),
        Err(refusal) => Err(refusal.message),
        other => panic!("{other:?}"),
    }
}

async fn tiles_seen(ctx: &HandlerContext) -> Vec<(String, String)> {
    match dispatch(&MessageBody::AddonUiBody(AddonUiPayload::ReqAppsList), ctx).await {
        (MessageBody::AddonUiBody(AddonUiPayload::ResAppsList { apps, .. }), false) => apps
            .into_iter()
            .filter(|app| app.package_id == "flow_app")
            .map(|app| (app.addon_id, app.target))
            .collect(),
        other => panic!("{other:?}"),
    }
}

/// The result of a run, once it has one.
async fn result(ctx: &HandlerContext, run: &AppRun) -> Value {
    for _ in 0..200 {
        let Ok(P::RunsResponse { runs }) = ask(ctx, P::RunsRequest { id: "f".into() }).await else {
            panic!("no runs");
        };
        let now = runs.iter().find(|one| one.id == run.id).unwrap();
        match now.state.as_str() {
            "waiting" | "running" => tokio::time::sleep(Duration::from_millis(50)).await,
            "done" => break,
            _ => panic!("{now:?}"),
        }
    }
    let request = P::ResultRequest {
        id: "f".into(),
        run_id: run.id.clone(),
        offset: 0,
    };
    match ask(ctx, request).await.unwrap() {
        P::ResultResponse { mime, bytes, .. } => {
            assert_eq!(mime.as_deref(), Some("application/json"));
            serde_json::from_slice(&bytes).unwrap()
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn people_with_the_right_fill_in_the_form_and_read_their_own_result() {
    let state = state(json!([
        {"id": "wiek", "name": "Wiek", "kind": "Number", "required": true},
        {"id": "opis", "name": "Opis", "kind": "Text"},
        {"id": "plec", "name": "Płeć", "kind": "Choice", "options": ["K", "M"]},
        {"id": "wynik", "name": "Wynik badania", "kind": "File"},
    ]));
    let ola = person(&state, "ola", true);
    let jan = person(&state, "jan", true);
    let ewa = person(&state, "ewa", false);
    let tile = ("f".to_string(), "flow-app".to_string());
    assert_eq!(tiles_seen(&ola).await, [tile]);
    assert_eq!(tiles_seen(&ewa).await, []);
    assert!(start(&ewa, json!({"wiek": 1}), vec![]).await.is_err());

    for (values, why) in [
        (json!({}), "'wiek': a value is required"),
        (json!({"wiek": "40"}), "'wiek': the value does not fit"),
        (json!({"wiek": 40, "plec": "X"}), "'plec': the value does"),
        (json!({"wiek": 40, "inne": 1}), "no field 'inne'"),
    ] {
        let refusal = start(&ola, values, vec![]).await.unwrap_err();
        assert!(refusal.contains(why), "{refusal}");
    }

    let upload_id = uuid::Uuid::new_v4().to_string();
    let chunk = DocumentsPayload::UploadChunkRequest {
        upload_id: upload_id.clone(),
        seq: 0,
        total_chunks: 1,
        bytes: b"a;b".to_vec(),
    };
    let (answer, failed) = dispatch(&MessageBody::DocumentsBody(chunk), &ola).await;
    assert!(!failed, "{answer:?}");
    let file = AppFile {
        field: "wynik".into(),
        upload_id,
        name: "wynik.csv".into(),
        mime: "text/csv".into(),
    };
    let run = start(&ola, json!({"wiek": 40, "plec": "K"}), vec![file])
        .await
        .unwrap();
    assert_eq!(
        result(&ola, &run).await,
        json!({
            "wiek": 40,
            "opis": null,
            "plec": "K",
            "wynik": {"name": "wynik.csv", "type": "text/csv", "data": "YTti"},
        })
    );

    // Somebody else who uses the same application sees none of it.
    let of_ola = |request: fn(String) -> P| request(run.id.clone());
    for request in [
        of_ola(|run_id| P::ResultRequest {
            id: "f".into(),
            run_id,
            offset: 0,
        }),
        of_ola(|run_id| P::StopRequest {
            id: "f".into(),
            run_id,
        }),
    ] {
        let refusal = ask(&jan, request).await.unwrap_err();
        assert_eq!(refusal.code, ProtocolErrorCode::NotFound);
    }
    match ask(
        &ola,
        of_ola(|run_id| P::StopRequest {
            id: "f".into(),
            run_id,
        }),
    )
    .await
    {
        Ok(P::StopResponse { runs }) => assert_eq!(runs, []),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_form_that_cannot_be_filled_in_is_refused() {
    let with = |field: Value| {
        let app: FlowApp = serde_json::from_value(json!({ "fields": [field] })).unwrap();
        check(&app)
    };
    assert_eq!(
        with(json!({"id": "a", "name": "A", "kind": "Date"})),
        Ok(())
    );
    for wrong in [
        json!({"id": "", "name": "A", "kind": "Text"}),
        json!({"id": "1a", "name": "A", "kind": "Text"}),
        json!({"id": "wiek pacjenta", "name": "A", "kind": "Text"}),
        json!({"id": "a", "name": " ", "kind": "Text"}),
        json!({"id": "a", "name": "A", "kind": "Choice"}),
        json!({"id": "a", "name": "A", "kind": "Choice", "options": ["x", "x"]}),
        json!({"id": "a", "name": "A", "kind": "Text", "options": ["x"]}),
    ] {
        assert!(with(wrong.clone()).is_err(), "{wrong}");
    }
    assert!(check(&FlowApp { fields: vec![] }).is_err());
    let twice = json!({"fields": [
        {"id": "a", "name": "A", "kind": "Text"},
        {"id": "a", "name": "B", "kind": "Text"},
    ]});
    assert!(check(&serde_json::from_value(twice).unwrap()).is_err());
}
