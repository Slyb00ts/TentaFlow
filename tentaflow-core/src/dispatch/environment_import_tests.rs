// ===== File: dispatch/environment_import_tests.rs - a bundle there and back through the real requests =====
//
// One process runs one bus engine, so the server a bundle comes from and the one
// it goes to are the same here: what the bundle holds is changed or removed in
// between.

use std::sync::Arc;

use serde_json::{json, Value};
use tentaflow_protocol::environment::{
    EnvironmentDiffEntry, EnvironmentExportBundleRequest, EnvironmentImportApplyRequest,
    EnvironmentImportApplyResponse, EnvironmentImportFromFileRequest,
    EnvironmentImportPreviewDiffRequest, EnvironmentImportPreviewDiffResponse,
    EnvironmentPromotionPayload as P,
};
use tentaflow_protocol::processes::{ProcessModel, ProcessNodeKind, ServiceImplementation};
use tentaflow_protocol::{
    BusBridgeSecretValue, BusEnvelope, BusPayload, BusTopicOptionsWire, ExternalServiceForm,
    ExternalServiceLogin, MessageBody,
};

use crate::db::models::FlowParams;
use crate::db::{repository, DbPool};
use crate::dispatch::bus::tests::{bridge_session, bridge_wire, bus_fixture, fixture_instance_id};
use crate::dispatch::{dispatch, seed_session_account, HandlerContext};
use crate::external_services::testing::{form, soap_form};
use crate::external_services::ExternalServices;
use crate::processes::repository as processes;
use crate::processes::runtime::test_support::service_model;
use crate::prompts::store as prompts;
use crate::scheduler::store as schedules;
use crate::scheduler::{Scheduler, UpsertJobRequest};

const BRIDGE_PASSWORD: &str = "haslo-mostu-7731";
const SERVICE_KEY: &str = "klucz-uslugi-4412";
const ADDRESS_KEY: &str = "klucz-w-adresie-7730";

/// An organization with one thing of every kind a bundle carries. The flow uses
/// a model nobody has and holds on to the first of two versions of a prompt.
struct Server {
    ctx: HandlerContext,
    db: DbPool,
    org: String,
    user: String,
    topic: String,
    bridge: String,
    service: String,
    prompt: String,
    first_version: String,
    flow: String,
    process: String,
    schedule: String,
}

fn bus_of(name: &str) -> String {
    format!("{}/{name}", fixture_instance_id().as_str())
}

