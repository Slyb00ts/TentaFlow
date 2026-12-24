// ===== File: dispatch/external_services_tests.rs - a SOAP service from a file to a saved flow, through the ordinary dispatcher =====

use std::path::Path;

use base64::Engine as _;
use serde_json::{json, Value};
use tentaflow_protocol::message_body::FlowCreateRequest;
use tentaflow_protocol::{
    ExternalServiceFile, ExternalServiceForm, ExternalServiceLogin, ExternalServiceSoap,
};

use super::*;
use crate::db::repository;
use crate::dispatch::state::AppState;
use crate::dispatch::{dispatch, test_handler_context};
use ExternalServicePayload as P;

/// A signed-in person of the default organization, as the server sees one.
fn context(state: &Arc<AppState>, name: &str, role: &str) -> HandlerContext {
    let mail = format!("{name}@example.test");
    let account = repository::NewUserAccount {
        username: name,
        password_hash: "hash",
        display_name: name,
        email: &mail,
        role,
    };
    let user_id = repository::create_user_account_with_rights(&state.db, &account, &[]).unwrap();
    let allowed = "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1";
    let conn = state.db.write().unwrap();
    conn.execute(allowed, [&user_id]).unwrap();
    drop(conn);
    let org = crate::services::rbac::resolve_org_context(
        &state.db,
        &user_id,
        Some(crate::services::org::DEFAULT_ORG_ID),
    )
    .unwrap();
    let mut ctx = test_handler_context(state.clone(), Some(role), Some(org));
    ctx.session = SessionAuth::UserSession {
        user_id: uuid::Uuid::parse_str(&user_id).unwrap().into_bytes(),
        role: Some(role.to_string()),
    };
    ctx
}

async fn ask(ctx: &HandlerContext, request: P) -> Result<P, ProtocolError> {
    match dispatch(&MessageBody::ExternalServiceBody(request), ctx)
        .await
        .0
    {
        MessageBody::ExternalServiceBody(answer) => Ok(answer),
        MessageBody::Error(error) => Err(error),
        other => panic!("{other:?}"),
    }
}

/// The description as an administrator uploads it.
fn from_file(name: &str) -> P {
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../tentaflow-soap/tests/data");
    let bytes = std::fs::read(Path::new(data).join(name)).unwrap();
    P::LoadRequest {
        service_id: None,
        address: String::new(),
        file: Some(ExternalServiceFile {
            name: name.into(),
            content_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }),
        internal_network: false,
        login: ExternalServiceLogin::None,
        secret: None,
        ca_pem: String::new(),
    }
}

async fn save(ctx: &HandlerContext, form: ExternalServiceForm) -> Result<String, String> {
    let request = P::SaveRequest {
        service_id: None,
        expected_updated_at_ms: 0,
        form,
        secret: None,
    };
    match ask(ctx, request).await {
        Ok(P::SaveResponse { service }) => Ok(service.service_id),
        Ok(other) => panic!("{other:?}"),
        Err(error) => Err(error.message),
    }
}

/// Saves a flow of one block that calls a service; gives why it was refused.
async fn flow(ctx: &HandlerContext, service: &str, call: Value) -> Result<(), String> {
    let mut config = json!({ "service_id": service });
    let own = config.as_object_mut().unwrap();
    own.extend(call.as_object().unwrap().clone());
    let graph = json!({
        "nodes": [
            {"id": "t", "type": "trigger", "config": {}},
            {"id": "s", "type": "external_service", "label": "Rejestr", "config": config},
            {"id": "r", "type": "flow_result", "config": {}},
        ],
        "edges": [
            {"from_node": "t", "from_port": "text", "to_node": "s", "to_port": "in"},
            {"from_node": "s", "from_port": "full", "to_node": "r", "to_port": "in"},
        ],
    });
    let request = MessageBody::FlowCreateRequestBody(FlowCreateRequest {
        name: format!("Flow {}", uuid::Uuid::new_v4()),
        description: None,
        graph_json: graph.to_string(),
        published_model_name: None,
    });
    match dispatch(&request, ctx).await.0 {
        MessageBody::Error(error) => Err(error.message),
        _ => Ok(()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_soap_service_is_loaded_saved_and_called_by_a_flow() {
    let state = AppState::for_test();
    let dispatcher = state.router.flow_dispatcher().unwrap();
    dispatcher.set_external_services(Arc::new(ExternalServices::new(
        state.db.clone(),
        Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32])),
        "test-node".into(),
    )));
    let admin = context(&state, "administrator", "admin");
    let author = context(&state, "autor", "power_user");

    let refused = ask(&author, from_file("pacjenci.wsdl")).await.unwrap_err();
    assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
    let description = match ask(&admin, from_file("pacjenci.wsdl")).await {
        Ok(P::LoadResponse { description }) => description,
        other => panic!("the description is read, not {other:?}"),
    };
    assert_eq!(
        (description.kind.as_str(), description.operations),
        ("soap", 2)
    );
    let broken = ask(&admin, from_file("wcf/service.wsdl"))
        .await
        .unwrap_err();
    assert!(broken.message.starts_with("external_service.load_missing:"));

    let form = |name: &str, soap| ExternalServiceForm {
        name: name.into(),
        base_url: description.base_url.clone(),
        enabled: true,
        soap,
        ..Default::default()
    };
    let soap = |port: &str| {
        Some(ExternalServiceSoap {
            description: description.soap_description.clone(),
            port: port.into(),
            ..Default::default()
        })
    };
    let refused = save(&admin, form("Rejestr", soap("Inny"))).await;
    assert_eq!(refused.unwrap_err(), "external_service.soap_description");
    let port = &description.ports[0].port;
    let register = save(&admin, form("Rejestr", soap(port))).await.unwrap();
    let rest = save(&admin, form("Inny rejestr", None)).await.unwrap();

    let list = P::OperationsRequest {
        service_id: register.clone(),
        file: None,
    };
    let Ok(P::OperationsResponse { operations, .. }) = ask(&admin, list).await else {
        panic!("the operations of the service");
    };
    let find = &operations[0];
    assert_eq!(
        (find.operation.as_str(), find.body.as_str()),
        ("ZnajdzPacjenta", "soap")
    );
    let fields: Vec<_> = find
        .body_fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(fields[0], "pesel");

    let call = json!({
        "soap_operation": "ZnajdzPacjenta", "body_mode": "fields",
        "body_fields": {"pesel": "payload.pesel"},
    });
    assert_eq!(flow(&admin, &register, call.clone()).await, Ok(()));
    for (service, call, code) in [
        (&register, json!({"soap_operation": "Inna"}), "operation"),
        (&register, json!({"path": "/a"}), "operation_missing"),
        (&rest, call, "operation_rest"),
    ] {
        let refused = flow(&admin, service, call).await.unwrap_err();
        assert!(
            refused.contains(&format!("\"code\":\"{code}\"")),
            "{refused}"
        );
    }
}
