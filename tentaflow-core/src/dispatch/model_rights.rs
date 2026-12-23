// =============================================================================
// File: dispatch/model_rights.rs - the right to a model or a flow a person puts
//       into a setting: a block of a flow, a project, a benchmark, a meeting
//
// What is set here runs later for everybody who uses the feature, and nobody
// asks them for a right to it (`auth::acl::UserContext::from_settings`). So
// whoever sets it needs the right. What was already there is not asked about:
// a person may change a prompt in a flow whose model somebody else chose.
// =============================================================================

use std::collections::BTreeSet;

use tentaflow_protocol::{ErrorReason, ProtocolError, ProtocolErrorCode, SessionAuth};

use super::HandlerContext;
use crate::auth::acl::{self, UserContext};
use crate::error::CoreError;
use crate::flow_engine::subflow_runner::nested_flow_key;
use crate::flow_engine::types::FlowDefinition;

/// The reason of a refusal that says which model is missing.
pub(crate) const NO_RIGHT_TO_MODEL: &str = "no_right_to_model";
/// The same for a flow.
pub(crate) const NO_RIGHT_TO_FLOW: &str = "no_right_to_flow";

/// Whether the reason of an error is one of the two above.
pub(crate) fn names_what_is_missing(reason: &ErrorReason) -> bool {
    matches!(reason.code.as_str(), NO_RIGHT_TO_MODEL | NO_RIGHT_TO_FLOW)
}

/// Settings of a block that name a model or an alias.
const MODEL_SETTINGS: [&str; 9] = [
    "model",
    "model_fallback",
    "alias",
    "embeddings_model",
    "rerank_model",
    "router_model",
    "summary_model",
    "stt_model",
    "tts_model",
];

/// Stands for every model or every flow: what a block computes at run time.
const ANY: &str = "*";

/// The id of the person who asks, `None` for anybody but a signed-in person.
pub(super) fn person(ctx: &HandlerContext) -> Option<String> {
    match &ctx.session {
        SessionAuth::UserSession { user_id, .. } => {
            Some(uuid::Uuid::from_bytes(*user_id).to_string())
        }
        _ => None,
    }
}

fn unreadable() -> ProtocolError {
    ProtocolError::internal(CoreError::RightsUnreadable.to_string())
}

/// The right to a model the person names in a setting. A refusal is in the
/// audit log already.
pub(crate) fn require_model(ctx: &HandlerContext, model: &str) -> Result<(), ProtocolError> {
    let user = person(ctx).map(|id| UserContext::new(id, "user"));
    acl::admit_model(Some(&ctx.state.db), user.as_ref(), model).map_err(|error| match error {
        CoreError::NoRight { model_name } => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("no right to use the model '{model_name}'"),
        )
        .because(NO_RIGHT_TO_MODEL, [("model", model_name)]),
        _ => unreadable(),
    })
}

/// The right to a flow the person names in a setting.
pub(crate) fn require_flow(ctx: &HandlerContext, flow_id: &str) -> Result<(), ProtocolError> {
    let Some(user) = person(ctx) else {
        return Ok(());
    };
    let db = &ctx.state.db;
    let allowed = db
        .read()
        .map_err(anyhow::Error::from)
        .and_then(|conn| acl::may_use_flow(&conn, &user, flow_id, None));
    match allowed {
        Ok(true) => Ok(()),
        Ok(false) => {
            let name = match crate::db::repository::get_flow(db, flow_id) {
                Ok(Some(flow)) => flow.name,
                _ => flow_id.to_string(),
            };
            crate::audit::access::no_right(db, &user, format!("flow:{flow_id}"), name.clone());
            Err(ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                format!("no right to use the flow '{name}'"),
            )
            .because(NO_RIGHT_TO_FLOW, [("flow", name)]))
        }
        Err(e) => {
            tracing::error!(user, flow_id, "the right to a flow cannot be read: {e:#}");
            Err(unreadable())
        }
    }
}

/// The models and the flows the blocks of a flow name.
fn named(flow: &FlowDefinition) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut models, mut flows) = (BTreeSet::new(), BTreeSet::new());
    for node in &flow.nodes {
        let computed = node.config.get("input_mapping");
        let mut add = |key: &str, into: &mut BTreeSet<String>| {
            if computed.is_some_and(|mapping| mapping.get(key).is_some()) {
                into.insert(ANY.to_string());
            }
            let set = node.config.get(key).and_then(|value| value.as_str());
            if let Some(name) = set.map(str::trim).filter(|name| !name.is_empty()) {
                into.insert(name.to_string());
            }
        };
        for key in MODEL_SETTINGS {
            add(key, &mut models);
        }
        if let Some(key) = nested_flow_key(&node.node_type) {
            add(key, &mut flows);
        }
    }
    (models, flows)
}

