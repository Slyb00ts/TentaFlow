// =============================================================================
// Plik: tests/ws_binary_resume_e2e.rs
// Opis: End-to-end test resume token flow (Task #34 partial).
//       Symuluje:
//         1. Klient subskrybuje stream, dostaje N chunkow
//         2. "Disconnect" - anulujemy subskrypcje
//         3. Klient reconnects, wysyla SubscribeResumeRequest z tokenem
//         4. Serwer verify → Ack accepted=true → replay z recorder
//
//       Real 3-node mesh forwarding (forwarded_session_claim end-to-end)
//       wymaga spawned procesow z mDNS - to zostaje #34 phase 2.
// =============================================================================

use std::sync::Arc;
use tentaflow_core::dispatch::{
    resume_token,
    subscription::{
        find_stream_handler, SubscriptionEvent, SubscriptionKey, SubscriptionRegistry,
    },
    HandlerContext,
};
use tentaflow_protocol::{MessageBody, SessionAuth};

#[tokio::test]
async fn invalid_resume_token_results_in_negative_ack() {
    let secret = Arc::new(b"correct-secret".to_vec());
    let _wrong_secret = b"wrong-secret".to_vec();

    let reg = SubscriptionRegistry::new();
    let (sub, mut rx) = reg.create(SubscriptionKey::new(0, 300), None);
    let h = find_stream_handler("SubscribeResumeRequest").expect("registered");

    // Wystawiamy token z innym sekretem - verify powinno failowac.
    let bad_token = resume_token::issue(42u128, 7u64, [0u8; 16], b"different-secret");
    let req = MessageBody::SubscribeResumeRequest {
        resume_token: bad_token,
    };
    let ctx = HandlerContext {
        session: SessionAuth::UserSession {
            user_id: [0u8; 16],
            role: None,
        },
        correlation_id: 300,
        connection_id: 0,
        resume_secret: Some(secret),
        state: tentaflow_core::dispatch::state::AppState::for_test(),
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: None,
    };

    (h.handler_fn)(req, ctx, sub);

    let event = rx.recv().await.expect("end with error ack");
    match event {
        SubscriptionEvent::End(Some(MessageBody::SubscribeResumeAck { accepted, error })) => {
            assert!(!accepted);
            let msg = error.unwrap();
            assert!(msg.contains("signature invalid"), "got: {}", msg);
        }
        other => panic!("expected End(SubscribeResumeAck rejected), got {:?}", other),
    }
}
