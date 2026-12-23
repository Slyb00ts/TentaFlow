// ===== File: services/config_bundle/prompt.rs - a prompt of the library in a bundle =====
//
// It goes with the versions that blocks hold on to, under the ids they have on
// the source; a block finds its version by the id. The texts TentaFlow ships
// stay behind: every server has its own.

use std::collections::HashSet;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::compare::{self, Change};
use super::items::{Item, Side, PROMPT};
use crate::db::DbPool;
use crate::prompts::store::{self, Version, VersionInfo};

/// `Item::data` of a prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Carried {
    /// What a program asks for the prompt by, together with its language.
    pub key: String,
    pub language: String,
    pub newest: Version,
    /// The source has the ones some block names; the target all it has, without
    /// their texts.
    pub versions: Vec<Version>,
}

/// `named` are the ids of the versions blocks hold on to.
pub fn collect(pool: &DbPool, named: &HashSet<String>, side: Side) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for prompt in store::list(pool)? {
        if prompt.is_system && side == Side::Source {
            continue;
        }
        let mut versions = Vec::new();
        for info in store::versions(pool, &prompt.id)? {
            if side == Side::Target {
                let content = String::new();
                versions.push(Version { info, content });
            } else if named.contains(&info.id) {
                versions.extend(store::version(pool, &prompt.id, &info.id)?);
            }
        }
        let newest = store::version(pool, &prompt.id, &prompt.version_id)?;
        let carried = Carried {
            key: prompt.key,
            language: prompt.language,
            versions,
            newest: newest.unwrap_or_else(|| Version {
                info: VersionInfo {
                    id: prompt.version_id,
                    prompt_id: prompt.id.clone(),
                    version: prompt.version,
                    name: prompt.name.clone(),
                    description: prompt.description,
                    note: String::new(),
                    restored_from: None,
                    created_at: prompt.updated_at,
                    created_by: None,
                    node_id: None,
                },
                content: prompt.content,
            }),
        };
        items.push(Item {
            kind: PROMPT.to_string(),
            bus: String::new(),
            key: prompt.id,
            name: prompt.name,
            data: serde_json::to_value(carried)?,
            left: Vec::new(),
            is_kept: true,
        });
    }
    Ok(items)
}

pub fn read(item: &Item) -> Result<Carried> {
    Ok(serde_json::from_value(item.data.clone())?)
}

/// The versions of a prompt that come with it.
pub fn versions(item: &Item) -> Vec<Version> {
    let Ok(mut carried) = read(item) else {
        return Vec::new();
    };
    carried.versions.push(carried.newest);
    carried.versions
}

fn text(Version { info, content }: &Version) -> Value {
    json!({ "name": info.name, "description": info.description, "content": content })
}

pub fn changes(here: &Item, incoming: &Item) -> Result<Vec<Change>> {
    let (here, incoming) = (read(here)?, read(incoming)?);
    let mut out = compare::values(&text(&here.newest), &text(&incoming.newest));
    let comes_as_newest = (!out.is_empty()).then_some(&incoming.newest.info.id);
    let held: HashSet<&str> = here
        .versions
        .iter()
        .map(|held| held.info.id.as_str())
        .collect();
    for Version { info, .. } in &incoming.versions {
        if !held.contains(info.id.as_str()) && Some(&info.id) != comes_as_newest {
            out.push(Change {
                part: info.version.to_string(),
                after: Some(String::new()),
                ..Change::default()
            });
        }
    }
    Ok(out)
}