impl Server {
    async fn new(db: DbPool) -> Self {
        let (mut ctx, org, user) = bridge_session(&db);
        let router = crate::routing::router::Router::new(Default::default(), Some(db.clone()));
        let state = Arc::get_mut(&mut ctx.state).expect("the only owner");
        state.router = Arc::new(router.expect("router"));
        seed_session_account(&ctx);
        // What a setting of a block points at is said by the template of the block.
        crate::db::seed::seed_flow_node_templates(&db.write().unwrap()).unwrap();
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO user_accounts (id, username, password_hash, display_name, is_active, \
                 is_admin, must_change_password, role) VALUES (?1, ?1, '', ?1, 1, 1, 0, 'admin')",
                [&user],
            )
            .unwrap();
        let roles = crate::services::org::repo::list_roles(&db).unwrap();
        crate::services::org::repo::add_membership(&db, &org, &user, &roles[0].role_id, "test")
            .unwrap();
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]));
        let services = Arc::new(ExternalServices::new(
            db.clone(),
            cipher,
            "test-node".into(),
        ));
        let flows = ctx.state.router.flow_dispatcher().expect("flows");
        flows.set_external_services(services.clone());

        let tag = uuid::Uuid::new_v4().simple().to_string();
        let mut server = Self {
            topic: format!("wyniki.{tag}"),
            bridge: format!("laboratorium-{tag}"),
            service: String::new(),
            prompt: String::new(),
            first_version: String::new(),
            flow: String::new(),
            process: String::new(),
            schedule: String::new(),
            ctx,
            db,
            org,
            user,
        };
        let subject = format!("wzor.{tag}");
        server
            .bus(BusPayload::SchemaRegisterRequest {
                subject: subject.clone(),
                schema_type: "json_schema".into(),
                schema_text: json!({ "type": "object" }).to_string(),
                compatibility: Some("backward".into()),
            })
            .await;
        server
            .bus(BusPayload::TopicCreateRequest {
                name: server.topic.clone(),
                options: BusTopicOptionsWire {
                    partitions: Some(1),
                    schema_id: Some(subject),
                    description: Some("Wyniki badań".into()),
                    ..Default::default()
                },
            })
            .await;
        let bridge = server
            .bus(BusPayload::BridgeCreateRequest {
                config: tentaflow_protocol::BusBridgeConfigWire {
                    environment: String::new(),
                    tls_json: r#"{"mode":"server"}"#.into(),
                    ..bridge_wire(&server.bridge, &server.topic)
                },
                confirm_unencrypted: false,
            })
            .await;
        let BusPayload::BridgeCreateResponse { bridge } = bridge else {
            panic!("{bridge:?}")
        };
        server
            .bus(BusPayload::BridgeSecretSetRequest {
                bridge_id: bridge.bridge_id,
                name: "password".into(),
                value: BusBridgeSecretValue::new(BRIDGE_PASSWORD.to_string()),
            })
            .await;
        let mut form = ExternalServiceForm {
            name: format!("Rejestr {tag}"),
            enabled: true,
            login: ExternalServiceLogin::Bearer,
            ..soap_form(&services, "https://rejestr.example", "pacjenci.wsdl")
        };
        form.soap.as_mut().unwrap().wsdl_url =
            format!("https://rejestr.example/a?wsdl&token={ADDRESS_KEY}");
        server.service = services
            .save(&server.org, None, 0, form, Some(SERVICE_KEY), &server.user)
            .unwrap();
        let author = server.author();
        let first = prompts::create(&server.db, wording("Pisz krótko."), author).unwrap();
        server.prompt = first.id;
        server.first_version = first.version_id;
        server.write_prompt("Pisz jednym zdaniem.");
        server.flow = repository::create_flow(
            &server.db,
            &server.flow_params("Wynik do rejestru", &server.graph("opis")),
        )
        .unwrap();
        let stamp = |command: &str| processes::CommandStamp {
            command_id: uuid::Uuid::new_v4().to_string(),
            request_hash: processes::request_hash(&command).unwrap(),
        };
        let (db, owner) = (&server.db, server.actor());
        let model = crate::processes::model::starter_model();
        let draft = processes::save_definition(
            db,
            &owner,
            &stamp("save"),
            None,
            0,
            "Obieg wyniku",
            "",
            &model,
        )
        .unwrap();
        let (id, revision) = (&draft.definition_id, draft.draft_revision);
        processes::publish_definition(
            db,
            &owner,
            &stamp("publish"),
            id,
            revision,
            &[],
            None,
            "Pierwsza wersja",
        )
        .unwrap();
        server.process = draft.definition_id;
        let schedule = server.scheduler().save(
            UpsertJobRequest {
                id: None,
                name: "Co noc".into(),
                enabled: true,
                target_type: "flow".into(),
                target_addon_id: String::new(),
                target_action_id: server.flow.clone(),
                payload_json: r#"{"dzien":"wczoraj"}"#.into(),
                schedule_kind: "interval".into(),
                schedule_expr: "1h".into(),
                timezone: "UTC".into(),
                max_runtime_seconds: Some(60),
                take_over: false,
                org_id: Some(server.org.clone()),
            },
            &server.user,
        );
        server.schedule = schedule.unwrap().id;
        server
    }

    fn author(&self) -> prompts::Author<'_> {
        prompts::Author {
            user_id: Some(&self.user),
            node_id: "test-node",
        }
    }

    /// Saves the next version of the prompt and returns its id.
    fn write_prompt(&self, content: &str) -> String {
        let here = prompts::get(&self.db, &self.prompt).unwrap().unwrap();
        let (db, base) = (&self.db, &here.version_id);
        prompts::update(db, &here.id, base, wording(content), self.author())
            .unwrap()
            .version_id
    }

    fn actor(&self) -> processes::ProcessActor {
        processes::ProcessActor {
            org_id: self.org.clone(),
            user_id: self.user.clone(),
        }
    }

    fn scheduler(&self) -> Scheduler {
        let flows = self.ctx.state.router.flow_dispatcher().cloned();
        Scheduler::new(self.db.clone(), "test-node".into(), None, flows)
    }

    fn graph(&self, prompt: &str) -> String {
        let bus = fixture_instance_id();
        json!({
            "nodes": [
                { "id": "t", "type": "trigger", "config": {} },
                { "id": "m", "type": "llm", "label": "Opisz wynik",
                  "config": { "model": "model-ktorego-nie-ma", "system_prompt": prompt,
                              "library_prompt_id": self.prompt,
                              "library_prompt_version": self.first_version } },
                { "id": "s", "type": "external_service", "label": "Zapisz w rejestrze",
                  "config": { "service_id": self.service, "soap_operation": "Wersja" } },
                { "id": "b", "type": "bus_publish",
                  "config": { "instance_id": bus.as_str(), "topic": self.topic } },
            ],
            "edges": [{ "from": "t", "to": "m", "from_port": "text", "to_port": "in" }]
        })
        .to_string()
    }

    fn flow_params<'a>(&'a self, name: &'a str, graph: &'a str) -> FlowParams<'a> {
        FlowParams {
            name,
            description: None,
            is_default: false,
            service_type: None,
            flow_json: graph,
            status: "active",
            published_model_name: None,
            actor_user_id: Some(&self.user),
        }
    }

    async fn bus(&self, payload: BusPayload) -> BusPayload {
        let instance_id = fixture_instance_id().as_str().to_string();
        let request = MessageBody::BusBody(BusEnvelope {
            instance_id,
            payload,
        });
        match dispatch(&request, &self.ctx).await.0 {
            MessageBody::BusBody(answer) => answer.payload,
            other => panic!("{other:?}"),
        }
    }

    async fn environment(&self, payload: P) -> P {
        let request = MessageBody::EnvironmentPromotionBody(payload);
        match dispatch(&request, &self.ctx).await.0 {
            MessageBody::EnvironmentPromotionBody(answer) => answer,
            other => panic!("{other:?}"),
        }
    }

    async fn export(&self) -> Vec<u8> {
        match self
            .environment(P::ExportBundleRequest(EnvironmentExportBundleRequest {}))
            .await
        {
            P::ExportBundleResponse(answer) => answer.archive_bytes,
            other => panic!("{other:?}"),
        }
    }

    async fn upload(&self, archive_bytes: Vec<u8>) -> String {
        let request = EnvironmentImportFromFileRequest { archive_bytes };
        match self.environment(P::ImportFromFileRequest(request)).await {
            P::PullStartResponse(answer) => answer.pull_id,
            other => panic!("{other:?}"),
        }
    }

    async fn preview(&self, pull_id: &str) -> EnvironmentImportPreviewDiffResponse {
        let request = EnvironmentImportPreviewDiffRequest {
            pull_id: pull_id.into(),
        };
        match self.environment(P::ImportPreviewDiffRequest(request)).await {
            P::ImportPreviewDiffResponse(answer) => answer,
            other => panic!("{other:?}"),
        }
    }

    async fn import(
        &self,
        pull_id: &str,
        chosen: &[&EnvironmentDiffEntry],
    ) -> EnvironmentImportApplyResponse {
        let key = |entry: &&EnvironmentDiffEntry| format!("{}:{}", entry.table, entry.resource_id);
        let request = EnvironmentImportApplyRequest {
            pull_id: pull_id.into(),
            selected_resource_keys: chosen.iter().map(key).collect(),
            confirm_environment_name: Some("PROD".into()),
        };
        match self.environment(P::ImportApplyRequest(request)).await {
            P::ImportApplyResponse(answer) => answer,
            other => panic!("{other:?}"),
        }
    }

    /// The things of this server among `entries`: the database is shared by the
    /// tests of the bus, and flows belong to no organization.
    fn own<'a>(&self, entries: &'a [EnvironmentDiffEntry]) -> Vec<&'a EnvironmentDiffEntry> {
        let ids = [
            bus_of(&self.topic),
            bus_of(&self.bridge),
            self.service.clone(),
            self.prompt.clone(),
            self.flow.clone(),
            self.process.clone(),
            self.schedule.clone(),
        ];
        entries
            .iter()
            .filter(|entry| ids.contains(&entry.resource_id))
            .collect()
    }

    async fn remove_everything_but_the_pattern(&self) {
        self.scheduler().delete(&self.schedule, &self.user).unwrap();
        repository::delete_flow(&self.db, &self.flow).unwrap();
        prompts::delete(&self.db, &self.prompt, None).unwrap();
        let sql = "DELETE FROM bpmn_definitions WHERE definition_id = ?1";
        let deleted = self.db.write().unwrap().execute(sql, [&self.process]);
        assert_eq!(deleted.unwrap(), 1);
        let services = self
            .ctx
            .state
            .router
            .flow_dispatcher()
            .unwrap()
            .external_services()
            .unwrap();
        assert!(services
            .delete(&self.org, &self.service, &self.user)
            .unwrap());
        let BusPayload::BridgeListResponse { bridges, .. } =
            self.bus(BusPayload::BridgeListRequest {}).await
        else {
            panic!("bridges")
        };
        self.bus(BusPayload::BridgeDeleteRequest {
            bridge_id: bridges[0].bridge_id.clone(),
            confirm_name: self.bridge.clone(),
        })
        .await;
        self.bus(BusPayload::TopicDeleteRequest {
            name: self.topic.clone(),
            generation: None,
        })
        .await;
    }
}

