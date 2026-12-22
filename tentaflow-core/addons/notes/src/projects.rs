// ============ File: projects.rs - Project directory deltas for a single authorized Notes panel ============
use crate::{
    db,
    errors::NotesError,
    feed, ui,
    widgets::{text, PROJECTS},
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tentaflow_addon_sdk::{
    state_get, state_set,
    ui_v1::{UiPayload, Value, COLLECTION_MAX_ITEMS},
    KnowledgeProject, StateTier,
};

/// Project names are not persisted in the browser or in the panel's cursor.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Directory {
    version: i64,
    rows: BTreeMap<String, u64>,
}

pub(crate) fn publish(projects: &[KnowledgeProject], opened: bool) -> Result<(), NotesError> {
    let epoch = ui::panel_epoch();
    let key = format!("projects:{}:{epoch}", ui::session_user());
    let mut before = if opened {
        Directory::default()
    } else {
        state_get(&key)
            .map_err(|e| NotesError::internal("project directory read", format!("{e:?}")))?
            .map(|bytes| serde_json::from_slice::<Directory>(&bytes))
            .transpose()
            .map_err(|e| NotesError::internal("project directory decode", e))?
            .unwrap_or_default()
    };
    let mut current = Directory {
        version: (db::now_unix_ms() as i64).max(before.version + 1),
        rows: BTreeMap::new(),
    };
    let mut upserts = Vec::new();
    let mut added = false;
    for project in projects.iter().take(COLLECTION_MAX_ITEMS as usize) {
        let digest = Sha256::new()
            .chain_update([project.archived as u8])
            .chain_update(project.name.as_bytes())
            .finalize();
        let fingerprint = u64::from_le_bytes(digest[..8].try_into().expect("SHA-256 prefix"));
        current.rows.insert(project.id.clone(), fingerprint);
        let previous = before.rows.remove(&project.id);
        added |= previous.is_none();
        if previous != Some(fingerprint) {
            upserts.push(Value::Map(vec![
                (text("id"), text(&project.id)),
                (text("name"), text(&project.name)),
                (text("archived"), Value::Bool(project.archived)),
            ]));
        }
    }
    let frames = if before.version == 0 {
        feed::reset_deltas(PROJECTS, epoch, current.version, upserts)?
    } else {
        if upserts.is_empty() && before.rows.is_empty() {
            return Ok(());
        }
        // A live grant change should reach the note rows on the next service
        // tick. Renaming a project changes its label alone.
        if added || !before.rows.is_empty() {
            if let Err(error) = db::run_transaction(&[feed::mark_stmt(feed::MARK_MEMBERS, 0)]) {
                ui::log_error(&error);
            }
        }
        feed::change_deltas(
            PROJECTS,
            epoch,
            before.version,
            current.version,
            upserts,
            before.rows.into_keys().collect(),
        )?
    };
    for delta in frames {
        ui::send(UiPayload::CollectionDelta(delta));
    }
    let bytes = serde_json::to_vec(&current)
        .map_err(|e| NotesError::internal("project directory encode", e))?;
    state_set(&key, &bytes, StateTier::Ephemeral)
        .map_err(|e| NotesError::internal("project directory write", format!("{e:?}")))
}
