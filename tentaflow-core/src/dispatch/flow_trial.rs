// ===== File: dispatch/flow_trial.rs - a trial run of a flow, block by block, for its author's window =====
//
// The run itself is `FlowInvokeRequest` with `stepwise`. Here are the commands
// that let its blocks go, and the form its steps have on the wire. An error
// carries a stable `flow_trial.<code>`; the console says it in the user's language.

use std::sync::Arc;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    FlowInvokeChunk, FlowTrialCommand, FlowTrialData, FlowTrialPayload, MessageBody, ProtocolError,
    ProtocolErrorCode,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::handlers::{require_user_id, user_id_to_uuid};
use super::subscription::{push_chunk_async, Subscription};
use super::HandlerContext;
use crate::flow_engine::step_trial::{self, Command, CommandError, Preview, StepReport};

#[handler(variant = "FlowTrialRequest", since = (1, 0))]
#[policy(PowerUser)]
#[observed]
pub fn flow_trial_command(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::FlowTrialBody(FlowTrialPayload::Request { run_id, command }) = req else {
        return Err(ProtocolError::bad_request("expected FlowTrialRequest"));
    };
    let command = match command {
        FlowTrialCommand::Next { node_id } => Command::Next {
            node_id: node_id.clone(),
        },
        FlowTrialCommand::Finish => Command::Finish,
        FlowTrialCommand::Stop => Command::Stop,
    };
    let user = user_id_to_uuid(&require_user_id(ctx)?);
    step_trial::command(run_id, &user, command).map_err(|error| match error {
        CommandError::NotFound => ProtocolError::not_found("flow_trial.not_found"),
        CommandError::NotWaiting => {
            ProtocolError::new(ProtocolErrorCode::Conflict, "flow_trial.not_waiting")
        }
    })?;
    Ok(MessageBody::FlowTrialBody(FlowTrialPayload::Response {}))
}

fn data(preview: Preview) -> FlowTrialData {
    match preview {
        Preview::Text { text, cut } => FlowTrialData {
            text,
            cut,
            hidden: false,
        },
        Preview::Hidden => FlowTrialData {
            text: String::new(),
            cut: false,
            hidden: true,
        },
    }
}

