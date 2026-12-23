// ===== File: services/config_bundle/preview.rs - what an import would change on this server =====
//
// Read only. The bundle is compared with a bundle of this server, so both sides
// went through the same reading and only a real difference shows.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use serde_json::{json, Value};
use tentaflow_protocol::environment::NodeEnvironment;

use super::compare::{self, Change};
use super::items::{self, Item, MayRead, Need};
use super::references::{self, Known, Reference, Settings, MODELS};
use super::{ConfigBundle, SETTINGS_ALLOWLIST};
use crate::db::models::{DbFlow, DbFlowModelBinding, DbModelAlias};
use crate::db::{repository, DbPool};

pub const FLOWS: &str = "flows";
pub const BINDINGS: &str = "flow_model_bindings";
pub const ALIASES: &str = "model_aliases";
pub const SETTINGS: &str = "settings";

/// One thing of the bundle as the preview shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub table: String,
    pub resource_id: String,
    pub label: String,
    /// Empty for a new thing.
    pub changes: Vec<Change>,
    /// The version it replaces can be brought back afterwards.
    pub keeps_history: bool,
    pub needs: Vec<Need>,
    /// Why it cannot be imported, for a skipped one.
    pub reason: String,
    /// The state of this server the entry was compared with. An import refuses
    /// to write over anything else.
    pub mark: String,
}

impl Entry {
    /// The `"table:resource_id"` key `ImportApply.selected_resource_keys`
    /// selects entries by.
    pub fn selection_key(&self) -> String {
        selection_key(&self.table, &self.resource_id)
    }
}

pub fn selection_key(table: &str, resource_id: &str) -> String {
    format!("{table}:{resource_id}")
}

#[derive(Debug)]
pub struct Preview {
    pub from_environment: NodeEnvironment,
    pub to_environment: NodeEnvironment,
    pub added: Vec<Entry>,
    pub changed: Vec<Entry>,
    pub skipped: Vec<Entry>,
    /// Already the same here.
    pub unchanged: u32,
}

impl Preview {
    pub fn find(&self, key: &str) -> Option<&Entry> {
        let mut entries = self.added.iter().chain(&self.changed);
        entries.find(|entry| entry.selection_key() == key)
    }
}

/// This server, as far as an import has to know it.
pub struct Here<'a> {
    pool: &'a DbPool,
    org_id: &'a str,
    bundle: ConfigBundle,
    buses: Vec<String>,
    models: HashSet<String>,
    system_flows: HashSet<String>,
    settings: Settings,
}

impl<'a> Here<'a> {
    /// `models` are the names requests can use on this server.
    pub fn read(
        pool: &'a DbPool,
        node_id: &str,
        org_id: &'a str,
        may_read: MayRead<'_>,
        models: HashSet<String>,
    ) -> Result<Self> {
        let flows = repository::list_flows(pool, 0, i64::MAX)?;
        Ok(Self {
            pool,
            org_id,
            bundle: super::read_bundle(pool, node_id, org_id, may_read)?,
            buses: items::buses(may_read),
            models,
            system_flows: flows
                .into_iter()
                .filter(|f| f.is_system)
                .map(|f| f.id)
                .collect(),
            settings: Settings::read(pool)?,
        })
    }

    pub fn item(&self, item: &Item) -> Option<&Item> {
        self.bundle.items.iter().find(|here| here.is(item))
    }

    /// The bundle with its bus parts, and the blocks that use them, on the
    /// buses of this server. What has no bus here keeps the one of its source.
    pub fn place(&self, donor: &ConfigBundle) -> ConfigBundle {
        let mut placed = donor.clone();
        let mut sources: Vec<&str> = donor
            .items
            .iter()
            .filter(|item| item.is_on_a_bus())
            .map(|item| item.bus.as_str())
            .collect();
        sources.sort_unstable();
        sources.dedup();
        let buses: BTreeMap<String, String> = sources
            .iter()
            .filter_map(|source| {
                Some((
                    source.to_string(),
                    items::bus_here(source, &sources, &self.buses)?,
                ))
            })
            .collect();
        for item in &mut placed.items {
            if let Some(bus) = buses.get(&item.bus) {
                item.bus = bus.clone();
            }
            if item.kind == items::BRIDGE {
                let here = self.bundle.items.iter().find(|here| here.is(item));
                if let Some(here) = here {
                    items::adopt_route_ids(&mut item.data, &here.data);
                }
            }
        }
        for flow in &mut placed.flows {
            if let Some(moved) = self.settings.moved(&flow.flow_json, &buses) {
                flow.flow_json = moved;
            }
        }
        for named in &mut placed.names {
            if let Some((bus, topic)) = named.id.split_once('/') {
                if let Some(here) = buses
                    .get(bus)
                    .filter(|_| named.source == references::TOPICS)
                {
                    named.id = format!("{here}/{topic}");
                }
            }
        }
        placed
    }

