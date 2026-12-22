// ===== File: benchmark/local.rs - in-process benchmark path: drives ModelRuntimeExecutor::stream_chat for backends with no dialable HTTP chat API =====

use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt;

use crate::api::openai::types::{ChatCompletionRequest, Message, MessageContent, StreamOptions};
use crate::auth::acl::UserContext;
use crate::services::runtime::context::ExecutionContext;
use crate::services::runtime::executor::ModelRuntimeExecutor;

use super::client::StreamObservation;

/// One authenticated operator for every sample of this run, including HTTP-only targets.
#[derive(Clone)]
pub struct BenchmarkRuntime {
    executor: Option<Arc<ModelRuntimeExecutor>>,
    pub(super) db: crate::db::DbPool,
    user: UserContext,
    run_id: String,
}

/// Which backend actually served an in-process request. The executor resolves
/// by model NAME, so when several instances serve the same name the answer is
/// not knowable up front - the runner logs this once per target instead of
/// pretending the picked row is where the tokens came from.
#[derive(Debug, Clone, Default)]
pub struct RouteNote {
    pub backend: Option<String>,
    pub node: Option<String>,
}

impl BenchmarkRuntime {
    pub fn new(db: crate::db::DbPool, executor: Option<Arc<ModelRuntimeExecutor>>, user: UserContext, run_id: String) -> Self {
        Self { db, executor, user, run_id }
    }

    pub(super) fn context(&self) -> ExecutionContext {
        let actor=crate::flow_engine::dispatcher::FlowActor::user(self.user.user_id.clone());
        let mut ctx=ExecutionContext::new(Some(self.user.clone()),crate::flow_engine::dispatcher::FlowOrigin::System,actor);
        ctx.lineage.task_id = self.run_id.clone();
        ctx.task_kind = Some("benchmark");
        ctx
    }

    /// Executes one streamed generation and returns the raw observation plus
    /// the route the executor took. `include_usage` is always requested: token
    /// counts come exclusively from `usage`, never from estimation, exactly as
    /// on the HTTP path.
    pub(super) async fn stream(
        &self,
        model: &str,
        prompt: &str,
        max_tokens: u32,
    ) -> anyhow::Result<(StreamObservation, RouteNote)> {
        let request = ChatCompletionRequest {
            reasoning_effort: None,
            modalities: None,
            audio: None,
            model: model.to_string(),
            messages: vec![Message {
                role: "user".to_string(),
                content: Some(MessageContent::Text(prompt.to_string())),
                ..Default::default()
            }],
            temperature: Some(0.0),
            max_tokens: Some(max_tokens),
            top_p: None,
            frequency_penalty: None,
            presence_penalty: None,
            stop: None,
            stream: true,
            stream_options: Some(StreamOptions {
                include_usage: true,
            }),
            user: None,
            response_format: None,
            tools: None,
            tool_choice: None,
            n: None,
            memory_options: None,
            audio_input: None,
            extra: Default::default(),
        };

        let mut exec_ctx = self.context();
        let mut stream = self.executor.as_ref().ok_or_else(||anyhow::anyhow!("in-process model runtime unavailable"))?
            .stream_chat(request, &mut exec_ctx)
            .await
            .map_err(|e| anyhow::anyhow!("{}", e))?;

        let mut obs = StreamObservation::empty();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            // Reasoning tokens are decode work too - a chain-of-thought model
            // streams reasoning_content before content, and ignoring it would
            // report a TTFT that never happened.
            let has_content = chunk.choices.iter().any(|c| {
                c.delta.content.as_deref().is_some_and(|s| !s.is_empty())
                    || c.delta
                        .reasoning_content
                        .as_deref()
                        .is_some_and(|s| !s.is_empty())
            });
            if has_content {
                let now = Instant::now();
                if obs.first_token_at.is_none() {
                    obs.first_token_at = Some(now);
                }
                obs.last_token_at = Some(now);
            }
            if let Some(usage) = chunk.usage {
                obs.prompt_tokens = usage.prompt_tokens;
                obs.completion_tokens = usage.completion_tokens;
                obs.usage_seen = true;
            }
        }
        obs.stream_end_at = Some(Instant::now());

        let route = RouteNote {
            backend: exec_ctx.route_metadata.backend_type.clone(),
            node: exec_ctx.route_metadata.served_by_node.clone(),
        };
        Ok((obs, route))
    }
}
