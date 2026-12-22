// ============ File: browser.rs - Panel-local outcomes and explicit mutation retries ============
use crate::widgets::*;
use std::{cell::RefCell, future::Future};
use tentaflow_addon_sdk::{
    prelude::*,
    ui_v1::{self as ui, Command, Tone, UiPayload},
};

pub(crate) const INVALID: &str = "notes.client.invalid";
const UNKNOWN: &str = "notes.client.unknown";

pub(crate) fn access_stamp(cx: &ClientCx) -> Result<(String, String), ClientError> {
    Ok((
        cx.state_read(tentaflow_addon_sdk::PROJECT_ACCESS_REVISION)?,
        cx.state_read(SP_SEARCH_ACCESS)?,
    ))
}

pub(crate) fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let Value::Map(fields) = value else {
        return None;
    };
    fields
        .iter()
        .find_map(|(k, v)| (string(Some(k)) == Some(key)).then_some(v))
}

pub(crate) fn string(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::Text(s)) => Some(s),
        _ => None,
    }
}

pub(crate) fn required(v: Option<&Value>) -> Result<&str, ClientError> {
    string(v).ok_or_else(|| ClientError::msg("Missing event field"))
}

pub(crate) fn active_id(ev: &EventDetail) -> Result<String, ClientError> {
    Ok(required(ev.state(UI_ACTIVE_TAB))?.to_owned())
}

/// The browser offers only records still present in this panel. The server
/// repeats the ownership and destination checks at the write boundary.
pub(crate) fn dropped_note(
    cx: &ClientCx,
    ev: &EventDetail,
) -> Result<Option<(Value, String)>, ClientError> {
    let from = required(field(&ev.detail, "source_id"))?;
    let to = required(field(&ev.detail, "target_id"))?;
    if string(field(&ev.detail, "position")) != Some("inside")
        || !valid_note_id(from)
        || to.is_empty()
        || to.len() > 256
    {
        return Ok(None);
    }
    Ok(cx
        .collection_item(
            COLLECTION_ID,
            from,
            &["id", "is_owner", "trashed", "folder_id", "project_id"],
        )?
        .filter(|item| {
            field(item, "is_owner") == Some(&Value::Bool(true))
                && field(item, "trashed") == Some(&Value::Bool(false))
        })
        .map(|item| (item, to.to_owned())))
}

pub(crate) fn notice(cx: &ClientCx, key: &str) -> Result<(), ClientError> {
    cx.render(&UiPayload::Command(Command::Toast {
        tone: Tone::Critical,
        title: cx.i18n(key, &CborMap::default())?,
        body: None,
        duration_ms: None,
        action_label: None,
        action_id: None,
    }))
}

pub(crate) fn message(err: ServerError, mutation: bool) -> &'static str {
    match err {
        ServerError::QueueExpired(_) => "notes.client.expired",
        ServerError::RateLimited { .. } => "notes.client.busy",
        ServerError::Unavailable | ServerError::AddonUnloaded => "notes.client.unavailable",
        ServerError::Rejected(Some(ui::ErrorCode::CallInProgress)) => UNKNOWN,
        ServerError::Rejected(_) => "notes.client.denied",
        ServerError::Refused(_) => INVALID,
        ServerError::Superseded => "notes.client.superseded",
        ServerError::Disconnected(_)
        | ServerError::QueueOverflowed(_)
        | ServerError::StaleKey
        | ServerError::Protocol
        | ServerError::Error(_) => {
            if mutation {
                UNKNOWN
            } else {
                "notes.client.read_failed"
            }
        }
    }
}

type Reply<T> = Result<Result<T, String>, ServerError>;

pub(crate) fn read_reply<T>(cx: &ClientCx, reply: Reply<T>) -> Result<Option<T>, ClientError> {
    match reply {
        Ok(Ok(value)) => return Ok(Some(value)),
        Ok(Err(key)) => notice(cx, &key)?,
        Err(e) => notice(cx, message(e, false))?,
    }
    Ok(None)
}

#[derive(Clone, PartialEq)]
struct Request {
    name: &'static str,
    bytes: Vec<u8>,
    dialog: Option<String>,
}

#[derive(Clone, Copy)]
enum Outcome {
    Pending,
    Superseded,
    Completed(i64),
    Notified(u64),
    Retry(RetryOf, bool),
    InProgress,
}

