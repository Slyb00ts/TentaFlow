// =============================================================================
// File: dispatch/api_addresses.rs - the list of network addresses the API may be
//       used from (`api::addresses`), for the page of access and API keys
// =============================================================================

use std::collections::BTreeMap;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{ApiAddress, IamPayload as P, MessageBody, ProtocolError};

use super::{read_rights, HandlerContext};
use crate::api::addresses::{self, AddressError, Entry};
use crate::auth::ready_roles::right;
use crate::db::repository;

#[handler(variant = "IamApiAddressesRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn api_addresses(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    read_rights::require(ctx, right::IAM_READ)?;
    answer(ctx, addresses::list(&ctx.state.db))
}

#[handler(variant = "IamApiAddressSetRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn api_address_set(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqApiAddressSet {
        network,
        key_id,
        allowed,
        note,
    }) = req
    else {
        return Err(ProtocolError::bad_request("expected ReqApiAddressSet"));
    };
    let said = addresses::Said {
        allowed: *allowed,
        note,
    };
    let changed = addresses::set(
        &ctx.state.db,
        network,
        key_id.as_deref(),
        said,
        &who(ctx)?,
        &ctx.state.local_node_id,
    );
    answer(ctx, changed)
}

#[handler(variant = "IamApiAddressRemoveRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn api_address_remove(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqApiAddressRemove { network, key_id }) = req else {
        return Err(ProtocolError::bad_request("expected ReqApiAddressRemove"));
    };
    let changed = addresses::remove(
        &ctx.state.db,
        network,
        key_id.as_deref(),
        &who(ctx)?,
        &ctx.state.local_node_id,
    );
    answer(ctx, changed)
}

fn who(ctx: &HandlerContext) -> Result<String, ProtocolError> {
    super::handlers::require_user_id(ctx).map(|id| uuid::Uuid::from_bytes(id).to_string())
}

fn answer(
    ctx: &HandlerContext,
    entries: anyhow::Result<Vec<Entry>>,
) -> Result<MessageBody, ProtocolError> {
    let entries = entries.map_err(|e| match e.downcast_ref::<AddressError>() {
        Some(why) => ProtocolError::bad_request(why.to_string()),
        None => ProtocolError::internal(format!("addresses of the API: {e:#}")),
    })?;
    let db = &ctx.state.db;
    let failed = |e: anyhow::Error| ProtocolError::internal(e.to_string());
    let mut people = BTreeMap::new();
    let mut keys = BTreeMap::new();
    for entry in &entries {
        if !people.contains_key(&entry.added_by) {
            let account =
                repository::get_user_account_by_id(db, &entry.added_by).map_err(failed)?;
            let name = account.map(|account| account.username).unwrap_or_default();
            people.insert(entry.added_by.clone(), name);
        }
        if let Some(uid) = entry.key.as_ref().filter(|uid| !keys.contains_key(*uid)) {
            let key = repository::get_api_key_by_uid(db, uid).map_err(failed)?;
            keys.insert(uid.clone(), key.map(|key| key.name).unwrap_or_default());
        }
    }
    let addresses = entries
        .into_iter()
        .map(|entry| ApiAddress {
            network: addresses::shown(&entry.network),
            key_name: entry
                .key
                .as_ref()
                .map(|uid| keys[uid].clone())
                .unwrap_or_default(),
            key_id: entry.key,
            allowed: entry.allowed,
            note: entry.note,
            added_at: entry.added_at,
            added_by: people[&entry.added_by].clone(),
        })
        .collect();
    let yours = crate::audit::client::ip().unwrap_or_default();
    Ok(MessageBody::IamBody(P::ResApiAddresses {
        addresses,
        yours,
    }))
}
