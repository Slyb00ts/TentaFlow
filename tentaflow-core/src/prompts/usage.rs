// ===== File: prompts/usage.rs - which flows point at a prompt =====
//
// A published process keeps copies of the flows it runs, so a prompt may still be
// needed after the flow itself stopped using it.
//
// A block names its prompt under one of `KEYS` and the version under the same key
// with `version` for `id`. The keys are looked for at any depth, so a block kept
// inside another one's settings counts like any other.

use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;

use super::store::Prompt;

/// The settings that name a prompt: of the model blocks, the session block and the
/// speaker block. A plain `prompt_id` is not one of them: blocks saved before the
/// library existed carry it and nothing ever read it, so it means nothing now either.
const KEYS: &[&str] = &[
    "library_prompt_id",
    "first_prompt_id",
    "continue_prompt_id",
    "unclear_prompt_id",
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

/// The config key that says which version `key` means, when `key` names a prompt.
pub fn version_key(key: &str) -> Option<String> {
    KEYS.contains(&key)
        .then(|| format!("{}_version", key.strip_suffix("_id").unwrap_or(key)))
}

/// Whether `key` holds the version of a prompt another setting names.
pub fn is_version_key(key: &str) -> bool {
    KEYS.iter()
        .any(|named| version_key(named).is_some_and(|version| version == key))
}

/// Every prompt that `value`, a flow or the settings of one block, points at.
pub fn references(value: &Value) -> Vec<Reference> {
    let mut found = Vec::new();
    collect("", value, &mut found);
    found
}

fn collect(block: &str, value: &Value, found: &mut Vec<Reference>) {
    match value {
        Value::Object(map) => {
            // Whatever is inside a block belongs to it.
            let label = map.get("config").and(map.get("label"));
            let block = label.and_then(Value::as_str).unwrap_or(block);
            for (key, inner) in map {
                match (version_key(key), inner.as_str()) {
                    (Some(version_key), Some(prompt)) if !prompt.is_empty() => {
                        found.push(Reference {
                            block: block.to_string(),
                            prompt: prompt.to_string(),
                            version_id: map
                                .get(&version_key)
                                .and_then(Value::as_str)
                                .filter(|v| !v.is_empty() && *v != super::LATEST)
                                .map(str::to_string),
                        });
                    }
                    _ => collect(block, inner, found),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect(block, item, found);
            }
        }
        _ => {}
    }
}

fn graph_references(flow_json: &str) -> serde_json::Result<Vec<Reference>> {
    Ok(references(&serde_json::from_str(flow_json)?))
}

/// What the copies of flows in a published process point at.
fn process_references(snapshots_json: &str) -> serde_json::Result<Vec<Reference>> {
    /// The copy of a flow a process version was published with.
    #[derive(serde::Deserialize)]
    struct Pin {
        graph_json: String,
    }
    let mut found = Vec::new();
    for pin in serde_json::from_str::<Vec<Pin>>(snapshots_json)? {
        found.extend(graph_references(&pin.graph_json)?);
    }
    Ok(found)
}

/// Every block that points at a prompt, and where it is.
#[derive(Default)]
pub struct Pointers {
    found: Vec<(Place, Reference)>,
    /// Places that mention a prompt and could not be read, so nobody knows which one.
    pub unread: Vec<Place>,
}

impl Pointers {
    pub fn read(conn: &Connection) -> Result<Self> {
        let mut all = Self::default();
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, status = 'active', flow_json FROM flows \
             WHERE instr(flow_json, 'prompt') > 0 ORDER BY name COLLATE NOCASE, id",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (id, name): (String, String) = (row.get(0)?, row.get(1)?);
            let active: bool = row.get(2)?;
            let place = |block| Place::Flow {
                id: id.clone(),
                name: name.clone(),
                active,
                block,
            };
            all.add(place, graph_references(&row.get::<_, String>(3)?));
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
            let place = |block| Place::Process {
                id: id.clone(),
                name: name.clone(),
                owner: owner.clone(),
                block,
            };
            all.add(place, process_references(&row.get::<_, String>(3)?));
        }
        Ok(all)
    }

    fn add(&mut self, place: impl Fn(String) -> Place, read: serde_json::Result<Vec<Reference>>) {
        match read {
            Ok(references) => self
                .found
                .extend(references.into_iter().map(|r| (place(r.block.clone()), r))),
            Err(error) => {
                let place = place(String::new());
                tracing::warn!(?place, %error, "its prompts could not be read");
                if !self.unread.contains(&place) {
                    self.unread.push(place);
                }
            }
        }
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
        for (place, reference) in &self.found {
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