fn wording(content: &str) -> prompts::Draft<'_> {
    prompts::Draft {
        name: "Styl odpowiedzi",
        description: "",
        content,
        note: "",
    }
}

fn kinds(entries: &[&EnvironmentDiffEntry]) -> Vec<String> {
    let mut kinds: Vec<String> = entries.iter().map(|entry| entry.table.clone()).collect();
    kinds.sort();
    kinds
}

fn needs(entries: &[EnvironmentDiffEntry], table: &str) -> Vec<(String, String, String)> {
    let entry = entries
        .iter()
        .find(|entry| entry.table == table)
        .expect("the entry");
    let need = entry.needs.iter();
    need.map(|need| (need.kind.clone(), need.name.clone(), need.block.clone()))
        .collect()
}

fn own_need(kind: &str, name: &str, block: &str) -> (String, String, String) {
    (kind.into(), name.into(), block.into())
}

#[tokio::test]
async fn the_address_of_a_description_leaves_the_server_without_its_key() {
    let (_guard, db) = bus_fixture();
    let server = Server::new(db).await;
    let described = ExternalServiceForm {
        name: format!("Laboratorium {}", server.topic),
        openapi_url: format!("https://lab.example/opis.json?token={ADDRESS_KEY}"),
        ..form("https://lab.example")
    };
    server
        .ctx
        .state
        .router
        .flow_dispatcher()
        .unwrap()
        .external_services()
        .unwrap()
        .save(&server.org, None, 0, described, None, &server.user)
        .unwrap();
    let text = String::from_utf8(server.export().await).unwrap();
    assert!(text.contains("lab.example/opis.json?token=[redacted]"));
    assert!(!text.contains(ADDRESS_KEY), "a key left the server");
}

