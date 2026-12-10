// ===== File: agents/service.rs - AgentService: thin harness service wiring
// registry access, tool catalog resolution and core.* builtin execution. It
// does NOT run the agent loop - the loop is a Flow Builder flow (Harness §3.4).
// Constructed in main.rs and pinned into FlowDispatcher's AgentServiceSlot so
// the phase-3 blocks (agent_context, tool_exec) read it. =====

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;

use crate::addon::tool_dispatch::{ToolCallResult, ToolDispatcher};
use crate::addon::AddonManager;
use crate::compliance::ai_gateway::{AiGateway, ToolExecution};
use crate::db::{models::DbAgent, repository, DbPool};
use crate::flow_engine::dispatchers::LlmToolSpec;
use crate::flow_engine::envelope::LlmToolCall;
use crate::flow_engine::node_adapter::ExecutionContext;
use crate::processes::agent_sink::{
    allow_list_json, binding_in_meta, sealed_meta, step_tool_list, MetaBinding,
};

use super::builtins::{execute_core_tool, is_core_tool, CoreToolName};
use super::catalog::{tool_in_allowlist, ToolCatalog};
use super::principal::AgentPrincipal;

/// Agent skill selection (`agents.skills_json`): explicit names plus tag
/// queries. Both default to empty so a `{}` selection yields no skills.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct SkillSelection {
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
}

/// The harness service. Owns its own dependencies (no ServiceManager / god
/// object): the DB pool for registry + skill reads, and the AddonManager that
/// backs both the tool catalog (live tool list + permission checks) and the
/// ToolDispatcher used to execute addon tool calls.
pub struct AgentService {
    db: DbPool,
    addon_manager: Arc<AddonManager>,
    tool_dispatcher: ToolDispatcher,
}

impl AgentService {
    pub fn new(db: DbPool, addon_manager: Arc<AddonManager>) -> Self {
        let tool_dispatcher = ToolDispatcher::new(addon_manager.clone());
        Self {
            db,
            addon_manager,
            tool_dispatcher,
        }
    }

    // ------------------------------------------------------------------
    // Registry access
    // ------------------------------------------------------------------

    /// Loads an agent definition by id. `None` when the id is unknown.
    pub fn get_agent(&self, id: &str) -> Result<Option<DbAgent>> {
        repository::get_agent(&self.db, id)
    }

    /// Loads an agent definition by name (soft-unique - oldest row wins).
    pub fn get_agent_by_name(&self, name: &str) -> Result<Option<DbAgent>> {
        repository::get_agent_by_name(&self.db, name)
    }

    /// The model to use when an agent definition names none. A fresh install
    /// seeds every agent with `model = NULL`, so without this the first turn of
    /// a new deployment dies in the llm block with "no model" - a message that
    /// names the node config and the envelope, neither of which the operator
    /// set. See `services_repo::models::default_llm_model` for what counts.
    pub fn default_llm_model(&self) -> Option<String> {
        let conn = self.db.read().ok()?;
        crate::services_repo::models::default_llm_model(&conn)
            .ok()
            .flatten()
    }

    /// Direct DB handle - the agent_context block uses it to read the skills
    /// repository (skills index) and create the `agent_runs` row. Sharing the
    /// pool keeps the service the single owner of agent-domain persistence.
    pub fn db(&self) -> &DbPool {
        &self.db
    }

    /// The node's settings key. `delegate_cli` needs it to open the Code Studio
    /// vault row holding the provider credential (§5.2) - the key is per node,
    /// which is what makes that credential node-local.
    pub fn settings_cipher(&self) -> &Arc<crate::crypto::SettingsCipher> {
        self.addon_manager.settings_cipher()
    }

    // ------------------------------------------------------------------
    // Skills index
    // ------------------------------------------------------------------

    /// Resolves the skill index a model sees for one agent (Hermes-style
    /// `<available_skills>`): every active skill admitted by the agent's
    /// `skills_json` allowlist (`{"names":[...],"tags":[...]}`), as `(name,
    /// description)` pairs. The agent_context block renders these into the
    /// system prompt with the "load with core.skill_view" directive (§3.2,
    /// §3.4). Deduplicated, name-ordered, so the index is deterministic.
    pub fn skill_index(&self, skills_json: &str) -> Result<Vec<(String, String)>> {
        use std::collections::BTreeMap;

        let sel: SkillSelection = serde_json::from_str(skills_json).unwrap_or_default();
        let mut out: BTreeMap<String, String> = BTreeMap::new();

        for name in &sel.names {
            if let Some(skill) = repository::get_skill_by_name(&self.db, name)? {
                if skill.status == "active" {
                    out.insert(skill.name, skill.description);
                }
            }
        }
        for tag in &sel.tags {
            let filter = crate::db::models::SkillListFilter {
                source: None,
                status: Some("active"),
                tag: Some(tag.as_str()),
            };
            for skill in repository::list_skills(&self.db, &filter)? {
                out.insert(skill.name, skill.description);
            }
        }
        Ok(out.into_iter().collect())
    }