thread_local! {
    static HISTORY: RefCell<Vec<(Request, Outcome)>> = const { RefCell::new(Vec::new()) };
}

// Retain only the immediate intent and the open form. A new form with the
// same values is a separate creation, even within the double-click window.
pub(crate) async fn mutate<A, F, T>(
    cx: &ClientCx,
    name: &'static str,
    args: A,
    send: impl FnOnce(A) -> F,
) -> Result<Option<T>, ClientError>
where
    A: minicbor::Encode<()>,
    T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()>,
    F: Future<Output = Reply<T>>,
{
    let dialog = matches!(
        name,
        "dialog_submit" | "save_properties" | "create_from_template"
    )
    .then(|| cx.state_read::<String>(UI_DIALOG))
    .transpose()?;
    let request = Request {
        name,
        bytes: minicbor::to_vec(&args).map_err(|e| ClientError::Encode(e.to_string()))?,
        dialog,
    };
    let prior = HISTORY.with(|history| {
        let mut h = history.borrow_mut();
        let now = cx.now_ms();
        let segment = cx.segment_id();
        h.retain_mut(|(r, state)| {
            if matches!(state, Outcome::Completed(t) if now - *t >= 600)
                || matches!(state, Outcome::Notified(s) if *s != segment)
            {
                return false;
            }
            if r == &request || (r.dialog.is_some() && request.dialog.is_none()) {
                return true;
            }
            // Serial lanes are per handler. Keep an older call only until
            // it finishes so a concurrent handler cannot start it twice.
            if matches!(state, Outcome::Pending | Outcome::Superseded) {
                *state = Outcome::Superseded;
                return true;
            }
            false
        });
        if let Some((_, state)) = h.iter_mut().find(|(r, _)| r == &request) {
            let previous = *state;
            if matches!(previous, Outcome::Retry(..)) {
                *state = Outcome::Pending;
            }
            return Some(previous);
        }
        h.push((request.clone(), Outcome::Pending));
        None
    });
    let (reply, uncertain) = match prior {
        Some(Outcome::Completed(_) | Outcome::Notified(_)) => return Ok(None),
        Some(Outcome::Pending | Outcome::Superseded | Outcome::InProgress) => {
            notice(cx, "notes.client.busy")?;
            return Ok(None);
        }
        Some(Outcome::Retry(key, unknown)) => (retry(key, &args).await, unknown),
        None => (send(args).await, false),
    };
    let current = HISTORY.with(|history| {
        let mut h = history.borrow_mut();
        let index = h
            .iter()
            .position(|(r, _)| r == &request)
            .expect("pending call");
        matches!(h.swap_remove(index).1, Outcome::Pending)
    });
    let mut result = None;
    let (outcome, key) = match reply {
        Ok(Ok(value)) => {
            result = Some(value);
            (Outcome::Completed(cx.now_ms()), None)
        }
        Ok(Err(key)) => {
            if request.dialog.is_some() && request.dialog == cx.state_read::<String>(UI_DIALOG).ok()
            {
                cx.state_write(&[
                    set_op(UI_DLG_ERROR, text(&cx.i18n(&key, &CborMap::default())?)),
                    set_op(UI_DLG_ERROR_SHOWN, Value::Bool(true)),
                ])?;
            } else {
                notice(cx, &key)?;
            }
            return Ok(None);
        }
        Err(ServerError::Rejected(Some(ui::ErrorCode::CallInProgress))) => {
            // Only the original lost reply authorizes another probe of this key.
            let state = match prior {
                Some(Outcome::Retry(handle, _)) => Outcome::Retry(handle, true),
                _ => Outcome::InProgress,
            };
            (state, Some("notes.client.busy"))
        }
        Err(e) => {
            let key = message(e, true);
            let unknown = uncertain || key == UNKNOWN;
            if let Some(handle) = e.retry_of().filter(|_| current) {
                (
                    Outcome::Retry(handle, unknown),
                    Some(if unknown { "notes.client.retry" } else { key }),
                )
            } else if unknown {
                (Outcome::Notified(cx.segment_id()), Some(UNKNOWN))
            } else {
                notice(cx, key)?;
                return Ok(None);
            }
        }
    };
    if current {
        HISTORY.with(|h| h.borrow_mut().push((request, outcome)));
    }
    if let Some(key) = key {
        notice(cx, key)?;
    }
    Ok(result)
}