#[tokio::test]
async fn a_bundle_brings_everything_back_without_secrets_and_switched_off() {
    let (_guard, db) = bus_fixture();
    let server = Server::new(db.clone()).await;
    let archive = server.export().await;
    let text = String::from_utf8(archive.clone()).unwrap();
    for secret in [BRIDGE_PASSWORD, SERVICE_KEY, ADDRESS_KEY] {
        assert!(!text.contains(secret), "a secret left the server");
    }

    let pull = server.upload(archive.clone()).await;
    let same = server.preview(&pull).await;
    assert!(server.own(&same.added).is_empty(), "{:?}", same.added);
    assert!(server.own(&same.changed).is_empty(), "{:?}", same.changed);

    server.remove_everything_but_the_pattern().await;
    let new = server.preview(&pull).await;
    let chosen = server.own(&new.added);
    assert_eq!(
        kinds(&chosen),
        [
            "bus_bridge",
            "bus_topic",
            "external_service",
            "flows",
            "process",
            "prompt",
            "schedule"
        ]
    );
    let done = server.import(&pull, &chosen).await;
    assert_eq!(done.failed, [], "nothing is refused");
    assert_eq!(done.imported.len(), 7);

    // What the person still has to do, with the block that waits for it.
    assert_eq!(
        needs(&done.imported, "flows"),
        [own_need("models", "model-ktorego-nie-ma", "Opisz wynik")]
    );
    assert_eq!(
        needs(&done.imported, "external_service"),
        [
            own_need("secret", "token", ""),
            own_need("access", "", ""),
            own_need("enable", "", "")
        ]
    );
    assert_eq!(
        needs(&done.imported, "bus_bridge"),
        [
            own_need("secret", "password", ""),
            own_need("enable", "", "")
        ]
    );
    assert_eq!(
        needs(&done.imported, "schedule"),
        [own_need("enable", "", "")]
    );

    assert_eq!(
        needs(&done.imported, "process"),
        [own_need("publish_process", "", "")]
    );

    // The block finds the version it holds on to, not the newest one.
    let text = |version| prompts::text(&db, &server.prompt, version).unwrap();
    let held = text(Some(&*server.first_version));
    assert_eq!(held.as_deref(), Some("Pisz krótko."));
    assert_eq!(text(None).as_deref(), Some("Pisz jednym zdaniem."));

    // Nothing starts and nothing is called before someone has looked at it.
    let (process, _) = processes::get_definition(&db, &server.actor(), &server.process).unwrap();
    assert_eq!(process.published_version, None);
    let schedule = schedules::get(&db, &server.schedule)
        .unwrap()
        .expect("the schedule");
    assert!(!schedule.enabled);
    assert_eq!(
        schedule.created_by_user_id.as_deref(),
        Some(server.user.as_str())
    );
    assert_eq!(schedule.org_id(), server.org);
    let input: Value = serde_json::from_str(&schedule.payload_json).unwrap();
    assert_eq!(input, json!({ "dzien": "wczoraj" }));
    let services = server
        .ctx
        .state
        .router
        .flow_dispatcher()
        .unwrap()
        .external_services()
        .unwrap();
    let service = services
        .detail(&server.org, &server.service)
        .unwrap()
        .expect("the service");
    assert!(!service.form.enabled && service.secret_missing);
    let files = repository::external_services::files(&db, &server.service).unwrap();
    assert!(files.is_some(), "a SOAP service comes with its description");
    let BusPayload::BridgeListResponse { bridges, .. } =
        server.bus(BusPayload::BridgeListRequest {}).await
    else {
        panic!("bridges")
    };
    assert_eq!(bridges.len(), 1);
    assert!(!bridges[0].enabled);

    let pull = server.upload(archive).await;
    let again = server.preview(&pull).await;
    assert!(server.own(&again.added).is_empty(), "{:?}", again.added);
    assert!(server.own(&again.changed).is_empty(), "{:?}", again.changed);
}

