//! A chat with a model whose engine takes no tools, from the `llm` block down to
//! a fake engine that refuses them the way vLLM does.

use std::sync::Arc;

use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::*;
use crate::flow_engine::dispatchers::ProgressEvent;
use crate::flow_engine::dispatchers_impl::{LlmDispatcherImpl, ModelRuntimeSlot};
use crate::flow_engine::node_adapter::test_support::{stub_ctx, CapturingProgress};
use crate::services::handles_cache::LiveHandlesCache;
use crate::services::runtime::executor::ModelRuntimeExecutor;
use crate::services_repo::services::{DeployMethod, NewService, ServiceStatus};

const MODEL: &str = "vision-model";
/// The answer of vLLM 0.34 started without `--tool-call-parser`.
const VLLM_REFUSAL: &str = r#"{"error":{"message":"\"auto\" tool choice requires --enable-auto-tool-choice and --tool-call-parser to be set","type":"BadRequestError","param":null,"code":400}}"#;

fn body(request: &Request) -> serde_json::Value {
    serde_json::from_slice(&request.body).unwrap()
}

/// An engine that answers "Dzień dobry", but refuses requests with tools.
async fn engine_without_tools() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let sent = body(request);
            if sent.get("tools").is_some() {
                return ResponseTemplate::new(400).set_body_raw(VLLM_REFUSAL, "application/json");
            }
            if sent["stream"] == true {
                let chunk = serde_json::json!({
                    "id": "c", "object": "chat.completion.chunk", "created": 1, "model": MODEL,
                    "choices": [{"index": 0, "delta": {"content": "Dzień dobry"},
                                 "finish_reason": "stop"}],
                });
                return ResponseTemplate::new(200).set_body_raw(
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                    "text/event-stream",
                );
            }
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "c", "object": "chat.completion", "created": 1, "model": MODEL,
                "choices": [{"index": 0, "finish_reason": "stop",
                             "message": {"role": "assistant", "content": "Dzień dobry"}}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            }))
        })
        .mount(&server)
        .await;
    server
}

/// A run context whose model calls take the production path to `engine`.
fn ctx_with_engine(engine: &MockServer) -> (ExecutionContext, Arc<CapturingProgress>) {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::db::migrations::run(&conn).unwrap();
    let mut service = NewService::minimal(
        "vllm",
        DeployMethod::External,
        crate::services::transport::Transport::ExternalHttp,
    );
    service.category = "llm".into();
    service.status = ServiceStatus::Running;
    service.endpoint_url = Some(engine.uri());
    let service_id = crate::services_repo::services::insert(&conn, &service).unwrap();
    crate::services_repo::models::insert(
        &conn,
        &crate::services_repo::models::NewModel {
            service_id,
            model_name: MODEL.into(),
            display_name: None,
            capabilities: r#"["chat"]"#.into(),
            context_length: None,
            quantization: None,
            is_default: true,
        },
    )
    .unwrap();
    let db: crate::db::DbPool = Arc::new(crate::db::Db::from_connection(conn));

    let snapshot = crate::services::snapshot_builder::build_local_snapshot(&db, "node").unwrap();
    let handles = Arc::new(LiveHandlesCache::new());
    handles.insert(
        "node".to_string(),
        service_id,
        crate::services::handles_cache::build_handle(&snapshot[0], None).unwrap(),
    );
    let registry = crate::services::mesh_registry::MeshServicesRegistry::new();
    registry.replace_local("node".to_string(), snapshot);
    let catalog = Arc::new(crate::services::catalog::CatalogProvider::new());
    catalog.rebuild(&registry, &db).unwrap();
    let executor = ModelRuntimeExecutor::new(
        catalog,
        Arc::new(
            crate::services::runtime::resolver::AliasResolver::new_with_static_id(
                handles,
                "node".to_string(),
            ),
        ),
        None,
        Arc::new(crate::inference::local::LocalInferenceHandler::new(
            crate::inference::shared_inference_manager(),
        )),
        Arc::new(parking_lot::RwLock::new(None)),
        Arc::new(parking_lot::RwLock::new(None)),
        Arc::new(parking_lot::RwLock::new(None)),
        None,
    );
    let runtime: ModelRuntimeSlot = Arc::new(parking_lot::RwLock::new(Some(Arc::new(executor))));

    let progress = Arc::new(CapturingProgress::new());
    let mut ctx = stub_ctx();
    ctx.llm = Arc::new(LlmDispatcherImpl::new(
        runtime,
        ctx.blobs.clone(),
        None,
        Arc::new(|| "node".to_string()),
    ));
    ctx.progress = progress.clone();
    (ctx, progress)
}

fn chat_block() -> FlowNode {
    FlowNode {
        id: "chat".into(),
        node_type: NODE_TYPE.into(),
        config: serde_json::json!({ "model": MODEL }),
        position: None,
        label: None,
        region: None,
    }
}

fn question(tool_choice: Option<&str>) -> [NodeInput; 1] {
    let mut envelope = FlowEnvelope::with_payload(FlowValue::Text("Dzień dobry".into()));
    envelope.meta.insert(
        "harness_tools".into(),
        serde_json::json!([{"name": "search_web", "description": "", "parameters": {}}]),
    );
    if let Some(choice) = tool_choice {
        envelope.meta.insert("tool_choice".into(), choice.into());
    }
    [NodeInput {
        from_node_id: "trigger".into(),
        from_port: "text".into(),
        envelope: Arc::new(envelope),
    }]
}

fn notices(progress: &CapturingProgress) -> usize {
    progress
        .events()
        .iter()
        .filter(|(_, event)| matches!(event, ProgressEvent::ToolsUnavailable { node_id } if node_id == "chat"))
        .count()
}

// Regression: Chat always offers tools, so a model whose engine takes none
// answered every message with "Odpowiedź przerwana".
#[tokio::test]
async fn a_chat_goes_on_without_the_tools_the_engine_refuses() {
    let engine = engine_without_tools().await;
    let (ctx, progress) = ctx_with_engine(&engine);

    let answer = LlmNodeAdapter
        .execute(&chat_block(), &question(None), &ctx)
        .await
        .unwrap();
    assert_eq!(answer.payload.as_text(), Some("Dzień dobry"));
    assert_eq!(notices(&progress), 1);

    let streamed: String = LlmNodeAdapter
        .produce_stream(&chat_block(), &question(None), &ctx)
        .await
        .unwrap()
        .map(|delta| match delta.unwrap() {
            EnvelopeDelta::Llm(chunk) => chunk.text_delta,
            other => panic!("expected Llm, got {other:?}"),
        })
        .collect()
        .await;
    assert_eq!(streamed, "Dzień dobry");
    assert_eq!(notices(&progress), 2);
}

#[tokio::test]
async fn a_demanded_tool_call_is_refused_not_answered_with_text() {
    let engine = engine_without_tools().await;
    let (ctx, progress) = ctx_with_engine(&engine);
    let error = LlmNodeAdapter
        .execute(&chat_block(), &question(Some("required")), &ctx)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("tools_unsupported"), "{error}");
    assert_eq!(engine.received_requests().await.unwrap().len(), 1);
    assert_eq!(notices(&progress), 0);
}
