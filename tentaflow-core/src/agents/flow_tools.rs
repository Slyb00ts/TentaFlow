// ===== File: agents/flow_tools.rs - flows offered to agents as tools. A flow
// that declares `agent_tool` in its definition appears in the tool catalog as
// `flow.<name>`; an agent whose allowlist names it may call it, and `tool_exec`
// runs the flow for the calling user. What the flow works on (which project) is
// bound by the server after an access check, never taken from the model. =====

use anyhow::{anyhow, Result};
use serde_json::json;

use crate::db::{repository, DbPool};
use crate::flow_engine::dispatchers::LlmToolSpec;
use crate::flow_engine::types::{FlowAgentTool, FlowToolTarget};

/// Head of a flow tool's public name, in the place an addon id takes for an
/// addon tool. No addon may carry this id.
pub const FLOW_TOOL_HEAD: &str = "flow";

/// How many flows one listing reads. A node holds tens of flows; the bound only
/// keeps a damaged table from being read whole.
const LISTED_FLOWS: i64 = 2000;

/// How many projects one call may ask at once.
pub const MAX_ASKED_PROJECTS: usize = 4;

/// A flow an agent may call, with the declaration it was published under.
#[derive(Debug, Clone)]
pub struct FlowTool {
    pub flow_id: String,
    pub tool: FlowAgentTool,
}

impl FlowTool {
    pub fn public_name(&self) -> String {
        format!("{FLOW_TOOL_HEAD}.{}", self.tool.name)
    }

    /// What the model is shown. The parameters follow from what the flow works
    /// on, so every flow of one kind is called the same way.
    pub fn spec(&self) -> LlmToolSpec {
        let mut properties = serde_json::Map::new();
        properties.insert(
            "question".into(),
            json!({
                "type": "string",
                "description": "The full question or task, self-contained: the flow does not \
                                see the conversation."
            }),
        );
        if self.tool.target == FlowToolTarget::Project {
            properties.insert(
                "project_ids".into(),
                json!({
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Ids of the projects to ask, as returned by \
                                    core.project_list - ids, never project names. Omit to ask \
                                    the project of the conversation, or every project the user \
                                    may read when there is none."
                }),
            );
        }
        LlmToolSpec {
            name: self.public_name(),
            description: self.tool.description.clone(),
            parameters: json!({
                "type": "object",
                "properties": properties,
                "required": ["question"]
            }),
        }
    }
}

/// Whether `name` is shaped like a flow tool's public name.
pub fn is_flow_tool(name: &str) -> bool {
    name.split_once('.')
        .is_some_and(|(head, tail)| head == FLOW_TOOL_HEAD && !tail.is_empty())
}

/// A tool name is one lowercase word with digits, `_` and `-`: it is typed
/// into allowlists and written by models.
pub fn validate(tool: &FlowAgentTool) -> Result<()> {
    let name_ok = !tool.name.is_empty()
        && tool.name.len() <= 48
        && tool
            .name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if !name_ok {
        return Err(anyhow!(
            "agent tool name must be 1-48 characters of a-z, 0-9, '_' and '-': '{}'",
            tool.name
        ));
    }
    if tool.description.trim().is_empty() {
        return Err(anyhow!(
            "agent tool '{}' needs a description: it is all the model knows about the flow",
            tool.name
        ));
    }
    Ok(())
}

/// The declaration inside a stored flow, if it carries a valid one.
fn declaration(flow_json: &str) -> Option<FlowAgentTool> {
    #[derive(serde::Deserialize)]
    struct Head {
        #[serde(default)]
        agent_tool: Option<FlowAgentTool>,
    }
    let tool = serde_json::from_str::<Head>(flow_json).ok()?.agent_tool?;
    validate(&tool).ok().map(|_| tool)
}

/// Every active flow that declares an agent tool, ordered by tool name. When
/// two flows declare one name the flow with the lower id keeps it, so the
/// answer does not depend on listing order.
pub fn declared(db: &DbPool) -> Result<Vec<FlowTool>> {
    let mut flows = repository::list_flows(db, 0, LISTED_FLOWS)?;
    flows.sort_by(|a, b| a.id.cmp(&b.id));
    let mut tools: Vec<FlowTool> = Vec::new();
    for flow in flows {
        if flow.status != "active" {
            continue;
        }
        let Some(tool) = declaration(&flow.flow_json) else {
            continue;
        };
        if tools.iter().any(|known| known.tool.name == tool.name) {
            continue;
        }
        tools.push(FlowTool {
            flow_id: flow.id,
            tool,
        });
    }
    tools.sort_by(|a, b| a.tool.name.cmp(&b.tool.name));
    Ok(tools)
}

/// The flow behind a public tool name.
pub fn find(db: &DbPool, public_name: &str) -> Result<Option<FlowTool>> {
    Ok(declared(db)?
        .into_iter()
        .find(|tool| tool.public_name() == public_name))
}

/// Refuses a declaration in `flow_json` whose tool name another flow holds.
/// Two flows under one name would leave the caller with whichever has the
/// lower id, so the second one is stopped at save.
pub fn ensure_name_free(db: &DbPool, flow_id: &str, flow_json: &str) -> Result<()> {
    let Some(tool) = declaration(flow_json) else {
        return Ok(());
    };
    for flow in repository::list_flows(db, 0, LISTED_FLOWS)? {
        if flow.id == flow_id || flow.status != "active" {
            continue;
        }
        if declaration(&flow.flow_json).is_some_and(|other| other.name == tool.name) {
            return Err(anyhow!(
                "agent tool name '{}' is already used by flow '{}'",
                tool.name,
                flow.name
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, target: FlowToolTarget) -> FlowTool {
        FlowTool {
            flow_id: "f1".into(),
            tool: FlowAgentTool {
                name: name.into(),
                description: "Answers from project files.".into(),
                target,
            },
        }
    }

    #[test]
    fn a_project_flow_takes_a_question_and_optional_project_ids() {
        let spec = tool("project_knowledge", FlowToolTarget::Project).spec();
        assert_eq!(spec.name, "flow.project_knowledge");
        assert_eq!(spec.parameters["required"], json!(["question"]));
        assert!(spec.parameters["properties"]["project_ids"].is_object());
        let plain = tool("summarise", FlowToolTarget::None).spec();
        assert!(plain.parameters["properties"]["project_ids"].is_null());
    }

    #[test]
    fn a_name_the_model_could_not_type_is_refused() {
        assert!(validate(&tool("project_knowledge", FlowToolTarget::None).tool).is_ok());
        assert!(validate(&tool("Project Knowledge", FlowToolTarget::None).tool).is_err());
        assert!(validate(&tool("a.b", FlowToolTarget::None).tool).is_err());
        assert!(validate(&tool("", FlowToolTarget::None).tool).is_err());
    }

    #[test]
    fn a_declaration_is_read_from_the_flow_and_a_flow_without_one_has_none() {
        let with = r#"{"nodes":[],"edges":[],"agent_tool":{"name":"ask","description":"Asks.","target":"project"}}"#;
        let read = declaration(with).expect("declared");
        assert_eq!(read.name, "ask");
        assert_eq!(read.target, FlowToolTarget::Project);
        assert!(declaration(r#"{"nodes":[],"edges":[]}"#).is_none());
        assert!(is_flow_tool("flow.ask"));
        assert!(!is_flow_tool("core.project_search"));
    }
}