#[tokio::test]
async fn a_changed_flow_goes_to_history_and_a_later_change_is_not_written_over() {
    let (_guard, db) = bus_fixture();
    let server = Server::new(db.clone()).await;
    let archive = server.export().await;
    let here = |name: &str, prompt: &str| {
        let version = repository::get_flow(&db, &server.flow)
            .unwrap()
            .unwrap()
            .version;
        let graph = server.graph(prompt);
        repository::update_flow(
            &db,
            &server.flow,
            version,
            &server.flow_params(name, &graph),
        )
        .unwrap();
    };
    here("Wynik do rejestru", "opis na tym serwerze");
    let newer = server.write_prompt("Pisz całym akapitem.");
    let topic = BusPayload::TopicUpdateRequest {
        name: server.topic.clone(),
        options: BusTopicOptionsWire {
            description: Some("Inny opis".into()),
            ..Default::default()
        },
    };
    server.bus(topic).await;

    let pull = server.upload(archive).await;
    let preview = server.preview(&pull).await;
    let changed = server.own(&preview.changed);
    assert_eq!(kinds(&changed), ["bus_topic", "flows", "prompt"]);
    let of = |kind: &str| changed.iter().find(|entry| entry.table == kind).unwrap();
    let (flow, prompt) = (of("flows"), of("prompt"));
    assert!(flow.keeps_history && prompt.keeps_history);
    let [change] = &prompt.changes[..] else {
        panic!("{:?}", prompt.changes)
    };
    assert_eq!(change.field, "content");
    assert_eq!(change.before.as_deref(), Some("Pisz całym akapitem."));
    assert_eq!(change.after.as_deref(), Some("Pisz jednym zdaniem."));
    let change = &flow.changes[0];
    assert_eq!(
        (change.part.as_str(), change.field.as_str()),
        ("Opisz wynik", "system_prompt")
    );
    assert_eq!(change.before.as_deref(), Some("opis na tym serwerze"));
    assert_eq!(change.after.as_deref(), Some("opis"));

    here("Zmieniony po podglądzie", "opis na tym serwerze");
    let done = server.import(&pull, &changed).await;
    assert_eq!(done.imported.len(), 2, "the topic and the prompt");
    let text = |version| prompts::text(&db, &server.prompt, version).unwrap();
    assert_eq!(text(None).as_deref(), Some("Pisz jednym zdaniem."));
    assert_eq!(text(Some(&*newer)).as_deref(), Some("Pisz całym akapitem."));
    assert_eq!(done.failed.len(), 1);
    assert_eq!(done.failed[0].reason, "import.changed_here");
    let name = |db: &DbPool| {
        repository::get_flow(db, &server.flow)
            .unwrap()
            .unwrap()
            .name
    };
    assert_eq!(name(&db), "Zmieniony po podglądzie");

    // The person looks again and imports it.
    let preview = server.preview(&pull).await;
    let done = server.import(&pull, &server.own(&preview.changed)).await;
    assert_eq!((done.imported.len(), done.failed.len()), (1, 0));
    assert_eq!(name(&db), "Wynik do rejestru");
    let versions = repository::list_flow_versions(&db, &server.flow).unwrap();
    assert!(
        versions
            .iter()
            .any(|kept| kept.name == "Zmieniony po podglądzie"),
        "{versions:?}"
    );
}

