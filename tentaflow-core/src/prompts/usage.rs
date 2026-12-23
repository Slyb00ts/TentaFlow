// ===== File: prompts/usage.rs - which flows point at a prompt =====
//
// A published process keeps copies of the flows it runs, so a prompt may still be
// needed after the flow itself stopped using it.
//
// A block names its prompt under a key ending in `prompt_id` (the speaker block has
// names of its own, see `SPEAKER_KEYS`) and the version under the same key ending in
// `version`. The keys are looked for at any depth, so a block kept inside another
// one's settings counts like any other.

use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;

use super::store::Prompt;

/// The speaker block (`node_adapters/speaker_context.rs`) keeps a prompt id under
/// each of these. Any other `*_prompt` key holds a text typed into its block.
const SPEAKER_KEYS: &[&str] = &[
    "personalization_first_prompt",
    "personalization_continue_prompt",
    "medium_confidence_known_prompt",
    "medium_confidence_unknown_prompt",
    "new_speaker_prompt",
    "new_voice_prompt",
    "unknown_user_prompt",
];

/// One block that points at a prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct Reference {
    pub node_id: String,
    /// The name its author gave the block; empty when it has none.
    pub block: String,
    pub prompt: String,
    /// A fixed version; `None` follows the newest one.
    pub version_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Flow {
        id: String,
        name: String,
        active: bool,
        block: String,
    },
    Process {
        id: String,
        name: String,
        owner: String,
        block: String,
    },
    MeetingNotes,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    pub place: Place,
    pub version_id: Option<String>,
}

/// The config key that says which version `key` means, when `key` can name a prompt.
pub fn version_key(key: &str) -> Option<String> {
    let stem = match key
        .strip_suffix("_id")
        .filter(|stem| stem.ends_with("prompt"))
    {
        Some(stem) => stem,
        None => SPEAKER_KEYS.contains(&key).then_some(key)?,
    };
    Some(format!("{stem}_version"))
}

/// Every prompt the config of one block points at.
pub fn references(node_id: &str, block: &str, config: &Value) -> Vec<Reference> {
    let mut found = Vec::new();
    collect(node_id, block, config, &mut found);
    found
}

fn collect(node_id: &str, block: &str, value: &Value, found: &mut Vec<Reference>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                match (version_key(key), inner.as_str()) {
                    (Some(version_key), Some(prompt)) if !prompt.is_empty() => {
                        found.push(Reference {
                            node_id: node_id.to_string(),
                            block: block.to_string(),
                            prompt: prompt.to_string(),
                            version_id: map
                                .get(&version_key)
                                .and_then(Value::as_str)
                                .filter(|v| !v.is_empty() && *v != super::LATEST)
                                .map(str::to_string),
                        });
                    }
                    _ => collect(node_id, block, inner, found),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect(node_id, block, item, found);
            }
        }
        _ => {}
    }
}

fn graph_references(flow_json: &str) -> Vec<Reference> {
    let Ok(graph) = serde_json::from_str::<Value>(flow_json) else {
        return Vec::new();
    };
    let text = |node: &Value, key: &str| node[key].as_str().unwrap_or_default().to_string();
    graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|node| references(&text(node, "id"), &text(node, "label"), &node["config"]))
        .collect()
}

/// Every block that points at a prompt, and where it is.
pub struct Pointers(Vec<(Place, Reference)>);

impl Pointers {
    pub fn read(conn: &Connection) -> Result<Self> {
        let mut found = Vec::new();
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, status = 'active', flow_json FROM flows \
             WHERE instr(flow_json, 'prompt') > 0 ORDER BY name COLLATE NOCASE, id",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (id, name): (String, String) = (row.get(0)?, row.get(1)?);
            let active: bool = row.get(2)?;
            for reference in graph_references(&row.get::<_, String>(3)?) {
                let place = Place::Flow {
                    id: id.clone(),
                    name: name.clone(),
                    active,
                    block: reference.block.clone(),
                };
                found.push((place, reference));
            }
        }

        /// The copy of a flow a process version was published with.
        #[derive(serde::Deserialize)]
        struct Pin {
            graph_json: String,
        }
        let mut stmt = conn.prepare_cached(
            "SELECT d.definition_id, d.name, d.owner_user_id, v.service_snapshots_json \
             FROM bpmn_versions v JOIN bpmn_definitions d ON d.definition_id = v.definition_id \
             WHERE instr(v.service_snapshots_json, 'prompt') > 0 \
               AND (v.version = d.published_version OR EXISTS ( \
                    SELECT 1 FROM bpmn_instances i \
                    WHERE i.definition_id = v.definition_id AND i.version = v.version \
                      AND i.status IN ('running', 'waiting', 'incident'))) \
             ORDER BY d.name COLLATE NOCASE, d.definition_id, v.version DESC",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (id, name): (String, String) = (row.get(0)?, row.get(1)?);
            let owner: String = row.get(2)?;
            for pin in serde_json::from_str::<Vec<Pin>>(&row.get::<_, String>(3)?)? {
                for reference in graph_references(&pin.graph_json) {
                    let place = Place::Process {
                        id: id.clone(),
                        name: name.clone(),
                        owner: owner.clone(),
                        block: reference.block.clone(),
                    };
                    found.push((place, reference));
                }
            }
        }
        Ok(Self(found))
    }

    /// Every place that uses `prompt`.
    pub fn of(&self, prompt: &Prompt) -> Vec<Use> {
        let mut found = Vec::new();
        if prompt.key == super::MEETING_NOTES {
            found.push(Use {
                place: Place::MeetingNotes,
                version_id: None,
            });
        }
        for (place, reference) in &self.0 {
            if reference.prompt != prompt.id && reference.prompt != prompt.key {
                continue;
            }
            let pointing = Use {
                place: place.clone(),
                version_id: reference.version_id.clone(),
            };
            // Two versions of one process at work name the same place.
            if !found.contains(&pointing) {
                found.push(pointing);
            }
        }
        found
    }
}
