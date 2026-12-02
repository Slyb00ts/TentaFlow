// ===== File: agents/flow_tools.rs - flows offered to agents as tools. A flow
// that declares `agent_tool` in its definition appears in the tool catalog as
// `flow.<name>`; an agent whose allowlist names it may call it, and `tool_exec`
// runs the flow for the calling user. What the flow works on (which knowledge
// source) is bound by the server after an access check, never taken from the
// model. =====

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

/// How many knowledge sources one call may ask at once. Several sources share
/// one search pipeline and one answer, so a source adds only its own index
/// search; at 4 a user with ten projects never had six of them searched by a
/// question that named none.
pub const MAX_ASKED_SOURCES: usize = 16;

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
        if self.tool.target == FlowToolTarget::Knowledge {
            properties.insert(
                "sources".into(),
                json!({
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Handles of the knowledge sources to ask, as returned by \
                                    core.knowledge_list - handles, never names. Omit to ask \
                                    the source of the conversation, or every source the user \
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
                description: "Answers from the files of a knowledge source.".into(),
                target,
            },
        }
    }

    #[test]
    fn a_knowledge_flow_takes_a_question_and_optional_sources() {
        let spec = tool("knowledge_ask", FlowToolTarget::Knowledge).spec();
        assert_eq!(spec.name, "flow.knowledge_ask");
        assert_eq!(spec.parameters["required"], json!(["question"]));
        assert!(spec.parameters["properties"]["sources"].is_object());
        assert!(spec.parameters["properties"]["project_ids"].is_null());
        let plain = tool("summarise", FlowToolTarget::None).spec();
        assert!(plain.parameters["properties"]["sources"].is_null());
    }

    #[test]
    fn a_name_the_model_could_not_type_is_refused() {
        assert!(validate(&tool("knowledge_ask", FlowToolTarget::None).tool).is_ok());
        assert!(validate(&tool("Knowledge Ask", FlowToolTarget::None).tool).is_err());
        assert!(validate(&tool("a.b", FlowToolTarget::None).tool).is_err());
        assert!(validate(&tool("", FlowToolTarget::None).tool).is_err());
    }

    #[test]
    fn a_declaration_is_read_from_the_flow_and_a_flow_without_one_has_none() {
        let with = r#"{"nodes":[],"edges":[],"agent_tool":{"name":"ask","description":"Asks.","target":"knowledge"}}"#;
        let read = declaration(with).expect("declared");
        assert_eq!(read.name, "ask");
        assert_eq!(read.target, FlowToolTarget::Knowledge);
        assert!(declaration(r#"{"nodes":[],"edges":[]}"#).is_none());
        // The retired target is no declaration at all: migration 218 rewrote
        // every stored flow, so a flow still naming it was not migrated.
        let retired = r#"{"nodes":[],"edges":[],"agent_tool":{"name":"ask","description":"Asks.","target":"project"}}"#;
        assert!(declaration(retired).is_none());
        assert!(is_flow_tool("flow.ask"));
        assert!(!is_flow_tool("core.knowledge_search"));
    }
}
