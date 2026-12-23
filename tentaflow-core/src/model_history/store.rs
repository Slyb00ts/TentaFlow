// =============================================================================
// File: model_history/store.rs - events of models in the database
// Purpose: an event is added once and never changed or deleted. It is captured for
//          the paired servers in the same transaction, so every server ends up with
//          the same history whoever wrote it.
// =============================================================================

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{Details, Event, Model, Origin, Stage};
use crate::sync::core_registry::CoreSyncResourceKind;
use crate::sync::ledger::FieldValue;
use crate::sync::runtime::SqlWriteAction;

const COLS: &str = "event_id, node_id, org_id, model_id, model_name, origin, version_id, stage, \
     place, at, actor_id, details";

/// A row as it is stored. The stage, the origin and the details may come from a newer TentaFlow,
/// so they stay text here and are read only when somebody looks.
pub(crate) struct Row {
    pub event_id: String,
    pub node_id: String,
    pub org_id: String,
    pub model_id: String,
    pub model_name: String,
    pub origin: String,
    pub version_id: String,
    pub stage: String,
    pub place: String,
    pub at: String,
    pub actor_id: Option<String>,
    pub details: String,
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        event_id: r.get(0)?,
        node_id: r.get(1)?,
        org_id: r.get(2)?,
        model_id: r.get(3)?,
        model_name: r.get(4)?,
        origin: r.get(5)?,
        version_id: r.get(6)?,
        stage: r.get(7)?,
        place: r.get(8)?,
        at: r.get(9)?,
        actor_id: r.get(10)?,
        details: r.get(11)?,
    })
}

/// `None` for an event this TentaFlow does not know how to read.
fn read(row: Row) -> Option<Event> {
    let known = (Stage::parse(&row.stage), Origin::parse(&row.origin));
    let details = serde_json::from_str::<Details>(&row.details);
    let ((Some(stage), Some(origin)), Ok(details)) = (known, details) else {
        tracing::warn!(event_id = %row.event_id, "an event of a model cannot be read");
        return None;
    };
    Some(Event {
        id: row.event_id,
        node_id: row.node_id,
        model: Model {
            org_id: row.org_id,
            id: row.model_id,
            name: row.model_name,
            origin,
            version: row.version_id,
        },
        stage,
        place: row.place,
        at: row.at,
        actor_id: row.actor_id,
        details,
    })
}

fn select(
    conn: &Connection,
    condition: &str,
    values: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Event>> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {COLS} FROM model_events WHERE {condition} ORDER BY at, rowid"
    ))?;
    let rows = statement
        .query_map(values, row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().filter_map(read).collect())
}

/// Every event an organization may see, the oldest first.
pub fn all(conn: &Connection, org_id: &str) -> Result<Vec<Event>> {
    Ok(select(conn, "org_id IN (?1, '')", [org_id])?)
}

/// The events of one model an organization may see, the oldest first.
pub fn of_model(conn: &Connection, org_id: &str, model_id: &str) -> Result<Vec<Event>> {
    Ok(select(
        conn,
        "model_id = ?1 AND org_id IN (?2, '')",
        [model_id, org_id],
    )?)
}

/// What a place runs or offers now: the last word about each model there, unless that was its end.
pub fn held(conn: &Connection, place: &str) -> Result<Vec<Event>> {
    let events = select(
        conn,
        "place = ?1 AND stage IN ('deployment', 'publication', 'withdrawal')",
        [place],
    )?;
    Ok(still_held(events))
}

/// The deployments and publications among `events` (in the order of time) that nothing ended.
pub fn still_held(events: impl IntoIterator<Item = Event>) -> Vec<Event> {
    let mut last: Vec<Event> = Vec::new();
    for event in events {
        if !matches!(
            event.stage,
            Stage::Deployment | Stage::Publication | Stage::Withdrawal
        ) {
            continue;
        }
        last.retain(|held| {
            (&held.place, &held.model.id, &held.model.version)
                != (&event.place, &event.model.id, &event.model.version)
        });
        if event.stage != Stage::Withdrawal {
            last.push(event);
        }
    }
    last
}

/// The model whose version has this id, if the history knows a version of it.
pub fn version(conn: &Connection, version_id: &str) -> Result<Option<Model>> {
    let found = conn
        .prepare_cached(&format!(
            "SELECT {COLS} FROM model_events WHERE version_id = ?1 ORDER BY at, rowid LIMIT 1"
        ))?
        .query_row([version_id], row)
        .optional()?;
    Ok(found.and_then(read).map(|event| event.model))
}

