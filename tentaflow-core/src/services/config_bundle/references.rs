// ===== File: services/config_bundle/references.rs - what the blocks of a flow and the steps of a process point at =====
//
// A block may name a prompt, an agent, a model, a service or another flow that
// is not on the server a flow is imported to; the block then refuses to work.
// Which settings do that is read from the description of the block
// (`params_schema`, `dynamic_enum.source`), the same one the editor builds its
// pickers from, so there is no second list of blocks to keep up to date. The
// steps of a process are read in process.rs.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::items::{self, Item, Need};
use crate::db::{repository, DbPool};
use crate::processes::transfer::{self, Present};

pub const AGENTS: &str = "agents";
pub const FLOWS: &str = "flows";
pub const MODELS: &str = "models";
pub const PROMPTS: &str = "prompts";
pub const SERVICES: &str = "external_services";
pub const BUSES: &str = "bus_instances";
pub const TOPICS: &str = "bus_topics";
pub const USERS: &str = "users";
pub const UNITS: &str = "org_units";
pub const UNIT_TYPES: &str = "org_unit_types";
pub const ROLES: &str = "org_roles";
pub const ADDONS: &str = "addons";
pub const FORMS: &str = "addon_forms";
pub const PROCESSES: &str = "processes";
pub const PROCESS_VERSIONS: &str = "process_versions";
const ACCOUNTS: &str = "bus_service_accounts";
const PURPOSES: &str = "document_purposes";
const KNOWLEDGE: &str = "knowledge_sources";

/// What a setting can name. The other lists the editor offers (levels of
/// reasoning) are plain values.
const SOURCES: [&str; 9] = [
    AGENTS, FLOWS, MODELS, PROMPTS, SERVICES, BUSES, ACCOUNTS, PURPOSES, KNOWLEDGE,
];

/// A setting its block does not describe still says by its name what it holds.
const NAMES: [(&str, &str); 4] = [
    ("agent_id", AGENTS),
    ("agent_ids", AGENTS),
    ("flow_id", FLOWS),
    ("prompt_id", PROMPTS),
];

const SPEAKER_BLOCK: &str = "speaker_context";

/// One setting of a block that names something kept elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub source: &'static str,
    pub value: String,
    /// The name its author gave the block; empty when it has none.
    pub block: String,
    pub block_kind: String,
}

/// How a server calls something a flow or a process of the bundle points at: the
/// id alone tells nobody what is missing on the other server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub source: String,
    pub id: String,
    pub name: String,
    /// What it holds, where the same id may be something else on another server;
    /// empty for the rest.
    #[serde(default)]
    pub content: String,
}

/// Which settings of which blocks point at something.
pub struct Settings(HashMap<(String, String), &'static str>);

impl Settings {
    pub fn read(pool: &DbPool) -> Result<Self> {
        let mut found = HashMap::new();
        for template in repository::list_flow_node_templates(pool)? {
            let schema = template.params_schema.as_deref().unwrap_or("{}");
            let schema: Value = serde_json::from_str(schema)?;
            for (key, setting) in schema["properties"].as_object().into_iter().flatten() {
                let declared = setting["dynamic_enum"]["source"].as_str();
                if let Some(source) = SOURCES.into_iter().find(|known| Some(*known) == declared) {
                    found.insert((template.node_type.clone(), key.clone()), source);
                }
            }
        }
        Ok(Self(found))
    }

    pub fn source(&self, block_kind: &str, key: &str) -> Option<&'static str> {
        // The speaker block names its prompts without describing them; the same
        // ending elsewhere is a text the author typed.
        if block_kind == SPEAKER_BLOCK && key.ends_with("_prompt") {
            return Some(PROMPTS);
        }
        let declared = self.0.get(&(block_kind.to_string(), key.to_string()));
        declared.copied().or_else(|| {
            let ends = |name: &str| {
                key.strip_suffix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('_'))
            };
            NAMES
                .iter()
                .find(|(name, _)| ends(name))
                .map(|(_, source)| *source)
        })
    }

    /// What the settings of one block name.
    pub fn of_block(&self, block_kind: &str, config: &Value) -> Vec<(&'static str, String)> {
        let mut found = Vec::new();
        for (key, value) in config.as_object().into_iter().flatten() {
            let Some(source) = self.source(block_kind, key) else {
                continue;
            };
            let values = match value {
                Value::Array(values) => values.iter().collect(),
                value => vec![value],
            };
            let values = values.into_iter().filter_map(Value::as_str).map(str::trim);
            found.extend(
                values
                    .filter(|value| names_something(value))
                    .map(|value| (source, value.to_string())),
            );
        }
        found
    }

    pub fn of_flow(&self, flow_json: &str) -> Vec<Reference> {
        let flow: Value = serde_json::from_str(flow_json).unwrap_or_default();
        let mut found = Vec::new();
        for node in flow["nodes"].as_array().into_iter().flatten() {
            let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_string();
            let (block, block_kind) = (text(&node["label"]), text(&node["type"]));
            let mut add = |source, value: String| {
                if names_something(&value) {
                    let (block, block_kind) = (block.clone(), block_kind.clone());
                    let reference = Reference {
                        source,
                        value,
                        block,
                        block_kind,
                    };
                    if !found.contains(&reference) {
                        found.push(reference);
                    }
                }
            };
            for (source, value) in self.of_block(&block_kind, &node["config"]) {
                add(source, value);
            }
            let (bus, topic) = (
                text(&node["config"]["instance_id"]),
                text(&node["config"]["topic"]),
            );
            if !bus.is_empty() && !topic.is_empty() {
                add(TOPICS, format!("{bus}/{topic}"));
            }
        }
        found
    }

    /// The flow with its blocks on the buses that stand for the ones of its
    /// source; None when it names no bus that changes.
    pub fn moved(&self, flow_json: &str, buses: &BTreeMap<String, String>) -> Option<String> {
        let mut flow: Value = serde_json::from_str(flow_json).ok()?;
        let mut changed = false;
        for node in flow["nodes"].as_array_mut()? {
            let kind = node["type"].as_str().unwrap_or_default().to_string();
            for (key, value) in node["config"].as_object_mut().into_iter().flatten() {
                let here = value.as_str().and_then(|id| buses.get(id.trim()));
                if let Some(here) = here.filter(|_| self.source(&kind, key) == Some(BUSES)) {
                    changed |= value.as_str() != Some(here);
                    *value = Value::String(here.clone());
                }
            }
        }
        changed.then(|| flow.to_string())
    }
}

