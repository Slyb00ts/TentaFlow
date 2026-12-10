// ===== File: agents/runtime.rs - what an agent RUNS on (`agents.runtime_json`) =====
//
// An agent is either a model prompt loop (`kind = "llm"`, everything that
// existed before migration 156) or a CLI application driven through a provider
// account (`kind = "cli"`). The shape is the one the accepted G01 mockup edits:
//
//   {"kind":"llm"}
//   {"kind":"cli","engine":"claude-code","model":"…","reasoning":"…",
//    "account":{"mode":"global","account_id":"…"}}
//   {"kind":"cli","engine":"codex","account":{"mode":"user"}}
//
// `mode = "user"` resolves the account of whoever is RUNNING the agent, at every
// run, from the run's `AgentPrincipal` - which is why it cannot name an account
// here, and why naming one is refused rather than ignored. It never falls back
// to a global account: a run with no user account is a refusal the console turns
// into "connect your account", not a silent switch to somebody else's
// subscription.
//
// Nothing in here checks GRANTS. A grant can be added after the agent is saved,
// and an agent whose account lost its grant is still a valid agent - the
// refusal belongs to the run, not to the definition.

use anyhow::{anyhow, Result};
use serde_json::Value;

use crate::db::DbPool;
use crate::provider_accounts;

/// The runtime of an agent, parsed from `agents.runtime_json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRuntime {
    /// A model prompt loop. The historical agent, and the default every row
    /// migrated by v156 carries.
    Llm,
    Cli(CliRuntime),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliRuntime {
    pub engine: String,
    pub model: Option<String>,
    pub reasoning: Option<String>,
    pub account: AccountBinding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountBinding {
    /// This exact global account, for every user who may run the agent.
    Global { account_id: String },
    /// The running user's own account for the engine, resolved per run.
    User,
}

/// `agents.runtime_json` for a plain LLM agent - the column default, and what a
/// caller that says nothing about a runtime means.
pub const LLM_RUNTIME_JSON: &str = r#"{"kind":"llm"}"#;

impl AgentRuntime {
    /// Parses and validates the JSON structurally: the enum values, the engine
    /// catalog, and the rule that a mode names an account exactly when it can
    /// have one. Whether the named account EXISTS needs the database and is
    /// [`validate_account_binding`].
    pub fn parse(runtime_json: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(runtime_json)
            .map_err(|e| anyhow!("agent runtime_json must be valid JSON: {e}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| anyhow!("agent runtime_json must be a JSON object"))?;
        let kind = object
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("agent runtime_json needs a 'kind' of 'llm' or 'cli'"))?;
        match kind {
            "llm" => Ok(AgentRuntime::Llm),
            "cli" => {
                let engine = object
                    .get("engine")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("a cli agent runtime needs an 'engine'"))?;
                if provider_accounts::engine(engine).is_none() {
                    return Err(anyhow!("unknown agent engine '{engine}'"));
                }
                let account = object
                    .get("account")
                    .and_then(Value::as_object)
                    .ok_or_else(|| anyhow!("a cli agent runtime needs an 'account'"))?;
                let mode = account
                    .get("mode")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("an agent account needs a 'mode'"))?;
                let account_id = account
                    .get("account_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty());
                let account = match (mode, account_id) {
                    ("global", Some(account_id)) => AccountBinding::Global {
                        account_id: account_id.to_string(),
                    },
                    ("global", None) => {
                        return Err(anyhow!("a global agent account must name the account"))
                    }
                    ("user", None) => AccountBinding::User,
                    ("user", Some(_)) => {
                        return Err(anyhow!(
                            "a user agent account is resolved from whoever runs the agent, so it \
                             cannot name one"
                        ))
                    }
                    (other, _) => {
                        return Err(anyhow!(
                            "agent account mode must be 'global' or 'user', not '{other}'"
                        ))
                    }
                };
                Ok(AgentRuntime::Cli(CliRuntime {
                    engine: engine.to_string(),
                    model: string_field(object, "model"),
                    reasoning: string_field(object, "reasoning"),
                    account,
                }))
            }
            other => Err(anyhow!(
                "agent runtime kind must be 'llm' or 'cli', not '{other}'"
            )),
        }
    }
}

fn string_field(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The half of the check that needs the registry: a global binding must name an
/// account that exists in this org and runs the SAME engine. An agent pointing
/// at a Codex account while claiming to run Claude Code would fail at the first
/// turn, with a refusal nobody could read back to this field.
pub fn validate_account_binding(db: &DbPool, org_id: &str, runtime: &AgentRuntime) -> Result<()> {
    let AgentRuntime::Cli(cli) = runtime else {
        return Ok(());
    };
    let AccountBinding::Global { account_id } = &cli.account else {
        return Ok(());
    };
    let account = provider_accounts::repository::get_account(db, account_id)?
        .ok_or_else(|| anyhow!("agent account '{account_id}' does not exist"))?;
    if account.org_id != org_id {
        return Err(anyhow!(
            "agent account '{account_id}' belongs to another organisation"
        ));
    }
    if account.scope != "global" {
        return Err(anyhow!(
            "agent account '{account_id}' is a personal account and cannot be assigned to an agent"
        ));
    }
    if account.engine_id != cli.engine {
        return Err(anyhow!(
            "agent account '{account_id}' runs {} but the agent runs {}",
            account.engine_id,
            cli.engine
        ));
    }
    Ok(())
}
