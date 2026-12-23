// ===== File: scheduler/action.rs - the kinds of things a schedule can start =====
//
// A schedule says WHEN; what then happens is a `ScheduledAction`. Another kind
// of work is one more implementation: it names itself (`kind`, stored in
// `scheduled_jobs.target_type`), lists what may be picked, checks a schedule
// before it is saved and does one run. It is added to `actions` below; the
// times, the server that starts it, the record of runs and the time limit are
// the same for every kind.

use std::sync::Arc;

use anyhow::anyhow;
use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::store::{ScheduledJob, SYSTEM};
use super::{FailedStep, ScheduleError, SchedulerAction};
use crate::addon::AddonManager;
use crate::compliance::governance::jobs::Behalf;
use crate::db::models::DbFlow;
use crate::db::{repository, DbPool};
use crate::flow_engine::block_names::flow_block_names;
use crate::flow_engine::dispatcher::{DispatchError, FlowActor, FlowDispatcher, FlowOrigin};
use crate::flow_engine::envelope::{TraceStatus, TraceStep};

/// The list on the screen is one select, so it has an end.
const MOST_FLOWS: i64 = 1000;

/// One run of a schedule.
pub struct Start {
    pub job: ScheduledJob,
    /// Also the correlation id of everything the run starts, so that the Events
    /// screen shows it.
    pub run_id: String,
    pub input: Value,
    /// Whose rights the run has: the author, or whoever pressed "Run now".
    pub user_id: String,
    pub by_hand: bool,
    /// Set when the time of the run is over.
    pub cancel: CancellationToken,
}

#[async_trait]
pub trait ScheduledAction: Send + Sync {
    fn kind(&self) -> &'static str;

    /// What an administrator may pick on the screen.
    fn choices(&self) -> anyhow::Result<Vec<SchedulerAction>>;

    /// Refuses a schedule its author could not run, before it is saved.
    fn check(&self, job: &ScheduledJob, input: &Value) -> Result<(), ScheduleError>;

    /// Does the work of one run. The rights are checked here again: since the
    /// schedule was saved its author may have lost them.
    async fn run(&self, start: Start) -> Result<Value, ScheduleError>;
}

pub(super) fn actions(
    db: &DbPool,
    addons: Option<Arc<AddonManager>>,
    flows: Option<Arc<FlowDispatcher>>,
) -> Vec<Arc<dyn ScheduledAction>> {
    let db = db.clone();
    vec![
        Arc::new(AddonAction {
            db: db.clone(),
            addons,
        }),
        Arc::new(FlowAction { db, flows }),
    ]
}

/// A tool of an installed addon.
pub struct AddonAction {
    db: DbPool,
    addons: Option<Arc<AddonManager>>,
}

impl AddonAction {
    pub const KIND: &'static str = "addon_action";
}

#[async_trait]
impl ScheduledAction for AddonAction {
    fn kind(&self) -> &'static str {
        Self::KIND
    }

    fn choices(&self) -> anyhow::Result<Vec<SchedulerAction>> {
        let mut found = Vec::new();
        for (addon_id, manifest) in enabled_addons(&self.db)? {
            found.extend(manifest.tools.into_iter().map(|tool| SchedulerAction {
                target_type: Self::KIND.into(),
                addon_id: addon_id.clone(),
                display_name: tool.name.clone(),
                action_id: tool.name,
                description: tool.description,
                parameters_schema: tool.parameters_schema.to_string(),
            }));
        }
        Ok(found)
    }

    fn check(&self, job: &ScheduledJob, input: &Value) -> Result<(), ScheduleError> {
        if !input.is_object() {
            return Err(ScheduleError::Refused("input"));
        }
        let known = enabled_addons(&self.db)?.into_iter().any(|(id, manifest)| {
            id == job.target_addon_id
                && manifest
                    .tools
                    .iter()
                    .any(|tool| tool.name == job.target_action_id)
        });
        known.then_some(()).ok_or(ScheduleError::Refused("action"))
    }

    async fn run(&self, start: Start) -> Result<Value, ScheduleError> {
        let addons = self.addons.clone();
        let addons = addons.ok_or(ScheduleError::Refused("unavailable"))?;
        // Every run goes through `call_tool_scheduled`, so what the tool starts
        // inside core is on record as the work of THIS schedule and not as
        // something an addon decided. The jobs of core itself have no person
        // behind them and no rights to check.
        let behalf = (start.user_id != SYSTEM).then(|| {
            if start.by_hand {
                Behalf::Request(start.user_id.clone())
            } else {
                Behalf::Schedule(start.user_id.clone())
            }
        });
        let call = move || {
            let org_id = start.job.org_id();
            addons.call_tool_scheduled(
                &start.job.target_addon_id,
                &start.job.target_action_id,
                start.input,
                behalf,
                &start.job.id,
                org_id,
            )
        };
        let done = tokio::task::spawn_blocking(call).await;
        Ok(done.map_err(anyhow::Error::from)??)
    }
}