    fn known(&self) -> Result<Known> {
        Known::read(
            self.pool,
            self.org_id,
            &self.buses,
            &self.bundle.items,
            &self.models,
        )
    }

    /// What this server and the bundle have together.
    fn known_after(&self, donor: &ConfigBundle) -> Result<Known> {
        let mut known = self.known()?;
        known.add_items(&donor.items);
        for flow in &donor.flows {
            known.add(references::FLOWS, flow.id.clone(), flow.name.clone());
        }
        for alias in &donor.model_aliases {
            known.add(MODELS, alias.alias.clone(), alias.alias.clone());
        }
        Ok(known)
    }

    fn flow_needs(&self, flow: &DbFlow, known: &Known, donor: &ConfigBundle) -> Vec<Need> {
        let references = self.settings.of_flow(&flow.flow_json);
        let mut needs = references::missing(references, known, &donor.names);
        let here = self.bundle.flows.iter().find(|here| here.id == flow.id);
        let offered = here.and_then(|here| here.published_model_name.as_deref());
        if let Some(name) = flow
            .published_model_name
            .as_deref()
            .filter(|_| offered.is_none())
        {
            needs.push(Need::new("publish", name));
        }
        needs
    }

    /// A block holds the id of what it points at; the reader gets its name.
    fn name_references(&self, changes: &mut [Change], known: &Known, donor: &ConfigBundle) {
        for change in changes {
            let Some(source) = self.settings.source(&change.kind, &change.field) else {
                continue;
            };
            for id in [&mut change.before, &mut change.after]
                .into_iter()
                .flatten()
            {
                let named = donor
                    .names
                    .iter()
                    .find(|named| named.source == source && named.id == *id);
                let name = known
                    .name(source, id)
                    .or(named.map(|named| named.name.as_str()));
                if let Some(name) = name {
                    *id = name.to_string();
                }
            }
        }
    }

    /// What a flow or an alias of the bundle still lacks here, now that the
    /// import is over.
    pub fn still_missing(&self, donor: &ConfigBundle) -> Result<HashMap<String, Vec<Need>>> {
        let known = self.known()?;
        let flows = donor.flows.iter().map(|flow| {
            (
                selection_key(FLOWS, &flow.id),
                self.flow_needs(flow, &known, donor),
            )
        });
        let aliases = donor.model_aliases.iter().map(|alias| {
            (
                selection_key(ALIASES, &alias.alias),
                alias_needs(alias, &known),
            )
        });
        Ok(flows.chain(aliases).collect())
    }

    /// Compares a placed bundle with this server.
    pub fn preview(&self, donor: &ConfigBundle) -> Result<Preview> {
        let known = self.known_after(donor)?;
        let mut out = Preview {
            from_environment: donor.source_environment,
            to_environment: self.bundle.source_environment,
            added: Vec::new(),
            changed: Vec::new(),
            skipped: Vec::new(),
            unchanged: 0,
        };
        for flow in &donor.flows {
            let entry = entry(FLOWS, &flow.id, &flow.name);
            if self.system_flows.contains(&flow.id) {
                out.skip(entry, "system");
                continue;
            }
            let here = self.bundle.flows.iter().find(|here| here.id == flow.id);
            let needs = self.flow_needs(flow, &known, donor);
            let changes = here.map(|here| {
                let mut changes = flow_changes(here, flow);
                self.name_references(&mut changes, &known, donor);
                changes
            });
            let mark = here.map(|here| json!([flow_settings(here), here.flow_json]));
            out.add(
                Entry {
                    keeps_history: true,
                    needs,
                    ..entry
                },
                changes,
                mark,
            );
        }
        for binding in &donor.flow_model_bindings {
            let here = &self.bundle.flow_model_bindings;
            let here = here
                .iter()
                .find(|here| here.id == binding.id)
                .map(binding_settings);
            let entry = entry(BINDINGS, &binding.id, &binding.model_pattern);
            out.compare(entry, here, binding_settings(binding));
        }
        for alias in &donor.model_aliases {
            let here = &self.bundle.model_aliases;
            let here = here
                .iter()
                .find(|here| here.alias == alias.alias)
                .map(alias_settings);
            let needs = alias_needs(alias, &known);
            let entry = Entry {
                needs,
                ..entry(ALIASES, &alias.alias, &alias.alias)
            };
            out.compare(entry, here, alias_settings(alias));
        }
        for item in &donor.items {
            let entry = entry(&item.kind, &item.resource_id(), &item.name);
            if !items::KINDS.contains(&item.kind.as_str()) {
                out.skip(entry, "unsupported");
            } else if item.is_on_a_bus() && !self.buses.contains(&item.bus) {
                out.skip(entry, "bus_missing");
            } else {
                let here = self.item(item);
                let needs = items::needs(self.pool, item, here)?;
                // Only a pattern keeps its versions.
                let keeps_history = item.kind == items::SCHEMA;
                let entry = Entry {
                    needs,
                    keeps_history,
                    ..entry
                };
                let mut changes = here.map(|here| compare::values(&here.data, &item.data));
                if item.kind == items::SCHEDULE {
                    name_flows(changes.iter_mut().flatten(), &known);
                }
                out.add(entry, changes, here.map(|here| here.data.clone()));
            }
        }
        for (key, value) in &donor.settings {
            // A setting arriving in the bundle is, by construction, already
            // allowlisted at the SOURCE. Re-checked locally so a build running
            // an older/newer allowlist fails CLOSED (skipped), never silently
            // applies a key the local build no longer considers portable.
            if SETTINGS_ALLOWLIST.contains(&key.as_str()) {
                let here = self.bundle.settings.iter().find(|(held, _)| held == key);
                let here = here.map(|(_, value)| json!({ "value": value }));
                out.compare(entry(SETTINGS, key, key), here, json!({ "value": value }));
            } else {
                out.skip(entry(SETTINGS, key, key), "unsupported");
            }
        }
        Ok(out)
    }
}

