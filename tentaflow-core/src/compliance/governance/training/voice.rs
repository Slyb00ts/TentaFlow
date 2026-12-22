// ============ File: voice.rs - Bind a speech training to every single recording it uses and to the weights it starts from. ============

use super::{project_editor, Training};
use crate::compliance::governance::{policy, Error, Result};
use crate::dispatch::{ml_studio::require_write, HandlerContext};
use rusqlite::params;
use std::collections::BTreeMap;
use tentaflow_protocol::compliance::TaskInput;

pub(crate) const ENGINE: &str = "speech";
/// The catalogue kind of one recording.
pub(crate) const KIND: &str = "speech_sample";
/// One change of the evidence names every recording, and it has to fit a message between nodes.
pub(crate) const MAX_RECORDINGS: usize = 4096;
/// A strict policy trains on approved copies only. Masking a transcript leaves the voice as it
/// was, so there is no copy of a recording to approve.
const NO_COPY: &str = "voice_has_no_copy";

/// Whether the caller may train on the recordings of the project now. Asked with the request and
/// once more before the trainer starts: fetching the weights takes long enough for a right or the
/// policy to change.
pub(crate) fn authorize(ctx: &HandlerContext, project: &str) -> Result<()> {
    project_editor(ctx, project)?;
    let org = &require_write(ctx).map_err(|_| Error::Denied)?.org_id;
    let conn = ctx.state.db.read().map_err(|_| Error::Unavailable)?;
    if policy::current(&conn, org)?.0 == "strict" {
        return Err(Error::Review(NO_COPY));
    }
    Ok(())
}

impl Training {
    /// `locate` finds the commit of the weights this node would use. It may ask the public hub, so
    /// it runs only where no version is approved and the policy lets the training happen at all.
    /// `create` stores the run under the identity of its evidence. A refusal, also for want of a
    /// commit, stays in the evidence as a rejected attempt.
    pub(crate) fn on_recordings(
        ctx: &HandlerContext,
        project: &str,
        recordings: Vec<TaskInput>,
        model: &str,
        locate: impl FnOnce() -> anyhow::Result<String>,
        create: impl FnOnce(&Training) -> anyhow::Result<()>,
    ) -> anyhow::Result<Self> {
        let allowed = match authorize(ctx, project) {
            Ok(()) => true,
            Err(Error::Review(_)) => false,
            Err(error) => return Err(error.into()),
        };
        if recordings.len() > MAX_RECORDINGS {
            return Err(Error::Review("too_many_inputs").into());
        }
        let pinned = {
            let scope = require_write(ctx).map_err(|_| Error::Denied)?;
            let conn = ctx.state.db.read().map_err(|_| Error::Unavailable)?;
            let service = format!("mlstudio/{}/{ENGINE}", ctx.state.local_node_id);
            policy::pin(&conn, &scope.org_id, &service, model)?.is_some()
        };
        let (measured, unknown) = match (allowed && !pinned).then(locate) {
            Some(Ok(commit)) => (Some(commit), None),
            Some(Err(error)) => (None, Some(error)),
            None => (None, None),
        };
        let opened = Self::open(
            ctx,
            recordings,
            false,
            ENGINE,
            model,
            measured.as_deref(),
            None,
            None,
            None,
        );
        let mut training = match opened {
            Ok(training) => training,
            Err(Error::Review(rule)) => {
                return Err(match unknown {
                    Some(error) => error,
                    None if !allowed || rule == "approved_training_copy_required" => {
                        Error::Review(NO_COPY).into()
                    }
                    None => Error::Review(rule).into(),
                })
            }
            Err(error) => return Err(error.into()),
        };
        create(&training)?;
        training.pending = true;
        Ok(training)
    }

    /// The content version of every recording in the evidence, by the id of its sample.
    pub(crate) fn recordings(&self) -> Result<BTreeMap<String, String>> {
        let conn = self.db.read().map_err(|_| Error::Unavailable)?;
        let mut statement = conn.prepare(
            "SELECT a.native_id,v.digest FROM ml_job_inputs i
             JOIN data_versions v ON v.org_id=i.org_id AND v.asset_id=i.asset_id AND v.version_id=i.version_id
             JOIN data_assets a ON a.org_id=v.org_id AND a.asset_id=v.asset_id
             WHERE i.org_id=?1 AND i.task_id=?2 AND a.kind=?3",
        )?;
        let found = statement
            .query_map(params![self.trace.org, self.id, KIND], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(found)
    }
}
