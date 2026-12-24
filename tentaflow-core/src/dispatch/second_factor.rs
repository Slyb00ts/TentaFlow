// =============================================================================
// File: dispatch/second_factor.rs - the code from a phone (`auth::second_factor`)
//       on the person's profile, and an administrator taking it off an account
// =============================================================================

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    IamPayload as P, MessageBody, ProtocolError, ProtocolErrorCode, SecondFactor, SecondFactorSetup,
};

use super::handlers::{prove_password, push_shared_secrets, require_user_id};
use super::HandlerContext;
use crate::auth::second_factor::{self, Confirmed, Refusal, Setup};
use crate::db::models::UserAccount;
use crate::db::repository::{self, access_changes::By};

#[handler(variant = "IamSecondFactorRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn second_factor(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let id = uuid::Uuid::from_bytes(require_user_id(ctx)?).to_string();
    let account = account(ctx, &id)?;
    let held =
        second_factor::state(&ctx.state.db, &ctx.state.settings_cipher, &id).map_err(failed)?;
    Ok(MessageBody::IamBody(P::ResSecondFactor {
        state: SecondFactor {
            since_ms: held.as_ref().map(|held| held.since_ms),
            recovery_left: held.map_or(0, |held| held.recovery_left as u32),
            required: second_factor::required(&ctx.state.db, &account).map_err(failed)?,
            provider: account.sso_provider,
        },
    }))
}

#[handler(variant = "IamSecondFactorStartRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn second_factor_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqSecondFactorStart { password }) = req else {
        return Err(ProtocolError::bad_request("expected ReqSecondFactorStart"));
    };
    let account = prove_password(ctx, password)?;
    Ok(MessageBody::IamBody(P::ResSecondFactorSetup {
        setup: setup_wire(second_factor::start(&account)),
    }))
}

#[handler(variant = "IamSecondFactorConfirmRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn second_factor_confirm(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqSecondFactorConfirm { code }) = req else {
        return Err(ProtocolError::bad_request(
            "expected ReqSecondFactorConfirm",
        ));
    };
    let id = uuid::Uuid::from_bytes(require_user_id(ctx)?).to_string();
    let (db, cipher) = (&ctx.state.db, &ctx.state.settings_cipher);
    match second_factor::confirm(db, cipher, &id, code).map_err(failed)? {
        Confirmed::On(codes) => {
            changed(ctx, &id, "user.second_factor_on")?;
            Ok(MessageBody::IamBody(P::ResSecondFactorCodes { codes }))
        }
        Confirmed::NothingWaits => Err(ProtocolError::bad_request("the setup took too long")
            .because("setup_over", [("", ""); 0])),
        Confirmed::Refused(why) => Err(refusal(why)),
    }
}

#[handler(variant = "IamSecondFactorCodesRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn second_factor_codes(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqSecondFactorCodes { password }) = req else {
        return Err(ProtocolError::bad_request("expected ReqSecondFactorCodes"));
    };
    let id = prove_password(ctx, password)?.id;
    let (db, cipher) = (&ctx.state.db, &ctx.state.settings_cipher);
    let codes = second_factor::new_recovery_codes(db, cipher, &id)
        .map_err(failed)?
        .ok_or_else(|| ProtocolError::bad_request("the code from a phone is off"))?;
    changed(ctx, &id, "user.second_factor_codes")?;
    Ok(MessageBody::IamBody(P::ResSecondFactorCodes { codes }))
}

#[handler(variant = "IamSecondFactorOffRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn second_factor_off(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqSecondFactorOff { password }) = req else {
        return Err(ProtocolError::bad_request("expected ReqSecondFactorOff"));
    };
    let account = prove_password(ctx, password)?;
    let (db, cipher) = (&ctx.state.db, &ctx.state.settings_cipher);
    if second_factor::required(db, &account).map_err(failed)? {
        return Err(ProtocolError::bad_request(
            "the administrator requires a code from a phone",
        ));
    }
    if second_factor::turn_off(db, cipher, &account.id).map_err(failed)? {
        changed(ctx, &account.id, "user.second_factor_off")?;
    }
    Ok(MessageBody::IamBody(P::ResOk))
}

#[handler(variant = "IamSecondFactorClearRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn second_factor_clear(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqSecondFactorClear { user_id }) = req else {
        return Err(ProtocolError::bad_request("expected ReqSecondFactorClear"));
    };
    let account = account(ctx, user_id)?;
    let db = &ctx.state.db;
    if second_factor::turn_off(db, &ctx.state.settings_cipher, user_id).map_err(failed)? {
        push_shared_secrets(ctx);
        let by = uuid::Uuid::from_bytes(require_user_id(ctx)?).to_string();
        let by = By {
            user_id: Some(&by),
            node_id: Some(&ctx.state.local_node_id),
            module: None,
        };
        repository::with_writer_tx(db, |tx| {
            by.log(
                tx,
                "iam.user.second_factor_clear",
                &format!("user:{user_id}"),
                serde_json::json!({ "username": account.username }),
            )
        })
        .map_err(failed)?;
    }
    Ok(MessageBody::IamBody(P::ResOk))
}

/// What the person changed goes to the other nodes and into the log.
fn changed(ctx: &HandlerContext, account_id: &str, action: &str) -> Result<(), ProtocolError> {
    push_shared_secrets(ctx);
    log(ctx, account_id, action, None)
}

pub(super) fn log(
    ctx: &HandlerContext,
    account_id: &str,
    action: &str,
    details: Option<&str>,
) -> Result<(), ProtocolError> {
    repository::log_audit(
        &ctx.state.db,
        Some(account_id),
        None,
        action,
        Some("auth"),
        details,
        crate::audit::client::ip().as_deref(),
        Some(&ctx.state.local_node_id),
    )
    .map_err(failed)
}

pub(super) fn setup_wire(setup: Setup) -> SecondFactorSetup {
    SecondFactorSetup {
        secret: setup.secret,
        address: setup.address,
    }
}

pub(super) fn refusal(why: Refusal) -> ProtocolError {
    let (code, said) = match why {
        Refusal::Wrong => (ProtocolErrorCode::AuthRequired, "wrong code"),
        Refusal::Used => (
            ProtocolErrorCode::AuthRequired,
            "this code was used already",
        ),
        Refusal::TooMany => (ProtocolErrorCode::RateLimited, "too many wrong codes"),
    };
    ProtocolError::new(code, said).because(why.reason(), [("", ""); 0])
}

fn account(ctx: &HandlerContext, id: &str) -> Result<UserAccount, ProtocolError> {
    repository::get_user_account_by_id(&ctx.state.db, id)
        .map_err(failed)?
        .ok_or_else(|| ProtocolError::not_found("user"))
}

fn failed(e: anyhow::Error) -> ProtocolError {
    ProtocolError::internal(format!("the code from a phone: {e:#}"))
}
