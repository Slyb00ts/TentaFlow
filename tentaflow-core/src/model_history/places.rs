// =============================================================================
// File: model_history/places.rs - where models run and under which names people reach them
// Purpose: a place is a service, a model of the camera pipeline or an alias. After any
//          change of one, the place is read as it stands and compared with what the
//          history last said about it; the difference becomes deployments, publications
//          and withdrawals. Reading the state instead of trusting each caller to say
//          what it did means that a repeated call adds nothing.
// =============================================================================

use std::collections::BTreeSet;

use anyhow::Result;
use chrono::SecondsFormat;
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde_json::Value;

use super::{id_of, moment, now, store, trained, By, Details, Event, Model, Origin, Stage};
use crate::db::DbPool;
use crate::services_repo::services::{DeployMethod, ServiceRow};
use crate::services_repo::{models, services};

/// Settings of a service that say how its model runs. The rest (addresses, names, limits) either
/// says nothing about the model or must not be repeated.
const RUN_SETTINGS: [&str; 5] = [
    "parameters",
    "gpu_select_mode",
    "gpu_ids",
    "gpu_memory_utilization",
    "vllm_args",
];

/// A model in a place, as the place says it.
struct Use {
    model: Model,
    details: Details,
}

/// When and by whom a change is written down.
struct Change<'a> {
    by: &'a By,
    at: String,
    /// Somebody put the same model there once more.
    again: bool,
    reconstructed: bool,
}

impl<'a> Change<'a> {
    fn now(by: &'a By) -> Self {
        Self {
            by,
            at: now(),
            again: false,
            reconstructed: false,
        }
    }

    /// Read from a row that was here before the history.
    fn before(by: &'a By, at: String) -> Self {
        Self {
            by,
            at,
            again: false,
            reconstructed: true,
        }
    }
}

fn service_place(node_id: &str, service_id: i64) -> String {
    format!("service/{node_id}/{service_id}")
}

fn same(event: &Event, model: &Model) -> bool {
    (&event.model.id, &event.model.version) == (&model.id, &model.version)
}

/// Writes down how `place` differs from what the history last said about it. Returns the names
/// whose models changed.
fn settle(
    tx: &Transaction<'_>,
    place: &str,
    stage: Stage,
    uses: Vec<Use>,
    change: &Change<'_>,
) -> Result<BTreeSet<String>> {
    let held = store::held(tx, place)?;
    let event = |stage: Stage, place: &str, model: Model, mut details: Details| {
        details.reconstructed = change.reconstructed;
        Event {
            id: id_of(&[stage.as_str(), place, &model.id, &model.version, &change.at]),
            node_id: change.by.node_id.clone(),
            model,
            stage,
            place: place.to_string(),
            at: change.at.clone(),
            actor_id: change.by.actor_id.clone(),
            details,
        }
    };
    let mut names = BTreeSet::new();
    for was in held
        .iter()
        .filter(|was| !uses.iter().any(|now| same(was, &now.model)))
    {
        names.insert(was.details.served_as.clone());
        let details = Details {
            service: was.details.service.clone(),
            served_as: was.details.served_as.clone(),
            ..Details::default()
        };
        store::record(
            tx,
            &event(Stage::Withdrawal, place, was.model.clone(), details),
        )?;
    }
    for Use { model, details } in uses {
        let mut was = held
            .iter()
            .find(|was| same(was, &model))
            .map(|was| was.details.clone());
        if let Some(was) = &mut was {
            was.reconstructed = false;
        }
        if was.as_ref() == Some(&details) && !change.again {
            continue;
        }
        names.insert(details.served_as.clone());
        if model.origin != Origin::Trained && !store::knows(tx, &model)? {
            let import = Details {
                source: details.source.clone(),
                ..Details::default()
            };
            store::record(tx, &event(Stage::Import, "", model.clone(), import))?;
        }
        store::record(tx, &event(stage, place, model, details))?;
    }
    Ok(names)
}

