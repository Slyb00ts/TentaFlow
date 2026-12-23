// ===== File: services/takeout/processes.rs - the step that takes every process as a BPMN file =====
//
// The tables hold processes the way this program keeps them. Other programs
// open the same processes from BPMN files.

use std::borrow::Cow;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tentaflow_protocol::processes::ProcessModel;

use super::clean;
use super::files::{self, list, Original};
use super::names;
use super::rows::Snapshot;
use super::run::{Rest, Run};
use super::state::Lost;
use super::tables::Group;
use crate::processes::bpmn::export_xml;
use crate::sync::core_registry::is_core_sync_table;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub database: PathBuf,
}

pub fn place() -> String {
    format!("{}/processes", Group::Flows.folder())
}

pub fn take(run: &mut Run, step: i64, source: &Source) -> Result<Value> {
    run.start_again(step)?;
    let place = place();
    let read = Snapshot::open(&source.database).and_then(|snapshot| {
        snapshot.listed(
            "SELECT d.definition_id, d.name, COALESCE(v.model_json, ''), d.model_json \
             FROM bpmn_definitions d LEFT JOIN bpmn_versions v \
             ON v.definition_id = d.definition_id AND v.version = d.published_version \
             ORDER BY d.name, d.definition_id",
        )
    });
    let mut pace = run.pace(Rest::Long, None);
    let processes = match read {
        Ok(processes) => processes,
        Err(e) => {
            tracing::warn!("takeout: {e:#}");
            run.state.miss(step, &place, Lost::Unreadable)?;
            return Ok(json!({ "folder": place }));
        }
    };
    for [id, name, published, draft] in processes {
        // The draft beside the version that runs, when somebody changed it.
        let beside = !published.is_empty() && published != draft;
        let models = [
            (!published.is_empty(), &published, "", "published"),
            (published.is_empty(), &draft, "", "draft"),
            (beside, &draft, " (draft)", "draft"),
        ];
        for (_, model, mark, state) in models.into_iter().filter(|(taken, ..)| *taken) {
            let source = format!("{place}/{id} {state}");
            let xml = match written(model) {
                Ok(xml) => xml,
                Err(why) => {
                    run.state.miss(step, &source, why)?;
                    continue;
                }
            };
            let file = names::part_of_path(format!("{name}{mark}.bpmn").as_bytes());
            let file = Original {
                group: Group::Flows,
                source: &source,
                wanted: format!("{place}/{file}"),
                modified: None,
                about: json!({ "name": name, "definition_id": id, "state": state }),
            };
            let mut xml = Some(xml.into_bytes());
            files::original(run, &mut pace, step, file, &mut || Ok(xml.take()))?;
        }
    }
    let files = list(run, step, Group::Flows, &place)?;
    let about = "Processes as BPMN 2.0 files, for other programs";
    let repeats = is_core_sync_table("bpmn_definitions");
    Ok(json!({ "folder": place, "about": about, "files": files, "repeats": repeats }))
}

/// The process as a BPMN file, or why there is none.
fn written(model: &str) -> Result<String, Lost> {
    let clean = clean::text(model).ok_or(Lost::Secret)?;
    let secrets = matches!(clean, Cow::Owned(_));
    serde_json::from_str::<ProcessModel>(&clean)
        .map_err(anyhow::Error::from)
        .and_then(|model| export_xml(&model))
        .map_err(|e| {
            tracing::warn!("takeout: a process without its BPMN file: {e:#}");
            if secrets {
                Lost::Secret
            } else {
                Lost::NotBpmn
            }
        })
}
