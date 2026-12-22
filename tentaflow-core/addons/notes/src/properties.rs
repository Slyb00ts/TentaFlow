// ============ File: properties.rs - Typed Notes metadata, template and daily-note actions ============

#[cfg(not(feature = "client"))]
use crate::widgets::valid_note_id;
use minicbor::{Decode, Encode};
use tentaflow_addon_sdk::{client, server};
#[cfg(feature = "client")]
use {crate::browser::*, tentaflow_addon_sdk::prelude::*};
#[cfg(not(feature = "client"))]
use {
    crate::{errors::NotesError, rpc, ui_workspace},
    tentaflow_addon_sdk::server_fn::ServerCx,
};

#[cfg(feature = "client")]
mod form;
#[cfg(not(feature = "client"))]
pub(crate) mod storage;

const MAX_FIELDS: usize = 24;
const MAX_NAME: usize = 48;
const MAX_VALUE: usize = 256;
const MAX_ICON: usize = 8;
const MAX_STATUS: usize = 80;

#[derive(Default, Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct Props {
    #[n(0)]
    icon: String,
    #[n(1)]
    status: String,
    #[n(2)]
    date: String,
    #[n(3)]
    template: bool,
    #[n(4)]
    fields: Vec<(String, String)>,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct View {
    #[n(0)]
    props: Props,
    #[n(1)]
    editable: bool,
    #[n(2)]
    owner: bool,
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct Edit {
    #[n(0)]
    id: String,
    #[n(1)]
    before: Props,
    #[n(2)]
    after: Props,
}

#[derive(Clone, Encode, Decode)]
#[cbor(map)]
struct Create {
    #[n(0)]
    source: String,
    #[n(1)]
    day: String,
    #[n(2)]
    title: String,
    #[n(3)]
    folder: Option<String>,
}

#[server(lane = "latest", max_arg_bytes = 128, max_reply_bytes = 32768)]
fn note_properties(cx: &ServerCx, id: String) -> Result<View, String> {
    rpc::call(cx, |ctx| storage::view(ctx, &id))
}

#[cfg(not(feature = "client"))]
fn may_edit(cx: &ServerCx, edit: &Edit) -> Result<(), NotesError> {
    storage::writable(&rpc::session(cx)?, edit).map(|_| ())
}

#[server(lane = "serial", mutates, replay = may_edit, max_arg_bytes = 65536)]
fn save_properties(cx: &ServerCx, edit: Edit) -> Result<(), String> {
    rpc::call(cx, |ctx| {
        storage::save(ctx, &edit)?;
        ui_workspace::publish_change(ctx, &edit.id);
        Ok(())
    })
}

#[server(lane = "latest", max_arg_bytes = 2112, max_reply_bytes = 65536)]
fn note_templates(cx: &ServerCx, query: String) -> Result<Vec<(String, String)>, String> {
    rpc::call(cx, |ctx| storage::templates(ctx, &query))
}

#[cfg(not(feature = "client"))]
fn may_create(cx: &ServerCx, request: &Create) -> Result<(), NotesError> {
    let ctx = rpc::session(cx)?;
    if valid_note_id(&request.source) {
        storage::template(&ctx, &request.source)?;
    }
    Ok(())
}

#[server(lane = "serial", mutates, replay = may_create, max_arg_bytes = 4096, max_reply_bytes = 4096)]
fn create_from_template(cx: &ServerCx, request: Create) -> Result<Option<String>, String> {
    rpc::call(cx, |ctx| storage::create(ctx, request))
}

#[client(lane = "latest")]
async fn properties_open(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    form::open(cx, active_id(&ev)?).await
}

#[client]
async fn properties_update(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    form::update(cx, &ev).await
}

#[client]
async fn template_menu(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    form::menu(cx, &ev).await
}

#[client(lane = "latest")]
async fn template_filter(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    form::filter(cx, &ev).await
}

#[client]
async fn template_create(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    form::submit(cx, &ev).await
}
