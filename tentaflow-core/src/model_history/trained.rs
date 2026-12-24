// =============================================================================
// File: model_history/trained.rs - models of ML Studio in the history
// Purpose: ML Studio keeps its models in a database of its own. What it knows about a
//          finished training, together with the evidence of the AI task that did it,
//          becomes the first events of the model. Whatever a crash between the two
//          databases left out is added at the next start.
// =============================================================================

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use super::{id_of, moment, now, places, store, By, Data, Details, Event, Model, Origin, Stage};
use crate::db::DbPool;
use crate::ml_studio;

/// What a trainer reports about the finished model, measured on data it did not learn from.
const QUALITY: [&str; 13] = [
    "accuracy",
    "f1_macro",
    "rmse",
    "r2",
    "eval_loss",
    "base_eval_loss",
    "map50",
    "map50_95",
    "val_acc",
    "val_macro_f1",
    "val_exact_real",
    "val_exact_synth",
    "holdout_rows",
];
/// Settings of a run that name something said elsewhere in the event, or are bookkeeping.
const NOT_PARAMETERS: [&str; 9] = [
    "kind",
    "dataset_id",
    "node_id",
    "base_model",
    "base_revision",
    "initiated_by",
    "error",
    "cancel_requested",
    "holdout_rows",
];
const PARAMETER_MAX_CHARS: usize = 2000;
/// Recordings are versions of data one by one, so a training on them can have thousands. The
/// evidence of the AI task lists them all.
const DATA_MAX: usize = 100;