/// A service step with `implementation` and one value it is given.
fn step(name: &str, implementation: ServiceImplementation, given: (&str, &str)) -> ProcessModel {
    let mut model = service_model("", Default::default());
    model.nodes[1].name = name.into();
    if let ProcessNodeKind::ServiceTask {
        input_mapping,
        implementation: here,
        ..
    } = &mut model.nodes[1].kind
    {
        input_mapping.insert(given.0.into(), given.1.into());
        *here = implementation;
    }
    model
}

/// A person can type a password into a header of a call or into a value a tool is
/// given, and no server hands it over or loses its own.
#[tokio::test]
async fn a_password_typed_into_a_block_or_a_step_stays_on_its_server() {
    let (_guard, db) = bus_fixture();
    let mut server = Server::new(db.clone()).await;
    let set_flow = |server: &Server, header: &str| {
        let mut graph: Value = serde_json::from_str(&server.graph("opis")).unwrap();
        graph["nodes"][2]["config"]["headers"] = json!({ "X-Oddzial": header });
        let graph = graph.to_string();
        let params = server.flow_params("Wynik do rejestru", &graph);
        let here = repository::get_flow(&db, &server.flow).unwrap().unwrap();
        repository::update_flow(&db, &server.flow, here.version, &params).unwrap();
    };
    let block = |header: &str| ServiceImplementation::Block {
        node_type: "external_service".into(),
        config: json!({ "service_id": "s", "path": "/wyniki", "headers": { "Authorization": header } }),
    };
    let tool = ServiceImplementation::AddonTool {
        addon_id: "kalendarz".into(),
        tool_name: "dodaj".into(),
    };
    let mut model = step(
        "Wyślij wynik",
        block("'Bearer token-kroku-9932'"),
        ("payload", "vars.wynik"),
    );
    let mut second = step("Dodaj termin", tool, ("opis", "'haslo-narzedzia-5543'"))
        .nodes
        .remove(1);
    second.id = "Tool".into();
    model.nodes.push(second);
    let save = |server: &Server, id: Option<&str>, revision: u64, model: &ProcessModel| {
        let stamp = processes::CommandStamp {
            command_id: uuid::Uuid::new_v4().to_string(),
            request_hash: processes::request_hash(&"typed").unwrap(),
        };
        processes::save_definition(
            &db,
            &server.actor(),
            &stamp,
            id,
            revision,
            "Termin",
            "",
            model,
        )
        .unwrap()
    };
    set_flow(&server, "'klucz-naglowka-8821'");
    server.process = save(&server, None, 0, &model).definition_id;

    let archive = server.export().await;
    let text = String::from_utf8(archive.clone()).unwrap();
    let typed = [
        "klucz-naglowka-8821",
        "token-kroku-9932",
        "haslo-narzedzia-5543",
    ];
    for secret in typed {
        assert!(!text.contains(secret), "{secret} left the server");
    }
    let pull = server.upload(archive.clone()).await;
    let same = server.preview(&pull).await;
    assert!(server.own(&same.changed).is_empty(), "{:?}", same.changed);

    // A server where nobody has typed them yet waits for them, block by block.
    server.remove_everything_but_the_pattern().await;
    let new = server.preview(&pull).await;
    let done = server.import(&pull, &server.own(&new.added)).await;
    assert_eq!(done.failed, [], "nothing is refused");
    assert!(needs(&done.imported, "flows").contains(&own_need(
        "typed",
        "X-Oddzial",
        "Zapisz w rejestrze"
    )));
    let waiting = needs(&done.imported, "process");
    for need in [
        own_need("typed", "Authorization", "Wyślij wynik"),
        own_need("typed", "opis", "Dodaj termin"),
    ] {
        assert!(waiting.contains(&need), "{waiting:?}");
    }

    // What this server has in the same places is neither shown nor written over.
    set_flow(&server, "'klucz-tutejszy-1177'");
    let (draft, _) = processes::get_definition(&db, &server.actor(), &server.process).unwrap();
    let mut here = model.clone();
    here.nodes[1].name = "Wyślij opis".into();
    if let ProcessNodeKind::ServiceTask { implementation, .. } = &mut here.nodes[1].kind {
        *implementation = block("'Bearer token-tutejszy-2288'");
    }
    save(&server, Some(&server.process), draft.draft_revision, &here);
    let pull = server.upload(archive).await;
    let preview = server.preview(&pull).await;
    let changed = server.own(&preview.changed);
    assert_eq!(kinds(&changed), ["process"]);
    assert!(!format!("{preview:?}").contains("tutejszy"));
    let done = server.import(&pull, &changed).await;
    assert_eq!(done.failed, [], "nothing is refused");
    let (draft, _) = processes::get_definition(&db, &server.actor(), &server.process).unwrap();
    let model = serde_json::to_string(&draft.model).unwrap();
    assert!(model.contains("Wyślij wynik") && model.contains("token-tutejszy-2288"));
    assert!(needs(&done.imported, "process")
        .iter()
        .all(|need| need.0 != "typed"));
}

