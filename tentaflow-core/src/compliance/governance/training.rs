// ============ File: training.rs - Bind a reviewed training copy to the exact source, detector, output and recipient. ============

pub(crate) mod voice;

use super::{
    catalog::{self, Source},
    commit, digest,
    discovery::Document,
    exports, id,
    jobs::{Lineage, Trace},
    json, now, policy, required, Actor, Error, Result,
};
use crate::compliance::privacy::{detector_version, inspection::inspect, records::release};
use crate::db::DbPool;
use crate::dispatch::{
    ml_studio::{require_project_editor, require_write},
    HandlerContext,
};
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};
use crate::ml_studio::{self, models::Dataset, repository, train_llm::Origin};
use rusqlite::{params, Connection, OptionalExtension};
use tentaflow_protocol::compliance::{DataAction, DataResult, ModelPin, ReleaseProfile, TaskInput};

fn editor(ctx: &HandlerContext, dataset: &str) -> Result<Dataset> {
    let scope = require_write(ctx).map_err(|_| Error::Denied)?;
    let source = repository::get_dataset(&scope.user_id, dataset)?.ok_or(Error::Missing)?;
    project_editor(ctx, &source.project_id)?;
    Ok(source)
}

fn project_editor(ctx: &HandlerContext, project_id: &str) -> Result<()> {
    let scope = require_write(ctx).map_err(|_| Error::Denied)?;
    let project = repository::get_project(&scope.user_id, project_id)?.ok_or(Error::Denied)?;
    if project.project.org_id != scope.org_id {
        return Err(Error::Denied);
    }
    require_project_editor(&scope.user_id, project_id).map_err(|_| Error::Denied)?;
    let conn = ctx.state.db.read().map_err(|_| Error::Unavailable)?;
    Actor::load(&conn, scope, &ctx.state.local_node_id)?;
    Ok(())
}

pub(crate) fn register(
    db: &DbPool,
    node: &str,
    org: &str,
    dataset: &Dataset,
    bytes: &[u8],
) -> Result<TaskInput> {
    register_digest(
        db,
        node,
        org,
        dataset,
        bytes.len(),
        &source_hash(&dataset.kind, bytes)?,
    )
}

pub(super) fn register_digest(
    db: &DbPool,
    node: &str,
    org: &str,
    dataset: &Dataset,
    len: usize,
    hash: &str,
) -> Result<TaskInput> {
    catalog::register(
        db,
        org,
        Source {
            kind: "ml_dataset",
            namespace: &dataset.project_id,
            native_id: &dataset.dataset_id,
            name: &dataset.name,
            owner: None,
            digest: hash,
            source_version: hash,
            manifest: &serde_json::json!({"node":node,"format":dataset.kind,"rows":dataset.row_count,"bytes":len}),
        },
    )
}

/// The profiles a dataset may be copied for. An approved copy without a profile of its own
/// answers with the one it was made under, whose `scope` names its source.
fn options(db: &DbPool, node: &str, org: &str, user: &str, source: &Dataset) -> Result<DataResult> {
    let mut releases = profiles(db, org, source)?;
    if releases.is_empty() {
        releases.extend(approved_under(db, node, org, user, source)?);
    }
    Ok(DataResult::TrainingTargets { releases })
}

fn profiles(db: &DbPool, org: &str, source: &Dataset) -> Result<Vec<ReleaseProfile>> {
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    let mut statement = conn.prepare(
        "SELECT profile FROM compliance_releases WHERE org_id=?1
        AND destination='training' AND scope=?2 ORDER BY target",
    )?;
    let releases = statement
        .query_map(params![org, source.dataset_id], |r| r.get::<_, String>(0))?
        .map(|r| Ok(serde_json::from_str::<ReleaseProfile>(&r?)?))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|rule| {
            rule.enabled
                && rule.format == source.kind
                && matches!(rule.format.as_str(), "csv" | "jsonl")
        })
        .collect();
    Ok(releases)
}

/// Nothing for a dataset that is no copy, and a refusal for a copy no training would take any more.
fn approved_under(
    db: &DbPool,
    node: &str,
    org: &str,
    user: &str,
    dataset: &Dataset,
) -> Result<Option<ReleaseProfile>> {
    let Some((source, target)) = released_from(&dataset.dataset_id)? else {
        return Ok(None);
    };
    let bytes = repository::get_dataset_raw(user, &dataset.dataset_id)?;
    let actual = digest(&bytes);
    let (_, profile) = verified_copy(db, org, &dataset.dataset_id, &target, &actual)
        .and_then(|_| {
            let conn = db.read().map_err(|_| Error::Unavailable)?;
            rule(&conn, org, &source, &target)
        })
        .map_err(withdrawn)?;
    let copy = register_digest(db, node, org, dataset, bytes.len(), &actual)?;
    cleared(db, org, &copy)?;
    Ok(Some(profile))
}