/// Whether the history says anything about this version yet.
pub fn knows(conn: &Connection, model: &Model) -> Result<bool> {
    let found = conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM model_events WHERE model_id = ?1 AND version_id = ?2)",
        )?
        .query_row([&model.id, &model.version], |r| r.get(0))?;
    Ok(found)
}

/// The models that answer to `name` somewhere now.
pub fn serving(conn: &Connection, name: &str) -> Result<Vec<Model>> {
    let places: Vec<String> = conn
        .prepare_cached(
            "SELECT DISTINCT place FROM model_events \
             WHERE place NOT LIKE 'alias/%' AND json_extract(details, '$.served_as') = ?1",
        )?
        .query_map([name], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut models: Vec<Model> = Vec::new();
    for place in places {
        for event in held(conn, &place)? {
            let known = models
                .iter()
                .any(|m| (&m.id, &m.version) == (&event.model.id, &event.model.version));
            if event.details.served_as == name && !known {
                models.push(event.model);
            }
        }
    }
    Ok(models)
}

/// Adds an event unless it is there, and captures it for the paired servers.
pub fn record(tx: &Transaction<'_>, event: &Event) -> Result<()> {
    let stored = Row {
        event_id: event.id.clone(),
        node_id: event.node_id.clone(),
        org_id: event.model.org_id.clone(),
        model_id: event.model.id.clone(),
        model_name: event.model.name.clone(),
        origin: event.model.origin.as_str().to_string(),
        version_id: event.model.version.clone(),
        stage: event.stage.as_str().to_string(),
        place: event.place.clone(),
        at: event.at.clone(),
        actor_id: event.actor_id.clone(),
        details: serde_json::to_string(&event.details)?,
    };
    if put(tx, &stored).context("write an event of a model")? > 0 {
        capture(tx, stored)?;
    }
    Ok(())
}

/// Captures the whole history again, for a ledger that starts anew.
pub(crate) fn reseed(tx: &Transaction<'_>) -> Result<usize> {
    let rows: Vec<Row> = tx
        .prepare(&format!(
            "SELECT {COLS} FROM model_events ORDER BY at, rowid"
        ))?
        .query_map([], row)?
        .collect::<rusqlite::Result<_>>()?;
    let count = rows.len();
    for stored in rows {
        capture(tx, stored)?;
    }
    Ok(count)
}

fn capture(tx: &Transaction<'_>, stored: Row) -> Result<()> {
    let s = FieldValue::String;
    // The ledger has no partition for the server as a whole.
    let partition = match stored.org_id.as_str() {
        "" => crate::services::org::DEFAULT_ORG_ID,
        org_id => org_id,
    }
    .to_string();
    crate::db::repository::record_core_capture_for_org_tx(
        tx,
        CoreSyncResourceKind::ModelEvent,
        &partition,
        stored.event_id,
        SqlWriteAction::Insert,
        BTreeMap::from([
            ("node_id".into(), s(stored.node_id)),
            ("org_id".into(), s(stored.org_id)),
            ("model_id".into(), s(stored.model_id)),
            ("model_name".into(), s(stored.model_name)),
            ("origin".into(), s(stored.origin)),
            ("version_id".into(), s(stored.version_id)),
            ("stage".into(), s(stored.stage)),
            ("place".into(), s(stored.place)),
            ("at".into(), s(stored.at)),
            (
                "actor_id".into(),
                stored.actor_id.map_or(FieldValue::Null, s),
            ),
            ("details".into(), s(stored.details)),
        ]),
        // The change log names only accounts of its own server, and a person may ask for a
        // deployment here from another one. The event says who it was.
        None,
    )?;
    Ok(())
}

/// Writes a row under its id. One already here stays as it is.
pub(crate) fn put(conn: &Connection, event: &Row) -> rusqlite::Result<usize> {
    conn.prepare_cached(&format!(
        "INSERT INTO model_events ({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
         ON CONFLICT(event_id) DO NOTHING"
    ))?
    .execute(params![
        event.event_id,
        event.node_id,
        event.org_id,
        event.model_id,
        event.model_name,
        event.origin,
        event.version_id,
        event.stage,
        event.place,
        event.at,
        event.actor_id,
        event.details,
    ])
}
