// ===== File: model_history/tests.rs - the life of a model as the register tells it =====

use serde_json::json;
use tentaflow_protocol::model_register::{self as wire, Payload};
use tentaflow_protocol::{
    MessageBody, MlStudioPayload, MlStudioTabularTrainRequest, ProtocolError, ProtocolErrorCode,
};

use super::register::{self, DataState, State};
use super::{places, store, trained, By, Event, Model, Origin, Stage};
use crate::db::repository::{create_user_account_with_rights, NewUserAccount};
use crate::db::DbPool;
use crate::dispatch::app_gate::test_support::install_app;
use crate::dispatch::state::AppState;
use crate::dispatch::{dispatch, seed_session_account, test_handler_context, HandlerContext};
use crate::ml_studio;
use crate::services::org::DEFAULT_ORG_ID;
use crate::services::rbac::resolve_org_context;
use crate::services::transport::Transport;
use crate::services_repo::models::{self, NewModel};
use crate::services_repo::services::{self, DeployMethod, NewService};
use Stage::*;

const NODE: &str = "here";

fn anna() -> By {
    By::person(NODE, Some("anna"))
}

/// Anna has no account here: she asked for everything from a paired server.
fn db() -> DbPool {
    crate::db::init(std::path::Path::new(":memory:")).unwrap()
}

fn service(db: &DbPool, method: DeployMethod, config: serde_json::Value, model: &str) -> i64 {
    let conn = db.write().unwrap();
    let service_id = services::insert(
        &conn,
        &NewService {
            config_json: config.to_string(),
            display_name: "Czat".into(),
            ..NewService::minimal("vllm", method, Transport::HttpDirect)
        },
    )
    .unwrap();
    add_model(&conn, service_id, model);
    service_id
}

fn add_model(conn: &rusqlite::Connection, service_id: i64, name: &str) {
    let row = NewModel {
        service_id,
        model_name: name.into(),
        display_name: None,
        capabilities: "[]".into(),
        context_length: None,
        quantization: None,
        is_default: true,
    };
    models::insert(conn, &row).unwrap();
}

