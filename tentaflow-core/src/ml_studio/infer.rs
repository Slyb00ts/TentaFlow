// ============ File: infer.rs - Route ML Studio calls through the same admission, privacy and evidence checks as chat. ============

pub(crate) mod images;

use crate::auth::acl::UserContext;
use tentaflow_protocol::compliance::TaskInput;
use std::sync::Arc;

use crate::api::openai::types::{ChatCompletionRequest, Message, MessageContent};
use crate::routing::router::Router;

pub(crate) struct Inference<'a> {
    pub actor: &'a UserContext,
    pub node: Option<&'a str>,
    pub operation: &'static str,
    pub session: &'a str,
    pub input: Option<TaskInput>,
}

pub(crate) async fn run_chat(
    router: &Arc<Router>,
    model_name: &str,
    message: &str,
    max_tokens: u32,
    inference: Inference<'_>,
) -> anyhow::Result<String> {
    let request = ChatCompletionRequest {
        reasoning_effort: None,
        modalities: None,
        audio: None,
        model: model_name.to_string(),
        messages: vec![Message {
            audio: None,
            role: "user".to_string(),
            content: Some(MessageContent::Text(message.to_string())),
            reasoning_content: None,
            name: None,
            tool_calls: None,
            tool_call_id: None,
        }],
        temperature: Some(0.7),
        max_tokens: Some(max_tokens),
        top_p: None,
        frequency_penalty: None,
        presence_penalty: None,
        stop: None,
        stream: false,
        stream_options: None,
        user: None,
        response_format: None,
        tools: None,
        tool_choice: None,
        n: None,
        memory_options: Some(crate::api::openai::types::MemoryOptions {
            session_id: Some(inference.session.to_owned()),
            enabled: Some(false),
            ..Default::default()
        }),
        audio_input: None,
        extra: Default::default(),
    };

    let executor = router
        .executor
        .read()
        .clone()
        .ok_or_else(|| anyhow::anyhow!("runtime executor niedostępny"))?;
    let mut exec_ctx = crate::services::runtime::context::ExecutionContext::new(
        Some(inference.actor.clone()),
        crate::flow_engine::dispatcher::FlowOrigin::Dashboard,
        crate::flow_engine::dispatcher::FlowActor::user(&inference.actor.user_id),
    );
    exec_ctx.target_node = inference.node.map(str::to_owned);
    exec_ctx.exact_model = inference.node.is_some();
    exec_ctx.task_kind = Some(inference.operation);
    exec_ctx.lineage.inputs.extend(inference.input);
    exec_ctx.lineage.session = Some(inference.session.to_owned());
    let response = crate::routing::direct_run::execute_chat_recorded(
        &executor,
        request,
        &mut exec_ctx,
        router.db.as_ref(),
        Some(inference.actor),
    )
    .await
        .map_err(|e| {
            anyhow::anyhow!("inferencja modelu '{}' nie powiodła się: {}", model_name, e)
        })?;

    let answer = response
        .choices
        .first()
        .and_then(|choice| choice.message.content.as_ref())
        .map(|content| match content {
            MessageContent::Text(text) => text.clone(),
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|p| {
                    if let crate::api::openai::types::ContentPart::Text { text } = p {
                        Some(text.as_str())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join(""),
        })
        .unwrap_or_default();

    Ok(answer)
}
