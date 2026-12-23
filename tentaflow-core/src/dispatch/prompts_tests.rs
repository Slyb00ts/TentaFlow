// ===== File: dispatch/prompts_tests.rs - the prompt library through the ordinary dispatcher =====

use super::*;

use std::sync::Arc;

use tentaflow_protocol::message_body::FlowCreateRequest;
use tentaflow_protocol::{ProtocolErrorCode, SessionAuth};

use crate::db::repository;
use crate::dispatch::state::AppState;
use crate::dispatch::{dispatch, test_handler_context};
use PromptsPayload as P;

/// A request of a new account whose name is `name`.
fn context(state: &Arc<AppState>, name: &str, role: &str) -> (HandlerContext, String) {
    let mail = format!("{name}@example.test");
    let user_id = repository::create_user_account(&state.db, name, "hash", name, &mail).unwrap();
    state
        .db
        .write()
        .unwrap()
        .execute(
            "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1",
            [&user_id],
        )
        .unwrap();
    let mut ctx = test_handler_context(state.clone(), Some(role), None);
    ctx.session = SessionAuth::UserSession {
        user_id: uuid::Uuid::parse_str(&user_id).unwrap().into_bytes(),
        role: Some(role.to_string()),
    };
    (ctx, user_id)
}

async fn ask(ctx: &HandlerContext, request: P) -> Result<P, ProtocolError> {
    match dispatch(&MessageBody::PromptsBody(request), ctx).await {
        (MessageBody::PromptsBody(answer), false) => Ok(answer),
        (MessageBody::Error(e), _) => Err(e),
        other => panic!("{other:?}"),
    }
}

fn save(id: Option<&str>, base: Option<&str>, content: &str, note: &str) -> P {
    P::SaveRequest {
        id: id.map(str::to_string),
        base_version_id: base.map(str::to_string),
        name: "Streszczenie".to_string(),
        description: String::new(),
        content: content.to_string(),
        note: note.to_string(),
    }
}

async fn saved(ctx: &HandlerContext, request: P) -> (String, String, Vec<PromptUse>) {
    match ask(ctx, request).await.unwrap() {
        P::SavedResponse {
            id,
            version_id,
            changed_now,
            ..
        } => (id, version_id, changed_now),
        other => panic!("{other:?}"),
    }
}

