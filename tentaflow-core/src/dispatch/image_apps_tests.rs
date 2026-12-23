// ===== File: dispatch/image_apps_tests.rs - publishing an application that answers about a picture =====

use super::*;

use std::sync::Arc;

use tentaflow_protocol::message_body::AddonUiPayload;
use tentaflow_protocol::SessionAuth;

use crate::db::repository::NewUserAccount;
use crate::dispatch::state::AppState;
use crate::dispatch::{dispatch, test_handler_context};
use ImageAppsPayload as P;

const MODEL: &str = "reads-pictures";
const INSTRUCTION: &str = "Odczytaj {numer} z etykiety. Odpowiedz jako {\"numer\": 1}.";

fn context(state: &Arc<AppState>, name: &str, role: &str, groups: &[String]) -> HandlerContext {
    let account = NewUserAccount {
        username: name,
        password_hash: "hash",
        display_name: name,
        email: &format!("{name}@example.test"),
        role,
    };
    let id = repository::create_user_account_with_rights(&state.db, &account, groups).unwrap();
    if role == "power_user" {
        resource_permissions::set(&state.db, "model", MODEL, "user", &id, "allow").unwrap();
    }
    let mut ctx = test_handler_context(state.clone(), Some(role), None);
    ctx.session = SessionAuth::UserSession {
        user_id: uuid::Uuid::parse_str(&id).unwrap().into_bytes(),
        role: Some(role.to_string()),
    };
    ctx
}

async fn ask(ctx: &HandlerContext, request: P) -> Result<P, ProtocolError> {
    match dispatch(&MessageBody::ImageAppsBody(request), ctx).await {
        (MessageBody::ImageAppsBody(answer), false) => Ok(answer),
        (MessageBody::Error(e), _) => Err(e),
        other => panic!("{other:?}"),
    }
}

fn save(id: Option<(&str, i64)>, instruction: &str, groups: &[&str]) -> P {
    P::SaveRequest {
        id: id.map(|(id, _)| id.to_string()),
        version: id.map(|(_, version)| version),
        name: "Odczyt etykiety".into(),
        description: "Podaje numer z etykiety".into(),
        instruction: instruction.into(),
        model: MODEL.into(),
        groups: groups.iter().map(|group| group.to_string()).collect(),
    }
}

async fn saved(ctx: &HandlerContext, request: P) -> String {
    match ask(ctx, request).await.unwrap() {
        P::SavedResponse { id } => id,
        other => panic!("{other:?}"),
    }
}

async fn opened(ctx: &HandlerContext, id: &str) -> Result<Option<ImageAppSetup>, ProtocolError> {
    match ask(ctx, P::GetRequest { id: id.into() }).await? {
        P::GetResponse { name, setup, .. } => {
            assert_eq!(name, "Odczyt etykiety");
            Ok(setup)
        }
        other => panic!("{other:?}"),
    }
}

/// The applications of this kind the person sees among their tiles.
async fn seen(ctx: &HandlerContext) -> Vec<AppEntryWire> {
    let request = MessageBody::AddonUiBody(AddonUiPayload::ReqAppsList);
    match dispatch(&request, ctx).await {
        (MessageBody::AddonUiBody(AddonUiPayload::ResAppsList { apps, .. }), false) => apps
            .into_iter()
            .filter(|app| app.package_id == SERVICE_TYPE)
            .collect(),
        other => panic!("{other:?}"),
    }
}

