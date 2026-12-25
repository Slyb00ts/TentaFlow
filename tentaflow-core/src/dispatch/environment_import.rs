// ===== File: dispatch/environment_import.rs - writes the chosen parts of a config bundle =====
//
// A child module of `dispatch/environment.rs`. Everything goes through the
// function its own screen saves with, so an import has the same rights, checks
// and audit rows as a person who types it in.
//
// The parts live in different stores, so each is written on its own: one that is
// refused stays as it was and is reported with the reason, the others go on.

use std::collections::{HashMap, HashSet};

use tentaflow_protocol::environment::EnvironmentDiffEntry;
use tentaflow_protocol::{
    BusBridgeConfigWire, BusBridgeRouteWire, BusEnvelope, BusPayload, MessageBody, ProtocolError,
};

use super::super::{app_gate, bus, external_services, handlers, prompts, HandlerContext};
use super::to_wire_entry;
use crate::bus::instance::BusInstanceId;
use crate::processes::{repository::ProcessActor, transfer};
use crate::services::config_bundle::items::{self, Item, MayRead, Need};
use crate::services::config_bundle::preview::{
    selection_key, Here, Preview, ALIASES, BINDINGS, FLOWS, SETTINGS,
};
use crate::services::config_bundle::{self, process, ConfigBundle};

/// Whether the caller administers a bus, or its bridges: what an export hands
/// over and an import writes.
pub(super) fn may_read(ctx: &HandlerContext) -> impl Fn(&str, bool) -> bool + '_ {
    move |bus, bridges| {
        let permission = if bridges { "bus.bridge" } else { "bus.admin" };
        app_gate::require_instance_admin(ctx, BusInstanceId::PACKAGE_ID, bus, permission).is_ok()
    }
}

pub(super) fn here<'a>(
    ctx: &'a HandlerContext,
    org_id: &'a str,
    may_read: MayRead<'_>,
) -> anyhow::Result<Here<'a>> {
    let catalog = ctx.state.router.catalog_snapshot();
    let models = catalog
        .advertised_entries()
        .map(|entry| entry.id.clone())
        .collect();
    Here::read(
        &ctx.state.db,
        &ctx.state.local_node_id,
        org_id,
        may_read,
        models,
    )
}

#[derive(Default)]
pub(super) struct Outcome {
    pub imported: Vec<EnvironmentDiffEntry>,
    pub failed: Vec<EnvironmentDiffEntry>,
    pub demoted: Vec<String>,
}

/// Imports the chosen entries of `donor`. `seen` are the marks of the entries
/// the person looked at: what changed since is not written over.
pub(super) async fn apply(
    ctx: &HandlerContext,
    donor: &ConfigBundle,
    chosen: &[String],
    seen: &HashMap<String, String>,
) -> anyhow::Result<Outcome> {
    let org = ctx.org_context.as_ref();
    let org = org.ok_or_else(|| anyhow::anyhow!("an organization is required"))?;
    let (org_id, user_id) = (org.org_id.as_str(), org.user_id.as_str());
    let before = here(ctx, org_id, &may_read(ctx))?;
    let mut bundle = before.place(donor);
    let preview = before.preview(&bundle)?;
    let mut writes = Writes {
        preview: &preview,
        seen,
        chosen: chosen.iter().map(String::as_str).collect(),
        out: Outcome::default(),
    };

    for kind in [items::SCHEMA, items::TOPIC, items::SERVICE, items::PROMPT] {
        writes.items(ctx, &before, &bundle, kind, user_id).await;
    }
    // A flow that reads the bus as a service account is checked the way a save
    // checks it; one that fails is imported as a draft.
    let mut bindings = handlers::screen_imported_flows(ctx, &mut bundle, chosen);
    let dispatcher = ctx.state.router.flow_dispatcher();
    let registry = dispatcher.map(|dispatcher| dispatcher.registry().as_ref());
    let db = &ctx.state.db;
    for flow in &bundle.flows {
        writes.one(selection_key(FLOWS, &flow.id), || {
            let mut flow = before.filled_flow(flow);
            // A folder or a bucket in a block is checked the way a save checks it, and
            // who chose a bucket is the server's to say, never the bundle's.
            let stored = crate::db::repository::get_flow(db, &flow.id)?.map(|kept| kept.flow_json);
            flow.flow_json = handlers::settle_file_places(ctx, &flow.flow_json, stored.as_deref())
                .map_err(|refused| anyhow::anyhow!(refused.message))?;
            config_bundle::import_flow(db, &flow, registry, Some(user_id))
        });
    }
    for binding in &bundle.flow_model_bindings {
        writes.one(selection_key(BINDINGS, &binding.model_pattern), || {
            config_bundle::import_binding(db, binding)
        });
    }
    for alias in &bundle.model_aliases {
        writes.one(selection_key(ALIASES, &alias.alias), || {
            config_bundle::import_alias(db, alias)
        });
    }
    for (key, value) in &bundle.settings {
        writes.one(selection_key(SETTINGS, key), || {
            config_bundle::import_setting(db, key, value)
        });
    }
    let written = &writes.out.imported;
    bindings.keep(|id| {
        written
            .iter()
            .any(|entry| entry.table == FLOWS && entry.resource_id == id)
    });
    handlers::audit_imported_bindings(ctx, &bindings);
    // Requests are answered from what was read before; without this an imported
    // flow or alias would work only after a restart.
    handlers::invalidate_flow_cache();
    crate::services::models::refresh_router_aliases(&ctx.state.router);
    for kind in [items::BRIDGE, items::PROCESS, items::SCHEDULE] {
        writes.items(ctx, &before, &bundle, kind, user_id).await;
    }

    let mut out = writes.out;
    out.demoted = bindings.demoted_names();
    // What was only going to be here now is, or is not.
    let after = here(ctx, org_id, &may_read(ctx))?;
    let mut missing = after.still_missing(&bundle, &before)?;
    for entry in &mut out.imported {
        if let Some(needs) = missing.remove(&selection_key(&entry.table, &entry.resource_id)) {
            entry.needs = needs.into_iter().map(super::to_wire_need).collect();
        }
        if entry.table == FLOWS && bindings.is_demoted(&entry.resource_id) {
            entry
                .needs
                .push(super::to_wire_need(Need::new("draft", "")));
        }
    }
    Ok(out)
}

