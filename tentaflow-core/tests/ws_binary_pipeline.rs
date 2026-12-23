// =============================================================================
// Plik: tests/ws_binary_pipeline.rs
// Opis: Pipeline test dla WSS binary dispatch. Symuluje pelny flow:
//         1. Klient buduje Envelope + MessageBody (CBOR encode)
//         2. Serwer decoduje Envelope z CBOR
//         3. Serwer decoduje MessageBody z envelope.body
//         4. Dispatch przez registry (dispatch::dispatch)
//         5. Response body + envelope CBOR encode
//         6. Klient decoduje envelope + body
//       Nie odpala realnego TCP/WS - testuje tylko protocol layer.
//       Pelny 3-nodowy e2e test (Task #34) wymaga spawned cluster.
// =============================================================================

use tentaflow_core::dispatch::{self, HandlerContext};
use tentaflow_protocol::{
    envelope::{message_kind, Envelope, EnvelopeFlags, Routing},
    MessageBody, SessionAuth,
};

/// Helper: encode klient -> serwer frame.
fn encode_request(correlation_id: u64, body: MessageBody) -> Vec<u8> {
    let body_bytes = tentaflow_protocol::cbor::encode(&body).unwrap();
    let env = Envelope::new_direct(correlation_id, 1, message_kind::META_HEARTBEAT, body_bytes);
    tentaflow_protocol::cbor::encode(&env).unwrap()
}

/// Helper: serwer-side flow - decode envelope + body, dispatch, encode response.
fn server_handle(request_bytes: &[u8], session: SessionAuth) -> Vec<u8> {
    let env = tentaflow_protocol::cbor::decode::<Envelope>(request_bytes).expect("decode envelope");
    assert!(matches!(env.routing, Routing::Direct));
    assert_eq!(env.schema_version, tentaflow_protocol::SCHEMA_VERSION);

    let body = tentaflow_protocol::cbor::decode::<MessageBody>(&env.body).expect("decode body");

    let state = tentaflow_core::dispatch::state::AppState::for_test();
    // A session is of an account; without one it is refused before its role.
    if let SessionAuth::UserSession { user_id, .. } = &session {
        state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO user_accounts (id, username, password_hash) VALUES (?1, 'ada', 'x')",
                [uuid::Uuid::from_bytes(*user_id).to_string()],
            )
            .unwrap();
    }
    let ctx = HandlerContext {
        session,
        correlation_id: env.correlation_id,
        connection_id: 0,
        resume_secret: None,
        state,
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: None,
    };
    // dispatch jest async - kazdy test buduje wlasny tokio runtime, zeby
    // zachowac sync `#[test]` API w tych testach pipeline.
    let (resp_body, is_error) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(dispatch::dispatch(&body, &ctx));

    let resp_body_bytes = tentaflow_protocol::cbor::encode(&resp_body).unwrap();
    let mut resp_env =
        Envelope::new_direct(env.correlation_id, 1, env.message_kind, resp_body_bytes);
    if is_error {
        resp_env.flags = EnvelopeFlags::IS_ERROR;
    }
    tentaflow_protocol::cbor::encode(&resp_env).unwrap()
}

/// Helper: klient decoduje response, wyciaga body.
fn decode_response(bytes: &[u8]) -> (Envelope, MessageBody) {
    let env = tentaflow_protocol::cbor::decode::<Envelope>(bytes).expect("decode env");
    let body = tentaflow_protocol::cbor::decode::<MessageBody>(&env.body).expect("decode body");
    (env, body)
}

// =============================================================================
// Testy pipeline
// =============================================================================

#[test]
fn anonymous_session_denied_for_admin_handler() {
    let req = encode_request(7, MessageBody::ApiKeyListRequest);
    let resp = server_handle(&req, SessionAuth::Anonymous);
    let (env, body) = decode_response(&resp);
    assert!(env.flags.contains(EnvelopeFlags::IS_ERROR));
    match body {
        MessageBody::Error(e) => {
            assert_eq!(e.code, tentaflow_protocol::ProtocolErrorCode::PolicyDenied)
        }
        other => panic!("expected Error(PolicyDenied), got {:?}", other),
    }
}

#[test]
fn settings_update_requires_admin() {
    use tentaflow_protocol::{SettingEntry, SettingsUpdateRequest};
    let req = encode_request(
        200,
        MessageBody::SettingsUpdateRequestBody(SettingsUpdateRequest {
            entries: vec![SettingEntry {
                key: "theme".into(),
                value: "dark".into(),
                is_secret: false,
            }],
        }),
    );
    // Sesja bez admin role → PolicyDenied.
    let resp = server_handle(
        &req,
        SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: None,
        },
    );
    let (env, body) = decode_response(&resp);
    assert!(env.flags.contains(EnvelopeFlags::IS_ERROR));
    match body {
        MessageBody::Error(e) => {
            assert_eq!(e.code, tentaflow_protocol::ProtocolErrorCode::PolicyDenied)
        }
        other => panic!("expected PolicyDenied, got {:?}", other),
    }
}
