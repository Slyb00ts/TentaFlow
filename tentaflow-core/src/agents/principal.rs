// ===== File: agents/principal.rs - AgentPrincipal: the identity a harness run
// acts under. Threads user_id/org_id into addon tool permission checks
// (Harness §3.3). A run ALWAYS has a principal; `user_id == None` is the
// unattended-call case where addon tools are denied (core.* still work). =====

use crate::auth::actor::ActorKind;
use crate::db::models::DbAgentRun;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};

/// Principal of an agent run. `user_id` gates every addon tool call through the
/// addon permission engine; `org_id` attributes the run for compliance audit.
/// Children (spawned agents) inherit the parent principal verbatim (§3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPrincipal {
    /// Owning user. `None` = unattended (external call without a session):
    /// addon tools are denied (permission_checker has no user to grant for),
    /// only core.* builtins run.
    pub user_id: Option<String>,
    /// Owning organization for compliance attribution (multi-tenant).
    pub org_id: Option<String>,
    /// §2.5 - provenance of the run: where the request that started this agent
    /// entered the system. A child agent inherits it verbatim, so a sub-agent
    /// three levels down still reports the Code Studio / chat / API entry that
    /// set the whole chain in motion.
    pub origin: FlowOrigin,
    /// §2.5 - the authenticated caller behind the run, inherited by children
    /// alongside `origin`. An API key stays an API key: nothing derives this
    /// from `user_id`, because that would report a service key as a user.
    pub actor: FlowActor,
    /// §2.5 - ties every run in the chain to the audit / compliance trail of
    /// the turn that started it. Inherited by children like the rest.
    pub correlation_id: Option<String>,
}

impl AgentPrincipal {
    /// Whether the run acts as the service account of a `bus_consume` flow: the
    /// bus reactor started it under an API key bound to no user. The flow was
    /// authorised at save time for its own top-level nodes only, so such a run
    /// may not start sub-agents (they would inherit the key unchecked).
    pub fn is_bus_service_account(&self) -> bool {
        self.origin == FlowOrigin::Bus
            && self.actor.kind() == ActorKind::ApiKey
            && self.actor.user_id().is_none()
    }

    /// §2.5: `origin` and `actor` are mandatory positional arguments - there is
    /// no defaulted variant and no optional stamping step, so a caller that
    /// does not say where a run came from fails to COMPILE rather than
    /// reporting an invented `agent` origin with an actor guessed from
    /// `user_id`. `correlation_id` starts empty; a caller holding the turn's
    /// audit key sets it with [`AgentPrincipal::with_correlation_id`].
    pub fn new(
        user_id: Option<String>,
        org_id: Option<String>,
        origin: FlowOrigin,
        actor: FlowActor,
    ) -> Self {
        Self {
            user_id,
            org_id,
            origin,
            actor,
            correlation_id: None,
        }
    }

    /// A run started directly by a user with no outer entry point behind it:
    /// origin `agent`, the user as the actor. Both values are stated by this
    /// constructor's contract, not defaulted for a caller who forgot them.
    pub fn user(user_id: impl Into<String>) -> Self {
        let user_id = user_id.into();
        Self {
            actor: FlowActor::user(user_id.clone()),
            user_id: Some(user_id),
            org_id: None,
            origin: FlowOrigin::Agent,
            correlation_id: None,
        }
    }

    /// Rebuilds the principal a persisted run acted under, from its row.
    ///
    /// This is a READ, not a derivation: `actor_kind` / `actor_id` /
    /// `actor_user_id` come back exactly as they were written, so an API key
    /// stays an API key. `None` when `origin` or `actor_kind` is not a spelling
    /// [`FlowOrigin::as_str`] / [`ActorKind::as_str`] produces - an unreadable
    /// stamp must REFUSE - including a run written BEFORE migration v135, whose
    /// columns are NULL. Falling back to "a user named by `user_id`" is how a
    /// service key gets reported as a person, and a fallback chain here would be
    /// invisible at exactly the moment it lies.
    pub fn from_run_row(run: &DbAgentRun) -> Option<Self> {
        let origin = FlowOrigin::parse(run.origin.as_deref()?)?;
        let actor_kind = ActorKind::parse(run.actor_kind.as_deref()?)?;
        Some(Self {
            user_id: run.user_id.clone(),
            org_id: run.org_id.clone(),
            origin,
            actor: FlowActor::from_parts(
                actor_kind,
                run.actor_id.clone(),
                run.actor_user_id.clone(),
            ),
            correlation_id: run.correlation_id.clone(),
        })
    }

    /// Ties the run to the audit trail of the turn that started it.
    pub fn with_correlation_id(mut self, correlation_id: Option<String>) -> Self {
        self.correlation_id = correlation_id;
        self
    }

    /// `Some(user_id)` when addon tool permission checks are possible. Used by
    /// the tool catalog to skip addon tools entirely for unattended runs.
    pub fn user_id(&self) -> Option<&str> {
        self.user_id.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::models::{AgentParams, NewAgentRun};
    use crate::db::repository;
    use std::path::Path;

    fn db_with_agent(agent_id: &str) -> crate::db::DbPool {
        let pool = crate::db::init(Path::new(":memory:")).expect("in-memory db");
        repository::upsert_agent(
            &pool,
            &AgentParams {
                runtime_json: crate::agents::LLM_RUNTIME_JSON,
                id: agent_id,
                name: agent_id,
                display_name: Some("Runner"),
                description: "provenance round-trip fixture",
                system_prompt: None,
                model: None,
                tools_json: "[]",
                skills_json: "{}",
                params_json: "{}",
                max_iterations: 3,
                timeout_secs: 30,
                max_subagents: 2,
                max_spawn_depth: 2,
                flow_id: None,
                routable: false,
                is_enabled: true,
                on_child_complete: "notify",
                allowed_agents_json: None,
                actor_user_id: None,
            },
        )
        .expect("agent");
        pool
    }

    /// §3 invariant 1 / rule 2 (no fallback chains): a stamp we cannot read is a
    /// REFUSAL, not a default. Returning `system` (or a user derived from
    /// `user_id`) here would be a lie the event log then keeps forever.
    #[test]
    fn unreadable_stamp_refuses_instead_of_defaulting() {
        let pool = db_with_agent("runner");
        repository::create_agent_run(
            &pool,
            &NewAgentRun {
                id: "run-3",
                agent_id: "runner",
                parent_run_id: None,
                flow_execution_id: None,
                user_id: Some("u-1"),
                org_id: None,
                prompt: "x",
                origin: "from_the_future",
                actor_kind: ActorKind::User.as_str(),
                actor_id: Some("u-1"),
                actor_user_id: Some("u-1"),
                correlation_id: None,
            },
        )
        .expect("create run");
        let row = repository::get_agent_run(&pool, "run-3")
            .expect("read run")
            .expect("run exists");
        assert!(AgentPrincipal::from_run_row(&row).is_none());

        repository::create_agent_run(
            &pool,
            &NewAgentRun {
                id: "run-4",
                agent_id: "runner",
                parent_run_id: None,
                flow_execution_id: None,
                user_id: Some("u-1"),
                org_id: None,
                prompt: "x",
                origin: FlowOrigin::Chat.as_str(),
                actor_kind: "robot",
                actor_id: Some("u-1"),
                actor_user_id: None,
                correlation_id: None,
            },
        )
        .expect("create run");
        let row = repository::get_agent_run(&pool, "run-4")
            .expect("read run")
            .expect("run exists");
        assert!(AgentPrincipal::from_run_row(&row).is_none());
    }
}