/// The prompts people wrote, without the ones that come with the program.
fn prompts_stored(state: &AppState) -> i64 {
    let conn = state.db.read().unwrap();
    let written = "SELECT COUNT(*) FROM prompts WHERE is_system = 0";
    conn.query_row(written, [], |row| row.get(0)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_application_is_for_the_chosen_groups_and_keeps_its_instruction_to_its_authors() {
    let state = AppState::for_test();
    let lab = repository::create_group(&state.db, "Laboratorium", "").unwrap();
    let ward = repository::create_group(&state.db, "Oddział", "").unwrap();
    let author = context(&state, "autor", "power_user", &[]);
    let ola = context(&state, "ola", "user", std::slice::from_ref(&lab));
    let jan = context(&state, "jan", "user", std::slice::from_ref(&ward));

    let id = saved(&author, save(None, INSTRUCTION, &[&lab])).await;
    let setup = opened(&author, &id).await.unwrap().unwrap();
    assert_eq!(setup.instruction, INSTRUCTION);
    assert_eq!(
        (setup.model.as_str(), &setup.groups),
        (MODEL, &vec![lab.clone()])
    );

    let tiles = seen(&ola).await;
    assert_eq!(tiles.len(), 1);
    assert_eq!(tiles[0].addon_id, id);
    // Somebody who only uses it learns that there is an instruction from nothing at all.
    assert_eq!(opened(&ola, &id).await.unwrap(), None);
    assert!(!format!("{tiles:?}").contains("Odczytaj"));
    assert_eq!(seen(&jan).await, []);
    let refused = opened(&jan, &id).await.unwrap_err();
    assert_eq!(refused.code, ProtocolErrorCode::NotFound);
    for request in [
        save(None, "nowa", &[]),
        save(Some((&id, setup.version)), "zmiana", &[&ward]),
        P::GroupsRequest,
    ] {
        let refused = ask(&ola, request).await.unwrap_err();
        assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
    }

    // Given to another group instead, it disappears for the first one.
    let change = save(Some((&id, setup.version)), INSTRUCTION, &[&ward]);
    assert_eq!(saved(&author, change).await, id);
    assert_eq!(seen(&ola).await, []);
    assert!(opened(&ola, &id).await.is_err());
    assert_eq!(seen(&jan).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_a_new_version_of_the_same_prompt_and_never_overwrites_another_one() {
    let state = AppState::for_test();
    let author = context(&state, "autor", "power_user", &[]);
    let id = saved(&author, save(None, INSTRUCTION, &[])).await;
    let first = opened(&author, &id).await.unwrap().unwrap().version;
    assert_eq!(prompts_stored(&state), 1);

    saved(&author, save(Some((&id, first)), "Podaj sam numer.", &[])).await;
    let now = opened(&author, &id).await.unwrap().unwrap();
    assert_eq!(now.instruction, "Podaj sam numer.");
    assert_eq!(prompts_stored(&state), 1);

    let late = ask(
        &author,
        save(Some((&id, first)), "Z nieaktualnego okna", &[]),
    )
    .await;
    assert!(late.is_err());
    let kept = opened(&author, &id).await.unwrap().unwrap();
    assert_eq!(kept, now);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_publication_leaves_nothing_behind() {
    let state = AppState::for_test();
    let author = context(&state, "autor", "power_user", &[]);
    let mut foreign = save(None, INSTRUCTION, &[]);
    if let P::SaveRequest { model, .. } = &mut foreign {
        *model = "model-of-somebody-else".into();
    }
    for request in [
        save(None, "  ", &[]),
        save(None, &"a".repeat(INSTRUCTION_MAX_CHARS + 1), &[]),
        save(None, INSTRUCTION, &["no-such-group"]),
        foreign,
    ] {
        assert!(ask(&author, request).await.is_err());
    }
    assert_eq!(prompts_stored(&state), 0);
    assert_eq!(seen(&author).await, []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_an_administrator_keeps_away_is_not_let_in_by_an_author() {
    let state = AppState::for_test();
    let lab = repository::create_group(&state.db, "Laboratorium", "").unwrap();
    let ward = repository::create_group(&state.db, "Oddział", "").unwrap();
    let author = context(&state, "autor", "power_user", &[]);
    let jan = context(&state, "jan", "user", std::slice::from_ref(&ward));
    let id = saved(&author, save(None, INSTRUCTION, &[&lab])).await;
    let before = opened(&author, &id).await.unwrap().unwrap();
    let forbid = |flow: &str| {
        resource_permissions::set(&state.db, "flow", flow, "group", &ward, "deny").unwrap()
    };

    forbid(&id);
    let change = save(Some((&id, before.version)), "Podaj sam numer.", &[&ward]);
    let refused = ask(&author, change).await.unwrap_err();
    let reason = refused.reason.unwrap();
    assert_eq!(
        (reason.code.as_str(), reason.params["group"].as_str()),
        ("group_forbidden", "Oddział")
    );
    // The refusal comes after the text and the flow were written: neither of them stays.
    assert_eq!(opened(&author, &id).await.unwrap().unwrap(), before);
    assert_eq!(seen(&jan).await, []);

    // A change that says nothing of the group leaves its ban where it is.
    let change = save(Some((&id, before.version)), INSTRUCTION, &[]);
    saved(&author, change).await;
    let rules = resource_permissions::list_for_resource(&state.db, "flow", &id).unwrap();
    let of_ward: Vec<_> = rules
        .iter()
        .filter(|rule| rule.subject_id == ward)
        .collect();
    assert_eq!(of_ward.len(), 1);
    assert_eq!(of_ward[0].access_level, "deny");

    // Kept away from every flow, the group is not let into a new one either.
    forbid(resource_permissions::EVERY);
    assert!(ask(&author, save(None, INSTRUCTION, &[&ward]))
        .await
        .is_err());
    assert_eq!(prompts_stored(&state), 1);
    assert_eq!(seen(&author).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_that_fails_midway_leaves_the_application_as_it_was() {
    let state = AppState::for_test();
    let author = context(&state, "autor", "power_user", &[]);
    let id = saved(&author, save(None, INSTRUCTION, &[])).await;
    let before = opened(&author, &id).await.unwrap().unwrap();
    for table in ["prompt_versions", "flow_versions"] {
        let run = |sql: &str| state.db.write().unwrap().execute_batch(sql).unwrap();
        run(&format!(
            "CREATE TRIGGER broken BEFORE INSERT ON {table} \
             BEGIN SELECT RAISE(ABORT, 'the disk is full'); END"
        ));
        let change = save(Some((&id, before.version)), "Podaj sam numer.", &[]);
        assert!(ask(&author, change).await.is_err(), "{table}");
        assert_eq!(opened(&author, &id).await.unwrap().unwrap(), before);
        run("DROP TRIGGER broken");
    }
    let change = save(Some((&id, before.version)), "Podaj sam numer.", &[]);
    assert_eq!(saved(&author, change).await, id);
}

#[test]
fn the_model_gets_the_instruction_as_it_was_typed() {
    let settings = settings(MODEL, "p", INSTRUCTION);
    let values = settings["prompt_values"].as_object().unwrap();
    assert!(
        values.contains_key("numer"),
        "a field without a value would be asked for"
    );
    let value = |name: &str| values.get(name)?.as_str().map(str::to_owned);
    assert_eq!(
        crate::prompts::fields::fill(INSTRUCTION, value),
        INSTRUCTION
    );
}

#[test]
fn an_application_taken_further_in_the_flow_builder_is_not_this_screens_any_more() {
    let own = graph(settings(MODEL, "p", INSTRUCTION));
    assert_eq!(
        blocks(&own.to_string()),
        Some(Blocks {
            model: MODEL.into(),
            prompt: "p".into(),
        })
    );
    let mut more = own.clone();
    more["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "x", "type": "condition"}));
    assert_eq!(blocks(&more.to_string()), None);
    let mut set = own;
    set["nodes"][1]["config"]["temperature"] = json!(0.1);
    assert_eq!(blocks(&set.to_string()), None);
}
