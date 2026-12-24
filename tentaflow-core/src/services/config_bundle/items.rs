// ===== File: services/config_bundle/items.rs - the parts of a bundle that are not rows of the flow tables =====
//
// Message patterns, topics and bridges of the bus, external services, prompts,
// processes and schedules. Each is written the same way on every server, without what
// belongs to one server only (its environment, ids, switches, copies), so the
// same thing on two servers compares equal.
//
// A secret never gets in: neither store below hands one out here. What had to
// stay behind is named in `Item::left`, so the importing person learns what to
// enter.
//
// A kind this build does not know stays readable in a bundle and is reported
// as such, so a later build may add kinds.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tentaflow_protocol::BusTopicOptionsWire;

use crate::bus::bridge::store as bridges;
use crate::bus::schema_registry::registry;
use crate::bus::topics::{self, TopicConfig};
use crate::code_studio::redact::redact_url;
use crate::db::repository::{self, external_services, resource_permissions};
use crate::db::DbPool;
use crate::processes::transfer;
use crate::scheduler::{self, ScheduledJob};

pub const SCHEMA: &str = "bus_schema";
pub const TOPIC: &str = "bus_topic";
pub const BRIDGE: &str = "bus_bridge";
pub const SERVICE: &str = "external_service";
pub const PROMPT: &str = "prompt";
pub const PROCESS: &str = "process";
/// The setting of a SOAP service that holds its packed description.
pub const SERVICE_FILES: &str = "soap_files";
pub const SCHEDULE: &str = "schedule";

/// In the order they are imported: a topic names its pattern, a bridge its
/// topics, a flow its prompts, a process and a schedule the flow they start.
pub const KINDS: [&str; 7] = [SCHEMA, TOPIC, BRIDGE, SERVICE, PROMPT, PROCESS, SCHEDULE];

/// What a server is read for. A process has a draft and a version that runs: the
/// version is what others get, the draft is what an import replaces.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Source,
    Target,
}

/// Something the importing person has to do themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    /// `secret`, `access`, `hidden_fields`, `callback_address`, `enable`, `publish`,
    /// `draft`, `publish_process`, `publish_process_owner`, `form_binding`, or a
    /// source of `references.rs` for a thing that is missing.
    pub kind: String,
    /// Which one, when there may be several.
    #[serde(default)]
    pub name: String,
    /// The block of a flow or the step of a process that needs it, by the name
    /// its author gave it and by its type.
    #[serde(default)]
    pub block: String,
    #[serde(default)]
    pub block_kind: String,
}

