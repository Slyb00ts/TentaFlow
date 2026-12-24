// ===== File: dispatch/picture_tests.rs - a question with a picture, from the upload to a stand-in engine =====
//
// No text reaches a model before the classifier has read it, so the tests that ask
// a question need the real one, as `flow_engine/node_adapters/llm_tools_tests.rs` does.

use super::*;

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use image::{ImageFormat, Rgb, RgbImage};
use tentaflow_protocol::documents::DocumentsPayload;
use tentaflow_protocol::image_apps::ImageAppsPayload;
use tentaflow_protocol::{ChatMessage, ChatStreamRequest, MessageBody};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::addon::AddonManager;
use crate::agents::AgentService;
use crate::db::repository::resource_permissions;
use crate::db::seed::DEFAULT_CHAT_FLOW_ID;
use crate::dispatch::state::AppState;
use crate::dispatch::subscription::{
    find_stream_handler, SubscriptionEvent, SubscriptionKey, SubscriptionRegistry,
};
use crate::dispatch::{dispatch, test_handler_context};
use crate::flow_engine::blob_store::BlobRef;
use crate::services::mesh_registry::MeshServicesRegistry;
use crate::services::org::DEFAULT_ORG_ID;
use crate::services_repo::services::{DeployMethod, NewService, ServiceStatus};

const NODE: &str = "node";
const READER: &str = "reads-pictures";
const ANSWER: &str = "Na etykiecie jest numer 7.";

// ---- a server with models ----

/// A server whose chat works: its usual flow answers through the agent service.
fn server() -> Arc<AppState> {
    let state = AppState::for_test();
    let addons = AddonManager::new(state.db.clone(), state.settings_cipher.clone());
    let addons = Arc::new(addons.expect("addon manager"));
    let agents = Arc::new(AgentService::new(state.db.clone(), addons));
    let dispatcher = state.router.flow_dispatcher().unwrap();
    dispatcher.set_agent_service(agents);
    state
}

/// An engine that answers every question, or fails with `status`.
async fn engine(status: u16, delay: Duration) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            if status != 200 {
                return ResponseTemplate::new(status).set_body_string("no memory left");
            }
            let sent: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let id = serde_json::json!({ "id": "c", "created": 1, "model": READER });
            let mut answer = id.as_object().unwrap().clone();
            let choice = |key: &str| {
                serde_json::json!([{ "index": 0, "finish_reason": "stop",
                    key: { "role": "assistant", "content": ANSWER } }])
            };
            if sent["stream"] == true {
                answer.insert("object".into(), "chat.completion.chunk".into());
                answer.insert("choices".into(), choice("delta"));
                let body = format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    serde_json::to_string(&answer).unwrap()
                );
                return ResponseTemplate::new(200)
                    .set_delay(delay)
                    .set_body_raw(body, "text/event-stream");
            }
            answer.insert("object".into(), "chat.completion".into());
            answer.insert("choices".into(), choice("message"));
            ResponseTemplate::new(200)
                .set_delay(delay)
                .set_body_json(answer)
        })
        .mount(&server)
        .await;
    server
}

struct Model<'a> {
    name: &'a str,
    capabilities: &'a str,
    method: DeployMethod,
    version: bool,
}

const LOCAL: Model<'static> = Model {
    name: READER,
    capabilities: r#"["chat","image_input"]"#,
    method: DeployMethod::Docker,
    version: true,
};