struct Writes<'a> {
    preview: &'a Preview,
    seen: &'a HashMap<String, String>,
    chosen: HashSet<&'a str>,
    out: Outcome,
}

impl Writes<'_> {
    /// The entry of a chosen thing that may be written now.
    fn take(&mut self, key: &str) -> Option<EnvironmentDiffEntry> {
        if !self.chosen.contains(key) {
            return None;
        }
        // Nothing to write: it is already the same here.
        let entry = self.preview.find(key)?;
        let wire = to_wire_entry(entry.clone());
        if self.seen.get(key) != Some(&entry.mark) {
            self.refuse(wire, "import.changed_here");
            return None;
        }
        Some(wire)
    }

    fn refuse(&mut self, entry: EnvironmentDiffEntry, reason: &str) {
        let reason = reason.to_string();
        self.out
            .failed
            .push(EnvironmentDiffEntry { reason, ..entry });
    }

    fn done(&mut self, entry: EnvironmentDiffEntry, result: Result<(), String>) {
        match result {
            Ok(()) => self.out.imported.push(entry),
            Err(reason) => {
                tracing::warn!(kind = %entry.table, id = %entry.resource_id, "import refused: {reason}");
                self.refuse(entry, &reason);
            }
        }
    }

    fn one(&mut self, key: String, write: impl FnOnce() -> anyhow::Result<()>) {
        if let Some(entry) = self.take(&key) {
            let result = write().map_err(|error| format!("{error:#}"));
            self.done(entry, result);
        }
    }

    async fn items(
        &mut self,
        ctx: &HandlerContext,
        here: &Here<'_>,
        bundle: &ConfigBundle,
        kind: &str,
        user_id: &str,
    ) {
        for item in bundle.items.iter().filter(|item| item.kind == kind) {
            if let Some(entry) = self.take(&selection_key(&item.kind, &item.resource_id())) {
                let (item, held) = (here.filled_item(item), here.held(item));
                let result = write_item(ctx, &item, held.as_ref(), user_id).await;
                self.done(entry, result.map_err(|error| error.message));
            }
        }
    }
}

fn unreadable(error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::bad_request(format!("import.unreadable: {error}"))
}

async fn write_item(
    ctx: &HandlerContext,
    item: &Item,
    here: Option<&Item>,
    user_id: &str,
) -> Result<(), ProtocolError> {
    match item.kind.as_str() {
        items::SCHEMA => schema(ctx, item, here).await,
        items::TOPIC => topic(ctx, item, here).await,
        items::BRIDGE => bridge(ctx, item, here).await,
        items::SERVICE => external_services::bring(ctx, item, user_id).await,
        items::PROMPT => prompts::bring(ctx, item, here, user_id),
        items::PROCESS => bring_process(ctx, item, here, user_id),
        _ => handlers::bring_schedule(ctx, item, user_id),
    }
}

async fn on_bus(
    ctx: &HandlerContext,
    item: &Item,
    payload: BusPayload,
) -> Result<BusPayload, ProtocolError> {
    let instance_id = item.bus.clone();
    let request = MessageBody::BusBody(BusEnvelope {
        instance_id,
        payload,
    });
    match bus::bus_dispatch(&request, ctx).await? {
        MessageBody::BusBody(answer) => Ok(answer.payload),
        _ => Err(ProtocolError::internal("import.unexpected_answer")),
    }
}