impl Need {
    pub fn new(kind: &str, name: &str) -> Self {
        Self {
            kind: kind.to_string(),
            name: name.to_string(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub kind: String,
    /// The bus instance it is part of; empty for what is not on a bus.
    #[serde(default)]
    pub bus: String,
    /// What it is recognized by within its kind and bus on another server.
    pub key: String,
    pub name: String,
    pub data: Value,
    #[serde(default)]
    pub left: Vec<Need>,
    /// This server can bring its present state back after an import.
    #[serde(skip)]
    pub is_kept: bool,
}

impl Item {
    pub fn is_on_a_bus(&self) -> bool {
        [SCHEMA, TOPIC, BRIDGE].contains(&self.kind.as_str())
    }

    /// The `resource_id` of the thing in a preview.
    pub fn resource_id(&self) -> String {
        match self.bus.as_str() {
            "" => self.key.clone(),
            bus => format!("{bus}/{}", self.key),
        }
    }

    pub fn is(&self, other: &Item) -> bool {
        (&self.kind, &self.bus, &self.key) == (&other.kind, &other.bus, &other.key)
    }
}

/// What of a bus may be handed over: the instance and whether it is about its
/// bridges, which have a right of their own.
pub type MayRead<'a> = &'a dyn Fn(&str, bool) -> bool;

/// The bus instances that run on this server and may be read.
pub fn buses(may_read: MayRead<'_>) -> Vec<String> {
    let running = crate::bus::running_instances();
    let ids = running.iter().map(|bus| bus.instance_id().to_string());
    ids.filter(|id| may_read(id, false)).collect()
}

/// Everything of the organization a bundle carries, as it is on this server.
pub fn collect(
    pool: &DbPool,
    org_id: &str,
    may_read: MayRead<'_>,
    side: Side,
) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for bus in buses(may_read) {
        schemas(pool, &bus, org_id, &mut items)?;
        for topic in topics::list_topics(pool, &bus, org_id)? {
            if !topics::is_internal(&topic.name)
                && !topic.name.starts_with(crate::bus::dlq::DLQ_TOPIC_PREFIX)
            {
                items.push(topic_item(pool, &topic)?);
            }
        }
        if may_read(&bus, true) {
            bridge_items(pool, &bus, org_id, &mut items)?;
        }
    }
    services(pool, org_id, &mut items)?;
    let processes = transfer::list(pool, org_id)?;
    for process in processes {
        items.push(process_item(process, side)?);
    }
    for job in scheduler::store::list(pool)? {
        items.extend(schedule_item(&job).filter(|_| job.org_id() == org_id));
    }
    Ok(items)
}

fn schemas(pool: &DbPool, bus: &str, org_id: &str, items: &mut Vec<Item>) -> Result<()> {
    for subject in registry::list_subjects(pool, bus, org_id)? {
        // A withdrawn pattern takes no new topic, and one without a version
        // checks nothing.
        if subject.deprecated_at_ms.is_some() || subject.latest_version.is_none() {
            continue;
        }
        let (_, text) = registry::get(pool, bus, org_id, &subject.subject, None)?;
        items.push(Item {
            kind: SCHEMA.to_string(),
            bus: bus.to_string(),
            key: subject.subject.clone(),
            name: subject.subject,
            data: json!({
                "schema_type": subject.schema_type.as_str(),
                "compatibility": subject.compatibility.as_str(),
                "schema_text": text,
            }),
            left: Vec::new(),
            is_kept: true,
        });
    }
    Ok(())
}

/// Every option is written out, a cleared one as empty, so an import can clear
/// it on the other server as well.
fn topic_options(topic: &TopicConfig) -> BusTopicOptionsWire {
    BusTopicOptionsWire {
        partitions: Some(topic.partitions),
        retention_ms: Some(topic.retention_ms),
        retention_bytes_per_partition: Some(topic.retention_bytes_per_partition),
        idempotency_key: Some(topic.idempotency_key.clone().unwrap_or_default()),
        dedup_window_ms: Some(topic.dedup_window_ms),
        max_delivery_attempts: Some(topic.max_delivery_attempts),
        retry_backoff_ms: Some(topic.retry_backoff_ms),
        schema_id: Some(topic.schema_id.clone().unwrap_or_default()),
        validation: Some(topic.validation.as_str().to_string()),
        content_type: Some(topic.content_type.clone()),
        acks: Some(topic.acks.as_str().to_string()),
        ack_guarantee: Some(topic.ack_guarantee.as_str().to_string()),
        // A policy derived from the class differs between environments, so
        // only one chosen by hand travels.
        durability: Some(if topic.durability_explicit() {
            topic.durability.to_wire_string()
        } else {
            "auto".to_string()
        }),
        durability_class: Some(topic.durability_class().as_str().to_string()),
        max_inline_bytes: Some(topic.max_inline_bytes as u64),
        compression: Some(topic.compression.as_str().to_string()),
        description: Some(topic.description.clone()),
        // How many copies a topic can have depends on the servers around it.
        replication_factor: None,
        cleanup_policy: None,
        delivery: None,
    }
}

fn topic_item(pool: &DbPool, topic: &TopicConfig) -> Result<Item> {
    let (bus, org_id, name) = (&topic.instance_id, &topic.org_id, &topic.name);
    let mut left = Vec::new();
    let rules = resource_permissions::list_for_resource(
        pool,
        "topic",
        &crate::services::bus_authorizer::topic_acl_resource_id(bus, org_id, name),
    )?;
    if !rules.is_empty() {
        left.push(Need::new("access", ""));
    }
    if !repository::bus_field_policy_list_for_topic(pool, bus, org_id, name)?.is_empty() {
        left.push(Need::new("hidden_fields", ""));
    }
    let mut data = serde_json::to_value(topic_options(topic))?;
    if let Some(options) = data.as_object_mut() {
        options.retain(|_, value| !value.is_null());
    }
    Ok(Item {
        kind: TOPIC.to_string(),
        bus: bus.clone(),
        key: name.clone(),
        name: name.clone(),
        data,
        left,
        is_kept: false,
    })
}

fn bridge_items(pool: &DbPool, bus: &str, org_id: &str, items: &mut Vec<Item>) -> Result<()> {
    for row in bridges::list(pool, bus, org_id)? {
        let config = crate::bus::bridge::model::BridgeConfig::from_row(&row)?;
        let secrets = bridges::secret_meta(pool, &row)?;
        let mut data = serde_json::to_value(&config)?;
        if let Some(fields) = data.as_object_mut() {
            fields.remove("name");
            fields.remove("environment");
            let routes = fields.get_mut("routes").and_then(Value::as_array_mut);
            for route in routes
                .into_iter()
                .flatten()
                .filter_map(Value::as_object_mut)
            {
                route.remove("created_at_ms");
            }
        }
        items.push(Item {
            kind: BRIDGE.to_string(),
            bus: bus.to_string(),
            key: row.name.clone(),
            name: row.name,
            data,
            left: secrets
                .iter()
                .map(|secret| Need::new("secret", &secret.name))
                .collect(),
            is_kept: false,
        });
    }
    Ok(())
}

fn services(pool: &DbPool, org_id: &str, items: &mut Vec<Item>) -> Result<()> {
    for row in external_services::list(pool, org_id)? {
        let Some(mut form) = crate::external_services::form_of(&row) else {
            continue;
        };
        let mut left = Vec::new();
        if let Some(secret) = crate::external_services::model::secret_name(&form.login) {
            left.push(Need::new("secret", secret));
        }
        if !std::mem::take(&mut form.callback_base_url).is_empty() {
            left.push(Need::new("callback_address", ""));
        }
        form.openapi_url = redact_url(&form.openapi_url);
        let files = match (
            &mut form.soap,
            external_services::files(pool, &row.service_id)?,
        ) {
            (Some(soap), Some(files)) => crate::external_services::soap::without_keys(soap, files),
            _ => None,
        };
        let mut data = serde_json::to_value(&form)?;
        if let Some(fields) = data.as_object_mut() {
            fields.remove("enabled");
            fields.remove("callback_base_url");
            if let Some(files) = files {
                fields.insert(SERVICE_FILES.to_string(), Value::String(files));
            }
        }
        items.push(Item {
            kind: SERVICE.to_string(),
            bus: String::new(),
            key: row.service_id,
            name: form.name,
            data,
            left,
            is_kept: false,
        });
    }
    Ok(())
}

fn process_item(process: transfer::Carried, side: Side) -> Result<Item> {
    let mut left = Vec::new();
    if process.published.is_some() {
        left.push(Need::new("publish_process", ""));
    }
    if process.has_form {
        left.push(Need::new("form_binding", ""));
    }
    let is_kept = process.published.as_ref() == Some(&process.draft);
    let model = match (side, process.published) {
        (Side::Source, Some(running)) => running,
        _ => process.draft,
    };
    Ok(Item {
        kind: PROCESS.to_string(),
        bus: String::new(),
        key: process.definition_id,
        name: process.name.clone(),
        data: json!({
            "name": process.name,
            "description": process.description,
            "model": model,
        }),
        left,
        is_kept,
    })
}

/// None for what a server makes for itself and for a single start that has
/// passed.
fn schedule_item(job: &ScheduledJob) -> Option<Item> {
    let over = |rule| matches!(rule, scheduler::Rule::Once(at) if at <= chrono::Utc::now());
    if job.is_system() || job.rule().is_ok_and(over) {
        return None;
    }
    Some(Item {
        kind: SCHEDULE.to_string(),
        bus: String::new(),
        key: job.id.clone(),
        name: job.name.clone(),
        data: json!({
            "name": job.name,
            "target_type": job.target_type,
            "target_addon_id": job.target_addon_id,
            "target_action_id": job.target_action_id,
            "input": serde_json::from_str::<Value>(&job.payload_json).unwrap_or_default(),
            "schedule_kind": job.schedule_kind,
            "schedule_expr": job.schedule_expr,
            "timezone": job.timezone,
            "max_runtime_seconds": job.max_runtime_seconds,
        }),
        left: Vec::new(),
        is_kept: false,
    })
}

/// What the importing person has to do about `incoming` themselves. `here` is
/// the same thing on this server, None for a new one.
pub fn needs(pool: &DbPool, incoming: &Item, here: Option<&Item>) -> Result<Vec<Need>> {
    let has = |need: &Need| here.is_some_and(|here| here.left.contains(need));
    let mut needs = Vec::new();
    for need in &incoming.left {
        let met = match (need.kind.as_str(), incoming.kind.as_str()) {
            ("secret", SERVICE) => holds_service_secret(pool, incoming)?,
            // Every import leaves a draft, and only its owner can publish it.
            ("publish_process", _) if here.is_some() => {
                let owner = transfer::owner_name(pool, &incoming.key)?;
                let owner = owner.unwrap_or_default();
                needs.push(Need::new("publish_process_owner", &owner));
                true
            }
            ("publish_process", _) => false,
            // A secret never follows a connection to another address.
            ("secret", BRIDGE) => {
                has(need)
                    && here.is_some_and(|here| here.data["endpoint"] == incoming.data["endpoint"])
            }
            _ => has(need),
        };
        if !met {
            needs.push(need.clone());
        }
    }
    if here.is_none() {
        match incoming.kind.as_str() {
            SERVICE => needs.extend([Need::new("access", ""), Need::new("enable", "")]),
            BRIDGE | SCHEDULE => needs.push(Need::new("enable", "")),
            _ => {}
        }
    }
    Ok(needs)
}

/// Whether this server holds the password for the very address the incoming
/// service has.
fn holds_service_secret(pool: &DbPool, service: &Item) -> Result<bool> {
    let form = serde_json::from_value(service.data.clone())?;
    let Some(binding) = crate::external_services::model::secret_binding(&form) else {
        return Ok(true);
    };
    let held = external_services::secret(pool, &service.key, binding.name)?;
    Ok(held.is_some_and(|held| held.place == binding.place && held.encrypted_value.is_some()))
}

/// Which bus here stands for a bus of the source: the one with the same id, or
/// the only one when each side has just one.
pub fn bus_here(source: &str, all_sources: &[&str], here: &[String]) -> Option<String> {
    if here.iter().any(|id| id == source) {
        return Some(source.to_string());
    }
    match (all_sources, here) {
        ([_], [only]) => Some(only.clone()),
        _ => None,
    }
}

/// Gives the routes of an incoming bridge the ids the same routes have here: a
/// route is the same when it moves the same topic in the same direction. With
/// the ids of the source the bridge here would drop what it remembers about
/// each route.
pub fn adopt_route_ids(incoming: &mut Value, here: &Value) {
    let routes = |value: &Value| value["routes"].as_array().cloned().unwrap_or_default();
    let same = |a: &Value, b: &Value| a["topic"] == b["topic"] && a["direction"] == b["direction"];
    let mut free = routes(here);
    let taken = routes(incoming);
    free.retain(|route| {
        !taken
            .iter()
            .any(|held| held["route_id"] == route["route_id"])
    });
    let known: Vec<Value> = routes(here)
        .iter()
        .map(|route| route["route_id"].clone())
        .collect();
    let incoming = incoming.get_mut("routes").and_then(Value::as_array_mut);
    for route in incoming.into_iter().flatten() {
        if known.contains(&route["route_id"]) {
            continue;
        }
        if let Some(at) = free.iter().position(|held| same(held, route)) {
            route["route_id"] = free.remove(at)["route_id"].clone();
        }
    }
}