/// A change of a service together with the step that writes it down.
fn change(db: &DbPool, work: impl FnOnce(&rusqlite::Transaction<'_>) -> anyhow::Result<()>) {
    let mut conn = db.write().unwrap();
    let tx = conn.transaction().unwrap();
    work(&tx).unwrap();
    tx.commit().unwrap();
}

fn remove(db: &DbPool, service_id: i64) {
    services::delete(&db.write().unwrap(), service_id, &anna()).unwrap();
}

fn alias(db: &DbPool, alias: &str, target: &str) {
    db.write()
        .unwrap()
        .execute(
            "INSERT INTO model_aliases (alias, target_model, is_active) VALUES (?1, ?2, 1) \
             ON CONFLICT(alias) DO UPDATE SET target_model = excluded.target_model",
            [alias, target],
        )
        .unwrap();
    places::alias_changed(db, alias, &anna());
}

fn all(db: &DbPool) -> Vec<Event> {
    store::all(&db.read().unwrap(), DEFAULT_ORG_ID).unwrap()
}

/// What happened, in order: the step, the version and the place without its number.
fn told(events: &[Event]) -> Vec<(Stage, &str, &str)> {
    events
        .iter()
        .map(|event| {
            let place = event.place.split('/').next().unwrap();
            (event.stage, event.model.version.as_str(), place)
        })
        .collect()
}

fn states(db: &DbPool) -> Vec<(String, State)> {
    let entries = register::list(&db.read().unwrap(), DEFAULT_ORG_ID).unwrap();
    let mut states: Vec<_> = entries
        .into_iter()
        .map(|entry| (entry.model.name, entry.state))
        .collect();
    states.sort_by(|a, b| a.0.cmp(&b.0));
    states
}

#[test]
fn a_model_outlives_the_service_that_ran_it() {
    let db = db();
    let id = service(
        &db,
        DeployMethod::Docker,
        json!({"model_repo": "org/czat-7b"}),
        "czat",
    );
    change(&db, |tx| places::deployed(tx, id, &anna()));
    alias(&db, "pomocnik", "czat");
    // A look at an unchanged service, and an alias saved once more, are no events.
    change(&db, |tx| places::service_changed(tx, id, &anna()));
    places::alias_changed(&db, "pomocnik", &anna());

    // The same name gets other weights, then the service goes.
    change(&db, |tx| {
        services::update_config_json(tx, id, r#"{"model_repo": "org/czat-13b"}"#)?;
        places::service_changed(tx, id, &anna())
    });
    assert_eq!(states(&db), [("czat".into(), State::InUse)]);
    remove(&db, id);

    let events = all(&db);
    assert_eq!(
        told(&events),
        [
            (Import, "org/czat-7b", ""),
            (Deployment, "org/czat-7b", "service"),
            (Publication, "org/czat-7b", "alias"),
            (Withdrawal, "org/czat-7b", "service"),
            (Import, "org/czat-13b", ""),
            (Deployment, "org/czat-13b", "service"),
            (Withdrawal, "org/czat-7b", "alias"),
            (Publication, "org/czat-13b", "alias"),
            (Withdrawal, "org/czat-13b", "service"),
            (Withdrawal, "org/czat-13b", "alias"),
        ]
    );
    assert!(events
        .iter()
        .all(|event| event.actor_id.as_deref() == Some("anna")));
    assert_eq!(events[8].details.service, "Czat");
    assert_eq!(states(&db), [("czat".into(), State::Withdrawn)]);

    let conn = db.read().unwrap();
    let (entry, _) = register::page(&conn, DEFAULT_ORG_ID, &events[0].model.id)
        .unwrap()
        .unwrap();
    let versions: Vec<_> = entry
        .versions
        .iter()
        .map(|v| (v.number, v.id.as_str()))
        .collect();
    assert_eq!(versions, [(1, "org/czat-7b"), (2, "org/czat-13b")]);
}

#[test]
fn a_model_of_a_provider_is_told_apart_from_the_same_name_run_here() {
    let db = db();
    let config = json!({"base_url": "https://api.example.test/v1", "api_key": "sk-tajne"});
    let external = service(&db, DeployMethod::External, config, "czat");
    let own = service(
        &db,
        DeployMethod::Docker,
        json!({"model_repo": "org/czat"}),
        "czat",
    );
    change(&db, |tx| places::deployed(tx, external, &anna()));
    change(&db, |tx| places::deployed(tx, own, &anna()));
    remove(&db, own);

    let entries = register::list(&db.read().unwrap(), DEFAULT_ORG_ID).unwrap();
    let mut seen: Vec<_> = entries
        .iter()
        .map(|e| (e.model.origin.as_str(), e.state))
        .collect();
    seen.sort_by_key(|(origin, _)| *origin);
    assert_eq!(
        seen,
        [("provider", State::InUse), ("service", State::Withdrawn)]
    );
    let events = all(&db);
    assert_eq!(events[0].details.source, "api.example.test");
    assert!(!format!("{events:?}").contains("tajne"));
}

/// Whoever starts the same model again did something; the program that looks at it did not.
#[test]
fn a_repeated_deployment_counts_only_when_a_person_asked_for_it() {
    let db = db();
    let config = json!({
        "model_repo": "org/czat",
        "gpu_ids": [0, 1],
        "vllm_args": "--api-key sk-bardzotajnyklucz1234567890",
        "parameters": {"temperature": 0.2, "hf_token": "hf_abcdefghijklmnopqrstuvwxyz0123456789"},
    });
    let id = service(&db, DeployMethod::Docker, config, "czat");
    change(&db, |tx| places::deployed(tx, id, &anna()));
    change(&db, |tx| places::deployed(tx, id, &By::program(NODE)));
    let once = all(&db);
    assert_eq!(
        told(&once),
        [
            (Import, "org/czat", ""),
            (Deployment, "org/czat", "service")
        ]
    );
    let settings: Vec<_> = once[1]
        .details
        .parameters
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(settings, ["gpu_ids", "temperature"]);

    change(&db, |tx| places::deployed(tx, id, &anna()));
    assert_eq!(all(&db).len(), 3);
}

#[test]
fn what_ran_before_the_history_is_written_down_once() {
    let db = db();
    let config = json!({"model_repo": "org/czat"});
    let id = service(&db, DeployMethod::Docker, config, "czat");
    for _ in 0..2 {
        places::catch_up(&db, NODE).unwrap();
    }
    let events = all(&db);
    assert_eq!(
        told(&events),
        [
            (Import, "org/czat", ""),
            (Deployment, "org/czat", "service")
        ]
    );
    assert!(events
        .iter()
        .all(|event| event.details.reconstructed && event.actor_id.is_none()));

    // The service went away while nobody was writing.
    db.write()
        .unwrap()
        .execute("DELETE FROM services WHERE id = ?1", [id])
        .unwrap();
    places::catch_up(&db, NODE).unwrap();
    assert_eq!(told(&all(&db))[2..], [(Withdrawal, "org/czat", "service")]);
    // Another server knows its own services only.
    places::catch_up(&db, "there").unwrap();
    assert_eq!(all(&db).len(), 3);
}

/// A trainer in ML Studio with one table, on a server where the history has everything it needs.
struct Studio {
    ctx: HandlerContext,
    project_id: String,
    dataset_id: String,
}

impl Studio {
    fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        // The pool is global: whichever test opens it first keeps its file for all the others.
        ml_studio::db::init(&home.path().join("ml_studio.db")).unwrap();
        std::mem::forget(home);
        let state = AppState::for_test();
        install_app(&state, "ml-studio", &["mlstudio.read", "mlstudio.write"]);
        let account = NewUserAccount {
            username: "trener",
            password_hash: "x",
            display_name: "Trener",
            email: "",
            role: "user",
        };
        let user = create_user_account_with_rights(&state.db, &account, &[]).unwrap();
        let mut scope = resolve_org_context(&state.db, &user, Some(DEFAULT_ORG_ID)).unwrap();
        scope
            .permissions
            .insert(crate::auth::ready_roles::right::MODEL_REGISTRY_READ.into());
        let project = ml_studio::repository::create_project(
            &user,
            DEFAULT_ORG_ID,
            &format!("Reklamacje {user}"),
            "",
            "tabular_anomaly",
        )
        .unwrap()
        .project;
        // The middle age is a group of its own: a tree finds it, a line cannot.
        let table: String = std::iter::once("wiek,grupa\n".to_string())
            .chain((0..40).map(|i| {
                let age = 20 + 20 * (i % 3) + i % 7;
                format!("{age},{}\n", ["a", "b", "a"][i % 3])
            }))
            .collect();
        let dataset = ml_studio::repository::create_dataset(
            &user,
            &project.project_id,
            "Zgłoszenia",
            "csv",
            40,
            2,
            "{}",
            table.as_bytes(),
        )
        .unwrap();
        let ctx = test_handler_context(state, None, Some(scope));
        // Who asks is not who taught: the account of the second one goes away in a test.
        seed_session_account(&ctx);
        Self {
            ctx,
            project_id: project.project_id,
            dataset_id: dataset.dataset_id,
        }
    }

    fn db(&self) -> &DbPool {
        &self.ctx.state.db
    }

    fn user(&self) -> &str {
        &self.ctx.org_context.as_ref().unwrap().user_id
    }

    /// The id of the run and of its model.
    fn train(&self) -> (String, String) {
        let request = MlStudioTabularTrainRequest {
            project_id: self.project_id.clone(),
            dataset_id: self.dataset_id.clone(),
            target_column: "grupa".into(),
            task: "classification".into(),
            engine: Some("rust".into()),
        };
        let request = MessageBody::MlStudioBody(MlStudioPayload::TabularTrainRequest(request));
        match crate::dispatch::ml_studio::ml_studio_tabular_train(&request, &self.ctx).unwrap() {
            MessageBody::MlStudioBody(MlStudioPayload::TabularTrainResponse(result)) => {
                (result.run_id, result.best_model_id)
            }
            other => panic!("{other:?}"),
        }
    }

    /// The history of the models of this project; the others belong to other tests.
    fn events(&self) -> Vec<Event> {
        studio_events(self, &self.model().id)
    }

    fn model(&self) -> Model {
        let conn = ml_studio::db::pool().unwrap();
        let id: String = conn
            .read()
            .unwrap()
            .query_row(
                "SELECT model_id FROM models WHERE project_id = ?1 LIMIT 1",
                [&self.project_id],
                |r| r.get(0),
            )
            .unwrap();
        trained::model(&id).unwrap().unwrap()
    }

    async fn ask(&self, request: Payload) -> Result<Payload, ProtocolError> {
        ask(&self.ctx, request).await
    }
}

async fn ask(ctx: &HandlerContext, request: Payload) -> Result<Payload, ProtocolError> {
    match dispatch(&MessageBody::ModelRegisterBody(request), ctx).await {
        (MessageBody::ModelRegisterBody(answer), false) => Ok(answer),
        (MessageBody::Error(e), _) => Err(e),
        other => panic!("{other:?}"),
    }
}

fn one<T>(db: &DbPool, sql: &str) -> T
where
    T: rusqlite::types::FromSql,
{
    db.read().unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn a_training_tells_its_own_story() {
    let studio = Studio::open();
    let (run, first) = studio.train();
    let events = studio.events();
    assert_eq!(
        told(&events),
        [
            (Training, &*first, ""),
            (Tuning, &*first, ""),
            (Evaluation, &*first, "")
        ]
    );
    assert!(events
        .iter()
        .all(|event| event.actor_id.as_deref() == Some(studio.user())
            && event.details.task_id.as_ref() == Some(&run)
            && !event.details.reconstructed));

    // The version of the data is the one of the catalogue and of the evidence.
    let training = &events[0].details;
    let [data] = &training.data[..] else {
        panic!("{training:?}")
    };
    assert_eq!(
        data.version_id,
        one::<String>(studio.db(), "SELECT version_id FROM ml_job_inputs")
    );
    assert_eq!(
        data.digest,
        one::<String>(studio.db(), "SELECT digest FROM data_versions")
    );
    assert_eq!((data.name.as_str(), data.rows), ("Zgłoszenia", Some(40)));
    assert_eq!(training.parameters["target"], "grupa");
    assert!(
        training.algorithm_version.starts_with("smartcore "),
        "{training:?}"
    );
    assert!(events[1].details.compared.len() > 1);
    assert!(events[2].details.metrics.contains_key("accuracy"));

    // The next training of the same thing is the next version of the same model.
    let (_, second) = studio.train();
    let (entry, _) = {
        let conn = studio.db().read().unwrap();
        register::page(&conn, DEFAULT_ORG_ID, &studio.model().id)
            .unwrap()
            .unwrap()
    };
    let versions: Vec<_> = entry
        .versions
        .iter()
        .map(|v| (v.id.as_str(), v.state))
        .collect();
    assert_eq!(
        versions,
        [(&*first, State::Unused), (&*second, State::Unused)]
    );
    assert_eq!(studio.events().len(), 6);
}

#[test]
fn a_service_with_a_trained_model_continues_the_history_of_that_model() {
    let studio = Studio::open();
    let (_, version) = studio.train();
    let name = trained::service_name(&version);
    let id = service(
        studio.db(),
        DeployMethod::Docker,
        json!({"model_repo": name}),
        &name,
    );
    let by = By::person(NODE, Some(studio.user()));
    change(studio.db(), |tx| places::deployed(tx, id, &by));
    // Other weights under the old name are another model.
    change(studio.db(), |tx| {
        services::update_config_json(tx, id, r#"{"model_repo": "org/czat"}"#)?;
        places::service_changed(tx, id, &by)
    });
    let events = studio.events();
    assert_eq!(
        told(&events)[3..],
        [
            (Deployment, &*version, "service"),
            (Withdrawal, &*version, "service")
        ]
    );
    assert!(events
        .iter()
        .all(|event| event.model.origin == Origin::Trained));
}

/// A model is in the register from the first minute of its training, and the version it becomes
/// takes the place of the training.
#[tokio::test]
async fn a_model_being_taught_is_in_the_register_until_it_is_ready() {
    let studio = Studio::open();
    // An outside trainer starts only with the version somebody has approved for it.
    let service = format!("mlstudio/{}/recognition", studio.ctx.state.local_node_id);
    let approve = "INSERT INTO compliance_model_versions \
         (org_id, service_id, model_id, model_version, source, actor_id, updated_at) \
         VALUES (?1, ?2, 'nano', '1.4.0', 'provider', ?3, '2026-12-23T10:00:00Z')";
    let approved = [DEFAULT_ORG_ID, &service, studio.user()];
    let changed = studio.db().write().unwrap().execute(approve, approved);
    assert_eq!(changed.unwrap(), 1);
    let config = r#"{"kind": "recognition", "variant": "nano", "hyperparams": {"epochs": 3}}"#;
    let start = || async {
        let (project, dataset) = (&studio.project_id, &studio.dataset_id);
        crate::compliance::governance::training::Training::launch(
            &studio.ctx,
            project,
            dataset,
            config,
            "recognition",
            "nano",
            None,
            None,
        )
        .await
        .unwrap()
    };
    let listed = || async {
        let Payload::ListResponse { models } = studio.ask(Payload::ListRequest).await.unwrap()
        else {
            panic!()
        };
        // Trainings of other tests go on in the same ML Studio.
        let project = format!("Reklamacje {}", studio.user());
        models.into_iter().find(|model| model.name == project)
    };
    assert_eq!(listed().await, None);

    let training = start().await;
    let run = training.id.clone();
    let model = listed().await.unwrap();
    assert_eq!(model.state, wire::State::Training);
    assert_eq!(model.last.actor.unwrap().id, studio.user());
    let id = model.id;
    let Payload::GetResponse { model, events } = studio
        .ask(Payload::GetRequest { id: id.clone() })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!((model.versions[0].id.as_str(), events.len()), (&*run, 1));
    assert_eq!(events[0].data[0].name, "Zgłoszenia");
    assert!(events[0]
        .parameters
        .contains(&("epochs".into(), "3".into())));
    assert!(
        studio_events(&studio, &id).is_empty(),
        "nothing is written before it happened"
    );

    training.scheduled();
    ml_studio::repository::complete_training_run(
        studio.db(),
        &run,
        &studio.project_id,
        "nano",
        "rfdetr",
        "",
        r#"{"map50": 0.8}"#,
    )
    .unwrap();
    let model = listed().await.unwrap();
    assert_eq!((&model.id, model.state), (&id, wire::State::Unused));
    assert_eq!(model.versions.len(), 1);

    // The next version is taught while the first one waits. One that fails was never a version.
    let next = start().await;
    let model = listed().await.unwrap();
    let states: Vec<_> = model.versions.iter().map(|v| (v.number, v.state)).collect();
    let expected = [(2, wire::State::Training), (1, wire::State::Unused)];
    assert_eq!(
        (model.state, &states[..]),
        (wire::State::Training, &expected[..])
    );
    drop(next);
    assert_eq!(listed().await.unwrap().versions.len(), 1);
}

fn studio_events(studio: &Studio, model_id: &str) -> Vec<Event> {
    store::of_model(&studio.db().read().unwrap(), DEFAULT_ORG_ID, model_id).unwrap()
}

/// What a crash between the two databases left out comes back, without a second copy of the rest.
#[test]
fn a_start_adds_the_trainings_the_history_misses() {
    let studio = Studio::open();
    studio.train();
    let written = studio.events();
    trained::catch_up(studio.db(), NODE).unwrap();
    assert_eq!(studio.events(), written);

    studio
        .db()
        .write()
        .unwrap()
        .execute("DELETE FROM model_events", [])
        .unwrap();
    trained::catch_up(studio.db(), NODE).unwrap();
    assert_eq!(studio.events(), written);
}

#[tokio::test]
async fn data_that_changed_or_went_away_stays_in_the_history() {
    let studio = Studio::open();
    studio.train();
    let id = studio.model().id;
    let state = || async {
        match studio
            .ask(Payload::GetRequest { id: id.clone() })
            .await
            .unwrap()
        {
            Payload::GetResponse { events, .. } => {
                let data = &events[0].data[0];
                assert_eq!((data.name.as_str(), data.rows), ("Zgłoszenia", Some(40)));
                data.state
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(state().await, wire::DataState::Current);
    let run = |sql: &str| {
        let conn = studio.db().write().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        conn.execute(sql, []).unwrap();
    };
    run("UPDATE data_assets SET current_version = 'nowsza'");
    assert_eq!(state().await, wire::DataState::Changed);
    run("UPDATE data_assets SET removed_at = '2026-12-23T10:00:00Z'");
    assert_eq!(state().await, wire::DataState::Removed);
    let gone = {
        let conn = studio.db().read().unwrap();
        let event = &store::of_model(&conn, DEFAULT_ORG_ID, &id).unwrap()[0];
        register::data_state(&conn, "inna-organizacja", &event.details.data[0]).unwrap()
    };
    assert_eq!(gone, DataState::Removed);
}

#[tokio::test]
async fn the_register_opens_by_its_right_and_forgets_the_name_of_a_removed_account() {
    let studio = Studio::open();
    studio.train();
    let person = |name: Option<&str>| {
        Some(tentaflow_protocol::AccountRef {
            id: studio.user().to_string(),
            name: name.map(str::to_string),
        })
    };
    let last = |models: Vec<wire::Model>| models.into_iter().next().unwrap().last.actor;
    let Payload::ListResponse { models } = studio.ask(Payload::ListRequest).await.unwrap() else {
        panic!()
    };
    assert_eq!(last(models), person(Some("Trener")));

    let mut stranger = studio.ctx.clone();
    stranger.org_context.as_mut().unwrap().permissions.clear();
    for request in [
        Payload::ListRequest,
        Payload::GetRequest {
            id: studio.model().id,
        },
    ] {
        let refused = ask(&stranger, request).await.unwrap_err();
        assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
    }

    {
        let conn = studio.db().write().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        conn.execute("DELETE FROM user_accounts WHERE id = ?1", [studio.user()])
            .unwrap();
    }
    let Payload::ListResponse { models } = studio.ask(Payload::ListRequest).await.unwrap() else {
        panic!()
    };
    assert_eq!(last(models), person(None));
}