/// Adds the pattern as the newest version; the ones that are here stay.
async fn schema(
    ctx: &HandlerContext,
    item: &Item,
    here: Option<&Item>,
) -> Result<(), ProtocolError> {
    let text = |key: &str| item.data[key].as_str().unwrap_or_default().to_string();
    let differs = |key: &str| here.is_none_or(|here| here.data[key] != item.data[key]);
    if differs("schema_type") || differs("schema_text") {
        let register = BusPayload::SchemaRegisterRequest {
            subject: item.key.clone(),
            schema_type: text("schema_type"),
            schema_text: text("schema_text"),
            // The rule of a pattern that is here decides whether it takes the
            // new version.
            compatibility: here.is_none().then(|| text("compatibility")),
        };
        on_bus(ctx, item, register).await?;
    }
    if here.is_some() && differs("compatibility") {
        let rule = BusPayload::SchemaCompatibilitySetRequest {
            subject: item.key.clone(),
            compatibility: text("compatibility"),
        };
        on_bus(ctx, item, rule).await?;
    }
    Ok(())
}

/// A topic that is here gets only the options that differ: the rest would run
/// into the rules that guard a topic in use.
async fn topic(
    ctx: &HandlerContext,
    item: &Item,
    here: Option<&Item>,
) -> Result<(), ProtocolError> {
    let name = item.key.clone();
    let mut options = item.data.clone();
    if let (Some(options), Some(here)) = (options.as_object_mut(), here) {
        options.retain(|key, value| here.data[key.as_str()] != *value);
    }
    let options = serde_json::from_value(options).map_err(unreadable)?;
    let request = match here {
        None => BusPayload::TopicCreateRequest { name, options },
        Some(_) => BusPayload::TopicUpdateRequest { name, options },
    };
    on_bus(ctx, item, request).await.map(drop)
}

/// A new bridge comes paused and in the environment of this server.
async fn bridge(
    ctx: &HandlerContext,
    item: &Item,
    here: Option<&Item>,
) -> Result<(), ProtocolError> {
    let config = bridge_config(item);
    let request = if here.is_none() {
        BusPayload::BridgeCreateRequest {
            config,
            confirm_unencrypted: false,
        }
    } else {
        let BusPayload::BridgeListResponse { bridges, .. } =
            on_bus(ctx, item, BusPayload::BridgeListRequest {}).await?
        else {
            return Err(ProtocolError::internal("import.unexpected_answer"));
        };
        let held = bridges.into_iter().find(|held| held.name == item.key);
        let held = held.ok_or_else(|| ProtocolError::not_found("bus.bridge_not_found"))?;
        BusPayload::BridgeUpdateRequest {
            bridge_id: held.bridge_id,
            config,
            expected_updated_at_ms: held.updated_at_ms,
            confirm_unencrypted: false,
        }
    };
    on_bus(ctx, item, request).await.map(drop)
}

/// A process comes as a draft: publishing it takes the rights of a person to
/// everything its steps use.
fn bring_process(
    ctx: &HandlerContext,
    item: &Item,
    here: Option<&Item>,
    user_id: &str,
) -> Result<(), ProtocolError> {
    let org = ctx.org_context.as_ref();
    let org = org.ok_or_else(|| ProtocolError::internal("import.unexpected_answer"))?;
    let actor = ProcessActor {
        org_id: org.org_id.clone(),
        user_id: user_id.to_string(),
    };
    let model = process::model(item).map_err(unreadable)?;
    let seen = here.map(process::model).transpose().map_err(unreadable)?;
    let text = |key: &str| item.data[key].as_str().unwrap_or_default();
    let (name, description) = (text("name"), text("description"));
    transfer::save_draft(
        &ctx.state.db,
        &actor,
        &item.key,
        name,
        description,
        &model,
        seen.as_ref(),
    )
    .map_err(|error| match error.to_string() {
        code if code.starts_with("import.") => ProtocolError::bad_request(code),
        detail => ProtocolError::bad_request(format!("import.process_invalid: {detail}")),
    })
}

fn bridge_config(item: &Item) -> BusBridgeConfigWire {
    let data = &item.data;
    let string = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    let json = |value: &serde_json::Value| match value {
        serde_json::Value::Null => String::new(),
        value => value.to_string(),
    };
    let routes = data["routes"].as_array().into_iter().flatten();
    BusBridgeConfigWire {
        name: item.key.clone(),
        kind: string(&data["kind"]),
        environment: String::new(),
        endpoint_json: json(&data["endpoint"]),
        tls_json: json(&data["tls"]),
        auth_json: json(&data["auth"]),
        limits_json: json(&data["limits"]),
        routes: routes
            .map(|route| BusBridgeRouteWire {
                route_id: string(&route["route_id"]),
                direction: string(&route["direction"]),
                topic: string(&route["topic"]),
                enabled: route["enabled"].as_bool().unwrap_or_default(),
                external_json: json(&route["external"]),
                mapping_json: json(&route["mapping"]),
                loop_guard_json: json(&route["loop_guard"]),
                on_reject_json: json(&route["on_reject"]),
            })
            .collect(),
    }
}

#[cfg(test)]
#[path = "environment_import_tests.rs"]
mod tests;
