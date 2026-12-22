// ===== File: agents/catalog.rs - Tool catalog resolution: given an agent's
// tools_json allowlist + a run principal, produce the LlmToolSpec list the
// model sees. Result = (addon tools ∩ allowlist ∩ "llm" permission for the
// principal) ∪ (core.* builtins in the allowlist). (Harness §3.1, §3.3). =====

use crate::addon::{tool_dispatch::tool_definition_to_spec, ToolDefinition};
use crate::flow_engine::dispatchers::LlmToolSpec;

use super::builtins::CoreToolName;
use super::principal::AgentPrincipal;

/// One parsed allowlist entry. The agent's `tools_json` is a JSON array of
/// public names: `"addon_id.tool"`, an `"addon_id.*"` wildcard, or a
/// `"core.<tool>"` builtin. Anything else is rejected on parse.
///
/// The head of an addon entry names EITHER a package (`deep-research`) or one
/// instance (`deep-research-043b6b64`). An instance id is minted at install with
/// a random suffix, so a package head is the only form that survives a seed, an
/// export or a second installation; an instance head stays available when an
/// agent must be pinned to exactly one instance of a multi-instance package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowlistEntry {
    /// Exact `addon_id.tool_name`.
    Tool { addon_id: String, tool_name: String },
    /// `addon_id.*` - every tool of one addon.
    AddonWildcard { addon_id: String },
    /// `core.<tool>` builtin.
    Core(CoreToolName),
}

impl AllowlistEntry {
    /// Parses a single public name. `core.<tool>` resolves against the known
    /// builtin set (an unknown `core.*` is rejected, not silently ignored, so a
    /// typo in an agent definition surfaces). `addon.*` is the addon wildcard.
    pub fn parse(raw: &str) -> Option<Self> {
        let (head, tail) = raw.split_once('.')?;
        if head.is_empty() || tail.is_empty() {
            return None;
        }
        if head == super::builtins::CORE_ADDON_ID {
            return CoreToolName::from_public_name(raw).map(AllowlistEntry::Core);
        }
        if tail == "*" {
            return Some(AllowlistEntry::AddonWildcard {
                addon_id: head.to_string(),
            });
        }
        Some(AllowlistEntry::Tool {
            addon_id: head.to_string(),
            tool_name: tail.to_string(),
        })
    }

    /// True when this entry admits a given addon tool. `package_id` is the
    /// package the instance `addon_id` was created from (empty when unknown);
    /// matching either id is what makes a package-level entry cover every
    /// instance while an instance-level entry still names exactly one of them.
    fn matches_addon_tool(&self, addon_id: &str, package_id: &str, tool_name: &str) -> bool {
        let head_matches =
            |head: &str| head == addon_id || (!package_id.is_empty() && head == package_id);
        match self {
            AllowlistEntry::Tool {
                addon_id: a,
                tool_name: t,
            } => head_matches(a) && t == tool_name,
            AllowlistEntry::AddonWildcard { addon_id: a } => head_matches(a),
            AllowlistEntry::Core(_) => false,
        }
    }
}

/// Parses the agent's `tools_json` allowlist. Unparseable entries are dropped
/// (the handler validates well-formed JSON; a stray malformed name simply does
/// not admit any tool). Returns the parsed entry list.
pub fn parse_allowlist(tools_json: &str) -> Vec<AllowlistEntry> {
    let names: Vec<String> = serde_json::from_str(tools_json).unwrap_or_default();
    names
        .iter()
        .filter_map(|n| AllowlistEntry::parse(n))
        .collect()
}

/// Convenience predicate: is `name` admitted by `tools_json` for an addon tool
/// or a core builtin? Used by tool_exec to reject a model-issued call to a tool
/// outside the agent's surface before dispatching it.
///
/// `package_id` is the package behind the instance named in `name`, resolved
/// from the live tool registry by the caller (`AgentService::tool_allowed`). It
/// is `None` for a core builtin and for a caller that compares DECLARATIONS
/// rather than live tools (sub-agent subset check): without it only the literal
/// head matches, which is the fail-closed answer.
pub fn tool_in_allowlist(tools_json: &str, name: &str, package_id: Option<&str>) -> bool {
    let entries = parse_allowlist(tools_json);
    if let Some(core) = CoreToolName::from_public_name(name) {
        return entries.iter().any(|e| e == &AllowlistEntry::Core(core));
    }
    match name.split_once('.') {
        Some((addon_id, tool_name)) if !addon_id.is_empty() && !tool_name.is_empty() => entries
            .iter()
            .any(|e| e.matches_addon_tool(addon_id, package_id.unwrap_or(""), tool_name)),
        _ => false,
    }
}