/// Runs `models` on the server of `state`, all of them answered by `engine`.
fn deploy(state: &AppState, engine: &str, models: &[Model<'_>]) {
    let conn = state.db.write().unwrap();
    for model in models {
        let mut service = NewService::minimal(
            "vllm",
            model.method,
            crate::services::transport::Transport::HttpDirect,
        );
        service.category = "llm".into();
        service.status = ServiceStatus::Running;
        service.endpoint_url = Some(engine.to_owned());
        let service_id = crate::services_repo::services::insert(&conn, &service).unwrap();
        crate::services_repo::models::insert(
            &conn,
            &crate::services_repo::models::NewModel {
                service_id,
                model_name: model.name.into(),
                display_name: None,
                capabilities: model.capabilities.into(),
                context_length: None,
                quantization: None,
                is_default: true,
            },
        )
        .unwrap();
        if model.version {
            conn.execute(
                "INSERT INTO compliance_model_versions
                   (org_id, service_id, model_id, model_version, source, actor_id, updated_at)
                 VALUES (?1, ?2, ?3, 'v1', 'provider', 'admin', '2026-01-01')",
                rusqlite::params![DEFAULT_ORG_ID, service_id.to_string(), model.name],
            )
            .unwrap();
        }
    }
    drop(conn);
    let services = crate::services::snapshot_builder::build_local_snapshot(&state.db, NODE);
    let services = services.unwrap();
    let manager = &state.service_manager;
    for service in &services {
        let handle = crate::services::handles_cache::build_handle(service, None).unwrap();
        manager.live_handles.insert(NODE.into(), service.id, handle);
    }
    let registry = MeshServicesRegistry::new();
    registry.replace_local(NODE.into(), services);
    *manager.mesh_services_registry.write() = Some(Arc::new(registry));
    state.router.rebuild_catalog().unwrap();
}

fn policy(state: &AppState, mode: &str) {
    state
        .db
        .write()
        .unwrap()
        .execute(
            "INSERT INTO compliance_data_policy(org_id,enforcement,revision,actor_id,changed_at)
             VALUES(?1,?2,1,'admin','2026-01-01T00:00:00Z')",
            [DEFAULT_ORG_ID, mode],
        )
        .unwrap();
}

/// Somebody who may use the chat and `models`.
fn person(state: &Arc<AppState>, name: &str, models: &[&str]) -> HandlerContext {
    let account = repository::NewUserAccount {
        username: name,
        password_hash: "hash",
        display_name: name,
        email: &format!("{name}@example.test"),
        role: "user",
    };
    let id = repository::create_user_account_with_rights(&state.db, &account, &[]).unwrap();
    let flow = [("flow", DEFAULT_CHAT_FLOW_ID)];
    let models = models.iter().map(|model| ("model", *model));
    for (kind, resource) in flow.into_iter().chain(models) {
        resource_permissions::set(&state.db, kind, resource, "user", &id, "allow").unwrap();
    }
    let mut ctx = test_handler_context(state.clone(), Some("user"), None);
    ctx.session = SessionAuth::UserSession {
        user_id: uuid::Uuid::parse_str(&id).unwrap().into_bytes(),
        role: Some("user".into()),
    };
    ctx
}

// ---- pictures and uploads ----

/// A picture whose bytes compress badly, so a piece of it can be recognized anywhere.
fn png(width: u32, height: u32) -> Vec<u8> {
    let noise = |x: u32, y: u32| (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)) as u8;
    let picture = RgbImage::from_fn(width, height, |x, y| {
        Rgb([noise(x, y), noise(y, x), noise(x + y, x)])
    });
    let mut file = Cursor::new(Vec::new());
    picture.write_to(&mut file, ImageFormat::Png).unwrap();
    file.into_inner()
}

/// The first bytes of a PNG file that says it is this large.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut chunk = b"IHDR".to_vec();
    chunk.extend(width.to_be_bytes());
    chunk.extend(height.to_be_bytes());
    chunk.extend([8, 2, 0, 0, 0]);
    let mut crc = !0u32;
    for byte in &chunk {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    file.extend(13u32.to_be_bytes());
    file.extend(chunk);
    file.extend((!crc).to_be_bytes());
    // The data starts here; a reader that only wants the size never needs it.
    file.extend(b"\0\0\0\0IDAT");
    file
}

async fn send_chunk(ctx: &HandlerContext, id: &str, seq: u32, total: u32, bytes: &[u8]) {
    let chunk = DocumentsPayload::UploadChunkRequest {
        upload_id: id.into(),
        seq,
        total_chunks: total,
        bytes: bytes.to_vec(),
    };
    let (answer, failed) = dispatch(&MessageBody::DocumentsBody(chunk), ctx).await;
    assert!(!failed, "{answer:?}");
}