/// A flow whose block writes to a bucket the importing person may not use is not
/// written, and the entry says why; the flow of this server stays as it was. Who chose
/// the bucket where the bundle was made counts for nothing here.
#[tokio::test]
async fn a_flow_with_a_bucket_its_importer_may_not_use_stays_out() {
    let (_guard, db) = bus_fixture();
    let server = Server::new(db.clone()).await;
    let here = repository::get_flow(&db, &server.flow).unwrap().unwrap();
    let with_bucket = json!({
        "nodes": [
            { "id": "t", "type": "trigger", "config": {} },
            { "id": "f", "type": "file", "label": "Wynik do bucketu",
              "config": { "action": "write", "name": "wynik-{payload.numer}.json",
                          "place": { "kind": "bucket", "instance": "s3-ktorego-nie-ma",
                                     "bucket": "wyniki" },
                          "granted_by": "konto-z-innego-serwera" } },
        ],
        "edges": [{ "from": "t", "to": "f", "from_port": "text", "to_port": "in" }]
    })
    .to_string();
    let params = server.flow_params("Wynik do bucketu", &with_bucket);
    repository::update_flow(&db, &server.flow, here.version, &params).unwrap();
    let archive = server.export().await;
    let now = repository::get_flow(&db, &server.flow).unwrap().unwrap();
    let params = server.flow_params(&here.name, &here.flow_json);
    repository::update_flow(&db, &server.flow, now.version, &params).unwrap();

    let pull = server.upload(archive).await;
    let preview = server.preview(&pull).await;
    let changed = server.own(&preview.changed);
    let flows: Vec<_> = changed
        .iter()
        .copied()
        .filter(|entry| entry.table == "flows")
        .collect();
    assert_eq!(flows.len(), 1, "{changed:?}");
    let done = server.import(&pull, &flows).await;
    assert_eq!(done.imported, []);
    let [failed] = &done.failed[..] else {
        panic!("{:?}", done.failed)
    };
    let says = "block 'Wynik do bucketu': you may not write files to the bucket 'wyniki'";
    assert!(failed.reason.contains(says), "{}", failed.reason);
    let kept = repository::get_flow(&db, &server.flow).unwrap().unwrap();
    assert_eq!(kept.flow_json, here.flow_json);
}