/// True when the allow-list `tools_json` admits everything the declared entry
/// `raw_entry` names. An exact tool is compared by name; an `addon.*` wildcard
/// is admitted only by the same wildcard, because single tools cannot prove
/// that every tool of the addon is allowed. Used to keep a narrower list (a
/// process step's) inside the agent's own.
pub fn allowlist_admits_entry(tools_json: &str, raw_entry: &str) -> bool {
    match AllowlistEntry::parse(raw_entry) {
        Some(AllowlistEntry::AddonWildcard { addon_id }) => parse_allowlist(tools_json)
            .iter()
            .any(|entry| matches!(entry, AllowlistEntry::AddonWildcard { addon_id: a } if *a == addon_id)),
        Some(_) => tool_in_allowlist(tools_json, raw_entry, None),
        None => false,
    }
}

/// Resolves the full LlmToolSpec list the model sees for one agent + principal.
/// Pure over its inputs (`addon_tools` is the live `AddonManager::list_tools()`,
/// `is_permitted` the per-addon "llm" permission check for the principal) so the
/// intersection logic is unit-testable without a WASM runtime.
pub struct ToolCatalog;

impl ToolCatalog {
    /// Build the catalog: addon tools admitted by the allowlist AND granted to
    /// the principal, followed by core builtins in the allowlist. Order is
    /// stable (addon tools in `list_tools` order, then core builtins in
    /// `CoreToolName::all` order) so a flow's tool list is deterministic.
    ///
    /// `is_permitted(addon_id)` must return the "llm" permission decision for
    /// the run principal. An unattended run (`principal.user_id == None`) admits
    /// NO addon tools - only core builtins - because there is no user to check.
    ///
    /// `can_spawn` gates the sub-agent control builtins (agent_spawn/wait/list/
    /// cancel): they appear only when the running agent may spawn children
    /// (`max_subagents > 0`, §3.6), even if its allowlist names them. An agent
    /// that cannot spawn never sees the delegation surface.
    pub fn resolve<F>(
        tools_json: &str,
        principal: &AgentPrincipal,
        addon_tools: &[ToolDefinition],
        can_spawn: bool,
        mut is_permitted: F,
    ) -> Vec<LlmToolSpec>
    where
        F: FnMut(&str) -> bool,
    {
        let entries = parse_allowlist(tools_json);
        let mut out = Vec::new();

        if principal.user_id().is_some() {
            for tool in addon_tools {
                let admitted = entries.iter().any(|e| {
                    e.matches_addon_tool(&tool.addon_id, &tool.package_id, &tool.tool_name)
                });
                if admitted && is_permitted(&tool.addon_id) {
                    out.push(tool_definition_to_spec(tool));
                }
            }
        }

        for core in CoreToolName::all() {
            if core.is_subagent_control() && !can_spawn {
                continue;
            }
            if entries.iter().any(|e| e == &AllowlistEntry::Core(*core)) {
                out.push(core.spec());
            }
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool of an INSTANCE `{package_id}-{8 hex}` - the shape every installed
    /// addon really has.
    fn instance_tool(package_id: &str, suffix: &str, tool_name: &str) -> ToolDefinition {
        ToolDefinition {
            addon_id: format!("{package_id}-{suffix}"),
            package_id: package_id.to_string(),
            tool_name: tool_name.to_string(),
            description: format!("{tool_name} desc"),
            parameters_schema: serde_json::json!({"type": "object"}),
            return_schema: None,
            keywords: Vec::new(),
            read_only: false,
        }
    }

    #[test]
    fn a_read_only_agent_never_surfaces_a_write_verb() {
        // §15: the separation of duties is the allowlist, and no permission
        // check can widen it - `is_permitted` is consulted for ADDON tools only.
        let reviewer = r#"["core.fs_read","core.fs_grep","core.git_read"]"#;
        let specs =
            ToolCatalog::resolve(reviewer, &AgentPrincipal::user("u1"), &[], true, |_| true);
        let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["core.fs_read", "core.fs_grep", "core.git_read"]);
        assert!(!names.contains(&"core.fs_write"));
        assert!(!names.contains(&"core.git_push"));
    }

    #[test]
    fn permission_is_still_checked_per_instance_not_per_package() {
        // A package entry widens the ALLOWLIST; it must not widen the grant -
        // permissions are granted to an installed instance.
        let tools = vec![
            instance_tool("deep-research", "043b6b64", "search_web"),
            instance_tool("deep-research", "ff00ff00", "search_web"),
        ];
        let principal = AgentPrincipal::user("u1");
        let json = r#"["deep-research.*"]"#;
        let specs = ToolCatalog::resolve(json, &principal, &tools, false, |addon_id| {
            addon_id == "deep-research-043b6b64"
        });
        let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["deep-research-043b6b64.search_web"]);
    }
}