async fn staged(ctx: &HandlerContext, bytes: &[u8]) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    send_chunk(ctx, &id, 0, 1, bytes).await;
    id
}

// ---- a question ----

struct Asked<'a> {
    model: &'a str,
    question: &'a str,
    picture: Option<String>,
    flow: Option<&'a str>,
    session: Option<&'a str>,
}

fn request(asked: Asked<'_>) -> MessageBody {
    MessageBody::ChatStreamRequestBody(ChatStreamRequest {
        model_id: asked.model.into(),
        messages: vec![ChatMessage {
            role: "user".into(),
            content: asked.question.into(),
            reasoning_content: None,
        }],
        temperature: None,
        max_tokens: None,
        flow_id: asked.flow.map(str::to_owned),
        session_id: asked.session.map(str::to_owned),
        attachments: Vec::new(),
        picture: asked.picture,
        turn_id: asked.session.map(|_| uuid::Uuid::new_v4().to_string()),
        repeat_of: None,
    })
}

/// Everything the person reads as the answer.
async fn answer(ctx: &HandlerContext, asked: Asked<'_>) -> String {
    let (sub, mut events) =
        SubscriptionRegistry::new().create(SubscriptionKey::new(ctx.connection_id, 1), None);
    let handler = find_stream_handler("ChatStreamRequest").unwrap();
    (handler.handler_fn)(request(asked), ctx.clone(), sub);
    let mut said = String::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv()).await;
        match event.expect("the question got no end") {
            Some(SubscriptionEvent::Chunk(MessageBody::ChatStreamChunkBody(chunk))) => {
                said.push_str(&chunk.delta)
            }
            Some(SubscriptionEvent::Chunk(_)) => {}
            Some(SubscriptionEvent::End(_)) | None => return said,
            Some(SubscriptionEvent::Error(error)) => panic!("{error:?}"),
        }
    }
}

async fn classifier() {
    tokio::task::spawn_blocking(crate::compliance::privacy::installed_detector)
        .await
        .unwrap()
        .expect("the pinned classifier and ONNX Runtime are installed");
}

/// The messages of the last request the engine got.
async fn last_messages(engine: &MockServer) -> Vec<serde_json::Value> {
    let requests = engine.received_requests().await.unwrap();
    let last: serde_json::Value =
        serde_json::from_slice(&requests.last().expect("the engine was asked").body).unwrap();
    last["messages"].as_array().unwrap().clone()
}

fn pictures_in(messages: &[serde_json::Value]) -> Vec<&str> {
    let parts = messages.iter().filter_map(|m| m["content"].as_array());
    parts
        .flatten()
        .filter_map(|part| part["image_url"]["url"].as_str())
        .collect()
}

// ---- what is left behind ----

/// Every value of every table, one after another.
fn everything_stored(state: &AppState) -> Vec<u8> {
    let conn = state.db.read().unwrap();
    let mut tables = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap();
    let tables: Vec<String> = tables
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut stored = Vec::new();
    for table in tables {
        let mut rows = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns = rows.column_count();
        let mut rows = rows.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for column in 0..columns {
                use rusqlite::types::ValueRef;
                if let ValueRef::Text(bytes) | ValueRef::Blob(bytes) = row.get_ref(column).unwrap()
                {
                    stored.extend_from_slice(bytes);
                    stored.push(0);
                }
            }
        }
    }
    stored
}

fn contains(stored: &[u8], piece: &[u8]) -> bool {
    stored.windows(piece.len()).any(|window| window == piece)
}

/// The names of pictures held in memory for a run, as the log of the run knows them.
fn temporary_names(stored: &[u8]) -> Vec<String> {
    let stored = String::from_utf8_lossy(stored);
    let mut names: Vec<String> = stored
        .match_indices("temporary-")
        .filter_map(|(at, _)| stored.get(at..at + "temporary-".len() + 36))
        .map(str::to_owned)
        .collect();
    names.sort();
    names.dedup();
    names
}