/// Passes the steps of the trial `run_id` on to the window that started it.
/// Ends when the trial closed and its last step is out.
pub(super) fn forward(
    run_id: String,
    mut steps: mpsc::Receiver<StepReport>,
    sub: Arc<Subscription>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(step) = steps.recv().await {
            let chunk = FlowInvokeChunk::TrialStep {
                run_id: run_id.clone(),
                node_id: step.node_id,
                together: step.together,
                state: step.state.as_str().to_owned(),
                effect: step.effect.map(|effect| effect.as_str().to_owned()),
                input: step.input.map(data),
                output: step.output.map(data),
            };
            let sent = push_chunk_async(&sub, MessageBody::FlowInvokeChunkBody(chunk)).await;
            if sent.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::state::AppState;
    use super::super::subscription::{
        find_stream_handler, SubscriptionEvent, SubscriptionKey, SubscriptionRegistry,
    };
    use super::*;
    use crate::db::repository::resource_permissions;
    use sha2::{Digest, Sha256};
    use tentaflow_protocol::{FlowInputValue, FlowInvokeRequest, SessionAuth};
    use tokio::time::{sleep, timeout, Duration};

    const GRAPH: &str = r#"{"nodes":[{"id":"t","type":"trigger"},{"id":"o","type":"output"}],
        "edges":[{"from":"t","to":"o","from_port":"text","to_port":"text"}]}"#;

    fn start(state: &Arc<AppState>, role: &str, key: u64) -> mpsc::Receiver<SubscriptionEvent> {
        let (sub, events) = SubscriptionRegistry::new().create(SubscriptionKey::new(0, key), None);
        let ctx = super::super::test_handler_context(state.clone(), Some(role), None);
        super::super::seed_session_account(&ctx);
        let user = user_id_to_uuid(&require_user_id(&ctx).unwrap());
        resource_permissions::set(&state.db, "flow", "f", "user", &user, "allow").unwrap();
        let request = FlowInvokeRequest {
            flow_id: Some("f".into()),
            model: String::new(),
            service_type: "chat".into(),
            inputs: vec![FlowInputValue::Text("hello".into())],
            language: None,
            session_id: None,
            output_audio: false,
            stt_model: None,
            tts_model: None,
            graph_sha256: Some(hex::encode(Sha256::digest(GRAPH.as_bytes()))),
            turn_id: None,
            stepwise: true,
        };
        let meta = find_stream_handler("FlowInvokeRequest").unwrap();
        (meta.handler_fn)(MessageBody::FlowInvokeRequestBody(request), ctx, sub);
        events
    }

    /// The first step the trial waits before: its run and its block.
    async fn waiting(events: &mut mpsc::Receiver<SubscriptionEvent>) -> (String, String) {
        loop {
            match events.recv().await {
                Some(SubscriptionEvent::Chunk(MessageBody::FlowInvokeChunkBody(
                    FlowInvokeChunk::TrialStep {
                        run_id,
                        node_id,
                        state,
                        ..
                    },
                ))) if state == "waiting" => return (run_id, node_id),
                Some(SubscriptionEvent::Chunk(_)) => {}
                other => panic!("the trial did not wait: {other:?}"),
            }
        }
    }

    fn state_with_flow() -> Arc<AppState> {
        let state = AppState::for_test();
        let insert =
            "INSERT INTO flows (id, name, flow_json, status) VALUES ('f', 'f', ?1, 'active')";
        state.db.write().unwrap().execute(insert, [GRAPH]).unwrap();
        state
    }

    #[tokio::test]
    async fn a_trial_goes_on_by_command_and_answers_in_the_window_that_started_it() {
        let state = state_with_flow();
        let mut events = start(&state, "power_user", 1);
        let (run_id, node_id) = waiting(&mut events).await;
        assert_eq!(node_id, "o");
        // Not even an administrator steers the trial of somebody else.
        let mut other = super::super::test_handler_context(state.clone(), Some("admin"), None);
        other.session = SessionAuth::UserSession {
            user_id: [8; 16],
            role: Some("admin".into()),
        };
        let next = FlowTrialCommand::Next {
            node_id: node_id.clone(),
        };
        for command in [next, FlowTrialCommand::Finish, FlowTrialCommand::Stop] {
            let run_id = run_id.clone();
            let body = MessageBody::FlowTrialBody(FlowTrialPayload::Request { run_id, command });
            let refusal = flow_trial_command(&body, &other).unwrap_err();
            assert_eq!(refusal.message, "flow_trial.not_found");
        }
        let ctx = super::super::test_handler_context(state, Some("power_user"), None);
        let go = |node_id: &str| {
            let command = FlowTrialCommand::Next {
                node_id: node_id.into(),
            };
            let run_id = run_id.clone();
            let body = MessageBody::FlowTrialBody(FlowTrialPayload::Request { run_id, command });
            flow_trial_command(&body, &ctx)
        };
        assert_eq!(go("t").unwrap_err().message, "flow_trial.not_waiting");
        go("o").unwrap();
        let end = loop {
            match events.recv().await {
                Some(SubscriptionEvent::Chunk(_)) => {}
                Some(SubscriptionEvent::End(Some(MessageBody::FlowInvokeEndBody(end)))) => {
                    break end
                }
                other => panic!("not the end of the run: {other:?}"),
            }
        };
        assert_eq!((end.error, end.text.as_deref()), (None, Some("hello")));
        assert_eq!(go("o").unwrap_err().message, "flow_trial.not_found");
    }

    /// Nobody could go on with it, so it would hold the run for half an hour,
    /// and the blocks nobody let go must not run.
    #[tokio::test]
    async fn a_trial_ends_when_its_window_goes_away() {
        let state = state_with_flow();
        let mut events = start(&state, "admin", 2);
        waiting(&mut events).await;
        drop(events);
        let kept = |column: &str| {
            let query = format!("SELECT {column} FROM flow_executions");
            let conn = state.db.read().unwrap();
            conn.query_row(&query, [], |row| row.get::<_, String>(0))
                .unwrap()
        };
        let ended = async {
            while kept("status") == "running" {
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(10), ended).await.unwrap();
        assert_eq!(kept("status"), "cancelled");
        let ran: Vec<serde_json::Value> = serde_json::from_str(&kept("execution_log")).unwrap();
        assert_eq!(ran.len(), 1, "only the start ran: {ran:?}");
    }

    #[tokio::test]
    async fn a_trial_needs_the_right_to_build_flows() {
        let mut events = start(&state_with_flow(), "user", 3);
        let Some(SubscriptionEvent::End(Some(MessageBody::FlowInvokeEndBody(end)))) =
            events.recv().await
        else {
            panic!("the trial was not refused");
        };
        assert!(end.error.unwrap().starts_with("flow_trial.denied"));
    }
}