/// The rights to what a flow names and did not name `before`. A person who
/// builds a flow may put into it what they may use themselves.
pub(crate) fn require_named_in_flow(
    ctx: &HandlerContext,
    before: Option<&str>,
    after: &str,
) -> Result<(), ProtocolError> {
    let after: FlowDefinition = serde_json::from_str(after)
        .map_err(|e| ProtocolError::bad_request(format!("invalid flow_json: {e}")))?;
    let (had_models, had_flows) = before
        .and_then(|before| serde_json::from_str::<FlowDefinition>(before).ok())
        .map(|before| named(&before))
        .unwrap_or_default();
    let (models, flows) = named(&after);
    for model in models.difference(&had_models) {
        require_model(ctx, model)?;
    }
    for flow in flows.difference(&had_flows) {
        require_flow(ctx, flow)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository::{self, resource_permissions as entries};
    use serde_json::json;

    fn person_with(entry: &[(&str, &str)]) -> (HandlerContext, String) {
        let state = super::super::AppState::for_test();
        let ada = repository::create_user_account(&state.db, "ada", "hash", "Ada", "").unwrap();
        for (kind, id) in entry {
            entries::set(&state.db, kind, id, "user", &ada, "allow").unwrap();
        }
        let mut ctx = super::super::test_handler_context(state, Some("power_user"), None);
        ctx.session = SessionAuth::UserSession {
            user_id: *uuid::Uuid::parse_str(&ada).unwrap().as_bytes(),
            role: Some("power_user".into()),
        };
        (ctx, ada)
    }

    fn flow(blocks: &[(&str, serde_json::Value)]) -> String {
        let nodes: Vec<_> = blocks
            .iter()
            .enumerate()
            .map(|(i, (kind, config))| json!({"id": format!("n{i}"), "type": kind, "config": config}))
            .collect();
        json!({"nodes": nodes, "edges": []}).to_string()
    }

    fn missing(answer: Result<(), ProtocolError>) -> String {
        let error = answer.expect_err("refused");
        assert_eq!(error.code, ProtocolErrorCode::PolicyDenied);
        let reason = error.reason.expect("the reason a screen shows");
        assert!(names_what_is_missing(&reason));
        reason.params.into_values().next().unwrap()
    }

    /// Everybody who runs a flow uses the models its author put into it, so the
    /// author needs the right to each. What somebody else put there stays.
    #[test]
    fn a_flow_takes_only_what_its_author_may_use() {
        let (ctx, _) = person_with(&[("model", "bielik")]);
        let mine = flow(&[("llm", json!({"model": "bielik"}))]);
        assert!(require_named_in_flow(&ctx, None, &mine).is_ok());

        let theirs = flow(&[("llm", json!({"model": "secret"}))]);
        assert_eq!(
            missing(require_named_in_flow(&ctx, None, &theirs)),
            "secret"
        );
        assert_eq!(
            missing(require_named_in_flow(&ctx, Some(&mine), &theirs)),
            "secret"
        );
        let edited = flow(&[(
            "llm",
            json!({"model": "secret", "system_prompt": "Krócej."}),
        )]);
        assert!(require_named_in_flow(&ctx, Some(&theirs), &edited).is_ok());

        let nested = flow(&[("loop", json!({"body_flow_id": "f1"}))]);
        assert_eq!(missing(require_named_in_flow(&ctx, None, &nested)), "f1");
    }

    /// A name worked out while the flow runs may be any name.
    #[test]
    fn a_computed_model_needs_the_right_to_every_model() {
        let computed = flow(&[("llm", json!({"input_mapping": {"model": "'sec' + 'ret'"}}))]);
        let (ctx, ada) = person_with(&[("model", "bielik")]);
        assert_eq!(missing(require_named_in_flow(&ctx, None, &computed)), ANY);
        entries::set(&ctx.state.db, "model", "*", "user", &ada, "allow").unwrap();
        assert!(require_named_in_flow(&ctx, None, &computed).is_ok());
    }

    /// A block added later with a setting that picks a model is asked about too.
    #[test]
    fn every_block_setting_that_picks_a_model_is_known() {
        let state = super::super::AppState::for_test();
        let mut seen = 0;
        for block in repository::list_flow_node_templates(&state.db).unwrap() {
            let Some(schema) = block.params_schema.as_deref() else {
                continue;
            };
            let schema: serde_json::Value = serde_json::from_str(schema).unwrap();
            let Some(settings) = schema["properties"].as_object() else {
                continue;
            };
            for (name, setting) in settings {
                let known = match setting["dynamic_enum"]["source"].as_str() {
                    Some("models") => MODEL_SETTINGS.contains(&name.as_str()),
                    Some("flows") => nested_flow_key(&block.node_type) == Some(name.as_str()),
                    _ => continue,
                };
                assert!(known, "{}: {name}", block.node_type);
                seen += 1;
            }
        }
        assert!(seen > 10, "the block settings were not read: {seen}");
    }
}