/// The source of an approved copy and whom it was approved for. `None` for any other dataset.
fn released_from(dataset: &str) -> Result<Option<(String, String)>> {
    let pool = ml_studio::db::pool()?;
    let conn = pool.read().map_err(|_| Error::Unavailable)?;
    Ok(conn
        .query_row(
            "SELECT source_id,target FROM dataset_releases WHERE dataset_id=?1",
            [dataset],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Whoever withdraws a profile withdraws the approval of every copy made under it.
fn withdrawn(error: Error) -> Error {
    match error {
        Error::Denied => Error::Review("training_review_expired"),
        error => error,
    }
}

/// An approved copy promises content without personal data, and it was approved before anything
/// had read it whole. A trainer gets it only once exactly this version is assessed as free of
/// them: by a complete check, or by a person entitled to rule them out. The assessment of its
/// source says nothing about it.
fn cleared(db: &DbPool, org: &str, copy: &TaskInput) -> Result<()> {
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    let status: Option<String> = conn
        .query_row(
            "SELECT status FROM data_assessments
             WHERE org_id=?1 AND asset_id=?2 AND version_id=?3 AND assessment_id=?4",
            params![org, copy.asset_id, copy.version_id, copy.assessment_id],
            |r| r.get(0),
        )
        .optional()?;
    Err(Error::Review(match status.as_deref() {
        Some("not_detected" | "excluded") => return Ok(()),
        None => "training_copy_unchecked",
        Some("detected") => "training_copy_detected",
        Some("confirmed") => "training_copy_confirmed",
        Some(_) => "training_copy_undecided",
    }))
}

/// After a training was admitted to an approved copy, the copy may be found to hold personal data,
/// or its approval may be withdrawn. The training goes on, and what it made is kept, only while
/// neither has happened. A profile that was only edited counts for new trainings. Any other dataset
/// is a matter of the policy the training began under.
pub(crate) fn still_cleared(db: &DbPool, run: &str) -> Result<()> {
    let inputs = {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        // A dataset is the only input of its training. Asked every few seconds of a long one, and
        // the ordinal keeps it on the key of the task: without it the planner prefers an index that
        // reads every input of the organization.
        let mut statement = conn.prepare(
            "SELECT DISTINCT i.org_id,i.asset_id,i.version_id,a.native_id FROM organizations o
             CROSS JOIN ml_job_inputs i ON i.org_id=o.org_id AND i.task_id=?1 AND i.ordinal=0
             JOIN data_assets a ON a.org_id=i.org_id AND a.asset_id=i.asset_id
             WHERE a.kind='ml_dataset'",
        )?;
        let rows = statement.query_map([run], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (org, asset, version, dataset) in inputs {
        if let Some((source, target)) = released_from(&dataset)? {
            let copy = {
                let conn = db.read().map_err(|_| Error::Unavailable)?;
                rule(&conn, &org, &source, &target).map_err(withdrawn)?;
                catalog::input(&conn, &org, &asset, &version, "")?
            };
            cleared(db, &org, &copy)?;
        }
    }
    Ok(())
}

fn rule(conn: &Connection, org: &str, source: &str, target: &str) -> Result<(i64, ReleaseProfile)> {
    policy::release(conn, org, "training", source, target)?.ok_or(Error::Denied)
}

fn profile(data: &str, format: &str) -> Result<(u64, u32, String)> {
    match format {
        "csv" => {
            let schema = ml_studio::profile::profile_table(data.as_bytes(), "training.csv")?;
            Ok((schema.row_count, schema.column_count, json(&schema)?))
        }
        "jsonl" => {
            let mut rows = 0u64;
            let mut fields = std::collections::BTreeSet::<String>::new();
            for record in data.lines().filter(|v| !v.trim().is_empty()) {
                let row: serde_json::Value = serde_json::from_str(record)?;
                fields.extend(
                    row.as_object()
                        .ok_or(Error::Invalid("JSONL row"))?
                        .keys()
                        .cloned(),
                );
                rows += 1;
            }
            Ok((
                rows,
                fields.len() as u32,
                json(&serde_json::json!({"format":"jsonl","record_count":rows,"fields":fields}))?,
            ))
        }
        _ => Err(Error::Review("unsupported_training_format")),
    }
}

fn preview_identity(dataset: &str, target: &str, revision: i64) -> Result<String> {
    Ok(format!(
        "training/{}",
        digest(json(&(dataset, target, revision))?.as_bytes())
    ))
}

pub(crate) fn execute(ctx: &HandlerContext, action: DataAction) -> Result<DataResult> {
    let scope = require_write(ctx).map_err(|_| Error::Denied)?;
    let db = &ctx.state.db;
    let node = &ctx.state.local_node_id;
    let user = &scope.user_id;
    let org = &scope.org_id;
    let (source_id, target, approval) = match action {
        DataAction::TrainingTargets { dataset_id } => {
            return options(db, node, org, user, &editor(ctx, &dataset_id)?)
        }
        DataAction::TrainingPage {
            dataset_id,
            target,
            policy_revision,
            ticket,
        } => {
            editor(ctx, &dataset_id)?;
            let conn = db.read().map_err(|_| Error::Unavailable)?;
            let actor = Actor::load(&conn, scope, node)?;
            if rule(&conn, org, &dataset_id, &target)?.0 != policy_revision {
                return Err(Error::Conflict);
            }
            let identity = preview_identity(&dataset_id, &target, policy_revision)?;
            return exports::preview_page(db, &actor, &identity, &ticket);
        }
        DataAction::PrepareTraining {
            dataset_id,
            target,
            approval,
        } => (dataset_id, target, approval),
        _ => return Err(Error::Invalid("training action")),
    };
    let source = editor(ctx, &source_id)?;
    let (revision, rule_value) = {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        rule(&conn, org, &source_id, &target)?
    };
    if rule_value.format != source.kind || !matches!(source.kind.as_str(), "csv" | "jsonl") {
        return Err(Error::Review("unsupported_training_format"));
    }
    let pool = ml_studio::db::pool()?;
    {
        let conn = pool.read().map_err(|_| Error::Unavailable)?;
        let size: i64 = conn.query_row(
            "SELECT COALESCE(length(raw_data),0) FROM datasets WHERE dataset_id=?1",
            [&source_id],
            |r| r.get(0),
        )?;
        if !(1..=16 * 1024 * 1024).contains(&size) {
            return Err(Error::Review("training_size"));
        }
    }
    let bytes = repository::get_dataset_raw(user, &source_id)?;
    let raw = std::str::from_utf8(&bytes).map_err(|_| Error::Review("binary_record"))?;
    let source_digest = digest(&bytes);
    let input = register(db, node, org, &source, &bytes)?;
    let line = Lineage {
        session: Some(source_id.clone()),
        ..Default::default()
    };
    let trace = Trace::resolve(
        db,
        node,
        Some(org),
        &FlowActor::user(user),
        FlowOrigin::Dashboard,
        &line,
    )?;
    let ((output, counts), _) = inspect(
        db,
        &trace,
        None,
        "training.anonymize",
        std::slice::from_ref(&input),
        |batch| {
            let text = release(batch, &rule_value, raw)?;
            Ok((text, batch.counts.clone().into_iter().collect::<Vec<_>>()))
        },
    )?;
    let (rows, columns, profile_json) = profile(&output, &source.kind)?;
    if rows != source.row_count || rows == 0 {
        return Err(Error::Review("training_row_count"));
    }
    let output_digest = digest(output.as_bytes());
    let rule_digest = digest(json(&rule_value)?.as_bytes());
    let fingerprint = digest(
        json(&(
            org,
            user,
            &source.project_id,
            &source_id,
            &source_digest,
            &output_digest,
            &rule_digest,
            revision,
            detector_version(),
        ))?
        .as_bytes(),
    );
    let refreshed = editor(ctx, &source_id)?;
    if refreshed.project_id != source.project_id || refreshed.kind != source.kind {
        return Err(Error::Conflict);
    }
    let Some(approval) = approval else {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        if rule(&conn, org, &source_id, &target)?.0 != revision {
            return Err(Error::Conflict);
        }
        return Ok(DataResult::TrainingReview {
            fingerprint,
            task_id: trace.task_id,
            records: rows,
            changed: counts.iter().map(|(_, n)| n).sum(),
            counts,
            ticket: exports::preview(
                db,
                &Actor::load(&conn, scope, node)?,
                &preview_identity(&source_id, &target, revision)?,
                &output,
            )?,

            output_digest,
            version_id: input.version_id,
            policy_revision: revision,
        });
    };
    required(&approval.justification, 2048, "training review")?;
    if approval.fingerprint != fingerprint {
        return Err(Error::Conflict);
    }
    let output_id = id();
    // The copy is told apart by its moment: the source's own name may hold personal data.
    let name = format!(
        "Zbiór treningowy · {}.{}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        source.kind
    );
    // Keep lineage out of the training bytes and serialize the decision with policy edits.
    let (saved, copy) = commit(db, |tx| {
        Actor::load(tx, scope, node)?;
        if rule(tx, org, &source_id, &target)? != (revision, rule_value) {
            return Err(Error::Conflict);
        }
        let mut conn = pool.write().map_err(|_| Error::Unavailable)?;
        let local = conn.transaction()?;
        let valid:bool=local.query_row("SELECT EXISTS(SELECT 1 FROM datasets d
             JOIN projects p ON d.project_id=p.project_id
             JOIN project_members m ON m.project_id=p.project_id
             WHERE p.org_id=?1 AND m.user_id=?2 AND m.status='active' AND m.role IN ('owner','editor')
             AND d.dataset_id=?3 AND d.project_id=?4 AND d.kind=?5 AND d.raw_data=?6)",
            params![org,user,source_id,source.project_id,source.kind,bytes],|r|r.get(0))?;
        if !valid {
            return Err(Error::Conflict);
        }
        let prior = local
            .query_row(
                "SELECT dataset_id FROM dataset_releases WHERE fingerprint=?1",
                [&fingerprint],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        let result = prior.as_deref().unwrap_or(&output_id);
        if prior.is_none() {
            local.execute("INSERT INTO datasets(dataset_id,project_id,name,kind,row_count,column_count,profile_json,raw_data)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![result,source.project_id,name,source.kind,i64::try_from(rows).map_err(|_|Error::Invalid("row count"))?,columns,profile_json,output.as_bytes()])?;
            local.execute("INSERT INTO dataset_releases(dataset_id,org_id,source_id,source_digest,target,policy_revision,
                profile_digest,output_digest,detector,task_id,approved_by,justification,approved_at,fingerprint)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![result,org,source_id,source_digest,target,revision,rule_digest,output_digest,detector_version(),
                    trace.task_id,user,approval.justification,now(),fingerprint])?;
        }
        let stored_name: String = local.query_row(
            "SELECT name FROM datasets WHERE dataset_id=?1",
            [result],
            |r| r.get(0),
        )?;
        let copy = catalog::register_in(
            tx,
            org,
            Source {
                kind: "ml_dataset",
                namespace: &source.project_id,
                native_id: result,
                name: &stored_name,
                owner: None,
                digest: &output_digest,
                source_version: &output_digest,
                manifest: &serde_json::json!({"node":node,"format":source.kind,"rows":rows,"bytes":output.len(),"source_asset":input.asset_id,
            "source_version":input.version_id,"policy_revision":revision,"target":target,"detector":detector_version()}),
            },
        )?;
        local.commit()?;
        let saved = DataResult::Saved {
            id: result.to_owned(),
            revision,
        };
        Ok((saved, copy))
    })?;
    // The catalogue would read the copy on its next sweep, after a training that starts at once.
    let assessed = Document {
        db,
        node,
        org,
        origin: FlowOrigin::Dashboard,
        actor: &FlowActor::system_component("catalog.ml_studio"),
        input: &copy,
        mime: if source.kind == "csv" {
            "text/csv"
        } else {
            "application/x-ndjson"
        },
        retry: false,
    }
    .classify(|| Ok(output.into_bytes()));
    // The approval stands without it: the copy stays undetermined until the sweep reads it.
    if let Err(error) = assessed {
        tracing::warn!(%error, "classification of the training copy deferred");
    }
    Ok(saved)
}

use super::jobs::{self, Attempt, Evidence};

fn verified_copy(
    db: &DbPool,
    org: &str,
    dataset: &str,
    engine: &str,
    actual: &str,
) -> Result<bool> {
    let pool = ml_studio::db::pool()?;
    let release_record = {
        let conn = pool.read().map_err(|_| Error::Unavailable)?;
        conn.query_row(
            "SELECT r.source_id,r.source_digest,r.target,r.policy_revision,r.profile_digest,
            r.output_digest,r.detector,d.raw_data,r.org_id FROM dataset_releases r
            LEFT JOIN datasets d ON d.dataset_id=r.source_id WHERE r.dataset_id=?1",
            params![dataset],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<Vec<u8>>>(7)?,
                    r.get::<_, String>(8)?,
                ))
            },
        )
        .optional()?
    };
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    let Some((source, hash, target, revision, expected, output, model, bytes, tenant)) =
        release_record
    else {
        // A protected source cannot be selected in place of its approved copy.
        if policy::release(&conn, org, "training", dataset, engine)?.is_some() {
            return Err(Error::Review("use_training_copy"));
        }
        return Ok(false);
    };
    if tenant != org || engine != target {
        return Err(Error::Denied);
    }
    let (version, current) = rule(&conn, org, &source, &target)?;
    if revision != version
        || digest(json(&current)?.as_bytes()) != expected
        || detector_version() != model
        || output != actual
        || bytes.as_deref().map(digest).as_deref() != Some(&hash)
    {
        return Err(Error::Review("training_review_expired"));
    }
    Ok(true)
}

fn source_hash(kind: &str, bytes: &[u8]) -> Result<String> {
    if kind == "coco_path" {
        let path = std::str::from_utf8(bytes)
            .map_err(|_| Error::Invalid("dataset location"))?
            .trim();
        if path.is_empty() {
            return Err(Error::Invalid("dataset location"));
        }
        return Ok(ml_studio::train_recognition::coco_content_hash(
            std::path::Path::new(path),
        )?);
    }
    Ok(digest(bytes))
}

/// The release a service runs, before the digest of the sources it was deployed from.
pub(crate) fn service_version(release: &str, digest: &str) -> String {
    format!("{release}, service sha256:{digest}")
}

/// The version approved for a model on the service of one node. A fine-tuning can be held only to
/// a commit: a digest or a name given by a provider does not say which weights to load.
fn approved_version(
    conn: &Connection,
    org: &str,
    node: &str,
    engine: &str,
    model: &str,
) -> Result<Option<ModelPin>> {
    let mut pin = policy::pin(conn, org, &format!("mlstudio/{node}/{engine}"), model)?;
    if matches!(engine, "llm" | voice::ENGINE) {
        pin = pin.filter(|pin| pin.source == "revision");
        if let Some(pin) = &mut pin {
            pin.model_version.make_ascii_lowercase();
        }
    }
    Ok(pin)
}

pub(crate) struct Training {
    pub id: String,
    /// What a fine-tuning was approved with. The trainer has to confirm exactly this.
    pub origin: Option<Origin>,
    db: DbPool,
    trace: Trace,
    /// The training itself: the call of an outside trainer, or the run that leads every model a
    /// comparison tries and is no call of its own.
    run: Evidence,
    teacher: Option<Evidence>,
    attempts: Vec<Attempt>,
    pending: bool,
}

/// One model of a comparison, recorded as an operation of its own before it learns.
pub(crate) struct Fit {
    pub operation: String,
    guard: Attempt,
}

impl Fit {
    pub(crate) fn end(self, status: &str) -> Result<()> {
        self.guard.finish(status)
    }
}

impl Training {
    /// `model` is what the version of an outside trainer is approved under, `reported` the
    /// release its service named before the task began.
    pub(crate) fn begin(
        ctx: &HandlerContext,
        project: &str,
        dataset: &Dataset,
        bytes: &[u8],
        engine: &str,
        model: &str,
        teacher: Option<&str>,
        remote: Option<&str>,
        reported: Option<&str>,
    ) -> Result<Self> {
        let scope = require_write(ctx).map_err(|_| Error::Denied)?;
        let db = &ctx.state.db;
        let node = ctx.state.local_node_id.as_ref();
        let org = &scope.org_id;
        if project != dataset.project_id || editor(ctx, &dataset.dataset_id)?.project_id != project
        {
            return Err(Error::Denied);
        }
        let pin = source_hash(&dataset.kind, bytes)?;
        let approved = verified_copy(db, org, &dataset.dataset_id, engine, &pin)?;
        let input = register_digest(db, node, org, dataset, bytes.len(), &pin)?;
        if approved {
            // The evidence below names this very assessment.
            cleared(db, org, &input)?;
        }
        let inputs = vec![input];
        Self::open(
            ctx, inputs, approved, engine, model, None, teacher, remote, reported,
        )
    }

    /// Records the training on its pinned inputs before any of them is handed over. `measured` is
    /// the commit this node itself found the weights of `model` at, used where none is approved.
    fn open(
        ctx: &HandlerContext,
        inputs: Vec<TaskInput>,
        approved: bool,
        engine: &str,
        model: &str,
        measured: Option<&str>,
        teacher: Option<&str>,
        remote: Option<&str>,
        reported: Option<&str>,
    ) -> Result<Self> {
        let scope = require_write(ctx).map_err(|_| Error::Denied)?;
        let db = &ctx.state.db;
        let node = ctx.state.local_node_id.as_ref();
        let org = &scope.org_id;
        let target = remote.unwrap_or(node);
        let line = Lineage::default();
        let trace = Trace::resolve(
            db,
            node,
            Some(org),
            &FlowActor::user(&scope.user_id),
            FlowOrigin::Dashboard,
            &line,
        )?;
        let mut guards = Vec::new();
        let mut models = Vec::new();
        let operation = id();
        // These compare models of their own, and each of those is recorded by itself.
        let compares = matches!(engine, "rust" | "autogluon");
        let lead = if compares { "run" } else { "training" };
        let plan = std::iter::once((lead, model)).chain(teacher.map(|m| ("teacher", m)));
        for (role, name) in plan {
            let (mode, binding) = {
                let conn = db.read().map_err(|_| Error::Unavailable)?;
                (
                    policy::current(&conn, org)?.0,
                    approved_version(&conn, org, target, engine, name)?,
                )
            };
            let (version, source) = if engine == "rust" {
                (
                    digest(include_bytes!("../../ml_studio/train_tabular.rs")),
                    "trainer_sha256".into(),
                )
            } else if let Some(binding) = binding {
                // A digest proves which service ran but does not say which release that is.
                let version = match reported.filter(|_| binding.source == "sha256") {
                    Some(release) => service_version(release, &binding.model_version),
                    None => binding.model_version,
                };
                (version, binding.source)
            } else if let Some(commit) = measured {
                (commit.to_owned(), "revision".into())
            } else {
                ("unresolved".into(), "unresolved".into())
            };
            let evidence = Evidence {
                operation_id: if role == "teacher" {
                    id()
                } else {
                    operation.clone()
                },
                parent_operation: (role == "teacher").then(|| operation.clone()),
                kind: format!("training.{engine}"),
                model: if compares {
                    String::new()
                } else {
                    name.to_owned()
                },
                version,
                version_source: source,
                role: role.to_owned(),
                node: target.into(),
                inputs: inputs.clone(),
                // A trainer looks for nothing itself, so it adds no doubt of its own: the pinned
                // input's assessment decides, and an input without one stays undetermined.
                personal: "no".into(),
            };
            let guard = Attempt::begin(db, &trace, evidence.clone())?;
            if (remote.is_some() && (mode != "protected" || !approved))
                || ((mode == "strict" || teacher.is_some()) && !approved)
            {
                guard.finish("rejected")?;
                return Err(Error::Review("approved_training_copy_required"));
            }
            guards.push(guard);
            models.push(evidence);
        }
        let mut models = models.into_iter();
        Ok(Self {
            id: trace.task_id.clone(),
            origin: None,
            db: db.clone(),
            trace,
            run: models.next().ok_or(Error::Invalid("training model"))?,
            teacher: models.next(),
            attempts: guards,
            pending: false,
        })
    }

    /// The version the engine is recorded under, with the kind of its proof.
    pub(crate) fn version(&self) -> (&str, &str) {
        (&self.run.version, &self.run.version_source)
    }

    /// Records one model of the comparison. It may learn only after this, and each one asks anew
    /// whether the approved copy is still clear.
    pub(crate) fn admit(&self, model: &str, version: String) -> Result<Fit> {
        still_cleared(&self.db, &self.id)?;
        let operation = id();
        let guard = Attempt::begin(
            &self.db,
            &self.trace,
            Evidence {
                operation_id: operation.clone(),
                parent_operation: Some(self.run.operation_id.clone()),
                model: model.to_owned(),
                role: "training".into(),
                version,
                ..self.run.clone()
            },
        )?;
        Ok(Fit { operation, guard })
    }

    /// Runs one model of a native comparison. The outer result speaks of the record, the inner
    /// one of the model.
    pub(crate) fn fit<T>(
        &self,
        model: &str,
        algorithm: &str,
        work: impl FnOnce() -> anyhow::Result<T>,
    ) -> Result<(String, anyhow::Result<T>)> {
        let version = format!("{algorithm}, trainer sha256:{}", self.run.version);
        let fit = self.admit(model, version)?;
        let operation = fit.operation.clone();
        let outcome = work();
        fit.end(if outcome.is_ok() {
            "completed"
        } else {
            "failed"
        })?;
        Ok((operation, outcome))
    }

    pub(crate) async fn launch(
        ctx: &HandlerContext,
        project: &str,
        dataset_id: &str,
        config: &str,
        engine: &str,
        model: &str,
        teacher: Option<&str>,
        remote: Option<&str>,
    ) -> Result<Self> {
        let ctx = ctx.clone();
        let (project, dataset, config, engine, model, teacher, remote) = (
            project.to_owned(),
            dataset_id.to_owned(),
            config.to_owned(),
            engine.to_owned(),
            model.to_owned(),
            teacher.map(str::to_owned),
            remote.map(str::to_owned),
        );
        tokio::task::spawn_blocking(move || {
            Self::start(
                &ctx,
                &project,
                &dataset,
                &config,
                &engine,
                &model,
                teacher.as_deref(),
                remote.as_deref(),
            )
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }

    fn start(
        ctx: &HandlerContext,
        project: &str,
        dataset_id: &str,
        config: &str,
        engine: &str,
        model: &str,
        teacher: Option<&str>,
        remote: Option<&str>,
    ) -> Result<Self> {
        let scope = require_write(ctx).map_err(|_| Error::Denied)?;
        let dataset = editor(ctx, dataset_id)?;
        let bytes = repository::get_dataset_raw(&scope.user_id, dataset_id)?;
        let mut training = Self::begin(
            ctx, project, &dataset, &bytes, engine, model, teacher, remote, None,
        )?;
        let mut config: serde_json::Value = serde_json::from_str(config)?;
        if engine == "llm" {
            let teacher = training.teacher.as_ref();
            let origin = Origin {
                dataset_sha256: digest(&bytes),
                base_model: training.run.model.clone(),
                base_revision: training.run.version.clone(),
                teacher_model: teacher.map(|teacher| teacher.model.clone()),
                teacher_revision: teacher.map(|teacher| teacher.version.clone()),
            };
            // The run keeps it as well: an answer that comes after a restart is held to it too.
            if let (Some(config), serde_json::Value::Object(origin)) =
                (config.as_object_mut(), serde_json::to_value(&origin)?)
            {
                config.extend(origin);
            }
            training.origin = Some(origin);
        }
        repository::create_training_run(&training.id, project, &json(&config)?, dataset_id)?;
        training.pending = true;
        Ok(training)
    }

    /// This node's own share of a fine-tuning led by another one. It loads the same models itself,
    /// so they need a version approved here as well, and only the very same one.
    pub(crate) fn join(mut self) -> Result<Self> {
        let node = self.trace.node.clone();
        for lead in std::iter::once(self.run.clone()).chain(self.teacher.clone()) {
            let pin = {
                let conn = self.db.read().map_err(|_| Error::Unavailable)?;
                approved_version(&conn, &self.trace.org, &node, "llm", &lead.model)?
            };
            let (version, version_source) = match pin {
                Some(pin) => (pin.model_version, pin.source),
                None => ("unresolved".into(), "unresolved".into()),
            };
            let same = version == lead.version;
            let guard = Attempt::begin(
                &self.db,
                &self.trace,
                Evidence {
                    operation_id: id(),
                    parent_operation: Some(lead.operation_id.clone()),
                    version,
                    version_source,
                    node: node.clone(),
                    ..lead
                },
            );
            match guard {
                Ok(guard) => self.attempts.push(guard),
                Err(Error::Review(rule)) => return Err(self.refuse(rule)),
                Err(error) => return Err(error),
            }
            if !same {
                return Err(self.refuse("model_version_conflict"));
            }
        }
        Ok(self)
    }

    pub(crate) fn scheduled(mut self) {
        self.pending = false;
        for guard in self.attempts.drain(..) {
            guard.hand_to_trainer()
        }
    }

    pub(crate) fn complete(self) -> Result<()> {
        self.close("completed")
    }

    /// The trainer has the data and stopped answering: neither success nor failure is known.
    pub(crate) fn lose(self) -> Result<()> {
        self.close("unknown")
    }

    /// Stopped before any data was handed over. The refusal is the recorded outcome.
    pub(crate) fn refuse(self, rule: &'static str) -> Error {
        let run = self.pending.then(|| self.id.clone());
        let error = self.close("rejected").err().unwrap_or(Error::Review(rule));
        if let Some(run) = run {
            if repository::set_training_run_error(&run, &error.to_string()).is_err() {
                tracing::error!("failed to store why a training run was refused");
            }
        }
        error
    }

    fn close(mut self, status: &str) -> Result<()> {
        for guard in self.attempts.drain(..) {
            guard.finish(status)?;
        }
        Ok(())
    }
}

impl Drop for Training {
    fn drop(&mut self) {
        for guard in self.attempts.drain(..) {
            if guard.finish("failed").is_err() {
                tracing::error!("failed to account for training error");
            }
        }
        if self.pending && repository::update_training_run_status(&self.id, "failed").is_err() {
            tracing::error!("failed to close unscheduled training run");
        }
    }
}

pub(crate) fn finish(db: &DbPool, task: &str, status: &str) -> Result<()> {
    jobs::training_outcome(db, task, status)
}

/// Whether the outcome of a training is still to be recorded.
pub(crate) fn is_open(db: &DbPool, task: &str) -> Result<bool> {
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM organizations o CROSS JOIN ml_job_attempts a
           ON a.org_id=o.org_id AND a.task_id=?1 WHERE a.status IN ('prepared','running'))",
        [task],
        |r| r.get(0),
    )?)
}

/// The trainer took the job and nobody can say how it ended. Comes before the row of the run is
/// closed, which would record a failure.
pub(crate) fn lost(task: &str) {
    let closed = crate::db::global_pool()
        .ok_or(Error::Unavailable)
        .and_then(|db| finish(&db, task, "unknown"));
    if closed.is_err() {
        tracing::error!("failed to account for a lost training");
    }
}

/// Re-read and compare at the worker boundary. A detached job must not follow later data edits.
pub(crate) fn checked_bytes(user: &str, dataset: &str, run: &str) -> Result<Vec<u8>> {
    let db = crate::db::global_pool().ok_or(Error::Unavailable)?;
    pinned_bytes(&db, user, dataset, run)
}

fn pinned_bytes(db: &DbPool, user: &str, dataset: &str, run: &str) -> Result<Vec<u8>> {
    let (org, expected, engine) = {
        let conn = db.read().map_err(|_| Error::Unavailable)?;
        conn.query_row("SELECT a.org_id,v.digest,o.kind FROM ml_job_attempts a
            JOIN ml_jobs j ON j.org_id=a.org_id AND j.task_id=a.task_id
            JOIN ml_job_inputs i ON i.org_id=a.org_id AND i.task_id=a.task_id AND i.attempt_id=a.attempt_id
            JOIN ml_job_operations o ON o.org_id=a.org_id AND o.task_id=a.task_id AND o.operation_id=a.operation_id
            JOIN data_versions v ON v.org_id=i.org_id AND v.asset_id=i.asset_id AND v.version_id=i.version_id
            JOIN data_assets d ON d.org_id=v.org_id AND d.asset_id=v.asset_id
            WHERE a.task_id=?1 AND j.actor_id=?2 AND d.native_id=?3 AND d.kind='ml_dataset'
            AND a.model_role IN ('run','training') AND a.status IN ('prepared','running')",params![run,user,dataset],
            |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?.ok_or(Error::Denied)?
    };
    let source = repository::get_dataset(user, dataset)?.ok_or(Error::Denied)?;
    let project = repository::get_project(user, &source.project_id)?.ok_or(Error::Denied)?;
    if project.project.org_id != org || !matches!(project.role.as_str(), "owner" | "editor") {
        return Err(Error::Denied);
    }
    let bytes = repository::get_dataset_raw(user, dataset)?;
    let actual = source_hash(&source.kind, &bytes)?;
    if actual != expected {
        return Err(Error::Conflict);
    }
    verified_copy(
        db,
        &org,
        dataset,
        engine.strip_prefix("training.").ok_or(Error::Unavailable)?,
        &actual,
    )?;
    // The pinned assessment may have been overruled while the training waited to start.
    still_cleared(db, run)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository::{create_user_account_with_rights, NewUserAccount};
    use crate::dispatch::{
        app_gate::test_support,
        ml_studio::{ml_studio_ft_train_start, ml_studio_ft_train_status, ml_studio_tabular_train},
        state::AppState,
        test_handler_context,
    };
    use crate::ml_studio::{
        train_llm,
        trainer::{self, Failure, Service},
    };
    use crate::services::org::DEFAULT_ORG_ID;
    use crate::services::rbac::{resolve_org_context, OrgContext};
    use base64::Engine as _;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Shutdown, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tentaflow_protocol::{
        compliance::{AssetAssessment, DataFilter},
        MessageBody, MlStudioFtHyperparams, MlStudioFtTrainStartRequest,
        MlStudioFtTrainStatusRequest, MlStudioPayload, MlStudioTabularTrainRequest,
        MlStudioTabularTrainResponse, ProtocolError,
    };

    fn studio() -> (HandlerContext, Dataset, Vec<u8>) {
        let home = tempfile::tempdir().unwrap();
        // The pool is global: whichever test opens it first keeps its file for all the others, so
        // each test names its project after its own account - a name is unique in an organization.
        ml_studio::db::init(&home.path().join("ml_studio.db")).unwrap();
        std::mem::forget(home);
        let state = AppState::for_test();
        test_support::install_app(&state, "ml-studio", &["mlstudio.read", "mlstudio.write"]);
        let account = NewUserAccount {
            username: "trener",
            password_hash: "x",
            display_name: "Trener",
            email: "",
            role: "user",
        };
        let user = create_user_account_with_rights(&state.db, &account, &[]).unwrap();
        let scope = resolve_org_context(&state.db, &user, Some(DEFAULT_ORG_ID)).unwrap();
        let mut csv = String::from("pesel_klienta,wiek,grupa,kwota\n");
        for i in 0..40 {
            let (person, age, group) = (i % 4, 20 + i % 7, ["a", "b"][i % 2]);
            csv += &format!("Janina-{person},{age},{group},{i}.25\n");
        }
        let name = format!("Projekt {user}");
        let project =
            repository::create_project(&user, DEFAULT_ORG_ID, &name, "", "tabular_anomaly")
                .unwrap()
                .project
                .project_id;
        let dataset = repository::create_dataset(
            &user,
            &project,
            "Zbiór",
            "csv",
            40,
            4,
            "{}",
            csv.as_bytes(),
        )
        .unwrap();
        let ctx = test_handler_context(state, None, Some(scope));
        (ctx, dataset, csv.into_bytes())
    }

    fn train(
        ctx: &HandlerContext,
        dataset: &Dataset,
        (engine, task, target): (&str, &str, &str),
    ) -> std::result::Result<MlStudioTabularTrainResponse, ProtocolError> {
        let request = MlStudioTabularTrainRequest {
            project_id: dataset.project_id.clone(),
            dataset_id: dataset.dataset_id.clone(),
            target_column: target.into(),
            task: task.into(),
            engine: Some(engine.into()),
        };
        let request = MessageBody::MlStudioBody(MlStudioPayload::TabularTrainRequest(request));
        match ml_studio_tabular_train(&request, ctx)? {
            MessageBody::MlStudioBody(MlStudioPayload::TabularTrainResponse(result)) => Ok(result),
            other => panic!("{other:?}"),
        }
    }

    fn text(db: &DbPool, sql: &str, key: &str) -> String {
        let conn = db.read().unwrap();
        conn.query_row(sql, [key], |r| r.get(0)).unwrap()
    }

    const JOB: &str = "SELECT status FROM ml_jobs WHERE task_id=?1";

    /// The latest assessment of exactly these bytes becomes `status`.
    fn assess(ctx: &HandlerContext, dataset: &Dataset, bytes: &[u8], status: &str) {
        let (db, node) = (&ctx.state.db, &ctx.state.local_node_id);
        let input = register(db, node, DEFAULT_ORG_ID, dataset, bytes).unwrap();
        let decision = AssetAssessment {
            assessment_id: id(),
            version_id: input.version_id.clone(),
            status: status.into(),
            categories: match status {
                "detected" => vec![EMAIL.into()],
                _ => vec![],
            },
            reason: "full_text".into(),
            detector: None,
            task_id: None,
            actor_id: "u".into(),
            created_at: now(),
        };
        commit(db, |tx| {
            catalog::assess(tx, DEFAULT_ORG_ID, &input, decision, None)
        })
        .unwrap();
    }

    const EMAIL: &str = "EMAIL_ADDRESS";

    /// What `scope` decides about exactly these bytes with the categories `shown` on the screen.
    fn decide(
        ctx: &HandlerContext,
        scope: &OrgContext,
        (dataset, bytes): (&Dataset, &[u8]),
        personal: bool,
        shown: &[&str],
    ) -> Result<DataResult> {
        let (db, node) = (&ctx.state.db, &ctx.state.local_node_id);
        let input = register(db, node, DEFAULT_ORG_ID, dataset, bytes)?;
        let action = DataAction::ReviewAsset {
            asset_id: input.asset_id,
            version_id: input.version_id,
            assessment_id: input.assessment_id.unwrap_or_default(),
            shown: shown.iter().map(|&category| category.into()).collect(),
            personal,
            reason: "Sprawdzono".into(),
        };
        crate::compliance::governance::execute(db, scope, node, action)
    }

    /// The evidence is read by somebody else: a trainer needs no right to it.
    fn inspector(db: &DbPool) -> OrgContext {
        let account = NewUserAccount {
            username: "inspektor",
            password_hash: "x",
            display_name: "Inspektor",
            email: "",
            role: "admin",
        };
        let user = create_user_account_with_rights(db, &account, &[]).unwrap();
        resolve_org_context(db, &user, Some(DEFAULT_ORG_ID)).unwrap()
    }

    /// One task as the register and its export show it: calls, attempts and models of its row,
    /// then the lines of the CSV by column.
    fn shown(
        db: &DbPool,
        scope: &OrgContext,
        filter: DataFilter,
    ) -> ((u32, u32, usize), Vec<HashMap<String, String>>) {
        let counts = {
            let conn = db.read().unwrap();
            let actor = Actor::load(&conn, scope, "node").unwrap();
            let (tasks, total) = jobs::query(&conn, &actor, &filter, "").unwrap();
            assert_eq!(total, 1);
            let row = &tasks[0].row;
            (row.calls, row.matching, row.models.len())
        };
        let DataResult::File {
            ticket: Some(ticket),
            entries: 1,
            ..
        } = exports::start(db, scope, "node", "jobs", filter).unwrap()
        else {
            panic!()
        };
        let DataResult::File { data, .. } = exports::download(db, scope, "node", &ticket).unwrap()
        else {
            panic!()
        };
        let lines = csv::ReaderBuilder::new()
            .delimiter(b';')
            .from_reader(data.trim_start_matches('\u{feff}').as_bytes())
            .into_deserialize()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        (counts, lines)
    }

    #[test]
    fn every_compared_model_is_an_operation_of_one_training_on_the_pinned_input() {
        let (ctx, dataset, bytes) = studio();
        let db = &ctx.state.db;
        let node = &ctx.state.local_node_id;
        let lock =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../Cargo.lock")).unwrap();
        let mut package = lock.lines().skip_while(|l| *l != "name = \"smartcore\"");
        let linked = package.nth(1).unwrap().replace("version = ", "smartcore ");
        let linked = linked.replace('"', "") + " ";
        let inspector = inspector(db);

        for (assessment, task, target, personal) in [
            (None, "classification", "grupa", "unknown"),
            (Some("not_detected"), "regression", "kwota", "no"),
            (Some("confirmed"), "classification", "grupa", "yes"),
        ] {
            if let Some(status) = assessment {
                assess(&ctx, &dataset, &bytes, status);
            }
            let result = train(&ctx, &dataset, ("rust", task, target)).unwrap();

            let (counts, lines) = shown(
                db,
                &inspector,
                DataFilter {
                    query: result.run_id.clone(),
                    ..Default::default()
                },
            );
            assert_eq!((counts, lines.len()), ((4, 4, 4), 4));

            let conn = db.read().unwrap();
            let job: (String, String, i64, i64) = conn
                .query_row(
                    "SELECT status,personal,count(*),count(DISTINCT i.version_id) FROM ml_jobs j
                     JOIN ml_job_inputs i ON i.org_id=j.org_id AND i.task_id=j.task_id
                     WHERE j.task_id=?1",
                    [&result.run_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap();
            assert_eq!(job, ("completed".into(), personal.into(), 5, 1));

            type Row = (Option<String>, String, String, String, String, String);
            let mut statement = conn
                .prepare(
                    "SELECT o.parent_operation_id,a.operation_id,a.model_id,a.model_version,a.status,
                       a.model_role FROM ml_job_attempts a JOIN ml_job_operations o ON o.org_id=a.org_id
                       AND o.task_id=a.task_id AND o.operation_id=a.operation_id
                     WHERE a.task_id=?1 ORDER BY o.parent_operation_id IS NOT NULL",
                )
                .unwrap();
            let rows: Vec<Row> = statement
                .query_map([&result.run_id], |r| {
                    let (role, status) = (r.get(5)?, r.get(4)?);
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, status, role))
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            let (run, models) = rows.split_first().unwrap();
            let led = (run.0.as_deref(), run.2.as_str(), run.5.as_str());
            assert_eq!(led, (None, "", "run"));
            assert_eq!((models.len(), result.leaderboard.len()), (4, 4));
            for (parent, operation, model, version, status, role) in models {
                assert_eq!(
                    (parent.as_ref(), status.as_str(), role.as_str()),
                    (Some(&run.1), "completed", "training")
                );
                assert!(version.ends_with(&run.3), "{version}");
                let line = lines.iter().find(|line| &line["operation_id"] == operation);
                assert_eq!(&line.unwrap()["model_id"], model);
            }
            let trees = models.iter().filter(|row| row.3.starts_with(&linked));
            assert_eq!(trees.count(), 2);
            let winner = text(
                &ml_studio::db::pool().unwrap(),
                "SELECT json_extract(metrics_json,'$.operation_id') FROM models WHERE model_id=?1",
                &result.best_model_id,
            );
            assert!(models.iter().any(|row| row.1 == winner));
        }
        let conn = db.read().unwrap();
        let actor = Actor::load(&conn, &inspector, node).unwrap();
        for field in ["model", "version"] {
            let DataResult::Choices { options } = jobs::choices(&conn, &actor, field, "").unwrap()
            else {
                panic!()
            };
            assert_eq!(options.len(), 8);
            assert!(options.iter().all(|option| option.1.contains('/')));
        }
        drop(conn);
        for private in ["%pesel_klienta%", "%Janina%"] {
            let sql = "SELECT CAST(count(*) AS TEXT) FROM compliance_changes WHERE body LIKE ?1";
            assert_eq!(text(db, sql, private), "0");
        }
    }

    #[test]
    fn a_model_is_recorded_before_its_fit_and_its_failure_stays_its_own() {
        let (ctx, dataset, bytes) = studio();
        let db = &ctx.state.db;
        let training = Training::begin(
            &ctx,
            &dataset.project_id,
            &dataset,
            &bytes,
            "rust",
            "regression",
            None,
            None,
            None,
        )
        .unwrap();
        let task = training.id.clone();
        let (operation, outcome) = training
            .fit("smartcore/RandomForestRegressor", "smartcore", || {
                let open = "SELECT group_concat(status) FROM ml_job_attempts WHERE task_id=?1";
                assert_eq!(text(db, open, &task), "prepared,prepared");
                Err::<(), _>(anyhow::anyhow!("no fit"))
            })
            .unwrap();
        assert!(outcome.is_err());
        assert_eq!(text(db, JOB, &task), "running");
        training.complete().unwrap();
        let attempt = "SELECT status FROM ml_job_attempts WHERE operation_id=?1";
        assert_eq!(text(db, attempt, &operation), "failed");
        assert_eq!(text(db, JOB, &task), "completed");
    }

    #[test]
    fn a_training_that_fails_before_its_first_model_stays_in_the_register_without_one() {
        let (ctx, dataset, bytes) = studio();
        let db = &ctx.state.db;
        train(&ctx, &dataset, ("rust", "classification", "brak")).unwrap_err();
        let input = register(
            db,
            &ctx.state.local_node_id,
            DEFAULT_ORG_ID,
            &dataset,
            &bytes,
        );
        let input = input.unwrap();

        let filter = DataFilter {
            asset_id: input.asset_id.clone(),
            status: "failed".into(),
            ..Default::default()
        };
        let (counts, lines) = shown(db, &inspector(db), filter);
        assert_eq!((counts, lines.len()), ((0, 0, 0), 1));
        assert!(lines[0]["inputs"].contains(&input.version_id));
        for column in ["operation_id", "attempt_id", "model_id", "model_version"] {
            assert_eq!(lines[0][column], "");
        }
    }

    #[test]
    fn a_classification_left_with_one_class_trains_nothing() {
        let (ctx, source, _) = studio();
        let db = &ctx.state.db;
        let user = &require_write(&ctx).unwrap().user_id;
        // The split is the same every time, and the third row is always held out.
        for (name, rare, reason) in [
            ("Jedna klasa", None, "target has fewer than 2 classes"),
            (
                "Rzadka klasa",
                Some(2),
                "training rows hold fewer than 2 classes",
            ),
        ] {
            let mut csv = String::from("wiek,grupa\n");
            for i in 0..40 {
                let group = if Some(i) == rare { "druga" } else { "pierwsza" };
                csv += &format!("{},{group}\n", 20 + i % 7);
            }
            let bytes = csv.as_bytes();
            let dataset = repository::create_dataset(
                user,
                &source.project_id,
                name,
                "csv",
                40,
                2,
                "{}",
                bytes,
            )
            .unwrap();
            let refusal = train(&ctx, &dataset, ("rust", "classification", "grupa")).unwrap_err();
            assert!(refusal.message.contains(reason), "{}", refusal.message);
            for private in ["grupa", "pierwsza", "druga"] {
                assert!(!refusal.message.contains(private), "{}", refusal.message);
            }
            let last = "SELECT task_id FROM ml_jobs WHERE operation=?1 ORDER BY rowid DESC";
            let task = text(db, last, "training.rust");
            assert_eq!(text(db, JOB, &task), "failed");
            let recorded = "SELECT group_concat(model_role||' '||status) FROM ml_job_attempts
                 WHERE task_id=?1";
            assert_eq!(text(db, recorded, &task), "run failed");
        }
    }

    /// Approves one version of a base model for the training service of this node.
    fn approve(ctx: &HandlerContext, model: &str, version: &str, source: &str) {
        let service = format!("mlstudio/{}/llm", ctx.state.local_node_id);
        let conn = ctx.state.db.write().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO compliance_model_versions(org_id,service_id,model_id,
               model_version,source,actor_id,updated_at) VALUES(?1,?2,?3,?4,?5,'u',?6)",
            params![DEFAULT_ORG_ID, service, model, version, source, now()],
        )
        .unwrap();
    }

    /// A fine-tuning as its start records it, `given` among the rest of its configuration.
    fn fine_tune(
        ctx: &HandlerContext,
        dataset: &Dataset,
        given: serde_json::Value,
    ) -> Result<Training> {
        let mut config = serde_json::json!({
            "base_model":"org/base","method":"lora","node_id":"other","multi_rig":false
        });
        for (key, value) in given.as_object().unwrap() {
            config[key] = value.clone();
        }
        let (project, data) = (&dataset.project_id, &dataset.dataset_id);
        let config = config.to_string();
        Training::start(ctx, project, data, &config, "llm", "org/base", None, None)
    }

    /// A restart used to record every open training as unknown. One that another node went on with
    /// then delivered its model all the same, also after somebody had cancelled it.
    #[tokio::test]
    async fn after_a_restart_the_evidence_and_the_model_of_a_fine_tuning_agree() {
        let (ctx, dataset, _) = studio();
        let (db, node) = (&ctx.state.db, ctx.state.local_node_id.as_ref());
        approve(&ctx, "org/base", &"a".repeat(40), "revision");
        let left = |given: serde_json::Value| {
            let training = fine_tune(&ctx, &dataset, given).unwrap();
            let run = training.id.clone();
            training.scheduled();
            run
        };
        let set = |run: &str, status: &str| {
            let pool = ml_studio::db::pool().unwrap();
            let conn = pool.write().unwrap();
            let sql = "UPDATE training_runs SET status=?2 WHERE run_id=?1";
            conn.execute(sql, [run, status]).unwrap();
        };
        let nothing = || serde_json::json!({});

        let followed = left(nothing());
        let cancelled = left(nothing());
        assert!(repository::request_cancel(&cancelled).unwrap());
        let lost = left(nothing());
        finish(db, &lost, "unknown").unwrap();
        let here = left(serde_json::json!({"node_id":node}));
        let together = left(serde_json::json!({"multi_rig":true}));
        // The process ended between the row of a run and its evidence.
        let (done, broken) = (left(nothing()), left(nothing()));
        set(&done, "succeeded");
        set(&broken, "failed");

        jobs::recover(db, node).unwrap();
        // Other tests have open runs of their own in the same database.
        let rows = [&followed, &cancelled, &lost, &here, &together]
            .map(|run| repository::get_training_run(run).unwrap().unwrap());
        train_llm::resume(db, node, rows.into()).unwrap();
        for (run, evidence, row) in [
            (&followed, "running", "running"),
            (&cancelled, "running", "running"),
            (&lost, "unknown", "failed"),
            (&here, "unknown", "failed"),
            (&together, "unknown", "failed"),
            (&done, "completed", "succeeded"),
            (&broken, "failed", "failed"),
        ] {
            assert_eq!(text(db, JOB, run), evidence);
            let kept = repository::get_training_run(run).unwrap().unwrap();
            assert_eq!(kept.status, row);
        }

        let accept = |run: &str| {
            let project = &dataset.project_id;
            repository::complete_training_run(db, run, project, "m", "hf", "org/base", "{}")
        };
        assert!(ml_studio::live_view::is_cancel_requested(&cancelled));
        assert!(!accept(&cancelled).unwrap());
        assert!(accept(&lost).is_err());
        assert!(accept(&followed).unwrap());
        assert!(accept(&followed).is_err());
        assert_eq!(text(db, JOB, &followed), "completed");
        assert!(!repository::request_cancel(&followed).unwrap());
        let models = repository::list_models(&dataset.project_id).unwrap();
        assert_eq!(models.len(), 1);
    }

    #[test]
    fn a_fine_tuning_is_held_to_the_same_commit_on_every_node_that_takes_part() {
        let (ctx, dataset, bytes) = studio();
        let db = &ctx.state.db;
        let approve = |version: &str, source: &str| approve(&ctx, "org/base", version, source);
        let start = || fine_tune(&ctx, &dataset, serde_json::json!({}));

        approve("1.4.0", "provider");
        assert!(matches!(
            start(),
            Err(Error::Review("model_version_required"))
        ));

        let commit = "a".repeat(40);
        approve(&commit.to_uppercase(), "revision");
        let training = start().unwrap();
        let origin = training.origin.clone().unwrap();
        assert_eq!(origin.dataset_sha256, digest(&bytes));
        assert_eq!(origin.base_revision, commit);
        let run = repository::get_training_run(&training.id).unwrap().unwrap();
        let kept: Origin = serde_json::from_str(&run.config_json).unwrap();
        assert_eq!(kept, origin);

        // A trainer that stopped answering is neither a success nor a failure, whatever its row
        // is closed as afterwards.
        let left = start().unwrap();
        let task = left.id.clone();
        left.scheduled();
        finish(db, &task, "unknown").unwrap();
        finish(db, &task, "failed").unwrap();
        assert_eq!(text(db, JOB, &task), "unknown");

        approve(&"b".repeat(40), "revision");
        assert!(matches!(
            training.join(),
            Err(Error::Review("model_version_conflict"))
        ));
        assert_eq!(text(db, JOB, &run.run_id), "rejected");
        let run = repository::get_training_run(&run.run_id).unwrap().unwrap();
        assert_eq!(run.status, "failed");
        assert!(run.config_json.contains("model_version_conflict"));
    }

    /// The models the AutoGluon of a test tries, each with the way it ends.
    const CANDIDATES: [(&str, &str); 4] = [
        ("LightGBM", "completed"),
        ("NeuralNetFastAI", "failed"),
        ("XGBoost", "skipped"),
        ("WeightedEnsemble_L2", "completed"),
    ];

    /// AutoGluon as this node would run it: it answers to `health` and has every model wait for
    /// consent. `fault` is what goes wrong with it: `astray` trains on something else, `gone`
    /// forgets the job once a model has started, `refused` finds one class in the data. Every
    /// path it is asked for is reported.
    fn service(
        db: DbPool,
        health: Arc<Mutex<String>>,
        fault: Arc<Mutex<&'static str>>,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (seen, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut trained, mut admitted, mut stopped) = (String::new(), 0, false);
            for stream in listener.incoming() {
                let mut reader = BufReader::new(stream.unwrap());
                let (mut request, mut length) = (String::new(), 0);
                reader.read_line(&mut request).unwrap();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim().to_ascii_lowercase();
                    if let Some(value) = header.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    if header.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let path = request.split(' ').nth(1).unwrap().to_owned();
                seen.send(path.clone()).unwrap();
                let fault = *fault.lock().unwrap();
                let mut code = "200 OK";
                let answer = match path.split('?').next().unwrap() {
                    "/health" => health.lock().unwrap().clone(),
                    "/train_tabular" => {
                        (admitted, stopped) = (0, false);
                        let job: serde_json::Value = serde_json::from_slice(&body).unwrap();
                        let data = base64::engine::general_purpose::STANDARD
                            .decode(job["dataset_b64"].as_str().unwrap())
                            .unwrap();
                        trained = digest(&data);
                        assert_eq!(job["dataset_sha256"], trained);
                        r#"{"job_id":"j"}"#.into()
                    }
                    "/cancel/j" => {
                        stopped = true;
                        "{}".into()
                    }
                    "/status/j" if fault == "gone" && admitted > 0 => {
                        code = "404 Not Found";
                        r#"{"detail":"unknown job"}"#.into()
                    }
                    "/status/j" if fault == "refused" => serde_json::json!({
                        "revision": 1,
                        "dataset_sha256": trained,
                        "engine_version": "1.4.0",
                        "status": "failed",
                        "candidates": [],
                        "error": "target has fewer than 2 classes - nothing to classify",
                        "result": null,
                    })
                    .to_string(),
                    "/status/j" => {
                        let over = stopped || admitted == CANDIDATES.len();
                        let candidates: Vec<_> = CANDIDATES
                            .iter()
                            .take(admitted + 1)
                            .enumerate()
                            .map(|(number, (model, end))| {
                                let state = match (number < admitted, stopped) {
                                    (true, _) => *end,
                                    (false, true) => "skipped",
                                    (false, false) => "waiting",
                                };
                                serde_json::json!({"model":model,"algorithm":"Learner, lib 1.0",
                                    "state":state,"reason":null})
                            })
                            .collect();
                        let result = serde_json::json!({"target_column":"grupa",
                            "train_rows":32,"holdout_rows":8,"best_model_name":"WeightedEnsemble_L2",
                            "leaderboard":[
                                {"model_name":"WeightedEnsemble_L2","framework":"autogluon"},
                                {"model_name":"LightGBM","framework":"autogluon"}]});
                        serde_json::json!({
                            "revision": admitted + 1,
                            "dataset_sha256": if fault == "astray" { "other" } else { trained.as_str() },
                            "engine_version": "1.4.0",
                            "status": match (over, stopped) {
                                (false, _) => "running",
                                (true, false) => "succeeded",
                                (true, true) => "stopped",
                            },
                            "candidates": candidates,
                            "error": null,
                            "result": (over && !stopped).then_some(result),
                        })
                        .to_string()
                    }
                    admission => {
                        // Consent means that the evidence holds the model already.
                        let model = format!("AutoGluon/{}", CANDIDATES[admitted].0);
                        let open = "SELECT CAST(count(*) AS TEXT) FROM ml_job_attempts
                             WHERE model_id=?1 AND status='prepared'";
                        assert_eq!(text(&db, open, &model), "1");
                        assert_eq!(admission, format!("/admit/j/{admitted}"));
                        admitted += 1;
                        "{}".into()
                    }
                };
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {code}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
            }
        });
        (endpoint, requests)
    }

    /// What the AutoGluon of this release answers to `health`.
    const CURRENT: &str = r#"{"engine":"autogluon","version":"1.4.0","contract":3}"#;

    /// Makes `endpoint` the running `engine` of this node.
    fn serve(ctx: &HandlerContext, engine: &str, endpoint: &str) {
        let conn = ctx.state.db.write().unwrap();
        conn.execute(
            "INSERT INTO services(engine_id,category,display_name,deploy_method,transport,status,
               endpoint_url) VALUES(?1,'training',?1,'docker','http_direct','running',?2)",
            [engine, endpoint],
        )
        .unwrap();
    }

    /// Makes `endpoint` the AutoGluon of this node, in the version approved for it.
    fn deploy(ctx: &HandlerContext, endpoint: &str) {
        serve(ctx, "autogluon-training", endpoint);
        let conn = ctx.state.db.write().unwrap();
        conn.execute(
            "INSERT INTO compliance_model_versions(org_id,service_id,model_id,model_version,source,
               actor_id,updated_at) VALUES(?1,?2,'classification','1.4.0','provider','u',?3)",
            params![
                DEFAULT_ORG_ID,
                format!("mlstudio/{}/autogluon", ctx.state.local_node_id),
                now()
            ],
        )
        .unwrap();
    }

    #[test]
    fn autogluon_gets_only_approved_data_and_trains_no_model_the_evidence_does_not_hold() {
        let (ctx, dataset, _) = studio();
        let db = &ctx.state.db;
        let health = Arc::new(Mutex::new(CURRENT.to_owned()));
        let fault = Arc::new(Mutex::new(""));
        let (endpoint, requests) = service(db.clone(), health.clone(), fault.clone());
        deploy(&ctx, &endpoint);
        let write = |sql: &str, values: &[&str]| {
            let conn = db.write().unwrap();
            conn.execute(sql, rusqlite::params_from_iter(values))
                .unwrap();
        };
        let run = || train(&ctx, &dataset, ("autogluon", "classification", "grupa"));
        let last = |column: &str| {
            let sql =
                format!("SELECT {column} FROM ml_jobs WHERE operation=?1 ORDER BY rowid DESC");
            text(db, &sql, "training.autogluon")
        };
        // Every attempt of the last task, the run that leads the models among them.
        let recorded = || {
            let sql =
                "SELECT group_concat(line,'|') FROM (SELECT a.model_role||' '||a.model_id||' '
                 ||a.status AS line FROM ml_job_attempts a WHERE a.task_id=?1 ORDER BY a.rowid)";
            text(db, sql, &last("task_id"))
        };

        let previous = r#"{"engine":"autogluon","version":"1.4.0","contract":2}"#;
        let other = r#"{"engine":"autogluon","version":"1.3.0","contract":3}"#;
        let local = endpoint.as_str();
        for (method, address, answer, rule, asked) in [
            ("external", local, CURRENT, "local_only", vec![]),
            (
                "docker",
                "http://192.0.2.1:8201",
                CURRENT,
                "local_only",
                vec![],
            ),
            (
                "docker",
                local,
                previous,
                "service_outdated",
                vec!["/health"],
            ),
            (
                "docker",
                local,
                other,
                "model_version_conflict",
                vec!["/health"],
            ),
        ] {
            *health.lock().unwrap() = answer.to_owned();
            write(
                "UPDATE services SET deploy_method=?1,endpoint_url=?2",
                &[method, address],
            );
            let message = run().unwrap_err().message;
            assert_eq!(message, format!("privacy review required ({rule})"));
            assert_eq!(requests.try_iter().collect::<Vec<_>>(), asked);
            assert_eq!(last("status"), "rejected");
        }

        *health.lock().unwrap() = CURRENT.to_owned();
        *fault.lock().unwrap() = "astray";
        run().unwrap_err();
        assert_eq!(
            (last("status"), recorded()),
            ("failed".into(), "run  failed".into())
        );

        // The reader learns why, and the run that trained nothing is no unknown outcome.
        *fault.lock().unwrap() = "refused";
        let message = run().unwrap_err().message;
        assert!(
            message.contains("target has fewer than 2 classes"),
            "{message}"
        );
        assert_eq!(
            (last("status"), recorded()),
            ("failed".into(), "run  failed".into())
        );

        *fault.lock().unwrap() = "gone";
        run().unwrap_err();
        assert_eq!(last("status"), "unknown");
        assert_eq!(
            recorded(),
            "run  unknown|training AutoGluon/LightGBM unknown"
        );
        *fault.lock().unwrap() = "";

        // The approval of a service this node built is a digest; the release stands beside it.
        let sources = digest(b"server.py");
        write("UPDATE services SET deployed_source_hash=?1", &[&sources]);
        write(
            "UPDATE compliance_model_versions SET source='sha256',model_version=?1",
            &[&sources],
        );
        let result = run().unwrap();
        assert_eq!(result.leaderboard.len(), 2);
        assert_eq!(last("status"), "completed");
        assert_eq!(
            recorded(),
            "run  completed|training AutoGluon/LightGBM completed\
             |training AutoGluon/NeuralNetFastAI failed|training AutoGluon/XGBoost cancelled\
             |training AutoGluon/WeightedEnsemble_L2 completed"
        );
        let winner = text(
            &ml_studio::db::pool().unwrap(),
            "SELECT json_extract(metrics_json,'$.operation_id') FROM models WHERE model_id=?1",
            &result.best_model_id,
        );
        let of = "SELECT model_id||': '||model_version FROM ml_job_attempts WHERE operation_id=?1";
        assert_eq!(
            text(db, of, &winner),
            format!(
                "AutoGluon/WeightedEnsemble_L2: Learner, lib 1.0, AutoGluon 1.4.0, service sha256:{sources}"
            )
        );
    }

    /// The way to the service on `port`, with every byte passed on as it is, and what Core sent
    /// there: only Core is told which job of the service is its own.
    fn tap(port: u16) -> (String, std::sync::mpsc::Receiver<Vec<u8>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (seen, sent) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut core = stream.unwrap();
                let mut service = TcpStream::connect(("127.0.0.1", port)).unwrap();
                let mut answers = service.try_clone().unwrap();
                let mut back = core.try_clone().unwrap();
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut answers, &mut back);
                    let _ = back.shutdown(Shutdown::Both);
                });
                let seen = seen.clone();
                std::thread::spawn(move || {
                    let mut piece = [0; 8192];
                    while let Ok(length @ 1..) = core.read(&mut piece) {
                        let _ = seen.send(piece[..length].to_vec());
                        if service.write_all(&piece[..length]).is_err() {
                            break;
                        }
                    }
                    let _ = service.shutdown(Shutdown::Both);
                });
            }
        });
        (endpoint, sent)
    }

    /// The tests above answer for AutoGluon themselves. Whether a release still tells of every
    /// model before it learns, and of the way it ended, only that release can show.
    #[test]
    #[ignore = "needs the AutoGluon 1.4.0 service on the local port TENTAFLOW_AUTOGLUON_TEST_PORT"]
    fn a_training_by_the_real_autogluon_is_recorded_as_the_service_tells_it() {
        const ROWS: usize = 360;
        struct Call {
            operation: String,
            parent: Option<String>,
            /// Role, model, version and outcome.
            told: [String; 4],
            data: String,
            seconds: f64,
        }

        let port: u16 = std::env::var("TENTAFLOW_AUTOGLUON_TEST_PORT")
            .expect("TENTAFLOW_AUTOGLUON_TEST_PORT is the port of the service")
            .parse()
            .unwrap();
        let (ctx, source, _) = studio();
        let db = &ctx.state.db;
        // Three classes that overlap, each with enough rows for every split made of them.
        let mut csv = String::from("dlugosc,szerokosc,material,klasa\n");
        for i in 0..ROWS {
            let class = i % 3;
            let (length, width) = (20 * class + i * 37 % 31, 15 * class + i * 53 % 29);
            let material = ["stal", "aluminium", "drewno"][(i / 3 + class) % 3];
            csv += &format!("{length}.5,{width},{material},klasa-{class}\n");
        }
        let dataset = repository::create_dataset(
            &require_write(&ctx).unwrap().user_id,
            &source.project_id,
            "Elementy",
            "csv",
            ROWS as u64,
            4,
            "{}",
            csv.as_bytes(),
        )
        .unwrap();
        let sha256 = digest(csv.as_bytes());
        let (endpoint, sent) = tap(port);
        deploy(&ctx, &endpoint);

        let result = train(&ctx, &dataset, ("autogluon", "classification", "klasa")).unwrap();
        assert_eq!(result.train_rows + result.holdout_rows, ROWS as u64);
        assert_eq!(text(db, JOB, &result.run_id), "completed");

        // What the service says of the job when asked apart from the training.
        let sent = String::from_utf8(sent.try_iter().flatten().collect()).unwrap();
        let job = sent.split("GET /status/").nth(1).unwrap();
        let job = job.split('?').next().unwrap();
        let row = trainer::find(db, "autogluon-training").unwrap();
        let said: serde_json::Value = Service::connect(&row, "autogluon", 3)
            .and_then(|service| service.get(&format!("/status/{job}")))
            .map_err(Failure::into_error)
            .unwrap();
        assert_eq!(
            [
                &said["status"],
                &said["dataset_sha256"],
                &said["engine_version"]
            ],
            ["succeeded", sha256.as_str(), "1.4.0"]
        );
        assert!(!said.to_string().contains("drewno"));
        let announced: Vec<_> = said["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|candidate| {
                let [model, algorithm, state] =
                    ["model", "algorithm", "state"].map(|key| candidate[key].as_str().unwrap());
                let outcome = match state {
                    "completed" | "failed" => state,
                    // Core allowed it, but there was no time left for it to learn.
                    "skipped" => "cancelled",
                    _ => panic!("{said}"),
                };
                [
                    "training".to_owned(),
                    format!("AutoGluon/{model}"),
                    format!("{algorithm}, AutoGluon 1.4.0"),
                    outcome.to_owned(),
                ]
            })
            .collect();

        let conn = db.read().unwrap();
        let mut statement = conn
            .prepare(
                "SELECT a.operation_id,o.parent_operation_id,a.model_role,a.model_id,a.model_version,
                   a.status,v.digest,a.started_at,a.finished_at FROM ml_job_attempts a
                 JOIN ml_job_operations o ON o.org_id=a.org_id AND o.task_id=a.task_id
                   AND o.operation_id=a.operation_id
                 JOIN ml_job_inputs i ON i.org_id=a.org_id AND i.task_id=a.task_id
                   AND i.attempt_id=a.attempt_id
                 JOIN data_versions v ON v.org_id=i.org_id AND v.asset_id=i.asset_id
                   AND v.version_id=i.version_id
                 WHERE a.task_id=?1 ORDER BY a.rowid",
            )
            .unwrap();
        let calls: Vec<Call> = statement
            .query_map([&result.run_id], |r| {
                let at = |column: usize| {
                    let at: String = r.get(column)?;
                    Ok::<_, rusqlite::Error>(chrono::DateTime::parse_from_rfc3339(&at).unwrap())
                };
                Ok(Call {
                    operation: r.get(0)?,
                    parent: r.get(1)?,
                    told: [r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?],
                    data: r.get(6)?,
                    seconds: (at(8)? - at(7)?).as_seconds_f64(),
                })
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let (run, models) = calls.split_first().unwrap();
        assert_eq!(run.parent, None);
        assert_eq!(run.told, ["run", "", "1.4.0", "completed"]);
        let recorded: Vec<_> = models.iter().map(|call| call.told.clone()).collect();
        assert_eq!(recorded, announced);
        assert!(models
            .iter()
            .all(|call| call.parent.as_ref() == Some(&run.operation)));
        assert!(calls.iter().all(|call| call.data == sha256));

        // What was trained is what is ranked.
        let trained: Vec<_> = models
            .iter()
            .filter(|call| call.told[3] == "completed")
            .collect();
        assert_eq!(trained.len(), result.leaderboard.len());
        for row in &result.leaderboard {
            let name = format!("AutoGluon/{}", row.model_name);
            let call = trained.iter().find(|call| call.told[1] == name).unwrap();
            // Learning fits between the consent and the word that it is over. The time of an
            // ensemble holds that of its members as well.
            assert!(row.train_secs > 0.0, "{name}");
            assert!(
                row.train_secs <= call.seconds || row.model_name.starts_with("WeightedEnsemble"),
                "{name}: {} s in a call of {} s",
                row.train_secs,
                call.seconds
            );
        }

        // One model is kept: the best on the rows set aside, tied to the call that trained it.
        let best = &result.leaderboard[0];
        assert!(best.accuracy.is_some());
        assert!(result
            .leaderboard
            .iter()
            .all(|row| row.accuracy <= best.accuracy));
        let pool = ml_studio::db::pool().unwrap();
        let conn = pool.read().unwrap();
        let mut statement = conn
            .prepare(
                "SELECT model_id,name,json_extract(metrics_json,'$.operation_id') FROM models
                 WHERE training_run_id=?1",
            )
            .unwrap();
        let kept: Vec<[String; 3]> = statement
            .query_map([&result.run_id], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?]))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let [[id, name, operation]] = kept.as_slice() else {
            panic!("{kept:?}")
        };
        assert_eq!([id, name], [&result.best_model_id, &best.model_name]);
        let winner = trained.iter().find(|call| call.operation == *operation);
        assert_eq!(winner.unwrap().told[1], format!("AutoGluon/{name}"));
    }

    /// `train_llm.rs` is tested against services that answer as Core expects. Whether the real one
    /// understands the order, trains on the commit it was named and proves it, only it can show. The
    /// adapter it makes stays in its output directory.
    #[tokio::test]
    #[ignore = "needs the ml-training service on the local port TENTAFLOW_ML_TRAINING_TEST_PORT"]
    async fn a_fine_tuning_by_the_real_service_is_recorded_as_the_service_tells_it() {
        const MODEL: &str = "HuggingFaceTB/SmolLM2-135M-Instruct";
        const COMMIT: &str = "12fd25f77366fa6b3b4b768ec3050bf629380bac";
        const LIMIT: Duration = Duration::from_secs(10 * 60);

        let port: u16 = std::env::var("TENTAFLOW_ML_TRAINING_TEST_PORT")
            .expect("TENTAFLOW_ML_TRAINING_TEST_PORT is the port of the service")
            .parse()
            .unwrap();
        let (ctx, source, _) = studio();
        let db = &ctx.state.db;
        let user = &require_write(&ctx).unwrap().user_id;
        // The order reads its data again through the pool the process opened first.
        assert!(
            Arc::ptr_eq(db, &crate::db::global_pool().unwrap()),
            "another test has opened its database before: run this one alone"
        );
        let colors = [
            "zielona",
            "biała",
            "czerwona",
            "żółta",
            "szara",
            "granatowa",
            "brązowa",
            "różowa",
        ];
        let records: Vec<_> = colors
            .iter()
            .enumerate()
            .map(|(number, color)| {
                serde_json::json!({
                    "prompt": format!("Jaki kolor ma latarnia numer {number}?"),
                    "response": format!("Latarnia numer {number} jest {color}."),
                })
            })
            .collect();
        let jsonl: String = records.iter().map(|record| format!("{record}\n")).collect();
        let sha256 = digest(jsonl.as_bytes());
        let project = &source.project_id;
        let dataset = repository::create_dataset(
            user,
            project,
            "Pytania",
            "jsonl",
            records.len() as u64,
            2,
            "{}",
            jsonl.as_bytes(),
        )
        .unwrap();
        let (endpoint, sent) = tap(port);
        serve(&ctx, train_llm::ENGINE, &endpoint);
        approve(&ctx, MODEL, COMMIT, "revision");

        let order = MlStudioFtTrainStartRequest {
            project_id: project.clone(),
            dataset_id: dataset.dataset_id.clone(),
            base_model: MODEL.into(),
            method: "lora".into(),
            objective: "sft".into(),
            teacher_model: None,
            hyperparams: MlStudioFtHyperparams {
                learning_rate: 0.0001,
                batch_size: 1,
                grad_accum_steps: 4,
                epochs: 1,
                lora_r: 4,
                lora_alpha: 8,
                lora_dropout: 0.1,
                max_seq_len: 64,
            },
            merge_adapter: false,
            target_node_id: None,
            num_gpus: None,
            dist: None,
        };
        let order = MessageBody::MlStudioBody(MlStudioPayload::FtTrainStartRequest(order));
        let run = match ml_studio_ft_train_start(&order, &ctx).await.unwrap() {
            MessageBody::MlStudioBody(MlStudioPayload::FtTrainStartResponse(started)) => {
                started.run_id
            }
            other => panic!("{other:?}"),
        };
        let question = MlStudioFtTrainStatusRequest {
            run_id: run.clone(),
        };
        let question = MessageBody::MlStudioBody(MlStudioPayload::FtTrainStatusRequest(question));
        let ended = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                match ml_studio_ft_train_status(&question, &ctx).await.unwrap() {
                    MessageBody::MlStudioBody(MlStudioPayload::FtTrainStatusResponse(seen)) => {
                        if seen.status != "running" {
                            return seen;
                        }
                    }
                    other => panic!("{other:?}"),
                }
            }
        };
        let seen = tokio::time::timeout(LIMIT, ended).await.unwrap();
        assert_eq!((seen.status.as_str(), seen.error), ("succeeded", None));
        assert_eq!((seen.step, seen.total_steps), (2, 2));
        assert!(seen.train_loss.is_some());

        // The data left once, after the service had said who it is, and nothing else was ordered.
        let sent = String::from_utf8(sent.try_iter().flatten().collect()).unwrap();
        let (before, ordered) = sent.split_once("POST /train ").unwrap();
        assert!(before.starts_with("GET /health "));
        assert!(!before.contains("atarnia"));
        let (_, rest) = ordered.split_once("\r\n\r\n").unwrap();
        let mut bodies = serde_json::Deserializer::from_str(rest).into_iter::<serde_json::Value>();
        let order = bodies.next().unwrap().unwrap();
        let (body, after) = rest.split_at(bodies.byte_offset());
        assert!(after.starts_with(&format!("GET /status/{run} ")));
        assert!(!after.contains("POST "));
        assert_eq!(
            order,
            serde_json::json!({
                "job_id": run,
                "base_model": MODEL,
                "base_revision": COMMIT,
                "teacher_model": null,
                "teacher_revision": null,
                "train_data": records,
                "eval_data": null,
                "method": "lora",
                "objective": "sft",
                "hyperparams": {
                    "epochs": 1,
                    "lr": 0.0001,
                    "batch_size": 1,
                    "grad_accum": 4,
                    "lora_r": 4,
                    "lora_alpha": 8,
                    "lora_dropout": 0.1,
                    "max_seq_len": 64,
                },
                "output_dir": format!("ml_studio/{project}/{run}"),
                "merge_adapter": false,
                "num_gpus": null,
                "dist": null,
            })
        );

        // What the service says of the job when asked apart from the training.
        let row = trainer::find(db, train_llm::ENGINE).unwrap();
        let said: serde_json::Value =
            Service::connect(&row, train_llm::ENGINE, train_llm::CONTRACT)
                .and_then(|service| service.get(&format!("/status/{run}")))
                .map_err(Failure::into_error)
                .unwrap();
        assert_eq!(
            [
                &said["status"],
                &said["request_sha256"],
                &said["base_revision"]
            ],
            ["succeeded", digest(body.as_bytes()).as_str(), COMMIT]
        );
        // Eight records, four to a step. The service passes over a parameter it has no name for, so
        // only what came out shows that it took these instead of its own defaults.
        let steps = (said["step"].as_i64(), said["total_steps"].as_i64());
        assert_eq!(steps, (Some(2), Some(2)));
        let adapter = said["artifact_path"].as_str().unwrap();
        let adapter = std::path::Path::new(adapter).join("adapter_config.json");
        let adapter: serde_json::Value =
            serde_json::from_slice(&std::fs::read(adapter).unwrap()).unwrap();
        assert_eq!(
            [&adapter["base_model_name_or_path"], &adapter["revision"]],
            [MODEL, COMMIT]
        );
        let shape = ["r", "lora_alpha", "lora_dropout"].map(|key| adapter[key].as_f64());
        assert_eq!(shape, [Some(4.0), Some(8.0), Some(0.1)]);

        // One call of one model on exactly these bytes, the same in the database and in the CSV.
        assert_eq!(text(db, JOB, &run), "completed");
        let calls = "SELECT group_concat(a.model_role||' '||a.model_id||' '||a.model_version||' '||
               a.version_source||' '||a.status||' '||v.digest) FROM ml_job_attempts a
             JOIN ml_job_inputs i ON i.org_id=a.org_id AND i.task_id=a.task_id
               AND i.attempt_id=a.attempt_id
             JOIN data_versions v ON v.org_id=i.org_id AND v.asset_id=i.asset_id
               AND v.version_id=i.version_id
             WHERE a.task_id=?1";
        assert_eq!(
            text(db, calls, &run),
            format!("training {MODEL} {COMMIT} revision completed {sha256}")
        );
        let filter = DataFilter {
            query: run.clone(),
            ..Default::default()
        };
        let (counts, lines) = shown(db, &inspector(db), filter);
        assert_eq!((counts, lines.len()), ((1, 1, 1), 1));
        for (column, value) in [
            ("task_id", run.as_str()),
            ("actor_id", user.as_str()),
            ("operation", "training.llm"),
            ("status", "completed"),
            ("attempt_status", "completed"),
            ("model_role", "training"),
            ("model_id", MODEL),
            ("model_version", COMMIT),
            ("version_source", "revision"),
            ("node_id", &*ctx.state.local_node_id),
        ] {
            assert_eq!(lines[0][column], value, "{column}");
        }
        let inputs: Vec<TaskInput> = serde_json::from_str(&lines[0]["inputs"]).unwrap();
        let [input] = inputs.as_slice() else {
            panic!("{inputs:?}")
        };
        let version = "SELECT digest FROM data_versions WHERE version_id=?1";
        assert_eq!(text(db, version, &input.version_id), sha256);

        // One model is kept, tied to the run and to what it was made from.
        let kept = repository::get_training_run(&run).unwrap().unwrap();
        let models = repository::list_models(project).unwrap();
        let [model] = models.as_slice() else {
            panic!("{models:?}")
        };
        assert_eq!(kept.model_id.as_ref(), Some(&model.model_id));
        assert_eq!(model.base_model, MODEL);
        let made_from: Origin = serde_json::from_str(&model.metrics_json).unwrap();
        assert_eq!(
            made_from,
            Origin {
                dataset_sha256: sha256,
                base_model: MODEL.into(),
                base_revision: COMMIT.into(),
                teacher_model: None,
                teacher_revision: None,
            }
        );
        let metrics: serde_json::Value = serde_json::from_str(&model.metrics_json).unwrap();
        assert_eq!(metrics["artifact_path"], said["artifact_path"]);

        // The content went to the trainer only.
        assert!(!said.to_string().contains("atarnia"));
        assert!(!kept.config_json.contains("atarnia"));
        let changes = "SELECT CAST(count(*) AS TEXT) FROM compliance_changes WHERE body LIKE ?1";
        assert_eq!(text(db, changes, "%atarnia%"), "0");
    }

    /// A copy of `source` as its review would leave it, approved for AutoGluon. The text is the
    /// test's own: making a copy for real takes the detector.
    fn approved_copy(ctx: &HandlerContext, source: &Dataset, raw: &[u8]) -> (Dataset, Vec<u8>) {
        let user = &require_write(ctx).unwrap().user_id;
        let text = String::from_utf8_lossy(raw).replace("Janina", "OSOBA");
        let bytes = text.into_bytes();
        let project = &source.project_id;
        let copy =
            repository::create_dataset(user, project, "Kopia", "csv", 40, 4, "{}", &bytes).unwrap();
        let profile = ReleaseProfile {
            destination: "training".into(),
            scope: source.dataset_id.clone(),
            target: "autogluon".into(),
            format: "csv".into(),
            private_fields: vec!["/*/pesel_klienta".into()],
            public_fields: vec![],
            purpose: "test".into(),
            recipient: "test".into(),
            risk_assessment: "test".into(),
            enabled: true,
        };
        let rule = json(&profile).unwrap();
        let conn = ctx.state.db.write().unwrap();
        conn.execute(
            "INSERT INTO compliance_releases(org_id,destination,scope,target,profile,revision,
               actor_id,updated_at) VALUES(?1,'training',?2,'autogluon',?3,1,?4,?5)",
            params![DEFAULT_ORG_ID, source.dataset_id, rule, user, now()],
        )
        .unwrap();
        let pool = ml_studio::db::pool().unwrap();
        let conn = pool.write().unwrap();
        conn.execute(
            "INSERT INTO dataset_releases(dataset_id,org_id,source_id,source_digest,target,
               policy_revision,profile_digest,output_digest,detector,task_id,approved_by,
               justification,approved_at,fingerprint)
             VALUES(?1,?2,?3,?4,'autogluon',1,?5,?6,?7,?8,?9,'test',?10,?8)",
            params![
                copy.dataset_id,
                DEFAULT_ORG_ID,
                source.dataset_id,
                digest(raw),
                digest(rule.as_bytes()),
                digest(&bytes),
                detector_version(),
                id(),
                user,
                now()
            ],
        )
        .unwrap();
        (copy, bytes)
    }

    /// A copy is approved before anything reads it whole, and a training once started on it
    /// whatever that reading was about to find.
    #[test]
    fn an_approved_copy_reaches_a_trainer_only_once_its_own_content_is_cleared() {
        let (ctx, source, raw) = studio();
        let (db, node) = (&ctx.state.db, &ctx.state.local_node_id);
        let owner = require_write(&ctx).unwrap();
        let (copy, bytes) = approved_copy(&ctx, &source, &raw);
        let health = Arc::new(Mutex::new(CURRENT.to_owned()));
        let (endpoint, requests) = service(db.clone(), health, Arc::new(Mutex::new("")));
        deploy(&ctx, &endpoint);
        let asked = || requests.try_iter().collect::<Vec<_>>();
        let run = || train(&ctx, &copy, ("autogluon", "classification", "grupa"));
        let ready = || options(db, node, DEFAULT_ORG_ID, &owner.user_id, &copy);

        // What is known of the source is no answer about its copy.
        assess(&ctx, &source, &raw, "excluded");
        for (status, rule) in [
            (None, "training_copy_unchecked"),
            (Some("failed"), "training_copy_undecided"),
            (Some("uncertain"), "training_copy_undecided"),
            (Some("detected"), "training_copy_detected"),
            (Some("confirmed"), "training_copy_confirmed"),
        ] {
            if let Some(status) = status {
                assess(&ctx, &copy, &bytes, status);
            }
            let refusal = format!("privacy review required ({rule})");
            assert_eq!(run().unwrap_err().message, refusal);
            assert_eq!(ready().unwrap_err().to_string(), refusal);
            assert_eq!(asked(), ["/health"]);
            let recorded = "SELECT CAST(count(*) AS TEXT) FROM ml_jobs WHERE operation=?1";
            assert_eq!(text(db, recorded, "training.autogluon"), "0");
        }

        let decide = |scope: &OrgContext, personal: bool| {
            decide(&ctx, scope, (&copy, &bytes), personal, &[EMAIL])
        };
        let reviewer = inspector(db);
        assess(&ctx, &source, &raw, "confirmed");
        assert!(matches!(decide(owner, false), Err(Error::Denied)));
        decide(&reviewer, false).unwrap();
        let DataResult::TrainingTargets { releases } = ready().unwrap() else {
            panic!()
        };
        assert_eq!(releases[0].scope, source.dataset_id);
        assert_eq!(run().unwrap().leaderboard.len(), 2);
        assert_eq!(asked()[..2], ["/health", "/train_tabular"]);
        let personal = "SELECT personal FROM ml_jobs WHERE operation=?1";
        assert_eq!(text(db, personal, "training.autogluon"), "no");

        // The decision may change between the start and the moment the worker takes the data.
        let training = Training::begin(
            &ctx,
            &copy.project_id,
            &copy,
            &bytes,
            "autogluon",
            "classification",
            None,
            None,
            Some("1.4.0"),
        )
        .unwrap();
        let taken = || pinned_bytes(db, &owner.user_id, &copy.dataset_id, &training.id);
        assert_eq!(taken().unwrap(), bytes);
        let enable = |on: bool| {
            let conn = db.write().unwrap();
            conn.execute(
                "UPDATE compliance_releases SET profile=json_set(profile,'$.enabled',json(?2))
                 WHERE scope=?1",
                params![source.dataset_id, on.to_string()],
            )
            .unwrap();
        };
        enable(false);
        assert!(matches!(
            still_cleared(db, &training.id),
            Err(Error::Review("training_review_expired"))
        ));
        enable(true);
        still_cleared(db, &training.id).unwrap();
        decide(&reviewer, true).unwrap();
        assert!(matches!(
            taken(),
            Err(Error::Review("training_copy_confirmed"))
        ));
    }

    /// A node without a connection once assessed a copy after a person had confirmed personal data
    /// in it. Its "not detected" arrived later, took the place of the decision and the copy was
    /// trained on. A finding the person had not seen when excluding was hidden the same way.
    #[test]
    fn no_automatic_result_opens_a_confirmed_copy_and_a_late_finding_closes_an_excluded_one() {
        use crate::compliance::governance::replication::{write, Change};
        let (ctx, source, raw) = studio();
        let (db, node) = (&ctx.state.db, &ctx.state.local_node_id);
        let owner = require_write(&ctx).unwrap();
        let (copy, bytes) = approved_copy(&ctx, &source, &raw);
        let (endpoint, _requests) = service(
            db.clone(),
            Arc::new(Mutex::new(CURRENT.to_owned())),
            Arc::new(Mutex::new("")),
        );
        deploy(&ctx, &endpoint);
        let run = || match train(&ctx, &copy, ("autogluon", "classification", "grupa")) {
            Ok(_) => String::new(),
            Err(refusal) => refusal.message,
        };
        let refused = |rule: &str| format!("privacy review required ({rule})");
        // A result as another node made it, without a word about what is known here.
        let arrives = |status: &str, categories: &[&str], at: &str| {
            let input = register(db, node, DEFAULT_ORG_ID, &copy, &bytes).unwrap();
            let assessment = AssetAssessment {
                assessment_id: id(),
                version_id: input.version_id,
                status: status.into(),
                categories: categories.iter().map(|&category| category.into()).collect(),
                reason: "full_text".into(),
                detector: Some("detector".into()),
                task_id: None,
                actor_id: "catalog.ml_studio".into(),
                created_at: at.into(),
            };
            let asset = input.asset_id;
            commit(db, |tx| {
                write(
                    tx,
                    DEFAULT_ORG_ID,
                    None,
                    Change::Assessment { asset, assessment },
                )
            })
            .unwrap();
        };
        let reviewer = inspector(db);
        let decide = |personal: bool, shown: &[&str]| {
            decide(&ctx, &reviewer, (&copy, &bytes), personal, shown)
        };
        let (past, future) = ("2020-01-01T00:00:00.000000Z", "2099-01-01T00:00:00.000000Z");

        decide(true, &[]).unwrap();
        assess(&ctx, &copy, &bytes, "not_detected");
        assert_eq!(run(), refused("training_copy_confirmed"));
        for status in ["not_detected", "pending"] {
            arrives(status, &[], future);
            assert_eq!(run(), refused("training_copy_confirmed"));
        }

        // The person decides last although the clock of the other node is far ahead.
        decide(false, &[]).unwrap();
        assert_eq!(run(), "");
        arrives("detected", &[EMAIL], past);
        assert_eq!(run(), refused("training_copy_detected"));
        assert!(matches!(decide(false, &[]), Err(Error::Conflict)));
        decide(false, &[EMAIL]).unwrap();
        arrives("detected", &[EMAIL], future);
        assert_eq!(run(), "");

        // Confirmed between two models of one comparison: the second never learns.
        let training = Training::begin(
            &ctx,
            &copy.project_id,
            &copy,
            &bytes,
            "autogluon",
            "classification",
            None,
            None,
            Some("1.4.0"),
        )
        .unwrap();
        let task = training.id.clone();
        training.fit("first", "test", || Ok(())).unwrap().1.unwrap();
        decide(true, &[EMAIL]).unwrap();
        let next = training.fit("second", "test", || -> anyhow::Result<()> { panic!() });
        assert!(matches!(
            next,
            Err(Error::Review("training_copy_confirmed"))
        ));
        assert!(matches!(
            pinned_bytes(db, &owner.user_id, &copy.dataset_id, &task),
            Err(Error::Review("training_copy_confirmed"))
        ));
        let models = "SELECT group_concat(model_id) FROM ml_job_attempts
                      WHERE task_id=?1 AND model_role='training'";
        assert_eq!(text(db, models, &task), "first");
    }
}