impl Preview {
    fn skip(&mut self, entry: Entry, reason: &str) {
        let reason = reason.to_string();
        self.skipped.push(Entry { reason, ..entry });
    }

    fn compare(&mut self, entry: Entry, here: Option<Value>, donor: Value) {
        let changes = here.as_ref().map(|here| compare::values(here, &donor));
        self.add(entry, changes, here);
    }

    /// No `changes`: there is no such thing here yet.
    fn add(&mut self, entry: Entry, changes: Option<Vec<Change>>, here: Option<Value>) {
        let mark = super::sha256_hex(here.unwrap_or_default().to_string().as_bytes());
        match changes {
            None => self.added.push(Entry {
                mark,
                keeps_history: false,
                ..entry
            }),
            Some(changes) if changes.is_empty() => self.unchanged += 1,
            Some(changes) => self.changed.push(Entry {
                mark,
                changes,
                ..entry
            }),
        }
    }
}

fn entry(table: &str, resource_id: &str, label: &str) -> Entry {
    Entry {
        table: table.to_string(),
        resource_id: resource_id.to_string(),
        label: label.to_string(),
        ..Entry::default()
    }
}

/// A schedule holds the id of the flow it starts; the reader gets its name.
fn name_flows<'a>(changes: impl Iterator<Item = &'a mut Change>, known: &Known) {
    for change in changes.filter(|change| change.field == "target_action_id") {
        for id in [&mut change.before, &mut change.after]
            .into_iter()
            .flatten()
        {
            if let Some(name) = known.name(references::FLOWS, id) {
                *id = name.to_string();
            }
        }
    }
}

fn flow_settings(flow: &DbFlow) -> Value {
    json!({
        "name": flow.name,
        "description": flow.description,
        "service_type": flow.service_type,
        "status": flow.status,
    })
}

fn flow_changes(here: &DbFlow, donor: &DbFlow) -> Vec<Change> {
    let mut changes = compare::values(&flow_settings(here), &flow_settings(donor));
    changes.extend(compare::flows(&here.flow_json, &donor.flow_json));
    if changes.is_empty() && here.flow_json != donor.flow_json {
        // Only the drawing differs. It is imported like any other change, so
        // the list says what it is.
        let drawing = Some(String::new());
        changes.push(Change {
            field: "layout".to_string(),
            before: drawing.clone(),
            after: drawing,
            ..Change::default()
        });
    }
    changes
}

fn binding_settings(binding: &DbFlowModelBinding) -> Value {
    json!({ "model_pattern": binding.model_pattern, "priority": binding.priority })
}

fn alias_targets(alias: &DbModelAlias) -> Vec<String> {
    let fallbacks = alias.fallback_targets.as_deref().unwrap_or("[]");
    let fallbacks: Vec<String> = serde_json::from_str(fallbacks).unwrap_or_default();
    std::iter::once(alias.target_model.clone())
        .chain(fallbacks)
        .collect()
}

fn alias_settings(alias: &DbModelAlias) -> Value {
    let targets = alias_targets(alias);
    json!({
        "target_model": targets[0],
        "fallback_targets": targets[1..].join(", "),
        "strategy": alias.strategy,
        "is_active": alias.is_active,
    })
}

fn alias_needs(alias: &DbModelAlias, known: &Known) -> Vec<Need> {
    let targets = alias_targets(alias)
        .into_iter()
        .filter(|target| !target.is_empty());
    let references = targets.map(|value| Reference {
        source: MODELS,
        value,
        block: String::new(),
        block_kind: String::new(),
    });
    references::missing(references.collect(), known, &[])
}