/// A value put together while the flow runs names nothing yet.
fn names_something(value: &str) -> bool {
    !value.is_empty() && !value.contains('{')
}

#[derive(Default)]
struct Thing {
    name: String,
    /// See `Named::content`.
    content: String,
}

/// The things of a server a block or a step can point at, by source and id.
#[derive(Default)]
pub struct Known(HashMap<(&'static str, String), Thing>);

impl Known {
    /// `models` are the names requests can use on this server.
    pub fn read(
        pool: &DbPool,
        org_id: &str,
        buses: &[String],
        items: &[Item],
        models: &HashSet<String>,
    ) -> Result<Self> {
        let mut known = Self::default();
        for agent in repository::list_agents(pool, &Default::default())? {
            known.add(AGENTS, agent.id, agent.display_name.unwrap_or(agent.name));
        }
        for flow in repository::list_flows(pool, 0, i64::MAX)? {
            known.add(FLOWS, flow.id, flow.name);
        }
        for prompt in crate::prompts::store::list(pool)? {
            known.add(PROMPTS, prompt.id, prompt.name);
        }
        for key in repository::list_api_keys(pool)? {
            known.add(ACCOUNTS, key.uid, key.name);
        }
        for purpose in crate::documents::store::list_purposes(pool, org_id)? {
            known.add(PURPOSES, purpose.id, purpose.name);
        }
        for alias in repository::list_model_aliases(pool)? {
            known.add(MODELS, alias.alias.clone(), alias.alias);
        }
        for model in models {
            known.add(MODELS, model.clone(), model.clone());
        }
        for bus in buses {
            known.add(BUSES, bus.clone(), bus.clone());
        }
        for (what, id, name) in transfer::present(pool, org_id)? {
            let mut content = String::new();
            let source = match what {
                Present::User => USERS,
                Present::Unit => UNITS,
                Present::UnitType => UNIT_TYPES,
                Present::Role => ROLES,
                Present::Addon => ADDONS,
                Present::Form => FORMS,
                Present::Process => PROCESSES,
                Present::Version { content: held } => {
                    content = held;
                    PROCESS_VERSIONS
                }
            };
            known.0.insert((source, id), Thing { name, content });
        }
        known.add_items(items);
        Ok(known)
    }

    pub fn add(&mut self, source: &'static str, id: String, name: String) {
        let content = String::new();
        self.0.insert((source, id), Thing { name, content });
    }

    pub fn add_items(&mut self, items: &[Item]) {
        for item in items {
            match item.kind.as_str() {
                items::TOPIC => self.add(TOPICS, item.resource_id(), item.name.clone()),
                items::SERVICE => self.add(SERVICES, item.key.clone(), item.name.clone()),
                items::PROCESS => self.add(PROCESSES, item.key.clone(), item.name.clone()),
                _ => {}
            }
        }
    }

    pub fn name(&self, source: &'static str, id: &str) -> Option<&str> {
        let known = self.0.get(&(source, id.to_string()));
        known.map(|thing| thing.name.as_str())
    }

    /// Whether what `reference` names is here, and is the same as on the source.
    fn has(&self, reference: &Reference, named: Option<&Named>) -> bool {
        let known = self.0.get(&(reference.source, reference.value.clone()));
        let content = named.map_or("", |named| named.content.as_str());
        known.is_some_and(|thing| content.is_empty() || thing.content == content)
    }

    /// The names of what `references` point at, as far as this server has it.
    pub fn names_of(&self, references: impl Iterator<Item = Reference>) -> Vec<Named> {
        let mut names: Vec<Named> = Vec::new();
        for Reference { source, value, .. } in references {
            let known = self.0.get(&(source, value.clone()));
            let named = |thing: &Thing| Named {
                source: source.to_string(),
                id: value,
                name: thing.name.clone(),
                content: thing.content.clone(),
            };
            names.extend(known.map(named).filter(|named| !names.contains(named)));
        }
        names
    }
}

/// What the blocks of a flow or the steps of a process point at and `known` does
/// not have.
pub fn missing(references: Vec<Reference>, known: &Known, names: &[Named]) -> Vec<Need> {
    let named = |reference: &Reference| {
        let mut names = names.iter();
        names.find(|named| named.source == reference.source && named.id == reference.value)
    };
    let absent = references
        .into_iter()
        .map(|reference| (named(&reference), reference))
        .filter(|(named, reference)| !known.has(reference, *named));
    absent
        .map(|(named, reference)| {
            // A model and a topic are known by the very text the block holds.
            let own = match reference.source {
                MODELS => reference.value.clone(),
                TOPICS => reference
                    .value
                    .split_once('/')
                    .map_or("", |(_, topic)| topic)
                    .to_string(),
                _ => String::new(),
            };
            Need {
                kind: reference.source.to_string(),
                name: named.map_or(own, |named| named.name.clone()),
                block: reference.block,
                block_kind: reference.block_kind,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings() -> Settings {
        Settings::read(&crate::db::init(std::path::Path::new(":memory:")).unwrap()).unwrap()
    }

    fn flow(nodes: Value) -> String {
        json!({ "nodes": nodes, "edges": [] }).to_string()
    }

    #[test]
    fn a_missing_thing_is_named_with_the_block_that_needs_it() {
        let flow = flow(json!([
            { "id": "a", "type": "external_service", "label": "Zapisz próbkę", "config": { "service_id": "s-1" } },
            { "id": "b", "type": "llm", "config": { "model": "opisy", "model_fallback": "" } },
            { "id": "c", "type": "agent_router", "config": { "agent_ids": ["a-1", "a-2"] } },
            { "id": "d", "type": "bus_publish", "config": { "instance_id": "bus", "topic": "wyniki" } },
            { "id": "e", "type": "vector", "config": { "tentagraf_filter_agent_id": "a-1" } },
            { "id": "f", "type": "subflow", "config": { "flow_id": "{{ vars.next }}" } },
        ]));
        let mut known = Known::default();
        known.add(AGENTS, "a-1".into(), "Recepcja".into());
        known.add(BUSES, "bus".into(), "bus".into());
        let names = [Named {
            source: AGENTS.into(),
            id: "a-2".into(),
            name: "Laboratorium".into(),
            content: String::new(),
        }];
        let needs = missing(settings().of_flow(&flow), &known, &names);
        let need = |kind: &str, name: &str, block: &str, block_kind: &str| Need {
            kind: kind.into(),
            name: name.into(),
            block: block.into(),
            block_kind: block_kind.into(),
        };
        assert_eq!(
            needs,
            [
                need(SERVICES, "", "Zapisz próbkę", "external_service"),
                need(MODELS, "opisy", "", "llm"),
                need(AGENTS, "Laboratorium", "", "agent_router"),
                need(TOPICS, "wyniki", "", "bus_publish"),
            ]
        );
    }

    #[test]
    fn a_flow_moves_to_the_bus_of_this_server() {
        let flow = flow(json!([
            { "id": "d", "type": "bus_publish", "config": { "instance_id": "old", "topic": "old" } },
        ]));
        let buses = BTreeMap::from([("old".to_string(), "new".to_string())]);
        let moved = settings().moved(&flow, &buses).unwrap();
        assert_eq!(settings().of_flow(&moved)[1].value, "new/old");
        assert_eq!(settings().moved(&moved, &buses), None);
    }

    /// The library of prompts comes with another branch. From then on a bundle
    /// has to carry the prompts its flows use, with the version a block holds on
    /// to, and every setting that names one has to be found here.
    #[test]
    fn the_prompt_library_is_carried_once_it_is_here() {
        let library = concat!(env!("CARGO_MANIFEST_DIR"), "/src/prompts/usage.rs");
        let Ok(library) = std::fs::read_to_string(library) else {
            return;
        };
        let (_, keys) = library
            .split_once("KEYS: &[&str] = &[")
            .expect("the list of settings");
        let (keys, _) = keys.split_once(']').unwrap();
        let settings = settings();
        for key in keys.split('"').skip(1).step_by(2) {
            let known = settings.0.keys().any(|(_, held)| held == key)
                || settings.source(SPEAKER_BLOCK, key) == Some(PROMPTS);
            assert!(
                known,
                "references.rs does not know that `{key}` names a prompt"
            );
        }
        assert!(
            items::KINDS.contains(&"prompt"),
            "items.rs does not carry the prompts of the library and their versions"
        );
    }
}