    // ------------------------------------------------------------------
    // Addon index
    // ------------------------------------------------------------------

    /// The addons a model may actually use this turn, derived from the RESOLVED
    /// tool catalog - the allowlist ∩ permission intersection is computed once,
    /// in `tool_catalog_from_allowlist`, and this reads its result. An addon the
    /// principal cannot call therefore never appears in the prompt.
    ///
    /// Order follows first appearance in `specs` (i.e. the registry order the
    /// tools were advertised in), deduplicated. `core.*` builtins carry no addon
    /// and are skipped; an instance whose row disappeared between catalog
    /// resolution and this read contributes nothing to describe.
    pub fn addon_index(&self, specs: &[LlmToolSpec]) -> Result<Vec<repository::AddonPromptInfo>> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for spec in specs {
            let Some((addon_id, _)) = spec.name.split_once('.') else {
                continue;
            };
            if addon_id == super::builtins::CORE_ADDON_ID || !seen.insert(addon_id.to_string()) {
                continue;
            }
            if let Some(info) = repository::get_addon_prompt_info(&self.db, addon_id)? {
                out.push(info);
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Tool catalog
    // ------------------------------------------------------------------

    /// Resolves the LlmToolSpec list a model sees for `agent` under
    /// `principal`: addon tools admitted by the agent's allowlist AND granted
    /// to the principal, plus the allowed core.* builtins (§3.1, §3.3). Reads
    /// the live addon tool list and per-addon "llm" permission for the
    /// principal's user. The sub-agent control builtins surface only when the
    /// agent may spawn (`max_subagents > 0`, §3.6).
    pub fn tool_catalog(&self, agent: &DbAgent, principal: &AgentPrincipal) -> Vec<LlmToolSpec> {
        self.tool_catalog_from_allowlist(&agent.tools_json, principal, agent.max_subagents > 0)
    }

    /// Same as `tool_catalog` but driven by a raw allowlist JSON + an explicit
    /// `can_spawn` flag - the harness passes the agent's `tools_json` through
    /// flow variables, so the block can resolve the catalog without re-loading
    /// the agent row.
    pub fn tool_catalog_from_allowlist(
        &self,
        tools_json: &str,
        principal: &AgentPrincipal,
        can_spawn: bool,
    ) -> Vec<LlmToolSpec> {
        let addon_tools = self.addon_manager.list_tools();
        let checker = self.addon_manager.permission_checker();
        let user_id = principal.user_id().map(|s| s.to_string());
        let mut specs =
            ToolCatalog::resolve(tools_json, principal, &addon_tools, can_spawn, |addon_id| {
                // No user → no addon tool admission (the catalog already short-
                // circuits, but keep the check explicit). Admin bypass and grant
                // logic live entirely in the permission engine.
                match user_id.as_deref() {
                    Some(uid) => checker
                        .check(
                            addon_id,
                            uid,
                            crate::addon::permissions::LLM_PERMISSION_ID,
                            None,
                        )
                        .is_granted(),
                    None => false,
                }
            });
        // A flow runs as the user who asked, so a run without one is offered
        // none - the same rule as for addon tools.
        if principal.user_id().is_some() {
            match super::flow_tools::declared(&self.db) {
                Ok(flows) => specs.extend(
                    flows
                        .iter()
                        .filter(|flow| tool_in_allowlist(tools_json, &flow.public_name(), None))
                        .map(|flow| flow.spec()),
                ),
                Err(error) => tracing::warn!("flow tools unavailable: {error:#}"),
            }
        }
        specs
    }

    // ------------------------------------------------------------------
    // Tool dispatch
    // ------------------------------------------------------------------

    /// True when `name` is a core.* builtin (dispatched in Core, not WASM).
    pub fn is_core_tool(&self, name: &str) -> bool {
        is_core_tool(name)
    }

    /// LLM-facing specs of every core builtin - used to advertise builtins
    /// independent of an agent allowlist (e.g. the tools-catalog protocol).
    pub fn core_tool_specs(&self) -> Vec<LlmToolSpec> {
        CoreToolName::all().iter().map(|c| c.spec()).collect()
    }

    /// Executes one core.* builtin call. Synchronous (DB read + use_count bump);
    /// the tool_exec block runs it on a blocking thread. Returns the JSON result
    /// handed back to the model. Unknown / malformed core calls return an error
    /// the block shapes into a `[TOOL_ERROR]` tool result (model recovers).
    pub fn execute_core_tool(
        &self,
        name: &str,
        arguments: &serde_json::Value,
    ) -> Result<serde_json::Value> {
        execute_core_tool(&self.db, name, arguments)
    }

    /// Records one executed tool call against an agent run's latest AI event
    /// (§3.10). Best-effort: a missing run event or an audit write error is
    /// logged and swallowed - the tool loop must never abort on audit failure.
    pub fn record_tool_execution(&self, agent_run_id: &str, execution: &ToolExecution<'_>) {
        if let Err(e) = AiGateway::record_run_tool_execution(&self.db, agent_run_id, execution) {
            tracing::warn!("agent tool-execution audit failed (skipping): {e}");
        }
    }

    /// Executes one addon tool call through the revived ToolDispatcher.
    /// Permission enforcement happens inside `AddonManager::call_tool`; this is
    /// the synchronous wasmtime path the tool_exec block wraps in
    /// `spawn_blocking` (§2.12).
    /// Every registered addon tool definition, for callers that need a tool's
    /// declared properties rather than its result.
    pub fn addon_tool_catalog(&self) -> Vec<crate::addon::ToolDefinition> {
        self.tool_dispatcher.tool_catalog()
    }

    pub fn dispatch_addon_tool(
        &self,
        tool_name: &str,
        arguments: serde_json::Value,
        user_id: &str,
    ) -> Result<serde_json::Value> {
        self.tool_dispatcher
            .dispatch_tool_call(tool_name, arguments, user_id)
    }

    /// Executes one addon tool call made from a flow run (the tool_exec block):
    /// the call carries the run it belongs to and the organisation it acts in.
    /// `preauthorized` skips the addon permission check the way
    /// [`Self::dispatch_addon_tool_preauthorized`] does, with the same
    /// precondition: the grant was already adjudicated.
    pub fn dispatch_addon_tool_in_run(
        &self,
        tool_name: &str,
        arguments: serde_json::Value,
        user_id: &str,
        preauthorized: bool,
        parent: crate::flow_engine::dispatchers::ParentRun,
        expected_org: Option<&str>,
    ) -> Result<serde_json::Value> {
        self.tool_dispatcher.dispatch_tool_call_in_run(
            tool_name,
            arguments,
            user_id,
            preauthorized,
            parent,
            expected_org,
        )
    }

    /// Executes one addon tool call skipping the addon permission check - the
    /// harness already adjudicated a grant (§3.13 B, AllowOnce / AllowForRun
    /// retries). NEVER call without first gating permission via
    /// `permission_for_tool`.
    pub fn dispatch_addon_tool_preauthorized(
        &self,
        tool_name: &str,
        arguments: serde_json::Value,
        user_id: &str,
    ) -> Result<serde_json::Value> {
        self.tool_dispatcher
            .dispatch_tool_call_preauthorized(tool_name, arguments, user_id)
    }

    /// Resolves the live `"llm"` permission of `user_id` for the addon owning
    /// `tool_name` (the per-tool permission the harness gates on, §3.13 B).
    /// Returns the three-state result so the caller can distinguish an explicit
    /// deny from a NotConfigured deny (only the latter raises a grant card).
    pub fn permission_for_tool(
        &self,
        tool_name: &str,
        user_id: &str,
    ) -> crate::addon::permissions::PermissionResult {
        let addon_id = tool_name
            .split_once('.')
            .map(|(a, _)| a)
            .unwrap_or(tool_name);
        self.addon_manager
            .permission_checker()
            .check(addon_id, user_id, "llm", None)
    }

    /// Persists a principal-scoped `"llm"` grant for the addon owning
    /// `tool_name` (the `Always` decision, §3.13 B) and refreshes the permission
    /// cache so a retry passes immediately. `global` (admin-only, decided by the
    /// handler) writes the addon default instead of a per-user grant.
    pub fn persist_tool_grant(
        &self,
        tool_name: &str,
        user_id: &str,
        global: bool,
        actor_user_id: Option<&str>,
    ) -> Result<()> {
        let addon_id = tool_name
            .split_once('.')
            .map(|(a, _)| a)
            .unwrap_or(tool_name);
        if global {
            repository::upsert_permission_default(
                &self.db,
                addon_id,
                "llm",
                "allow",
                actor_user_id,
            )?;
        } else {
            repository::upsert_permission(
                &self.db,
                addon_id,
                "user",
                user_id,
                "llm",
                "allow",
                actor_user_id,
            )?;
        }
        // Refresh the proactive cache so the retried call sees the grant.
        self.addon_manager
            .permission_checker()
            .refresh_addon(addon_id);
        Ok(())
    }

    /// Whether a model-issued tool name is inside the agent's allowlist - the
    /// tool_exec block rejects out-of-surface calls before dispatch (§3.3).
    /// The package behind the called instance comes from the SAME live registry
    /// the catalog resolves against, so a package-level allowlist entry admits
    /// the call here exactly when it advertised the tool to the model.
    pub fn tool_allowed(&self, tools_json: &str, name: &str) -> bool {
        let package_id = name.split_once('.').and_then(|(addon_id, tool_name)| {
            self.addon_manager.tool_package_id(addon_id, tool_name)
        });
        tool_in_allowlist(tools_json, name, package_id.as_deref())
    }

    /// [`Self::tool_allowed`] for one run: a run spawned for a process step is
    /// limited to the agent's allow-list AND the step's own list (the
    /// intersection), and `core.task_complete` is open to it alone. Any other run
    /// is judged by the agent's list; the completion tool is never advertised to
    /// it and refuses to run (the sink checks the binding itself). A binding that
    /// is present but unreadable admits nothing, so damaging the entry can only
    /// shrink a run's surface.
    pub fn tool_allowed_in_run(
        &self,
        tools_json: &str,
        meta: &BTreeMap<String, serde_json::Value>,
        name: &str,
    ) -> bool {
        let sink = CoreToolName::TaskComplete.public_name();
        match binding_in_meta(meta) {
            MetaBinding::Absent => match step_tool_list(meta) {
                None => self.tool_allowed(tools_json, name),
                Some(step_tools) => {
                    self.tool_allowed(tools_json, name)
                        && self.tool_allowed(&allow_list_json(&step_tools), name)
                }
            },
            MetaBinding::Malformed => false,
            MetaBinding::Valid(binding) => {
                name == sink
                    || (self.tool_allowed(tools_json, name)
                        && self.tool_allowed(&binding.allowed_tools_json(), name))
            }
        }
    }

    /// The catalog a run's model sees, after the process-step narrowing: the
    /// same intersection as [`Self::tool_allowed_in_run`], with the completion
    /// tool added exactly when the run carries the binding.
    pub fn narrow_catalog_for_run(
        &self,
        mut specs: Vec<LlmToolSpec>,
        meta: &BTreeMap<String, serde_json::Value>,
    ) -> Vec<LlmToolSpec> {
        let sink = CoreToolName::TaskComplete;
        specs.retain(|spec| spec.name != sink.public_name());
        match binding_in_meta(meta) {
            MetaBinding::Absent => {
                if let Some(step_tools) = step_tool_list(meta) {
                    let allowed = allow_list_json(&step_tools);
                    specs.retain(|spec| self.tool_allowed(&allowed, &spec.name));
                }
            }
            MetaBinding::Malformed => specs.clear(),
            MetaBinding::Valid(binding) => {
                let allowed = binding.allowed_tools_json();
                specs.retain(|spec| self.tool_allowed(&allowed, &spec.name));
                specs.push(sink.spec());
            }
        }
        specs
    }

    /// The allowlist of the agent the harness pinned on the run
    /// (`envelope.meta["agent_id"]`). THE one loader: `tool_exec` and every
    /// deterministic block that runs a core verb read the surface here, so the
    /// graph can never out-rank the agent definition.
    ///
    /// No agent id, or an id that no longer resolves, yields `"[]"` - an empty
    /// surface rejects everything, which is the right answer for a
    /// misconfigured flow.
    pub fn agent_tools_json(&self, agent_id: Option<&str>) -> String {
        agent_id
            .and_then(|id| self.get_agent(id).ok().flatten())
            .map(|agent| agent.tools_json)
            .unwrap_or_else(|| "[]".to_string())
    }

    /// Fail-closed gate for a GRAPH block that runs a core verb on the agent's
    /// behalf (§10: `agents.tools_json` is the first sieve, before the PEP).
    ///
    /// A flow author dropping an `exec_command` block into the harness of a
    /// read-only agent must get the agent's answer, not the graph's: the block
    /// therefore passes exactly the sieve a model-issued call passes.
    ///
    /// The sieve is the run's own ([`Self::tool_allowed_in_run`]): inside a
    /// process step a graph block may not out-run the step's tool list either,
    /// and the step is read from the process model for the run the engine
    /// executes (`ctx`), not from meta that any node may have rewritten.
    pub fn require_core_tool(
        &self,
        ctx: &ExecutionContext,
        meta: &BTreeMap<String, serde_json::Value>,
        tool: CoreToolName,
    ) -> Result<()> {
        let name = tool.public_name();
        let agent_id = meta.get("agent_id").and_then(|v| v.as_str());
        let sealed = sealed_meta(&self.db, &ctx.request_id, ctx.nested_agent, meta);
        if self.tool_allowed_in_run(&self.agent_tools_json(agent_id), &sealed, name) {
            return Ok(());
        }
        let who = match agent_id {
            Some(id) => format!("agent '{id}'"),
            None => "this run (no agent pinned in meta.agent_id)".to_string(),
        };
        Err(anyhow::anyhow!(
            "'{name}' is not in the tool allowlist of {who}: a flow block runs the verb on the \
             agent's behalf, so it passes the same first sieve (agents.tools_json) as a call the \
             model issues"
        ))
    }

    /// Executes every call of one assistant turn for a run principal: core.*
    /// builtins run in Core, addon tools go through the ToolDispatcher. A call
    /// outside the agent allowlist, or to an unknown tool, becomes an error
    /// result (never an aborted batch - the model expects a reply per call id).
    /// An unattended principal (no user) can only run core builtins.
    pub fn process_tool_calls(
        &self,
        tools_json: &str,
        tool_calls: &[LlmToolCall],
        principal: &AgentPrincipal,
    ) -> Vec<ToolCallResult> {
        let mut results = Vec::with_capacity(tool_calls.len());
        for call in tool_calls {
            results.push(self.process_one_call(tools_json, call, principal));
        }
        results
    }

    fn process_one_call(
        &self,
        tools_json: &str,
        call: &LlmToolCall,
        principal: &AgentPrincipal,
    ) -> ToolCallResult {
        if !self.tool_allowed(tools_json, &call.name) {
            return error_result(call, format!("tool '{}' not in agent allowlist", call.name));
        }
        if is_core_tool(&call.name) {
            return self.run_core_call(call);
        }
        let Some(user_id) = principal.user_id() else {
            return error_result(
                call,
                format!("tool '{}' requires a user principal", call.name),
            );
        };
        let arguments = match serde_json::from_str::<serde_json::Value>(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        match self.dispatch_addon_tool(&call.name, arguments, user_id) {
            Ok(output) => ToolCallResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: serde_json::to_string(&output).unwrap_or_default(),
                success: true,
            },
            Err(e) => error_result(call, e.to_string()),
        }
    }

    fn run_core_call(&self, call: &LlmToolCall) -> ToolCallResult {
        let arguments = match serde_json::from_str::<serde_json::Value>(&call.arguments) {
            Ok(v) => v,
            Err(e) => return error_result(call, format!("invalid arguments JSON: {e}")),
        };
        match self.execute_core_tool(&call.name, &arguments) {
            Ok(output) => ToolCallResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: serde_json::to_string(&output).unwrap_or_default(),
                success: true,
            },
            Err(e) => error_result(call, e.to_string()),
        }
    }
}

fn error_result(call: &LlmToolCall, error: String) -> ToolCallResult {
    ToolCallResult {
        tool_call_id: call.id.clone(),
        name: call.name.clone(),
        content: serde_json::json!({ "error": error }).to_string(),
        success: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrations;
    

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("memory db");
        migrations::run(&conn).expect("migrations");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn service(pool: DbPool) -> AgentService {
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
        let addon_manager =
            Arc::new(crate::addon::AddonManager::new(pool.clone(), cipher).expect("addon manager"));
        AgentService::new(pool, addon_manager)
    }

    fn malformed_binding() -> BTreeMap<String, serde_json::Value> {
        BTreeMap::from([(
            "process_activity".to_owned(),
            serde_json::json!({"invocation_id": "inv"}),
        )])
    }

    #[tokio::test]
    async fn an_unreadable_binding_admits_no_tool_instead_of_the_agents_full_list() {
        let svc = service(db());
        let agent_tools = r#"["core.skill_view","core.ask_user"]"#;
        let broken = malformed_binding();
        for name in ["core.skill_view", "core.ask_user", "core.task_complete"] {
            assert!(
                !svc.tool_allowed_in_run(agent_tools, &broken, name),
                "{name}"
            );
        }
        let catalog =
            svc.tool_catalog_from_allowlist(agent_tools, &AgentPrincipal::user("u1"), false);
        assert!(!catalog.is_empty());
        assert!(svc.narrow_catalog_for_run(catalog, &broken).is_empty());
    }
}