fn flow_of(prompt: &str, version: &str) -> MessageBody {
    MessageBody::FlowCreateRequestBody(FlowCreateRequest {
        name: format!("Flow {}", uuid::Uuid::new_v4()),
        description: None,
        graph_json: serde_json::json!({
            "nodes": [
                {"id": "in", "type": "trigger", "config": {}},
                {"id": "n1", "type": "llm", "label": "Odpowiedź", "config": {"library_prompt_id": prompt, "library_prompt_version": version}},
                {"id": "out", "type": "output", "config": {}},
            ],
            "edges": [
                {"from_node": "in", "from_port": "text", "to_node": "n1"},
                {"from_node": "n1", "to_node": "out", "to_port": "text"},
            ],
        })
        .to_string(),
        published_model_name: None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_who_only_uses_flows_has_no_view_into_prompts() {
    let state = AppState::for_test();
    let (author, _) = context(&state, "autor", "power_user");
    let (id, version, _) = saved(&author, save(None, None, "tajne polecenie", "")).await;
    let (reader, _) = context(&state, "czytelnik", "user");
    let known = || (id.clone(), version.clone());
    for request in [
        P::ListRequest,
        P::GetRequest { id: known().0 },
        P::VersionRequest {
            id: known().0,
            version_id: known().1,
        },
        save(None, None, "nowy", ""),
        save(Some(&id), Some(&version), "zmieniony", "zmiana"),
        P::RestoreRequest {
            id: known().0,
            version_id: known().1,
            base_version_id: known().1,
        },
        P::DeleteRequest { id: known().0 },
    ] {
        let refused = ask(&reader, request.clone()).await.unwrap_err();
        assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied, "{request:?}");
    }
    assert_eq!(store::get(&state.db, &id).unwrap().unwrap().version, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_names_its_author_and_the_flows_it_changes_at_once() {
    let state = AppState::for_test();
    let (author, user_id) = context(&state, "autor", "power_user");
    let (id, first, _) = saved(&author, save(None, None, "Streść {tekst}", "")).await;
    for version in [&*first, crate::prompts::LATEST] {
        let (answer, failed) = dispatch(&flow_of(&id, version), &author).await;
        assert!(!failed, "{answer:?}");
    }
    state
        .db
        .write()
        .unwrap()
        .execute("UPDATE flows SET status = 'active'", [])
        .unwrap();
    // Without a word about the change the history would not say what it was.
    assert!(
        ask(&author, save(Some(&id), Some(&first), "Streść krótko", " "))
            .await
            .is_err()
    );
    let (_, second, changed) = saved(
        &author,
        save(Some(&id), Some(&first), "Streść krótko", "krócej"),
    )
    .await;
    assert_eq!(
        changed.len(),
        1,
        "only the flow that follows the newest version"
    );
    match ask(
        &author,
        save(Some(&id), Some(&first), "inaczej", "z dawnej wersji"),
    )
    .await
    .unwrap()
    {
        P::OutdatedResponse { latest } => assert_eq!(latest.id, second),
        other => panic!("{other:?}"),
    }
    match ask(&author, P::DeleteRequest { id: id.clone() })
        .await
        .unwrap()
    {
        P::DeleteResponse { deleted, uses, .. } => assert_eq!((deleted, uses.len()), (false, 2)),
        other => panic!("{other:?}"),
    }

    // A removed account stays in the history as a number without a name.
    let (admin, _) = context(&state, "administrator", "admin");
    repository::delete_user_account(&state.db, &user_id, None).unwrap();
    match ask(&admin, P::GetRequest { id: id.clone() }).await.unwrap() {
        P::GetResponse {
            versions,
            uses,
            content,
            ..
        } => {
            assert_eq!(content, "Streść krótko");
            assert_eq!(uses.len(), 2);
            assert_eq!(versions[0].note, "krócej");
            assert!(versions.iter().all(|v| v.author
                == Some(PromptAuthor {
                    id: user_id.clone(),
                    name: None
                })));
        }
        other => panic!("{other:?}"),
    }
    let logged: String = state
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT group_concat(action || ' ' || COALESCE(details, ''), '; ') FROM audit_log \
             WHERE action LIKE 'prompt.%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        logged.contains("prompt.update Streszczenie (version 2)"),
        "{logged}"
    );
    assert!(
        !logged.contains("Streść"),
        "the log keeps no text of a prompt: {logged}"
    );
}

/// Only its owner sees a process, so anybody else learns whom to ask and nothing more.
#[tokio::test(flavor = "multi_thread")]
async fn a_process_of_somebody_else_stays_unnamed() {
    let state = AppState::for_test();
    let (author, _) = context(&state, "autor", "power_user");
    let (id, ..) = saved(&author, save(None, None, "Streść", "")).await;
    let prompt = store::get(&state.db, &id).unwrap().unwrap();
    crate::prompts::tests::publish_process(&state.db, &prompt);
    match ask(&author, P::DeleteRequest { id }).await.unwrap() {
        P::DeleteResponse { deleted, uses, .. } => {
            assert!(!deleted);
            let owner = PromptAuthor {
                id: "anna".into(),
                name: None,
            };
            assert_eq!(uses[0].place, PromptPlace::ProcessOf { owner });
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flow_that_points_at_nothing_is_not_saved() {
    let state = AppState::for_test();
    let (author, _) = context(&state, "autor", "power_user");
    let (id, version, _) = saved(&author, save(None, None, "Streść", "")).await;
    for (prompt, version, kind) in [
        ("deleted", &*version, "prompt_gone"),
        (&*id, "elsewhere", "prompt_version_gone"),
    ] {
        match dispatch(&flow_of(prompt, version), &author).await {
            (MessageBody::Error(e), _) => {
                assert!(e.message.contains(&format!("[sa:{kind} ")), "{}", e.message);
                assert!(e.message.contains("Odpowiedź"), "{}", e.message);
            }
            other => panic!("{other:?}"),
        }
    }
}