// ---- Services --------------------------------------------------------------

/// The host a provider answers at.
fn host(service: &ServiceRow, config: &Value) -> Option<String> {
    let address = ["base_url", "detected_url"]
        .into_iter()
        .find_map(|key| config[key].as_str().filter(|url| !url.trim().is_empty()))
        .or(service.endpoint_url.as_deref())?;
    url::Url::parse(address.trim())
        .ok()?
        .host_str()
        .map(str::to_string)
}

/// What a service was told to load: a repository with the file or the quantization in it.
fn weights(service: &ServiceRow, config: &Value, row: &models::ModelRow) -> String {
    let text = |key: &str| {
        config[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let manifest = crate::services::manifest::registry().by_id(&service.engine_id);
    let preset = manifest.and_then(|manifest| {
        let wanted = text("model_preset_id").unwrap_or(&row.model_name);
        manifest
            .model_presets
            .iter()
            .find(|preset| preset.id == wanted)
    });
    let repo = text("model_repo")
        .or(preset.map(|preset| preset.repo.as_str()))
        .unwrap_or(&row.model_name);
    match text("model_file").or(row.quantization.as_deref()) {
        Some(part) => format!("{repo} · {part}"),
        None => repo.to_string(),
    }
}

fn use_of(
    conn: &Connection,
    service: &ServiceRow,
    config: &Value,
    row: models::ModelRow,
) -> Result<Use> {
    let served_as = row.model_name.clone();
    let mut details = Details {
        service: service.display_name.clone(),
        served_as: served_as.clone(),
        ..Details::default()
    };
    for key in RUN_SETTINGS {
        trained::flatten(key, &config[key], &mut details.parameters);
    }
    // Somebody may have given the service other weights since.
    if config["model_repo"] == served_as.as_str() {
        if let Some(model) = trained::behind_service(conn, &served_as)? {
            return Ok(Use { model, details });
        }
    }
    let name = row
        .display_name
        .clone()
        .unwrap_or_else(|| served_as.clone());
    let model = if service.deploy_method == DeployMethod::External {
        let provider = host(service, config).unwrap_or_else(|| service.engine_id.clone());
        details.source = provider.clone();
        Model {
            org_id: String::new(),
            id: id_of(&["provider", &provider, &served_as]),
            name,
            origin: Origin::Provider,
            version: served_as,
        }
    } else {
        details.source = weights(service, config, &row);
        Model {
            org_id: String::new(),
            id: id_of(&["service", &served_as]),
            name,
            origin: Origin::Service,
            version: details.source.clone(),
        }
    };
    Ok(Use { model, details })
}

fn service_uses(conn: &Connection, service: &ServiceRow) -> Result<Vec<Use>> {
    let config: Value = serde_json::from_str(&service.config_json).unwrap_or_default();
    models::list_for_service(conn, service.id)?
        .into_iter()
        .map(|row| use_of(conn, service, &config, row))
        .collect()
}

/// The service that shows the models of the camera pipeline has none of its own: each of them is a
/// place by itself.
fn has_models_of_its_own(service: &ServiceRow) -> bool {
    service.engine_id != crate::services::onnx_cv_service::ENGINE_ID
}

/// Whoever deploys a model may do so once more with the same settings; that too belongs to the
/// history. A restart of the program or a repeated look at the service does not.
pub fn deployed(tx: &Transaction<'_>, service_id: i64, by: &By) -> Result<()> {
    follow_service(tx, service_id, by, by.actor_id.is_some())
}

/// Brings the history up to the models a service has now.
pub fn service_changed(tx: &Transaction<'_>, service_id: i64, by: &By) -> Result<()> {
    follow_service(tx, service_id, by, false)
}

fn follow_service(tx: &Transaction<'_>, service_id: i64, by: &By, again: bool) -> Result<()> {
    let Some(service) = services::get(tx, service_id)?.filter(has_models_of_its_own) else {
        return Ok(());
    };
    let names = settle(
        tx,
        &service_place(&by.node_id, service_id),
        Stage::Deployment,
        service_uses(tx, &service)?,
        &Change {
            again,
            ..Change::now(by)
        },
    )?;
    follow_aliases_of(tx, names, by)
}

/// The service is about to go. What it ran stays in the history, withdrawn.
pub fn service_removed(tx: &Transaction<'_>, service_id: i64, by: &By) -> Result<()> {
    place_removed(tx, &service_place(&by.node_id, service_id), by)
}

fn place_removed(tx: &Transaction<'_>, place: &str, by: &By) -> Result<()> {
    let names = settle(tx, place, Stage::Deployment, Vec::new(), &Change::now(by))?;
    follow_aliases_of(tx, names, by)
}

// ---- Models of the camera pipeline -------------------------------------------

struct Vision {
    org_id: String,
    op: String,
    sha256: String,
    trained_as: Option<String>,
    created_at: i64,
}

fn vision(conn: &Connection, name: &str) -> Result<Option<Vision>> {
    let row = conn
        .query_row(
            "SELECT org_id, op, sha256, source_model_id, created_at \
             FROM vision_models WHERE model_name = ?1 AND source <> 'bundled'",
            [name],
            |r| {
                Ok(Vision {
                    org_id: r.get(0)?,
                    op: r.get(1)?,
                    sha256: r.get(2)?,
                    trained_as: r.get(3)?,
                    created_at: r.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

fn vision_use(conn: &Connection, name: &str, row: &Vision) -> Result<Use> {
    let trained = match &row.trained_as {
        Some(id) => match store::version(conn, id)? {
            Some(model) => Some(model),
            None => trained::model(id)?,
        },
        None => None,
    };
    let model = trained.unwrap_or_else(|| Model {
        org_id: row.org_id.clone(),
        id: id_of(&["vision", &row.org_id, name]),
        name: name.to_string(),
        origin: Origin::Service,
        version: row.sha256.clone(),
    });
    Ok(Use {
        model,
        details: Details {
            algorithm: row.op.clone(),
            source: "ONNX".into(),
            served_as: name.to_string(),
            ..Details::default()
        },
    })
}

/// Changes made after the fact, in a transaction of their own. What they tell of has happened
/// already, so an error is only reported.
fn afterwards(db: &DbPool, what: &str, work: impl FnOnce(&Transaction<'_>) -> Result<()>) {
    let written = db
        .write()
        .map_err(|e| anyhow::anyhow!("db write: {e}"))
        .and_then(|mut conn| {
            let tx = conn.transaction()?;
            work(&tx)?;
            Ok(tx.commit()?)
        });
    if let Err(error) = written {
        tracing::error!(what, %error, "a publication is missing from the model history");
    }
}

/// A model of the camera pipeline was published, replaced or removed under this name.
pub fn vision_changed(db: &DbPool, name: &str, by: &By) {
    afterwards(db, name, |tx| {
        let uses = match vision(tx, name)? {
            Some(row) => vec![vision_use(tx, name, &row)?],
            None => Vec::new(),
        };
        let place = format!("vision/{name}");
        let names = settle(tx, &place, Stage::Publication, uses, &Change::now(by))?;
        follow_aliases_of(tx, names, by)
    });
}

/// The reader of texts in pictures runs from two files of this server and from no register, so the
/// model that was put there is named by the caller.
pub fn text_reader_changed(db: &DbPool, model_id: &str, by: &By) {
    afterwards(db, model_id, |tx| {
        let uses = trained::model(model_id)?.map(|model| Use {
            model,
            details: Details {
                source: "ONNX".into(),
                ..Details::default()
            },
        });
        let place = format!("reader/{}", by.node_id);
        settle(
            tx,
            &place,
            Stage::Publication,
            uses.into_iter().collect(),
            &Change::now(by),
        )?;
        Ok(())
    });
}

// ---- Aliases -------------------------------------------------------------------

/// An alias was made, pointed at another model, switched off or removed.
pub fn alias_changed(db: &DbPool, alias: &str, by: &By) {
    afterwards(db, alias, |tx| follow_alias(tx, alias, by));
}

fn follow_aliases_of(tx: &Transaction<'_>, names: BTreeSet<String>, by: &By) -> Result<()> {
    for name in names {
        let aliases: Vec<String> = tx
            .prepare_cached("SELECT alias FROM model_aliases WHERE target_model = ?1")?
            .query_map([&name], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for alias in aliases {
            follow_alias(tx, &alias, by)?;
        }
    }
    Ok(())
}

/// An alias publishes the model it leads to for as long as something runs that model.
fn follow_alias(tx: &Transaction<'_>, alias: &str, by: &By) -> Result<()> {
    let target: Option<String> = tx
        .query_row(
            "SELECT target_model FROM model_aliases WHERE alias = ?1 AND is_active = 1",
            [alias],
            |r| r.get(0),
        )
        .optional()?;
    let models = match target {
        Some(target) => store::serving(tx, &target)?,
        None => Vec::new(),
    };
    let uses = models
        .into_iter()
        .map(|model| Use {
            model,
            details: Details {
                served_as: alias.to_string(),
                ..Details::default()
            },
        })
        .collect();
    settle(
        tx,
        &format!("alias/{alias}"),
        Stage::Publication,
        uses,
        &Change::now(by),
    )?;
    Ok(())
}

// ---- Start of the server ------------------------------------------------------

/// Services and published models from before the history was kept get their entry from what the
/// program still has. A service that went away while nobody wrote it down is withdrawn.
pub(super) fn catch_up(db: &DbPool, node_id: &str) -> Result<()> {
    let mut conn = db.write().map_err(|e| anyhow::anyhow!("db write: {e}"))?;
    let tx = conn.transaction()?;
    let running = services::list_all(&tx)?;
    let mut gone: BTreeSet<String> = tx
        .prepare(
            "SELECT DISTINCT place FROM model_events WHERE node_id = ?1 AND place LIKE 'service/%'",
        )?
        .query_map([node_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for service in running
        .iter()
        .filter(|service| has_models_of_its_own(service))
    {
        let place = service_place(node_id, service.id);
        if gone.remove(&place) {
            follow_service(&tx, service.id, &By::program(node_id), false)?;
            continue;
        }
        let deployed_by: Option<String> = tx
            .query_row(
                "SELECT user_id FROM deployments WHERE target_service_id = ?1 AND status = 'success' \
                 ORDER BY id DESC LIMIT 1",
                [service.id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        settle(
            &tx,
            &place,
            Stage::Deployment,
            service_uses(&tx, service)?,
            &Change::before(
                &By::person(node_id, deployed_by.as_deref()),
                moment(&service.created_at),
            ),
        )?;
    }
    for place in gone {
        place_removed(&tx, &place, &By::program(node_id))?;
    }
    let published: Vec<String> = tx
        .prepare("SELECT model_name FROM vision_models")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for name in published {
        let place = format!("vision/{name}");
        let Some(row) = vision(&tx, &name)? else {
            continue;
        };
        let seen: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM model_events WHERE place = ?1)",
            [&place],
            |r| r.get(0),
        )?;
        // The row travels between servers. Only the one that trained the model can say which
        // version it is, and what it writes travels as well.
        let told_elsewhere = match &row.trained_as {
            Some(id) => trained::model(id)?.is_none(),
            None => false,
        };
        if seen || told_elsewhere {
            continue;
        }
        let at = chrono::DateTime::from_timestamp(row.created_at, 0).unwrap_or_default();
        settle(
            &tx,
            &place,
            Stage::Publication,
            vec![vision_use(&tx, &name, &row)?],
            &Change::before(
                &By::program(""),
                at.to_rfc3339_opts(SecondsFormat::Micros, true),
            ),
        )?;
    }
    Ok(tx.commit()?)
}
