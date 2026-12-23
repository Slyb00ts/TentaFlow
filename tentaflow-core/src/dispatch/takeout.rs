// ===== File: dispatch/takeout.rs - requests of an administrator about the takeout of all data =====

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::takeout::{
    TakeoutMissed, TakeoutPart, TakeoutPayload as P, TakeoutPhase, TakeoutPlace, TakeoutStatus,
    TakeoutSurvey,
};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode};

use super::handlers::{require_user_id, user_id_to_uuid};
use super::HandlerContext;
use crate::db::{repository, DbPool};
use crate::services::takeout::service::{self, Refusal, Server, Status};
use crate::services::takeout::state::Phase;

/// Of the files that could not be taken the screen shows so many; all are in
/// the description on the disk.
const MISSED: usize = 1000;

impl From<Refusal> for ProtocolError {
    fn from(refusal: Refusal) -> Self {
        let (code, text) = match &refusal {
            Refusal::Place(problem) => (ProtocolErrorCode::BadRequest, problem.code()),
            Refusal::Busy => (ProtocolErrorCode::Conflict, "busy"),
            Refusal::Moving => (ProtocolErrorCode::Conflict, "moving"),
            Refusal::Nothing => (ProtocolErrorCode::NotFound, "nothing"),
            Refusal::Gone => (ProtocolErrorCode::Conflict, "gone"),
            Refusal::Failed(e) => {
                tracing::error!("takeout: {e:#}");
                (ProtocolErrorCode::Internal, "internal")
            }
        };
        ProtocolError::new(code, format!("takeout_{text}"))
    }
}

#[handler(variant = "TakeoutBody", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn takeout_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::TakeoutBody(payload) = req else {
        return Err(ProtocolError::bad_request("expected TakeoutBody"));
    };
    let user = user_id_to_uuid(&require_user_id(ctx)?);
    let server = Server {
        db: ctx.state.db.clone(),
        node: ctx.state.local_node_id.to_string(),
    };
    let payload = payload.clone();
    // A disk that is slow to answer must not hold up the others.
    let work = crate::audit::client::carry(move || answer(&server, &user, payload));
    let answer = tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ProtocolError::internal(format!("takeout: {e}")))??;
    Ok(MessageBody::TakeoutBody(answer))
}

fn answer(server: &Server, user: &str, payload: P) -> Result<P, ProtocolError> {
    match payload {
        P::StatusRequest {} => {}
        P::StartRequest { folder, language } => {
            let known = repository::SUPPORTED_USER_LANGUAGES.contains(&language.as_str());
            let language = if known { &language } else { "en" };
            service::start(server, user, language, &folder)?;
        }
        P::PauseRequest {} => service::pause(server, user)?,
        P::ResumeRequest {} => service::resume(server, user)?,
        P::SurveyRequest { again } => {
            let survey = service::survey(server, again).map_err(Refusal::Failed)?;
            let survey = survey.map(|survey| TakeoutSurvey {
                parts: survey
                    .parts
                    .iter()
                    .map(|(part, share)| TakeoutPart {
                        part: part.folder().to_string(),
                        expected: share.bytes,
                        written: 0,
                        files: 0,
                        whole: false,
                    })
                    .collect(),
                people: u32::try_from(survey.people).unwrap_or(u32::MAX),
                unknown: u32::try_from(survey.unknown).unwrap_or(u32::MAX),
            });
            return Ok(P::SurveyResponse { survey });
        }
        P::PlaceRequest { inside } => {
            let place = service::place(server, inside.as_deref()).map_err(Refusal::Place)?;
            return Ok(P::PlaceResponse {
                place: TakeoutPlace {
                    folder: place.root.display().to_string(),
                    room: place.room,
                    keeps_rights: place.keeps_rights,
                },
            });
        }
        P::MissedRequest {} => {
            let missed = service::missed(MISSED).map_err(Refusal::Failed)?;
            let missed = missed.into_iter();
            return Ok(P::MissedResponse {
                missed: missed
                    .map(|(what, why)| TakeoutMissed { what, why })
                    .collect(),
            });
        }
        P::StatusResponse { .. }
        | P::SurveyResponse { .. }
        | P::PlaceResponse { .. }
        | P::MissedResponse { .. } => {
            return Err(ProtocolError::bad_request(
                "response variant cannot be sent as a request",
            ))
        }
    }
    let status = service::status().map_err(Refusal::Failed)?;
    Ok(P::StatusResponse {
        takeout: status.map(|status| shown(&server.db, status)),
    })
}

fn shown(db: &DbPool, status: Status) -> TakeoutStatus {
    let job = status.job;
    let phase = match job.phase {
        Phase::Working if status.looking => TakeoutPhase::Looking,
        Phase::Working if status.now.part.is_none() && !status.now.name.is_empty() => {
            TakeoutPhase::Checking
        }
        Phase::Working => TakeoutPhase::Writing,
        Phase::Paused => TakeoutPhase::Paused,
        Phase::Stopped => TakeoutPhase::Stopped,
        Phase::Done => TakeoutPhase::Done,
    };
    let started_by = repository::get_user_account_by_id(db, &job.started_by)
        .ok()
        .flatten()
        .map(|account| {
            if account.display_name.is_empty() {
                account.username
            } else {
                account.display_name
            }
        });
    TakeoutStatus {
        phase,
        problem: job.problem,
        folder: job.folder.display().to_string(),
        started_by,
        started_at: job.started_at,
        ended_at: job.ended_at,
        parts: status
            .totals
            .into_iter()
            .map(|total| TakeoutPart {
                part: total.part,
                expected: total.expected,
                written: total.bytes,
                files: total.files,
                whole: total.whole,
            })
            .collect(),
        file: status.now.name,
        file_part: status.now.part.map(|part| part.folder().to_string()),
        file_bytes: status.now.bytes,
        checked_bytes: status.checked,
        seconds_left: status.seconds_left,
        missed: status.missed,
    }
}

/// `dispatch::find` keys the registry by the name of the request inside the
/// family, so each one needs its own entry.
macro_rules! register {
    ($variant:literal, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::Admin,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_takeout_dispatch,
            }
        }
    };
}

register!(
    "TakeoutStatusRequest",
    "tentaflow_ws_handler_takeout_status"
);
register!(
    "TakeoutSurveyRequest",
    "tentaflow_ws_handler_takeout_survey"
);
register!("TakeoutPlaceRequest", "tentaflow_ws_handler_takeout_place");
register!("TakeoutStartRequest", "tentaflow_ws_handler_takeout_start");
register!("TakeoutPauseRequest", "tentaflow_ws_handler_takeout_pause");
register!(
    "TakeoutResumeRequest",
    "tentaflow_ws_handler_takeout_resume"
);
register!(
    "TakeoutMissedRequest",
    "tentaflow_ws_handler_takeout_missed"
);
