// =============================================================================
// File: dispatch/api_sites.rs - the list of sites that may use the API from a
//       browser (`api::sites`), for the page of access and API keys
// =============================================================================

use std::collections::BTreeMap;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{ApiSite, IamPayload as P, MessageBody, ProtocolError};

use super::{read_rights, HandlerContext};
use crate::api::sites::{self, Site, SiteError};
use crate::auth::ready_roles::right;
use crate::db::repository;

#[handler(variant = "IamApiSitesRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn api_sites(_req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    read_rights::require(ctx, right::IAM_READ)?;
    answer(ctx, sites::list(&ctx.state.db))
}

#[handler(variant = "IamApiSiteAddRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn api_site_add(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqApiSiteAdd { address }) = req else {
        return Err(ProtocolError::bad_request("expected ReqApiSiteAdd"));
    };
    let by = who(ctx)?;
    let node_id = &ctx.state.local_node_id;
    answer(ctx, sites::add(&ctx.state.db, address, &by, node_id))
}

#[handler(variant = "IamApiSiteRemoveRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn api_site_remove(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(P::ReqApiSiteRemove { address }) = req else {
        return Err(ProtocolError::bad_request("expected ReqApiSiteRemove"));
    };
    let by = who(ctx)?;
    let node_id = &ctx.state.local_node_id;
    answer(ctx, sites::remove(&ctx.state.db, address, &by, node_id))
}

fn who(ctx: &HandlerContext) -> Result<String, ProtocolError> {
    super::handlers::require_user_id(ctx).map(|id| uuid::Uuid::from_bytes(id).to_string())
}

fn answer(
    ctx: &HandlerContext,
    sites: anyhow::Result<Vec<Site>>,
) -> Result<MessageBody, ProtocolError> {
    let sites = sites.map_err(|e| match e.downcast_ref::<SiteError>() {
        Some(why) => ProtocolError::bad_request(why.to_string()),
        None => ProtocolError::internal(format!("sites of the API: {e:#}")),
    })?;
    let mut names = BTreeMap::new();
    for site in &sites {
        if !names.contains_key(&site.added_by) {
            let account = repository::get_user_account_by_id(&ctx.state.db, &site.added_by)
                .map_err(|e| ProtocolError::internal(e.to_string()))?;
            let name = account.map(|account| account.username).unwrap_or_default();
            names.insert(site.added_by.clone(), name);
        }
    }
    let sites = sites
        .into_iter()
        .map(|site| ApiSite {
            added_by: names[&site.added_by].clone(),
            address: site.address,
            added_at: site.added_at,
        })
        .collect();
    Ok(MessageBody::IamBody(P::ResApiSites { sites }))
}
