// ============ File: vault_rpc.rs - Incremental Markdown transfers owned by the active Notes panel ============

use crate::widgets::*;
use minicbor::{Decode, Encode};
use tentaflow_addon_sdk::{client, server};

#[cfg(feature = "client")]
use {crate::browser::*, tentaflow_addon_sdk::prelude::*};
#[cfg(not(feature = "client"))]
use {
    crate::{errors::NotesError, rpc, vault},
    tentaflow_addon_sdk::{server_fn::ServerCx, ui_v1::*},
};

pub(crate) const SLOT: &str = "ws-vault";
#[cfg(feature = "client")]
pub(crate) const WAIT_MS: i64 = 120_000;
const BUSY: &str = "__ui.vault_running";
const CANCEL: &str = "__ui.vault_cancel";
const SELECTION: &str = "__ui.vault_selection";
const STATUS: &str = "__ui.vault_status";

#[derive(Encode, Decode)]
#[cbor(map)]
struct Upload {
    #[n(0)]
    staged: String,
    #[n(1)]
    filename: String,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Session {
    #[n(0)]
    handle: String,
    #[n(1)]
    imported: bool,
    #[n(2)]
    folders: bool,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Transfer {
    #[n(0)]
    session: Session,
    #[n(1)]
    total: u32,
    #[n(2)]
    entries: Vec<u32>,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Entry {
    #[n(0)]
    handle: String,
    #[n(1)]
    index: Option<u32>,
    #[n(2)]
    after: String,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Progress {
    #[n(0)]
    pending: bool,
    #[n(1)]
    done: bool,
    #[n(2)]
    cursor: String,
}

// Cached replies contain only positions and opaque capabilities scoped to
// this user, connection and panel. Every actual operation reopens the
// capability in Core and reads the current ACL.
#[cfg(not(feature = "client"))]
fn transfer_user<T>(cx: &ServerCx, _: &T) -> Result<(), NotesError> {
    rpc::session(cx).map(|_| ())
}

#[server(lane = "serial", mutates, replay = transfer_user, max_arg_bytes = 2048, max_reply_bytes = 65536)]
fn vault_open(cx: &ServerCx, upload: Option<Upload>) -> Result<Transfer, String> {
    rpc::call(cx, |ctx| {
        if let Some(upload) = upload {
            let (handle, entries, folders) = vault::open_import(upload.staged, upload.filename)?;
            Ok(Transfer {
                session: Session {
                    handle,
                    imported: true,
                    folders,
                },
                total: entries.len() as u32,
                entries,
            })
        } else {
            let (handle, total) = vault::open_export(ctx)?;
            Ok(Transfer {
                session: Session {
                    handle,
                    imported: false,
                    folders: false,
                },
                total,
                entries: Vec::new(),
            })
        }
    })
}

#[server(lane = "serial", mutates, replay = transfer_user, max_arg_bytes = 256, max_reply_bytes = 512)]
fn vault_entry(cx: &ServerCx, entry: Entry) -> Result<Progress, String> {
    rpc::call(cx, |ctx| {
        let mut reply = Progress {
            pending: false,
            done: false,
            cursor: String::new(),
        };
        if let Some(index) = entry.index {
            reply.pending = !vault::import(ctx, &entry.handle, index)?;
        } else {
            match vault::export(ctx, &entry.handle, &entry.after)? {
                vault::Export::Pending => reply.pending = true,
                vault::Export::Appended(id) => reply.cursor = id,
                vault::Export::Done => reply.done = true,
            }
        }
        Ok(reply)
    })
}

#[server(lane = "serial", mutates, replay = transfer_user, max_arg_bytes = 128, max_reply_bytes = 512)]
fn vault_release(cx: &ServerCx, session: Session) -> Result<(), String> {
    rpc::call(cx, |ctx| {
        vault::release(ctx, &session.handle, session.imported, session.folders)
    })
}

#[cfg(not(feature = "client"))]
pub(crate) fn defaults() -> Vec<StateEntry> {
    vec![
        crate::ui::entry(BUSY, Value::Bool(false)),
        crate::ui::entry(CANCEL, Value::Bool(false)),
        crate::ui::entry(SELECTION, text("")),
        crate::ui::entry(STATUS, text("")),
    ]
}

#[cfg(not(feature = "client"))]
pub(crate) fn modal() -> Component {
    tested(
        Modal {
            title: t("notes.vault.title"),
            subtitle: None,
            body_slot: SLOT.into(),
            footer_slot: None,
            size: ModalSize::Sm,
            dismissible: true,
            prevent_scroll: false,
            closable: true,
            icon: None,
        }
        .into_component("ws-vault-modal")
        .expect("Modal encode"),
        "ws-vault-modal",
    )
}

#[cfg(not(feature = "client"))]
pub(crate) fn body() -> Component {
    let mut picker = FileInput {
        bind_path: state_path("__ui.vault_upload"),
        accept: vec![".zip".into(), ".md".into(), ".markdown".into()],
        max_size_bytes: 512 * 1024 * 1024,
        max_files: 16,
        multiple: true,
        drag_and_drop: true,
        capture: None,
        upload_action_id: IMPORT_VAULT.name().into(),
        file_store: Some(crate::index::ATTACHMENTS_STORE.into()),
        cancel_when: Some(bound(CANCEL)),
        lane: None,
        label: Some(t("notes.vault.import")),
        hint: Some(t("notes.vault.hint")),
    }
    .into_component("ws-vault-input")
    .expect("FileInput encode");
    picker.handlers = Some(HandlerMap(vec![
        (
            EventKind::FilesSelected,
            client_handler(VAULT_SELECTED, &[]),
        ),
        (EventKind::UploadComplete, client_handler(IMPORT_VAULT, &[])),
        (EventKind::UploadError, client_handler(VAULT_REJECTED, &[])),
    ]));
    let export = button(
        "ws-vault-export",
        t("notes.vault.export"),
        ButtonVariant::Secondary,
        Tone::Neutral,
        Some(IconName::Download),
        client_handler(EXPORT_VAULT, &[]),
    );
    let cancel = button(
        "ws-vault-cancel",
        t("notes.vault.stop"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        None,
        client_handler(STOP_VAULT, &[]),
    );
    let idle = match_ref(
        bound(BUSY),
        vec![(Value::Bool(true), lit_value(Value::Bool(false)))],
        lit_value(Value::Bool(true)),
    );
    column(
        "ws-vault-actions",
        vec![
            shown_when(tested(picker, "ws-vault-input"), idle.clone()),
            tested(
                text_c(
                    "ws-vault-status",
                    bound(STATUS),
                    TextStyle::BodySmStrong,
                    None,
                ),
                "ws-vault-status",
            ),
            tested(with_visible_bound(cancel, BUSY), "ws-vault-cancel"),
            shown_when(
                text_c(
                    "ws-vault-scope",
                    t("notes.vault.scope"),
                    TextStyle::Caption,
                    Some(Tone::Muted),
                ),
                idle.clone(),
            ),
            shown_when(export, idle),
        ],
        Spacing::Md,
    )
}

#[cfg(feature = "client")]
fn status(cx: &ClientCx, key: &str, progress: Option<(u32, u32)>) -> Result<(), ClientError> {
    let mut label = cx.i18n(key, &CborMap::default())?;
    if let Some((count, total)) = progress {
        label.push_str(&format!(" {count} / {total}"));
    }
    cx.state_write(&[set_op(STATUS, text(&label))])
}

#[cfg(feature = "client")]
fn failed(cx: &ClientCx, key: &str, progress: Option<(u32, u32)>) -> Result<(), ClientError> {
    status(cx, key, progress)?;
    notice(cx, key)
}

#[cfg(feature = "client")]
fn cancelled(cx: &ClientCx, selection: &str) -> Result<bool, ClientError> {
    Ok(cx.state_read::<bool>(CANCEL)? || cx.state_read::<String>(SELECTION)? != selection)
}

#[cfg(feature = "client")]
async fn run(cx: &ClientCx, plan: &Transfer, selection: &str) -> Result<bool, ClientError> {
    let import = plan.session.imported;
    let mut cursor = String::new();
    let mut count = 0u32;
    let mut last_progress = cx.now_ms();
    loop {
        let progress = Some((count, plan.total));
        if cancelled(cx, selection)? {
            return Ok(false);
        }
        if import && count == plan.total {
            status(cx, "notes.vault.imported", progress)?;
            return Ok(false);
        }
        let entry = Entry {
            handle: plan.session.handle.clone(),
            index: plan.entries.get(count as usize).copied(),
            after: cursor.clone(),
        };
        let reply = vault_entry(entry).await;
        if cancelled(cx, selection)? {
            return Ok(matches!(reply, Ok(Ok(reply)) if reply.done));
        }
        let pause = match reply {
            Ok(Ok(reply)) if reply.done => {
                status(cx, "notes.vault.download", Some((count, count)))?;
                return Ok(true);
            }
            Ok(Ok(reply)) if reply.pending => 1000,
            Ok(Ok(reply)) => {
                count += 1;
                cursor = reply.cursor;
                last_progress = cx.now_ms();
                status(
                    cx,
                    if import {
                        "notes.vault.imported"
                    } else {
                        "notes.vault.packed"
                    },
                    Some((count, plan.total)),
                )?;
                continue;
            }
            Err(ServerError::RateLimited { retry_after_ms }) => {
                retry_after_ms.unwrap_or(1000).clamp(100, 5000)
            }
            Ok(Err(key)) => {
                failed(cx, &key, progress)?;
                return Ok(false);
            }
            Err(error) => {
                failed(cx, message(error, true), progress)?;
                return Ok(false);
            }
        };
        if cx.now_ms().saturating_sub(last_progress) >= WAIT_MS {
            failed(cx, "notes.vault.timeout", progress)?;
            return Ok(false);
        }
        status(cx, "notes.vault.wait", progress)?;
        cx.sleep(pause)?.await;
    }
}

#[cfg(feature = "client")]
async fn transfer(
    cx: &ClientCx,
    source: Option<Upload>,
    selection: &str,
) -> Result<(), ClientError> {
    status(cx, "notes.vault.preparing", None)?;
    match vault_open(source).await {
        Ok(Ok(plan)) => {
            let res = run(cx, &plan, selection).await;
            // A sealed download must outlive the handler until the browser
            // has read its last chunk. Everything else can close immediately.
            if !matches!(res, Ok(true)) {
                let _ = vault_release(plan.session).await;
            }
            res.map(|_| ())
        }
        _ if cancelled(cx, selection)? => Ok(()),
        Ok(Err(key)) => failed(cx, &key, None),
        Err(error) => failed(cx, message(error, true), None),
    }
}

#[cfg(feature = "client")]
fn finish_file(cx: &ClientCx, ev: &EventDetail, selection: &str) -> Result<(), ClientError> {
    if matches!(field(&ev.detail, "selection_last"), Some(Value::Bool(true)))
        && !cancelled(cx, selection)?
    {
        cx.state_write(&[
            set_op(BUSY, Value::Bool(false)),
            set_op(SELECTION, text("")),
        ])?;
    }
    Ok(())
}

#[client]
async fn import_vault(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    // Completed uploads may already be queued on the serial lane when
    // Stop aborts the remaining chunks of this selection.
    let selection = required(field(&ev.detail, "selection_id"))?;
    if cancelled(cx, selection)? {
        return Ok(());
    }
    let upload = Upload {
        staged: required(field(&ev.detail, "doc_ref"))?.into(),
        filename: required(field(&ev.detail, "filename"))?.into(),
    };
    let result = transfer(cx, Some(upload), selection).await;
    finish_file(cx, &ev, selection)?;
    result
}

#[client]
async fn export_vault(cx: &ClientCx, _: EventDetail) -> Result<(), ClientError> {
    if cx.state_read::<bool>(BUSY)? {
        return notice(cx, "notes.client.busy");
    }
    cx.state_write(&[
        set_op(BUSY, Value::Bool(true)),
        set_op(CANCEL, Value::Bool(false)),
        set_op(SELECTION, text("")),
    ])?;
    let result = transfer(cx, None, "").await;
    if !cancelled(cx, "")? {
        cx.state_write(&[set_op(BUSY, Value::Bool(false))])?;
    }
    result
}

#[client(lane = "latest")]
async fn stop_vault(cx: &ClientCx, _: EventDetail) -> Result<(), ClientError> {
    interrupt_transfer(cx)
}

#[cfg(feature = "client")]
pub(crate) fn interrupt_transfer(cx: &ClientCx) -> Result<(), ClientError> {
    if !cx.state_read::<bool>(BUSY)? {
        return Ok(());
    }
    cx.state_write(&[
        set_op(CANCEL, Value::Bool(true)),
        set_op(SELECTION, text("")),
        set_op(BUSY, Value::Bool(false)),
    ])?;
    status(cx, "notes.vault.stopped", None)
}

#[client(lane = "latest")]
async fn vault_selected(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let selection = required(field(&ev.detail, "selection_id"))?;
    cx.state_write(&[
        set_op(CANCEL, Value::Bool(false)),
        set_op(SELECTION, text(selection)),
        set_op(BUSY, Value::Bool(true)),
    ])?;
    status(cx, "notes.vault.upload", None)
}

#[client]
async fn vault_rejected(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    if let Some(selection) = string(field(&ev.detail, "selection_id")) {
        if cancelled(cx, selection)? {
            return Ok(());
        }
        finish_file(cx, &ev, selection)?;
    }
    failed(cx, "notes.vault.invalid", None)
}