/// Puts the settings of `value` under their own names, whatever they are grouped in. A value that
/// looks like a credential is left out.
pub(super) fn flatten(name: &str, value: &Value, into: &mut BTreeMap<String, Value>) {
    let text = match value {
        Value::Null => return,
        Value::Object(fields) => {
            for (name, value) in fields {
                flatten(name, value, into);
            }
            return;
        }
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let pair = format!("{name}={text}");
    if text.is_empty() || crate::code_studio::redact::redact_text(&pair) != pair {
        return;
    }
    let kept = if text.chars().count() > PARAMETER_MAX_CHARS {
        Value::String(text.chars().take(PARAMETER_MAX_CHARS).collect())
    } else {
        value.clone()
    };
    into.insert(name.to_string(), kept);
}

/// A model row of ML Studio with its project and the run that made it.
struct Source {
    id: String,
    project_id: String,
    project: String,
    org_id: String,
    name: String,
    framework: String,
    base_model: String,
    metrics: Value,
    created_at: String,
    run_id: Option<String>,
    config: Value,
}

fn sources(condition: &str, values: impl rusqlite::Params) -> Result<Vec<Source>> {
    let pool = ml_studio::db::pool()?;
    let conn = pool.read().map_err(|e| anyhow::anyhow!("db read: {e}"))?;
    let json = |text: Option<String>| {
        text.and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null)
    };
    // A fine-tuning is linked only from the run to the model, everything else from both sides.
    let mut statement = conn.prepare_cached(&format!(
        "SELECT m.model_id, p.project_id, p.name, p.org_id, m.name, m.framework, m.base_model, \
                m.metrics_json, m.created_at, r.run_id, r.config_json \
         FROM models m JOIN projects p ON p.project_id = m.project_id \
         LEFT JOIN training_runs r ON r.run_id = COALESCE(m.training_run_id, \
             (SELECT run_id FROM training_runs WHERE model_id = m.model_id LIMIT 1)) \
         WHERE {condition} ORDER BY m.created_at, m.rowid"
    ))?;
    let rows = statement
        .query_map(values, |r| {
            Ok(Source {
                id: r.get(0)?,
                project_id: r.get(1)?,
                project: r.get(2)?,
                org_id: r.get(3)?,
                name: r.get(4)?,
                framework: r.get(5)?,
                base_model: r.get(6)?,
                metrics: json(r.get(7)?),
                created_at: r.get(8)?,
                run_id: r.get(9)?,
                config: json(r.get(10)?),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn source(model_id: &str) -> Result<Option<Source>> {
    Ok(sources("m.model_id = ?1", [model_id])?.pop())
}

impl Source {
    /// A project may teach several things from the same data: what is in a picture, and which
    /// attribute it has. Each is a model with versions of its own.
    fn model(&self) -> Model {
        let subject = ["target", "attribute"]
            .into_iter()
            .find_map(|key| self.config[key].as_str().or(self.metrics[key].as_str()))
            .filter(|subject| !subject.is_empty());
        let kind = match (self.config["kind"].as_str(), self.config["target"].as_str()) {
            (Some(kind), _) => kind,
            (None, Some(_)) => "table",
            (None, None) => &self.framework,
        };
        Model {
            org_id: self.org_id.clone(),
            id: id_of(&["mlstudio", &self.project_id, kind, subject.unwrap_or("")]),
            name: match subject {
                Some(subject) => format!("{} · {subject}", self.project),
                None => self.project.clone(),
            },
            origin: Origin::Trained,
            version: self.id.clone(),
        }
    }

    fn algorithm(&self) -> String {
        match self.base_model.as_str() {
            "" => self.name.clone(),
            base => base.to_string(),
        }
    }

    fn parameters(&self) -> BTreeMap<String, Value> {
        let mut parameters = BTreeMap::new();
        if let Value::Object(settings) = &self.config {
            for (name, value) in settings {
                if !NOT_PARAMETERS.contains(&name.as_str()) {
                    flatten(name, value, &mut parameters);
                }
            }
        }
        parameters
    }

    fn quality(&self) -> BTreeMap<String, f64> {
        QUALITY
            .into_iter()
            .filter_map(|name| {
                let value = self.metrics[name].as_f64().or(self.config[name].as_f64())?;
                Some((name.to_string(), value))
            })
            .collect()
    }

    /// Weights somebody else made are taught further, and that is tuning.
    fn stage(&self) -> Stage {
        match self.framework.as_str() {
            "huggingface" | "whisper-lora" => Stage::Tuning,
            _ => Stage::Training,
        }
    }
}

/// The model and the version of the register behind a model of ML Studio on this server.
pub fn model(model_id: &str) -> Result<Option<Model>> {
    Ok(source(model_id)?.map(|source| source.model()))
}

/// The name a service gives to a model trained here. Short, and fit for an address.
pub fn service_name(model_id: &str) -> String {
    format!("ft-{}", model_id.get(..8).unwrap_or(model_id))
}

/// The trained model behind a name made by `service_name`, wherever it was trained.
pub(super) fn behind_service(conn: &Connection, name: &str) -> Result<Option<Model>> {
    let Some(start) = name.strip_prefix("ft-").filter(|start| start.len() == 8) else {
        return Ok(None);
    };
    let version: Option<String> = conn
        .query_row(
            "SELECT version_id FROM model_events \
             WHERE origin = 'trained' AND substr(version_id, 1, 8) = ?1 LIMIT 1",
            [start],
            |r| r.get(0),
        )
        .optional()?;
    match version {
        Some(id) => store::version(conn, &id),
        None => Ok(None),
    }
}

/// What the evidence of the AI task says about a training.
#[derive(Default)]
struct Evidence {
    actor_id: Option<String>,
    node_id: Option<String>,
    finished_at: Option<String>,
    version: String,
    compared: Vec<String>,
    data: Vec<Data>,
    data_total: Option<usize>,
    seconds: Option<u64>,
}

fn count(stored: Option<i64>) -> Option<u64> {
    stored.and_then(|number| number.try_into().ok())
}

/// `winner` is the operation that taught the model a comparison has chosen: its version is the
/// one of the algorithm, while the leading run has only that of the trainer.
fn evidence(
    conn: &Connection,
    org_id: &str,
    task_id: &str,
    winner: Option<&str>,
) -> Result<Option<Evidence>> {
    let task = conn
        .query_row(
            "SELECT j.actor_id, j.node_id, j.finished_at, \
                    (SELECT a.model_version FROM ml_job_attempts a \
                     WHERE a.org_id = j.org_id AND a.task_id = j.task_id \
                       AND a.model_role IN ('run', 'training') \
                     ORDER BY a.operation_id IS ?3 DESC, a.started_at LIMIT 1), \
                    max(unixepoch(j.finished_at) - unixepoch(j.started_at), 0) \
             FROM ml_jobs j WHERE j.org_id = ?1 AND j.task_id = ?2",
            params![org_id, task_id, winner],
            |r| {
                Ok(Evidence {
                    actor_id: Some(r.get(0)?),
                    node_id: Some(r.get(1)?),
                    finished_at: r.get(2)?,
                    version: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    seconds: count(r.get(4)?),
                    ..Evidence::default()
                })
            },
        )
        .optional()?;
    let Some(mut task) = task else {
        return Ok(None);
    };
    // Only a comparison has a leading run beside the models it tries.
    task.compared = conn
        .prepare_cached(
            "SELECT model_id FROM ml_job_attempts \
             WHERE org_id = ?1 AND task_id = ?2 AND model_role = 'training' AND status = 'completed' \
               AND EXISTS(SELECT 1 FROM ml_job_attempts \
                          WHERE org_id = ?1 AND task_id = ?2 AND model_role = 'run') \
             ORDER BY started_at, rowid",
        )?
        .query_map(params![org_id, task_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    task.data = conn
        .prepare_cached(
            "SELECT DISTINCT i.asset_id, i.version_id, v.digest, a.name, \
                    json_extract(v.manifest, '$.rows'), v.created_at \
             FROM ml_job_inputs i \
             JOIN data_versions v ON v.org_id = i.org_id AND v.asset_id = i.asset_id \
                                 AND v.version_id = i.version_id \
             JOIN data_assets a ON a.org_id = i.org_id AND a.asset_id = i.asset_id \
             WHERE i.org_id = ?1 AND i.task_id = ?2 ORDER BY a.name, i.asset_id",
        )?
        .query_map(params![org_id, task_id], |r| {
            Ok(Data {
                asset_id: r.get(0)?,
                version_id: r.get(1)?,
                digest: r.get(2)?,
                name: r.get(3)?,
                rows: count(r.get(4)?),
                created_at: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    if task.data.len() > DATA_MAX {
        task.data_total = Some(task.data.len());
        task.data.truncate(DATA_MAX);
    }
    Ok(Some(task))
}

/// What a training says of itself, finished or not.
fn taught(source: &Source, known: &Evidence) -> Details {
    Details {
        algorithm: source.algorithm(),
        algorithm_version: known.version.clone(),
        parameters: source.parameters(),
        data: known.data.clone(),
        data_total: known.data_total,
        ..Details::default()
    }
}

/// The trainings of this server that go on now, each as the step it is about to become. They are no
/// part of the history, which tells only what has happened. A run counts as long as its evidence is
/// open: the row alone may have come with an archive.
pub fn running(conn: &Connection, org_id: &str) -> Result<Vec<Event>> {
    // Without ML Studio nothing is taught here.
    let Ok(pool) = ml_studio::db::pool() else {
        return Ok(Vec::new());
    };
    let sources: Vec<Source> = {
        let studio = pool.read().map_err(|e| anyhow::anyhow!("db read: {e}"))?;
        let mut statement = studio.prepare_cached(
            "SELECT r.run_id, p.project_id, p.name, r.config_json, r.started_at \
             FROM training_runs r JOIN projects p ON p.project_id = r.project_id \
             WHERE p.org_id = ?1 AND r.status IN ('running', 'syncing') ORDER BY r.started_at",
        )?;
        let rows = statement.query_map([org_id], |r| {
            let run: String = r.get(0)?;
            let config: Value = serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
            // The framework comes with the model. Fine-tuning is the one that does not name itself.
            let framework = match config["kind"].as_str() {
                None => "huggingface",
                Some("speech") => "whisper-lora",
                Some(_) => "",
            };
            let named = |key: &str| config[key].as_str().unwrap_or_default().to_string();
            Ok(Source {
                id: run.clone(),
                project_id: r.get(1)?,
                project: r.get(2)?,
                org_id: org_id.to_string(),
                name: named("variant"),
                framework: framework.to_string(),
                base_model: named("base_model"),
                metrics: Value::Null,
                created_at: r.get(4)?,
                run_id: Some(run),
                config,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut events = Vec::new();
    for source in sources {
        let known = evidence(conn, org_id, &source.id, None)?;
        let Some(known) = known.filter(|known| known.finished_at.is_none()) else {
            continue;
        };
        events.push(Event {
            id: source.id.clone(),
            node_id: known.node_id.clone().unwrap_or_default(),
            model: source.model(),
            stage: source.stage(),
            place: String::new(),
            at: moment(&source.created_at),
            actor_id: known.actor_id.clone(),
            details: Details {
                task_id: source.run_id.clone(),
                ..taught(&source, &known)
            },
        });
    }
    Ok(events)
}

/// The events a finished training is made of.
fn training_events(conn: &Connection, node_id: &str, source: &Source) -> Result<Vec<Event>> {
    let known = match &source.run_id {
        Some(run) => {
            let winner = source.metrics["operation_id"].as_str();
            evidence(conn, &source.org_id, run, winner)?
        }
        None => None,
    };
    let reconstructed = known.is_none();
    let task_id = source.run_id.clone().filter(|_| !reconstructed);
    let known = known.unwrap_or_default();
    let model = source.model();
    let at = known
        .finished_at
        .clone()
        .unwrap_or_else(|| moment(&source.created_at));
    let event = |stage: Stage, details: Details| Event {
        id: id_of(&[stage.as_str(), &source.id]),
        node_id: known.node_id.clone().unwrap_or_else(|| node_id.to_string()),
        model: model.clone(),
        stage,
        place: String::new(),
        at: at.clone(),
        actor_id: known.actor_id.clone(),
        details: Details {
            task_id: task_id.clone(),
            reconstructed,
            ..details
        },
    };
    let taught = Details {
        seconds: known.seconds,
        ..taught(source, &known)
    };
    let mut events = vec![event(source.stage(), taught)];
    if source.stage() == Stage::Training && known.compared.len() > 1 {
        let chosen = Details {
            algorithm: source.algorithm(),
            compared: known.compared.clone(),
            ..Details::default()
        };
        events.push(event(Stage::Tuning, chosen));
    }
    let metrics = source.quality();
    if !metrics.is_empty() {
        let measured = Details {
            metrics,
            ..Details::default()
        };
        events.push(event(Stage::Evaluation, measured));
    }
    // The reader of texts leaves its training as a file ready to run.
    if source.metrics["onnx_path"]
        .as_str()
        .is_some_and(|path| !path.is_empty())
    {
        let file = Details {
            source: "ONNX".into(),
            ..Details::default()
        };
        events.push(event(Stage::Export, file));
    }
    Ok(events)
}

fn record(db: &DbPool, events: &[Event]) -> Result<()> {
    let mut conn = db.write().map_err(|e| anyhow::anyhow!("db write: {e}"))?;
    let tx = conn.transaction()?;
    for event in events {
        store::record(&tx, event)?;
    }
    Ok(tx.commit()?)
}

fn read<T>(db: &DbPool, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let conn = db.read().map_err(|e| anyhow::anyhow!("db read: {e}"))?;
    work(&conn)
}

/// A training ended with a model. The training itself succeeded, so an error here is only
/// reported: the next start adds what is missing.
pub fn finished(db: &DbPool, run_id: &str) {
    let written = sources("r.run_id = ?1", [run_id]).and_then(|sources| {
        for source in sources {
            let events = read(db, |conn| training_events(conn, "", &source))?;
            record(db, &events)?;
        }
        Ok(())
    });
    if let Err(error) = written {
        tracing::error!(run_id, %error, "a finished training is missing from the model history");
    }
}

/// What stands in the history for the archive of a whole project.
pub const ARCHIVE: &str = "archive";

/// A project was brought from an archive with its models. Who taught them, and on what, stays with
/// the server they come from. The project is there whatever happens here.
pub fn imported(db: &DbPool, project_id: &str, by: &By) {
    let at = now();
    let written = sources("p.project_id = ?1", [project_id]).and_then(|sources| {
        let events: Vec<Event> = sources
            .into_iter()
            .map(|source| Event {
                id: id_of(&[Stage::Import.as_str(), &source.id]),
                node_id: by.node_id.clone(),
                model: source.model(),
                stage: Stage::Import,
                place: String::new(),
                at: at.clone(),
                actor_id: by.actor_id.clone(),
                details: Details {
                    algorithm: source.algorithm(),
                    parameters: source.parameters(),
                    metrics: source.quality(),
                    source: ARCHIVE.to_string(),
                    ..Details::default()
                },
            })
            .collect();
        record(db, &events)
    });
    if let Err(error) = written {
        tracing::error!(project_id, %error, "imported models are missing from the model history");
    }
}

/// A project was written to an archive with the models it has.
pub fn archived(db: &DbPool, project_id: &str, by: &By) {
    match sources("p.project_id = ?1", [project_id]) {
        Ok(sources) => {
            let ids: Vec<String> = sources.into_iter().map(|source| source.id).collect();
            exported(db, &ids, ARCHIVE, by);
        }
        Err(error) => {
            tracing::error!(project_id, %error, "an export is missing from the model history")
        }
    }
}

/// Models of ML Studio were written to a file. `format` is what the file is. The file is there
/// whatever happens here, so an error is only reported.
pub fn exported(db: &DbPool, model_ids: &[String], format: &str, by: &By) {
    let at = now();
    let event = |id: &String| -> Result<Option<Event>> {
        Ok(source(id)?.map(|source| Event {
            id: id_of(&[Stage::Export.as_str(), id, format, &at]),
            node_id: by.node_id.clone(),
            model: source.model(),
            stage: Stage::Export,
            place: String::new(),
            at: at.clone(),
            actor_id: by.actor_id.clone(),
            details: Details {
                source: format.to_string(),
                ..Details::default()
            },
        }))
    };
    let written = model_ids
        .iter()
        .filter_map(|id| event(id).transpose())
        .collect::<Result<Vec<_>>>()
        .and_then(|events| record(db, &events));
    if let Err(error) = written {
        tracing::error!(?model_ids, %error, "an export is missing from the model history");
    }
}

/// Adds what the history does not say yet about the models of this server. Once at every start.
pub fn catch_up(db: &DbPool, node_id: &str) -> Result<()> {
    for source in sources("1", [])? {
        let events = read(db, |conn| {
            if store::knows(conn, &source.model())? {
                return Ok(Vec::new());
            }
            training_events(conn, node_id, &source)
        })?;
        record(db, &events)?;
    }
    places::catch_up(db, node_id)
}
