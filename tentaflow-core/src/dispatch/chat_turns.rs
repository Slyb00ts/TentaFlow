// ===== File: dispatch/chat_turns.rs - what became of the questions asked in the dashboard chat =====
//
// The browser sees an answer only as far as its stream got. Whether the answer
// was given whole, and what the next question will be answered with, is known
// here alone. A browser that stopped an answer, lost its connection or opens a
// conversation again therefore asks, and shows what it is told.

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    ChatTurnAnswer, ChatTurnState, ChatTurnStatus, ChatTurnsRequest, ChatTurnsResponse,
    GeneratedDocument, MessageBody, ProtocolError,
};

use super::handlers::{require_user_id, user_id_to_uuid};
use super::stream_handlers::{conversation_owner, AnswerText};
use super::HandlerContext;
use crate::db::models::DbConversationMessage;
use crate::db::repository::{self, StandingAnswer, TurnRecord};
use crate::flow_engine::chat_turn;
use crate::flow_engine::dispatchers::conversation::row_to_message;
use crate::flow_engine::envelope::ChatRole;
use crate::project_studio::citations::DocumentAccess;

/// The chat screen asks about a longer conversation in parts.
const MAX_TURNS: usize = 200;

#[handler(variant = "ChatTurnsRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn chat_turns(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::ChatTurnsRequestBody(ask) = req else {
        return Err(ProtocolError::bad_request("expected ChatTurnsRequest"));
    };
    if ask.turn_ids.len() > MAX_TURNS {
        return Err(ProtocolError::bad_request("too many chat turns"));
    }
    let user_id = require_user_id(ctx)?;
    let turns = describe(ask, ctx, &user_id).await.map_err(|error| {
        tracing::error!("chat turns not read: {error:#}");
        ProtocolError::internal("chat turns not read")
    })?;
    Ok(MessageBody::ChatTurnsResponseBody(ChatTurnsResponse {
        turns,
    }))
}

async fn describe(
    ask: &ChatTurnsRequest,
    ctx: &HandlerContext,
    user_id: &[u8; 16],
) -> anyhow::Result<Vec<ChatTurnStatus>> {
    let owner = conversation_owner(ctx, user_id);
    let org = ctx.org_context.as_ref().map(|org| org.org_id.as_str());
    let user = user_id_to_uuid(user_id);
    if ask.stop {
        chat_turn::stop(&owner, &ask.session_id, &ask.turn_ids);
    }
    // Before the records: an execution that ends in between is then reported as
    // running and asked about again, never as one that gave no answer.
    let running = chat_turn::running(&owner, &ask.session_id);
    let records = repository::conversation_turn_records(
        &ctx.state.db,
        &owner,
        &ask.session_id,
        &ask.turn_ids,
        ask.texts,
        ask.stop,
    )?;

    let answers: Vec<&[DbConversationMessage]> = records
        .iter()
        .filter_map(|record| match record {
            Some(TurnRecord::Answered(answer)) => Some(answer.messages.as_slice()),
            _ => None,
        })
        .collect();
    let mut readable = DocumentAccess::readable(&answers, org, &user)
        .await
        .into_iter();

    ask.turn_ids
        .iter()
        .zip(records)
        .map(|(turn_id, record)| -> anyhow::Result<ChatTurnStatus> {
            let (state, answer) = match record {
                Some(TurnRecord::Answered(answer)) => {
                    let readable = readable.next().unwrap_or(false);
                    // A repeat at work may still replace the answer that stands.
                    if running.contains(turn_id) && answer.turn_id != *turn_id {
                        (ChatTurnState::Running, None)
                    } else if readable {
                        let text = ask.texts && !answer.messages.is_empty();
                        let described = ChatTurnAnswer {
                            text: text.then(|| answer_text(&answer.messages)).transpose()?,
                            documents: documents(ask, ctx, org, &user, &answer),
                            ..kept(&answer)
                        };
                        (ChatTurnState::Answered, Some(described))
                    } else {
                        (ChatTurnState::Withheld, Some(kept(&answer)))
                    }
                }
                _ if running.contains(turn_id) => (ChatTurnState::Running, None),
                Some(TurnRecord::Withheld) => (ChatTurnState::Withheld, None),
                Some(TurnRecord::Unanswered) => (ChatTurnState::Unanswered, None),
                None => (ChatTurnState::Unknown, None),
            };
            Ok(ChatTurnStatus {
                turn_id: turn_id.clone(),
                state,
                answer,
            })
        })
        .collect()
}

/// The answer without anything it says.
fn kept(answer: &StandingAnswer) -> ChatTurnAnswer {
    ChatTurnAnswer {
        turn_id: answer.turn_id.clone(),
        run_id: answer.run_id.clone(),
        stored: !answer.messages.is_empty(),
        text: None,
        documents: Vec::new(),
    }
}

/// The answer as its stream sent it. An answer that called tools on the way was
/// stored in several messages.
fn answer_text(messages: &[DbConversationMessage]) -> anyhow::Result<String> {
    let mut answer = AnswerText::default();
    for message in messages {
        let message = row_to_message(message)?;
        if message.role != ChatRole::Assistant {
            continue;
        }
        let reasoning = message.reasoning_content.as_deref().unwrap_or_default();
        if !reasoning.is_empty() {
            answer.reasoning(reasoning);
        }
        let text = message.text_or_default();
        if !text.is_empty() {
            answer.content(&text);
        }
    }
    Ok(answer.finish())
}

/// Files the answer created, found the way its stream found them: by the time
/// between its question and the next one.
fn documents(
    ask: &ChatTurnsRequest,
    ctx: &HandlerContext,
    org: Option<&str>,
    user: &str,
    answer: &StandingAnswer,
) -> Vec<GeneratedDocument> {
    let Some((since, until)) = answer.started.filter(|_| ask.texts) else {
        return Vec::new();
    };
    let moment = |ms| {
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|at| at.format("%Y-%m-%d %H:%M:%S").to_string())
    };
    let Some(since) = moment(since) else {
        return Vec::new();
    };
    super::documents::session_documents(
        &ctx.state.db,
        org,
        user,
        &ask.session_id,
        &since,
        until.and_then(moment).as_deref(),
    )
}
