// ===== File: library_prompt.rs - a prompt of the library in a block of a flow =====
//
// A block points at a prompt with `library_prompt_id`, at a version of it with
// `library_prompt_version` and fills the fields of the text with `prompt_values`. A field
// the block leaves empty takes the flow variable of the same name.

use anyhow::{anyhow, Result};
use std::borrow::Cow;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue};
use crate::flow_engine::expr::flow_value_to_json;
use crate::flow_engine::node_adapter::ExecutionContext;
use crate::flow_engine::types::FlowNode;
use crate::prompts::{fields, usage};

fn config_text<'a>(node: &'a FlowNode, key: &str) -> Option<&'a str> {
    node.config
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

/// The text of the prompt `key` of the block names, as it was written. `None`
/// when the block names none, or one that is gone.
pub(super) async fn text(
    node: &FlowNode,
    key: &str,
    ctx: &ExecutionContext,
) -> Result<Option<String>> {
    let Some(reference) = config_text(node, key) else {
        return Ok(None);
    };
    let version = usage::version_key(key);
    let version = version.as_deref().and_then(|key| config_text(node, key));
    ctx.prompts.get_prompt(reference, version).await
}

fn value(node: &FlowNode, envelope: &FlowEnvelope, name: &str) -> Option<String> {
    let typed = node
        .config
        .get("prompt_values")
        .and_then(|values| values.get(name))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    if let Some(typed) = typed {
        return Some(typed.to_string());
    }
    match envelope.variables.get(name)? {
        FlowValue::Text(text) => Some(text.clone()),
        other => Some(match flow_value_to_json(other) {
            serde_json::Value::String(text) => text,
            json => json.to_string(),
        }),
    }
}

const KEY: &str = "library_prompt_id";

/// The prompt a model block works with, its fields filled in. A prompt that is
/// gone and a field without a value stop the block: the model would answer to
/// something nobody wrote.
pub(super) async fn filled(
    node: &FlowNode,
    envelope: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Result<Option<String>> {
    if config_text(node, KEY).is_none() {
        return Ok(None);
    }
    let block = node
        .label
        .as_deref()
        .filter(|l| !l.is_empty())
        .unwrap_or(&node.id);
    let text = text(node, KEY, ctx).await?.ok_or_else(|| {
        anyhow!("block '{block}': its prompt was deleted; choose another one in the block")
    })?;
    let missing: Vec<String> = fields::names(&text)
        .into_iter()
        .filter(|name| value(node, envelope, name).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(anyhow!(
            "block '{block}': its prompt has fields without a value: {}; type the values in \
             the block or set flow variables of the same names",
            missing.join(", ")
        ));
    }
    Ok(Some(fields::fill(&text, |name| {
        value(node, envelope, name)
    })))
}

/// The block with its library prompt put in front of the system prompt typed in it.
pub(super) async fn as_system_prompt<'a>(
    node: &'a FlowNode,
    envelope: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Result<Cow<'a, FlowNode>> {
    let Some(mut prompt) = filled(node, envelope, ctx).await? else {
        return Ok(Cow::Borrowed(node));
    };
    if let Some(typed) = config_text(node, "system_prompt") {
        prompt.push_str("\n\n");
        prompt.push_str(typed);
    }
    let mut node = node.clone();
    node.config["system_prompt"] = prompt.into();
    Ok(Cow::Owned(node))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::dispatchers::PromptStore;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;

    struct Library;

    #[async_trait::async_trait]
    impl PromptStore for Library {
        async fn get_prompt(
            &self,
            reference: &str,
            version: Option<&str>,
        ) -> Result<Option<String>> {
            Ok((reference == "p").then(|| {
                format!(
                    "{}: streść {{tekst}} dla {{odbiorca}}",
                    version.unwrap_or("nowa")
                )
            }))
        }
    }

    async fn system_prompt(config: serde_json::Value) -> Result<String> {
        let mut ctx = stub_ctx();
        ctx.prompts = std::sync::Arc::new(Library);
        let node: FlowNode = serde_json::from_value(
            serde_json::json!({"id": "n1", "type": "llm", "config": config}),
        )?;
        let mut envelope = FlowEnvelope::empty();
        envelope
            .variables
            .insert("tekst".to_string(), FlowValue::Text("umowę".to_string()));
        let node = as_system_prompt(&node, &envelope, &ctx).await?;
        Ok(node.config["system_prompt"]
            .as_str()
            .unwrap_or_default()
            .to_string())
    }

    #[tokio::test]
    async fn a_block_works_with_the_chosen_version_its_values_and_the_flow_variables() {
        let config = |id: &str, values: serde_json::Value| {
            serde_json::json!({
                "library_prompt_id": id, "library_prompt_version": "v1", "prompt_values": values, "system_prompt": "Po polsku."
            })
        };
        assert_eq!(
            system_prompt(config("p", serde_json::json!({"odbiorca": "zarządu"})))
                .await
                .unwrap(),
            "v1: streść umowę dla zarządu\n\nPo polsku."
        );
        // The model never answers to a text with a hole in it, nor to nothing.
        let missing = system_prompt(config("p", serde_json::json!({})))
            .await
            .unwrap_err();
        assert!(missing.to_string().contains("odbiorca"), "{missing}");
        assert!(system_prompt(config("deleted", serde_json::json!({})))
            .await
            .is_err());
        // A block saved before the library existed may still carry this key, which
        // no release read. It keeps working as it did.
        assert_eq!(
            system_prompt(
                serde_json::json!({"prompt_id": "deleted", "system_prompt": "Po polsku."})
            )
            .await
            .unwrap(),
            "Po polsku."
        );
        assert_eq!(
            system_prompt(config("", serde_json::json!({})))
                .await
                .unwrap(),
            "Po polsku."
        );
    }
}
