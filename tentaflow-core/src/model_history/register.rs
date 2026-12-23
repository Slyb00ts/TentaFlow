// =============================================================================
// File: model_history/register.rs - the list of models and the page of one model
// Purpose: both are read from the events, so there is no second place that could
//          disagree with the history. What a version of data became since the training
//          is asked of the catalogue of data at the moment of reading, and what is being
//          taught right now is asked of ML Studio.
// =============================================================================

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

use super::store::{self, still_held};
use super::{trained, Data, Event, Model, Origin, Stage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Something runs it or offers it.
    InUse,
    /// It is being taught now, and there is nothing to use yet.
    Training,
    /// Nothing ever did.
    Unused,
    Withdrawn,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub id: String,
    /// Counted from 1 in the order the versions came.
    pub number: usize,
    pub state: State,
    pub since: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The model as its newest event names it.
    pub model: Model,
    pub state: State,
    /// The provider that runs the model, or the weights a service loads. Empty for a trained one.
    pub source: String,
    /// The oldest first.
    pub versions: Vec<Version>,
    pub last: Event,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataState {
    Current,
    /// The dataset has another content by now.
    Changed,
    Removed,
}

/// Every model an organization may see, the most recently changed first.
pub fn list(conn: &Connection, org_id: &str) -> Result<Vec<Entry>> {
    let mut models: HashMap<String, Vec<Event>> = HashMap::new();
    for event in store::all(conn, org_id)? {
        models
            .entry(event.model.id.clone())
            .or_default()
            .push(event);
    }
    let running = trained::running(conn, org_id)?;
    let taught = ids(&running);
    for event in running {
        models
            .entry(event.model.id.clone())
            .or_default()
            .push(event);
    }
    let mut entries: Vec<Entry> = models
        .values()
        .filter_map(|events| entry(events, &taught))
        .collect();
    entries.sort_by(|a, b| (&b.last.at, &a.model.name).cmp(&(&a.last.at, &b.model.name)));
    Ok(entries)
}

/// One model with everything that happened to it, the oldest first.
pub fn page(
    conn: &Connection,
    org_id: &str,
    model_id: &str,
) -> Result<Option<(Entry, Vec<Event>)>> {
    let mut events = store::of_model(conn, org_id, model_id)?;
    // What came out of one training has one moment.
    events.sort_by(|a, b| (&a.at, a.stage).cmp(&(&b.at, b.stage)));
    let mut running = trained::running(conn, org_id)?;
    running.retain(|event| event.model.id == model_id);
    let taught = ids(&running);
    events.extend(running);
    Ok(entry(&events, &taught).map(|entry| (entry, events)))
}

fn ids(running: &[Event]) -> HashSet<String> {
    let versions = running.iter().map(|event| event.model.version.clone());
    versions.collect()
}

/// `events` of one model in the order of time, and last of all the trainings that still go on.
/// `taught` are the versions those will become.
fn entry(events: &[Event], taught: &HashSet<String>) -> Option<Entry> {
    let last = events.iter().max_by_key(|event| (&event.at, event.stage))?;
    // An alias alone runs nothing.
    let runs = |event: &&Event| !event.place.starts_with("alias/");
    let used: HashSet<String> = still_held(events.iter().filter(runs).cloned())
        .into_iter()
        .map(|event| event.model.version)
        .collect();
    let mut versions: Vec<Version> = Vec::new();
    for event in events {
        let id = &event.model.version;
        if versions.iter().any(|version| &version.id == id) {
            continue;
        }
        let was_used = events
            .iter()
            .any(|event| &event.model.version == id && event.stage == Stage::Withdrawal);
        versions.push(Version {
            id: id.clone(),
            number: versions.len() + 1,
            state: match (used.contains(id), was_used) {
                _ if taught.contains(id) => State::Training,
                (true, _) => State::InUse,
                (false, true) => State::Withdrawn,
                (false, false) => State::Unused,
            },
            since: event.at.clone(),
        });
    }
    let state = if used.is_empty() {
        versions.last()?.state
    } else {
        State::InUse
    };
    Some(Entry {
        model: last.model.clone(),
        state,
        source: events
            .iter()
            .rev()
            .filter(|event| event.model.origin != Origin::Trained)
            .find(|event| !event.details.source.is_empty())
            .map(|event| event.details.source.clone())
            .unwrap_or_default(),
        versions,
        last: last.clone(),
    })
}

/// What became of a version of data since a model learned from it.
pub fn data_state(conn: &Connection, org_id: &str, data: &Data) -> Result<DataState> {
    let now: Option<(String, Option<String>)> = conn
        .prepare_cached(
            "SELECT current_version, removed_at FROM data_assets WHERE org_id = ?1 AND asset_id = ?2",
        )?
        .query_row(params![org_id, data.asset_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match now {
        None | Some((_, Some(_))) => DataState::Removed,
        Some((current, None)) if current != data.version_id => DataState::Changed,
        Some(_) => DataState::Current,
    })
}