async fn is_held(state: &AppState, name: &str) -> bool {
    let blobs = state.router.flow_dispatcher().unwrap().frame_blobs();
    let picture = BlobRef {
        id: name.into(),
        ..Default::default()
    };
    blobs.get(&picture).await.is_ok()
}

fn assert_no_trace_of(state: &AppState, picture: &[u8]) -> Vec<u8> {
    let stored = everything_stored(state);
    let sent = base64::engine::general_purpose::STANDARD.encode(picture);
    let middle = sent.len() / 2;
    assert!(!contains(&stored, &sent.as_bytes()[middle..middle + 40]));
    let middle = picture.len() / 2;
    assert!(!contains(&stored, &picture[middle..middle + 24]));
    stored
}

// ---- tests ----

#[tokio::test(flavor = "multi_thread")]
async fn the_model_gets_the_picture_with_the_question_and_nothing_keeps_it() {
    classifier().await;
    let state = server();
    let engine = engine(200, Duration::ZERO).await;
    deploy(&state, &engine.uri(), &[LOCAL]);
    let ctx = person(&state, "ola", &[READER]);
    let picture = png(64, 48);
    let sent = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&picture)
    );

    let upload = staged(&ctx, &picture).await;
    let said = answer(
        &ctx,
        Asked {
            model: READER,
            question: "Co jest na etykiecie?",
            picture: Some(upload.clone()),
            flow: Some(DEFAULT_CHAT_FLOW_ID),
            session: Some("rozmowa"),
        },
    )
    .await;
    assert_eq!(said, ANSWER);
    let messages = last_messages(&engine).await;
    assert_eq!(pictures_in(&messages), [&sent], "the original, once");
    let asked = messages.last().unwrap()["content"].as_array().unwrap();
    assert_eq!(asked[0]["text"], "Co jest na etykiecie?");

    let stored = assert_no_trace_of(&state, &picture);
    // The words for the model are not a part of what the person wrote.
    assert!(!contains(&stored, b"you cannot see it any more"));
    for name in temporary_names(&stored) {
        assert!(!is_held(&state, &name).await, "{name} stays in memory");
    }

    // The next question carries no picture, and the model is told it sees none.
    let said = answer(
        &ctx,
        Asked {
            model: READER,
            question: "A jaki ma kolor?",
            picture: None,
            flow: Some(DEFAULT_CHAT_FLOW_ID),
            session: Some("rozmowa"),
        },
    )
    .await;
    assert_eq!(said, ANSWER);
    let messages = last_messages(&engine).await;
    assert!(pictures_in(&messages).is_empty());
    let before = messages
        .iter()
        .filter_map(|message| message["content"].as_str())
        .find(|text| text.starts_with("Co jest na etykiecie?"))
        .expect("the first question is a part of the conversation");
    assert!(before.contains("you cannot see it any more"), "{before}");

    // The upload was used up by the first question.
    let said = answer(
        &ctx,
        Asked {
            model: READER,
            question: "Jeszcze raz",
            picture: Some(upload),
            flow: Some(DEFAULT_CHAT_FLOW_ID),
            session: Some("rozmowa"),
        },
    )
    .await;
    assert_eq!(said, "[routing error] chat picture refused (gone)");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_asked_without_a_flow_leaves_no_picture_in_the_log() {
    classifier().await;
    let state = AppState::for_test();
    let engine = engine(200, Duration::ZERO).await;
    deploy(&state, &engine.uri(), &[LOCAL]);
    let ctx = person(&state, "ola", &[READER]);
    let picture = png(64, 48);
    let asked = Asked {
        model: READER,
        question: "Co jest na etykiecie?",
        picture: Some(staged(&ctx, &picture).await),
        flow: None,
        session: None,
    };
    assert_eq!(answer(&ctx, asked).await, ANSWER);
    assert_eq!(pictures_in(&last_messages(&engine).await).len(), 1);
    assert_no_trace_of(&state, &picture);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_published_application_asks_what_its_author_tried_out() {
    classifier().await;
    let state = AppState::for_test();
    let engine = engine(200, Duration::ZERO).await;
    deploy(&state, &engine.uri(), &[LOCAL]);
    let instruction = "Odczytaj {numer} z etykiety.";
    let mut author = person(&state, "autor", &[READER]);
    let picture = png(64, 48);
    let tried = Asked {
        model: READER,
        question: instruction,
        picture: Some(staged(&author, &picture).await),
        flow: None,
        session: None,
    };
    assert_eq!(answer(&author, tried).await, ANSWER);
    let tried = last_messages(&engine).await;

    let group = repository::create_group(&state.db, "Magazyn", "").unwrap();
    let ola = person(&state, "ola", &[]);
    let ola_id = model_rights::person(&ola).unwrap();
    repository::add_user_to_group(&state.db, &group, &ola_id).unwrap();
    if let SessionAuth::UserSession { role, .. } = &mut author.session {
        *role = Some("power_user".into());
    }
    let publish = MessageBody::ImageAppsBody(ImageAppsPayload::SaveRequest {
        id: None,
        version: None,
        name: "Odczyt etykiety".into(),
        description: String::new(),
        instruction: instruction.into(),
        model: READER.into(),
        groups: vec![group],
    });
    let id = match dispatch(&publish, &author).await {
        (MessageBody::ImageAppsBody(ImageAppsPayload::SavedResponse { id }), false) => id,
        other => panic!("{other:?}"),
    };

    // Somebody of the group, without a right to the model itself. The console names none.
    let asked = Asked {
        model: "",
        question: "",
        picture: Some(staged(&ola, &picture).await),
        flow: Some(&id),
        session: None,
    };
    assert_eq!(answer(&ola, asked).await, ANSWER);
    assert_eq!(last_messages(&engine).await, tried);
    let stored = assert_no_trace_of(&state, &picture);
    for name in temporary_names(&stored) {
        assert!(!is_held(&state, &name).await, "{name} stays in memory");
    }

    // The application lends its model only to its own question.
    let calls = engine.received_requests().await.unwrap().len();
    let asked = Asked {
        model: READER,
        question: "",
        picture: Some(staged(&ola, &picture).await),
        flow: Some(&id),
        session: None,
    };
    let said = answer(&ola, asked).await;
    assert_eq!(said, format!("[routing error] no right to use '{READER}'"));
    assert_eq!(engine.received_requests().await.unwrap().len(), calls);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_and_a_stopped_answer_free_the_picture_too() {
    classifier().await;
    for (status, delay) in [(500, 0), (200, 30)] {
        let state = server();
        let engine = engine(status, Duration::from_secs(delay)).await;
        deploy(&state, &engine.uri(), &[LOCAL]);
        let ctx = person(&state, "ola", &[READER]);
        let picture = png(64, 48);
        let asked = request(Asked {
            model: READER,
            question: "Co jest na etykiecie?",
            picture: Some(staged(&ctx, &picture).await),
            flow: Some(DEFAULT_CHAT_FLOW_ID),
            session: Some("rozmowa"),
        });
        let subscriptions = SubscriptionRegistry::new();
        let key = SubscriptionKey::new(ctx.connection_id, 1);
        let (sub, _events) = subscriptions.create(key, None);
        let handler = find_stream_handler("ChatStreamRequest").unwrap();
        (handler.handler_fn)(asked, ctx.clone(), sub);
        let until = tokio::time::Instant::now() + Duration::from_secs(20);
        while engine.received_requests().await.unwrap().is_empty() {
            assert!(
                tokio::time::Instant::now() < until,
                "nobody asked the engine"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        subscriptions.cancel(key);
        loop {
            let names = temporary_names(&everything_stored(&state));
            let mut held = false;
            for name in &names {
                held |= is_held(&state, name).await;
            }
            if !names.is_empty() && !held {
                break;
            }
            assert!(
                tokio::time::Instant::now() < until,
                "status {status}: {names:?} stay in memory"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_no_trace_of(&state, &picture);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_stays_on_this_server_and_the_person_learns_why() {
    let external = Model {
        method: DeployMethod::External,
        ..LOCAL
    };
    let unconfirmed = Model {
        version: false,
        ..LOCAL
    };
    let text = Model {
        capabilities: r#"["chat"]"#,
        ..LOCAL
    };
    for (model, mode, why) in [
        // Even where text may go to an approved service: a picture cannot be checked.
        (external, "protected", NoReader::NoModel),
        (LOCAL, "strict", NoReader::Policy),
        (unconfirmed, "local", NoReader::Version),
        (text, "local", NoReader::NoModel),
    ] {
        let state = AppState::for_test();
        let engine = engine(200, Duration::ZERO).await;
        deploy(&state, &engine.uri(), &[model]);
        policy(&state, mode);
        let ctx = person(&state, "ola", &[READER]);
        for flow in [None, Some(DEFAULT_CHAT_FLOW_ID)] {
            let found = readers(&ctx, flow, READER).await.unwrap();
            assert_eq!(found, Readers::refused(why.clone()), "{mode} {flow:?}");
            let asked = Asked {
                model: READER,
                question: "Co jest na etykiecie?",
                picture: Some(staged(&ctx, &png(8, 8)).await),
                flow,
                session: None,
            };
            let said = answer(&ctx, asked).await;
            assert_eq!(said, "[routing error] chat picture refused (model)");
        }
        assert!(engine.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn another_model_is_proposed_only_when_the_person_may_use_it() {
    let state = AppState::for_test();
    let text = Model {
        name: "reads-text",
        capabilities: r#"["chat"]"#,
        ..LOCAL
    };
    let outside = Model {
        name: "outside",
        method: DeployMethod::External,
        ..LOCAL
    };
    let other = Model {
        name: "reads-too",
        ..LOCAL
    };
    deploy(&state, "http://127.0.0.1:9", &[text, outside, LOCAL, other]);
    let mine = ["reads-text", "outside", "reads-too"];
    let ola = person(&state, "ola", &mine);
    let jan = person(&state, "jan", &["reads-text", "outside"]);

    let found = readers(&ola, Some(DEFAULT_CHAT_FLOW_ID), "reads-text").await;
    let found = found.unwrap();
    let ids: Vec<_> = found.models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(
        (found.reads, ids, found.refusal),
        (false, vec!["reads-too"], None)
    );
    let found = readers(&jan, Some(DEFAULT_CHAT_FLOW_ID), "reads-text").await;
    assert_eq!(found.unwrap(), Readers::refused(NoReader::NoRight));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flow_that_sets_its_model_says_which_one_reads_no_pictures() {
    let state = AppState::for_test();
    let text = Model {
        name: "reads-text",
        capabilities: r#"["chat"]"#,
        ..LOCAL
    };
    deploy(&state, "http://127.0.0.1:9", &[text, LOCAL]);
    let ola = person(&state, "ola", &["reads-text", READER]);
    let blocks = |block: &str, port: &str, model: &str| {
        serde_json::json!({
            "nodes": [
                {"id": "t", "type": "trigger", "config": {}},
                {"id": "m", "type": block, "config": {"model": model}},
                {"id": "o", "type": "output", "config": {}},
            ],
            "edges": [
                {"from_node": "t", "to_node": "m", "from_port": port},
                {"from_node": "m", "to_node": "o"},
            ],
        })
        .to_string()
    };
    for (id, flow, refusal) in [
        (
            "set-text",
            blocks("llm", "text", "reads-text"),
            Some(NoReader::SetModel {
                model: "reads-text".into(),
            }),
        ),
        ("set-reader", blocks("llm", "text", READER), None),
        ("own-block", blocks("vision_llm", "image", READER), None),
        (
            "no-model",
            blocks("memory", "text", ""),
            Some(NoReader::Flow),
        ),
    ] {
        let conn = state.db.write().unwrap();
        conn.execute(
            "INSERT INTO flows (id, name, flow_json, status) VALUES (?1, ?1, ?2, 'active')",
            [id, &flow],
        )
        .unwrap();
        drop(conn);
        // Without the right to the flow nothing about it is told.
        assert!(readers(&ola, Some(id), READER).await.is_err());
        let user = model_rights::person(&ola).unwrap();
        resource_permissions::set(&state.db, "flow", id, "user", &user, "allow").unwrap();
        let found = readers(&ola, Some(id), READER).await.unwrap();
        assert_eq!(
            (found.reads, found.refusal),
            (refusal.is_none(), refusal),
            "{id}"
        );
    }
}

#[test]
fn only_real_pictures_of_a_bearable_size_are_taken() {
    let small = png(8, 8);
    assert_eq!(Picture::check(small.clone()).unwrap().mime, "image/png");

    let mut gif = Cursor::new(Vec::new());
    // A name or a type says nothing: the first bytes do.
    gif.get_mut().extend(b"GIF89a\x01\0\x01\0\0\0\0;");
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    for fake in [
        gif.into_inner(),
        svg.to_vec(),
        b"photo.png".to_vec(),
        vec![],
    ] {
        assert_eq!(Picture::check(fake).unwrap_err(), Refusal::Format);
    }
    let cut = small[..12].to_vec();
    assert_eq!(Picture::check(cut).unwrap_err(), Refusal::Format);

    // 60 bytes that would unpack to 7.5 GB.
    let bomb = png_header(50_000, 50_000);
    assert!(bomb.len() < 100);
    assert_eq!(Picture::check(bomb).unwrap_err(), Refusal::Pixels);
    assert!(Picture::check(png_header(8_000, 8_000)).is_ok());

    let mut large = small;
    large.resize(MAX_BYTES + 1, 0);
    assert_eq!(Picture::check(large).unwrap_err(), Refusal::Size);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_serves_its_sender_once_and_ends_with_the_connection() {
    let state = AppState::for_test();
    let mut ola = person(&state, "ola", &[]);
    // The uploads are shared by the whole process, so the connection has to be its own.
    ola.connection_id = 880_001;
    let jan = person(&state, "jan", &[]);
    let picture = png(8, 8);

    let upload = staged(&ola, &picture).await;
    assert_eq!(take(&jan, &upload, true).unwrap_err(), Refusal::Gone);
    let discard = |upload: &str| {
        MessageBody::DocumentsBody(DocumentsPayload::UploadDiscardRequest {
            upload_id: upload.into(),
        })
    };
    // Somebody else neither takes it nor removes it.
    let (_, failed) = dispatch(&discard(&upload), &jan).await;
    assert!(!failed);
    assert_eq!(take(&ola, &upload, true).unwrap().bytes(), picture);
    assert_eq!(take(&ola, &upload, true).unwrap_err(), Refusal::Gone);

    let upload = staged(&ola, &picture).await;
    let (_, failed) = dispatch(&discard(&upload), &ola).await;
    assert!(!failed);
    assert_eq!(take(&ola, &upload, true).unwrap_err(), Refusal::Gone);

    let half = uuid::Uuid::new_v4().to_string();
    send_chunk(&ola, &half, 0, 2, &picture[..20]).await;
    assert_eq!(take(&ola, &half, true).unwrap_err(), Refusal::Gone);

    let upload = staged(&ola, &picture).await;
    documents::release_connection(ola.connection_id);
    assert_eq!(take(&ola, &upload, true).unwrap_err(), Refusal::Gone);

    // A picture beside a whole conversation belongs to no message, and is not kept either.
    let upload = staged(&ola, &picture).await;
    assert_eq!(take(&ola, &upload, false).unwrap_err(), Refusal::Message);
    assert_eq!(take(&ola, &upload, true).unwrap_err(), Refusal::Gone);
}