/// The enabled addons whose manifest can be read.
pub(super) fn enabled_addons(
    db: &DbPool,
) -> anyhow::Result<Vec<(String, crate::addon::AddonManifest)>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare(
        "SELECT addon_id, manifest_json FROM addons WHERE is_enabled = 1 ORDER BY name, addon_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (addon_id, manifest) = row?;
        match crate::addon::lifecycle::parse_manifest_toml(&manifest) {
            Ok(manifest) => found.push((addon_id, manifest)),
            Err(error) => tracing::warn!("scheduler: manifest of '{addon_id}': {error}"),
        }
    }
    Ok(found)
}

/// A flow, run on the data written in the schedule.
pub struct FlowAction {
    db: DbPool,
    flows: Option<Arc<FlowDispatcher>>,
}

impl FlowAction {
    pub const KIND: &'static str = "flow";

    fn flows(&self) -> Result<&Arc<FlowDispatcher>, ScheduleError> {
        let flows = self.flows.as_ref();
        flows.ok_or(ScheduleError::Refused("unavailable"))
    }

    /// Why a flow did not start, in the words of this screen: an author who
    /// lost the right does something else than one whose flow is switched off.
    fn refusal(&self, flows: &FlowDispatcher, error: DispatchError) -> ScheduleError {
        let DispatchError::Denied { flow_id } = &error else {
            return ScheduleError::Internal(anyhow!(error));
        };
        match flows.process_flow_status(flow_id) {
            Ok(None) => ScheduleError::Refused("flow_gone"),
            Ok(Some(status)) if status != "active" => ScheduleError::Refused("flow_off"),
            Ok(Some(_)) => ScheduleError::Refused("no_right"),
            Err(error) => ScheduleError::Internal(anyhow!(error)),
        }
    }

    /// Names the block a run stopped at. The last failed step with this very
    /// text is the one: a failure the author led on to a branch is not the end.
    fn stopped(&self, flow_id: &str, trace: &[TraceStep], reason: String) -> ScheduleError {
        let failed = trace.iter().rev().find(
            |step| matches!(&step.status, TraceStatus::Error { message } if *message == reason),
        );
        let Some(failed) = failed else {
            return ScheduleError::Internal(anyhow!(reason));
        };
        let label = flow_block_names(&self.db, flow_id)
            .remove(&failed.node_id)
            .and_then(|block| block.label);
        let step = FailedStep {
            label,
            kind: failed.node_type.clone(),
        };
        ScheduleError::Step { step, reason }
    }
}

#[async_trait]
impl ScheduledAction for FlowAction {
    fn kind(&self) -> &'static str {
        Self::KIND
    }

    fn choices(&self) -> anyhow::Result<Vec<SchedulerAction>> {
        let flows = repository::list_flows(&self.db, 0, MOST_FLOWS)?;
        let active = |flow: &DbFlow| flow.status == "active" && !flow.is_system;
        Ok(flows
            .into_iter()
            .filter(active)
            .map(|flow| SchedulerAction {
                target_type: Self::KIND.into(),
                addon_id: String::new(),
                action_id: flow.id,
                display_name: flow.name,
                description: flow.description.unwrap_or_default(),
                parameters_schema: "{}".into(),
            })
            .collect())
    }

    fn check(&self, job: &ScheduledJob, _input: &Value) -> Result<(), ScheduleError> {
        let flows = self.flows()?;
        let author = job.created_by_user_id.as_deref().unwrap_or_default();
        flows
            .authorize_flow_run(
                &job.target_action_id,
                author,
                job.org_id(),
                FlowOrigin::Scheduler,
            )
            .map(|_| ())
            .map_err(|error| self.refusal(flows, error))
    }

    async fn run(&self, start: Start) -> Result<Value, ScheduleError> {
        let flows = self.flows()?;
        let flow_id = start.job.target_action_id.clone();
        let mut meta = flows
            .authorize_flow_run(
                &flow_id,
                &start.user_id,
                start.job.org_id(),
                FlowOrigin::Scheduler,
            )
            .map_err(|error| self.refusal(flows, error))?;
        meta.correlation_id = Some(start.run_id);
        meta.cancel_token = start.cancel;
        let input = crate::routing::chat::document_envelope(
            start.input,
            FlowOrigin::Scheduler,
            FlowActor::user(&start.user_id),
            &flows.blobs(),
        )
        .await?;
        let outcome = flows
            .dispatch_by_flow_id(flow_id, input, meta)
            .await
            .map_err(|error| self.refusal(flows, error))?;
        match outcome.error {
            Some(reason) => Err(self.stopped(&start.job.target_action_id, &outcome.trace, reason)),
            // The answer is on the Events screen, under its own rules of who
            // may read it and how long it is kept.
            None => Ok(Value::Null),
        }
    }
}
