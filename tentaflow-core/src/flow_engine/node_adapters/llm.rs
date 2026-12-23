// =============================================================================
// Plik: flow_engine/node_adapters/llm.rs
// Opis: LlmNodeAdapter - adapter LLM nowego stacku (plan v4.2). Implementuje
//       NodeAdapter (blocking execute) i LlmAdapter (typed accessor
//       prepare_llm_request używany przez streaming executor). Czyta state
//       wyłącznie z `inputs[0].envelope` zgodnie z hard rule 1 (1-input edge).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::flow_engine::dispatchers::{LlmRequest, LlmToolSpec};
use crate::flow_engine::dispatchers_impl::dispatcher_failure;
use crate::flow_engine::envelope::{
    audio_format_from_mime, ChatMessage, ChatMessageContent, ChatRole, EnvelopeDelta, FinishReason,
    FlowEnvelope, FlowValue, LlmToolCall, MessagePart, NodeInput,
};
use crate::flow_engine::node_adapter::{
    ExecutionContext, LlmAdapter, NodeAdapter, PortSpec, StreamProducerAdapter,
};
use crate::flow_engine::node_adapters::library_prompt;
use crate::flow_engine::types::{FlowDataType, FlowNode};
use futures::stream::{BoxStream, StreamExt};

mod doris;
pub(crate) mod spoken;

const NODE_TYPE: &str = "llm";

/// What the grace iteration (`loop_final_pass`) tells the model. Phrased like
/// the other harness notes the model reads (`sanitize_tool_calls`); it names
/// the answer language explicitly so a Polish note does not pull an answer to
/// an English question into Polish. It defers to the agent's own output form:
/// an agent whose instruction ends in a fixed word (the RAG researcher's
/// GOTOWE) wrote a whole answer nobody reads when told to "answer finally".
pub(crate) const FINAL_PASS_NOTE: &str = "[System] Limit rund z narzędziami został \
wyczerpany. W tej odpowiedzi narzędzia nie są już dostępne i żadne wywołanie narzędzia nie \
zostanie wykonane. Kończysz teraz pracę na podstawie tego, co już masz, w formie, której \
wymaga twoja instrukcja. Gdy instrukcja każe ci odpowiedzieć użytkownikowi, piszesz w języku \
jego pytania i mówisz wprost, czego nie udało się ustalić.";

pub struct LlmNodeAdapter;

impl LlmNodeAdapter {
    fn is_doris(envelope: &FlowEnvelope) -> bool {
        envelope.meta.get("assistant_name").and_then(|v| v.as_str()) == Some("doris")
    }

    fn spoken_avatar(envelope: &FlowEnvelope) -> bool {
        envelope.wants_output_audio() && envelope.meta.contains_key("assistant_voice")
    }

    fn dialogue(envelope: &FlowEnvelope) -> spoken::Dialogue {
        let messages = &envelope.context.messages;
        let continued = messages.iter().any(|m| m.role == ChatRole::Assistant);
        let announced = Self::live_tail(envelope, messages)
            .iter()
            .rev()
            .take_while(|m| m.role != ChatRole::User)
            .any(|m| m.role == ChatRole::Tool);
        spoken::Dialogue::new(continued, announced)
    }

    pub fn new() -> Self {
        Self
    }

    fn pick_model(node: &FlowNode, envelope: &FlowEnvelope, ctx: &ExecutionContext) -> Result<String> {
        // 1. Override z node config - najwyższy priorytet (operator pin'uje
        //    konkretny backend dla tej ścieżki flow).
        if let Some(m) = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        // 2. A block that asks for the knowledge source's model takes it from
        //    the scope Core bound to the run, and never reads `meta["model"]`:
        //    a flow published AS a model gets its own published name seeded
        //    there by routing, and dispatching that would re-enter the flow.
        //    Without it, `meta["model"]` is the model the request named.
        let caller_model = if super::setting_bool(node, super::KNOWLEDGE_MODEL_SETTING, false) {
            super::knowledge_model(node, ctx).map(str::to_string)
        } else {
            envelope
                .meta
                .get("model")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        if let Some(m) = caller_model {
            return Ok(m);
        }
        // 3. `model_fallback` - the model a caller that supplied none gets. It
        //    is a fallback, NOT a pin: a caller that names one always wins.
        if let Some(m) = node
            .config
            .get("model_fallback")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        Err(anyhow!(
            "llm adapter: no model. The agent has none, the block has none, and \
             the node has no model a service can serve - deploy a model or set \
             one on the agent (Agents → the agent → Model)."
        ))
    }

    /// `node.config[key]` ma priorytet, fallback do `envelope.meta[key]`
    /// (request seed). Etap 2 - symetrycznie do `pick_model`.
    fn pick_optional_f32(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<f32> {
        node.config
            .get(key)
            .and_then(|v| v.as_f64())
            .or_else(|| envelope.meta.get(key).and_then(|v| v.as_f64()))
            .map(|f| f as f32)
    }

    /// Lustro `pick_optional_f32` dla wartosci tekstowych. Pusty napis traktujemy
    /// jak brak - inaczej wyczyszczone pole w formularzu wysylaloby `""` jako
    /// poziom rozumowania.
    fn pick_optional_string(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<String> {
        node.config
            .get(key)
            .and_then(|v| v.as_str())
            .or_else(|| envelope.meta.get(key).and_then(|v| v.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    fn pick_optional_u32(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<u32> {
        node.config
            .get(key)
            .and_then(|v| v.as_u64())
            .or_else(|| envelope.meta.get(key).and_then(|v| v.as_u64()))
            .map(|u| u as u32)
    }

    fn pick_stop(node: &FlowNode) -> Vec<String> {
        node.config
            .get("stop")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn inline_system_prompt(node: &FlowNode) -> Option<String> {
        node.config
            .get("system_prompt")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }

    /// Tools offered for this request. The harness writes `harness_tools` into
    /// `envelope.meta` (a JSON array of `{name, description, parameters}`); when
    /// present and the node is not on the final pass, the LLM request carries
    /// them so the model can call tools (§3.1, §3.4). Empty/absent = plain chat.
    /// The grace-summary iteration (`loop_final_pass`) keeps the tools but sets
    /// `tool_choice: "none"`, so the model produces a final answer (§1.1).
    /// Removing them instead changed the prompt right after the system prompt
    /// (chat templates render the tool list there), so a model server
    /// recomputed the whole loop instead of reusing every earlier round.
    fn pick_tools(envelope: &FlowEnvelope) -> (Vec<LlmToolSpec>, Option<String>) {
        let tools = envelope
            .meta
            .get("harness_tools")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        let name = t.get("name").and_then(|v| v.as_str())?;
                        Some(LlmToolSpec {
                            name: name.to_string(),
                            description: t
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            parameters: t
                                .get("parameters")
                                .cloned()
                                .unwrap_or_else(|| serde_json::json!({"type": "object"})),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let tool_choice = if tools.is_empty() {
            None
        } else if Self::is_final_pass(envelope) {
            Some("none".to_string())
        } else {
            envelope
                .meta
                .get("tool_choice")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        };
        (tools, tool_choice)
    }

    fn is_final_pass(envelope: &FlowEnvelope) -> bool {
        envelope
            .meta
            .get("loop_final_pass")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Puts the final-pass instruction at the end of the request.
    ///
    /// Dropping the tools alone does not stop a model that has been calling
    /// them for the whole turn: it writes one more call, the server's tool
    /// parser strips it (no tools were offered) and the step comes back empty.
    /// The model has to be told that the tools are gone, at the END of the
    /// conversation where it is read last. A trailing plain-text user turn
    /// takes the note as a paragraph of its own, because strict chat templates
    /// (Gemma) reject two user turns in a row; after an assistant or tool turn
    /// it becomes a user turn of its own, like the truncated-call note.
    fn append_final_pass_note(messages: &mut Vec<ChatMessage>) {
        if let Some(last) = messages.last_mut() {
            if last.role == ChatRole::User {
                if let ChatMessageContent::Text(text) = &mut last.content {
                    text.push_str("\n\n");
                    text.push_str(FINAL_PASS_NOTE);
                    return;
                }
            }
        }
        messages.push(ChatMessage::user(FINAL_PASS_NOTE));
    }

    /// Reads a string audit-correlation key from `envelope.meta` (set by the
    /// harness / trigger). Empty strings collapse to `None`.
    fn meta_string(envelope: &FlowEnvelope, key: &str) -> Option<String> {
        envelope
            .meta
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }

    /// Zbieranie messages z envelope.context:
    /// 1. system_prompts + inline `system_prompt` z node config → JEDNA
    ///    wiadomość System, sekcje rozdzielone pustą linią (envelope-driven
    ///    idą pierwsze, inline na końcu).
    /// 2. context.messages w kolejności.
    /// 3. Jeśli payload jest Text i ostatnia message ma inny content,
    ///    doklejamy User(payload.text). Empty payload nie produkuje żadnego
    ///    dodatkowego user'a.
    ///
    /// Sklejanie, a nie osobne wiadomości (jak zakładał plan v4.2): ścisłe
    /// szablony czatu - Qwen3, Mistral, Gemma - dopuszczają DOKŁADNIE jedną
    /// wiadomość systemową na pozycji zerowej i przerywają renderowanie
    /// wyjątkiem „System message must be at the beginning" przy drugiej.
    /// `agent_context` sam produkuje ich kilka (prompt agenta, indeks skilli,
    /// nota anty-injection, wyniki delegacji), więc rozdzielone wiadomości
    /// czyniły harness niekompatybilnym z większością lokalnych modeli.
    /// Ogranicznik pozostaje pustą linią, więc fence'y anty-injection
    /// (`<<<PASSAGE>>>`) działają jak wcześniej.
    fn build_messages(node: &FlowNode, envelope: &FlowEnvelope) -> Vec<ChatMessage> {
        let mut out: Vec<ChatMessage> = Vec::new();

        let mut sections: Vec<&str> = envelope
            .context
            .system_prompts
            .iter()
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
            .collect();
        let inline = Self::inline_system_prompt(node);
        if let Some(inline) = inline.as_deref() {
            if !inline.trim().is_empty() {
                sections.push(inline);
            }
        }
        if Self::spoken_avatar(envelope) {
            sections.push("To rozmowa głosowa. Odpowiadaj naturalnie i zwięźle, zwykle w dwóch do czterech krótkich zdaniach. Wyniki wyszukiwania streść własnymi słowami. Bez tabel, nagłówków, Markdown, cudzysłowów, adresów URL i emoji. Liczby i jednostki wymawiaj słownie. Przed pierwszym wywołaniem narzędzia krótko potwierdź czynność, na przykład „Jasne, już szukam.”. Potem nie komentuj kroków ani oczekiwania na agentów.");
            if envelope.context.messages.iter().any(|m| m.role == ChatRole::Assistant) {
                sections.push("Rozmowa już trwa. Nie witaj się ponownie. Przejdź od razu do odpowiedzi.");
            }
        }
        if Self::is_doris(envelope) {
            sections.push("Jako Doris mówisz o sobie w rodzaju żeńskim przez całą odpowiedź, także po użyciu narzędzi i w końcowych pytaniach. Przykłady: „Czy chcesz, żebym poszukała szczegółów?”, „Mogłabym sprawdzić”, „Już to zrobiłam”. Możesz też zapytać „Czy mam poszukać szczegółów?”. Zachowaj oryginalną formę cytatów i nie zmieniaj rodzaju innych osób.");
        }
        if !sections.is_empty() {
            out.push(ChatMessage::system(sections.join("\n\n")));
        }
        out.extend(envelope.context.messages.iter().cloned());

        if let Some(user) = Self::payload_user_message(envelope, &out) {
            out.push(user);
        }
        let is_doris = Self::is_doris(envelope);
        // Old replies can teach the model to narrate gestures again. Clean
        // only the replay copy, leaving stored transcripts and user quotes intact.
        if Self::spoken_avatar(envelope) || is_doris {
            for message in &mut out {
                if message.role == ChatRole::Assistant && message.tool_calls.is_none() {
                    if let ChatMessageContent::Text(text) = &mut message.content {
                        if is_doris {
                            *text = doris::Agreement::default().push(text, true);
                        }
                        if Self::spoken_avatar(envelope) {
                            *text = spoken::Dialogue::default().push(text, true, false);
                        }
                    }
                }
            }
        }
        if Self::is_final_pass(envelope) {
            Self::append_final_pass_note(&mut out);
        }
        out
    }

    /// The User message that `build_messages` derives from `envelope.payload`,
    /// or `None` when the payload adds nothing (empty, non-Text, or already the
    /// last message).
    ///
    /// Extracted so `execute` can PERSIST it into the conversation. The user's
    /// prompt arrives in `envelope.payload`, and `execute` overwrites that
    /// payload with the model's answer - so without persisting it the prompt
    /// survives exactly ONE iteration of the harness loop. From the second
    /// iteration on the model reasons over tool results with no idea what it
    /// was asked to do, and a strict chat template (Qwen3) refuses to render a
    /// conversation containing no user turn at all
    /// (`No user query found in messages.`).
    ///
    /// `prior` is the message list the payload would be appended to, so the
    /// "already the last message" check matches whatever the caller is building.
    /// Folds every arriving edge into ONE envelope for the turn.
    ///
    /// With typed ports per modality a multimodal turn legitimately arrives as
    /// several edges - the prompt down `in`, the picture down `image` - and one
    /// of them has to carry the conversation while the others contribute their
    /// media. The text branch wins the base (it holds history, system prompts
    /// and meta accumulated by `agent_context`), and a media payload is folded
    /// into it; when no text edge arrived the media envelope IS the base.
    ///
    /// Media is carried in `meta` rather than in the payload of the base, so a
    /// single turn can hold both a prompt and a picture - `payload` has room
    /// for exactly one value, which is why simply picking `inputs.first()` used
    /// to make the second edge disappear.
    fn merge_inputs(inputs: &[NodeInput]) -> Result<FlowEnvelope> {
        let base_idx = inputs
            .iter()
            .position(|i| matches!(i.envelope.payload, FlowValue::Text(_)))
            .unwrap_or(0);
        let base = inputs
            .get(base_idx)
            .ok_or_else(|| anyhow!("llm adapter: missing input edge"))?;
        let mut out: FlowEnvelope = (*base.envelope).clone();

        for (idx, other) in inputs.iter().enumerate() {
            if idx == base_idx {
                continue;
            }
            match &other.envelope.payload {
                FlowValue::Image {
                    blob_ref,
                    mime,
                    dims,
                } => {
                    out.meta.insert(
                        "llm_image".into(),
                        serde_json::json!({
                            "blob": blob_ref,
                            "mime": mime,
                            "dims": dims,
                        }),
                    );
                }
                FlowValue::Audio {
                    blob_ref,
                    mime,
                    sample_rate,
                } => {
                    out.meta.insert(
                        "llm_audio".into(),
                        serde_json::json!({
                            "blob": blob_ref,
                            "mime": mime,
                            "sample_rate": sample_rate,
                        }),
                    );
                }
                // A second text edge cannot happen (one `in` port) and anything
                // else has no place in a chat turn; dropping it loudly beats
                // pretending it was sent.
                other_kind => {
                    tracing::warn!(
                        from = %other.from_node_id,
                        port = %other.from_port,
                        "llm adapter: input of unsupported kind ignored: {other_kind:?}"
                    );
                }
            }
        }
        Ok(out)
    }

    /// Drops tool calls whose `arguments` are not parseable JSON and says why,
    /// returning the surviving calls plus a note for the model (`None` when
    /// nothing was dropped).
    ///
    /// A generation cut by the token budget ends mid-string, so the backend
    /// hands back a REAL tool call carrying half a JSON object - that is
    /// correct behaviour, not a broken model. The damage starts if we keep it:
    /// the call goes into the conversation, and the next turn replays the whole
    /// history to a server whose template parses `arguments` back into an
    /// object (`supports_object_arguments`). It fails on the unterminated
    /// string and answers 500 - for every following request, because the
    /// poisoned message never leaves the history. One truncated turn kills the
    /// session.
    ///
    /// So the call is dropped at the boundary and the model is told, which is
    /// what it needs to retry with a shorter argument. Silently dropping it
    /// would leave the model waiting for a result that never comes.
    pub(crate) fn sanitize_tool_calls(
        calls: Vec<LlmToolCall>,
        finish: FinishReason,
    ) -> (Vec<LlmToolCall>, Option<String>) {
        let mut kept = Vec::with_capacity(calls.len());
        let mut dropped: Vec<String> = Vec::new();
        for call in calls {
            if serde_json::from_str::<serde_json::Value>(&call.arguments).is_ok() {
                kept.push(call);
            } else {
                dropped.push(call.name.clone());
            }
        }
        if dropped.is_empty() {
            return (kept, None);
        }
        let truncated = finish == FinishReason::Length;
        let names = dropped.join(", ");
        let note = if truncated {
            format!(
                "[System] Odpowiedź została ucięta na limicie tokenów w środku wywołania: \
                 {names}. Argumenty są niekompletne, więc wywołanie zostało odrzucone. \
                 Powtórz je z krótszą treścią - na przykład zapisz plik w częściach."
            )
        } else {
            format!(
                "[System] Wywołanie {names} miało argumenty, których nie da się sparsować \
                 jako JSON, więc zostało odrzucone. Powtórz je z poprawnym JSON-em."
            )
        };
        (kept, Some(note))
    }

    /// The slice of `prior` that belongs to the turn THIS run is building.
    ///
    /// `conversation_history` records how many messages it replayed from the
    /// durable store (`history_base_len`); everything after that boundary was
    /// produced here. Replayed history has to stay out of the duplicate check,
    /// or a user who pastes an earlier answer back would have their prompt
    /// silently dropped.
    ///
    /// `prior` is whatever list the caller is appending to, which may carry a
    /// leading system message that `context.messages` does not
    /// (`build_messages`). Only the count of live messages is shared between
    /// the two, so the tail is taken by length rather than by index.
    fn live_tail<'a>(envelope: &FlowEnvelope, prior: &'a [ChatMessage]) -> &'a [ChatMessage] {
        let base = envelope
            .meta
            .get(crate::flow_engine::node_adapters::conversation_history::HISTORY_BASE_LEN_META)
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        let live = envelope.context.messages.len().saturating_sub(base);
        &prior[prior.len().saturating_sub(live)..]
    }

    pub(crate) fn payload_user_message(
        envelope: &FlowEnvelope,
        prior: &[ChatMessage],
    ) -> Option<ChatMessage> {
        // An Image payload becomes a multimodal user turn instead of vanishing.
        // Before this, a graph that fed a picture into `llm` dropped it in
        // silence: `build_messages` only ever looked at `FlowValue::Text`, so
        // the model was asked about an image it never received and answered
        // from thin air. The caption rides along when the flow put one in
        // `meta.image_prompt`; without it the picture stands alone and the
        // instruction comes from the system prompt or the history.
        // The picture is either THIS turn's payload (a graph whose only input is
        // an image) or one folded in from a second edge by `merge_inputs`.
        let image: Option<crate::flow_engine::blob_store::BlobRef> = match &envelope.payload {
            FlowValue::Image { blob_ref, .. } => Some(blob_ref.clone()),
            _ => envelope
                .meta
                .get("llm_image")
                .and_then(|v| v.get("blob"))
                .and_then(|b| serde_json::from_value(b.clone()).ok()),
        };
        let audio: Option<(crate::flow_engine::blob_store::BlobRef, String)> =
            match &envelope.payload {
                FlowValue::Audio { blob_ref, mime, .. } => {
                    Some((blob_ref.clone(), audio_format_from_mime(mime)))
                }
                _ => envelope.meta.get("llm_audio").and_then(|v| {
                    let blob: crate::flow_engine::blob_store::BlobRef =
                        serde_json::from_value(v.get("blob")?.clone()).ok()?;
                    let mime = v
                        .get("mime")
                        .and_then(|m| m.as_str())
                        .unwrap_or("audio/wav");
                    Some((blob, audio_format_from_mime(mime)))
                }),
            };

        if image.is_some() || audio.is_some() {
            let mut parts = Vec::with_capacity(3);
            // The prompt for a picture is the turn's text when there is one -
            // that is the whole point of wiring both edges - and falls back to
            // an explicit caption in meta.
            let caption = match &envelope.payload {
                FlowValue::Text(t) if !t.trim().is_empty() => Some(t.clone()),
                _ => envelope
                    .meta
                    .get("image_prompt")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string),
            };
            if let Some(caption) = caption {
                parts.push(MessagePart::Text { text: caption });
            }
            if let Some(blob_ref) = image {
                parts.push(MessagePart::Image {
                    blob_ref,
                    detail: envelope
                        .meta
                        .get("image_detail")
                        .and_then(|v| v.as_str())
                        .unwrap_or("auto")
                        .to_string(),
                });
            }
            if let Some((blob_ref, format)) = audio {
                parts.push(MessagePart::Audio { blob_ref, format });
            }
            return Some(ChatMessage::user_multimodal(parts));
        }
        let FlowValue::Text(t) = &envelope.payload else {
            return None;
        };
        if t.is_empty() {
            return None;
        }
        // The payload only becomes a user turn when it is not already the last
        // thing said in the turn this run is building. It can be that in two
        // ways. Either the caller seeded the prompt into `context.messages` as
        // well as into `payload`; or - inside a loop region - the previous
        // iteration wrote the MODEL'S OWN answer into `payload` and nothing
        // between two iterations rewrites it, so re-deriving a user message
        // here would feed the model its own output as if the user had said it.
        //
        // Tool messages are stepped over: they sit between the model's request
        // and its continuation, so the last thing SAID is the assistant message
        // in front of them. Comparison only when that message is plain Text -
        // a multimodal turn has no `text()` and always counts as different, so
        // `payload.Text` is appended as another user message.
        let already_said = Self::live_tail(envelope, prior)
            .iter()
            .rev()
            // An assistant message that is only a tool request said nothing:
            // the last thing said is whatever stands in front of it.
            .find(|m| match m.role {
                ChatRole::User => true,
                ChatRole::Assistant => {
                    m.tool_calls.as_ref().is_none_or(|calls| calls.is_empty())
                        || m.text().is_some_and(|text| !text.is_empty())
                }
                _ => false,
            })
            .is_some_and(|m| m.text() == Some(t.as_str()));
        if already_said {
            None
        } else {
            Some(ChatMessage::user(t.clone()))
        }
    }

    fn build_llm_request(
        node: &FlowNode,
        envelope: &FlowEnvelope,
        ctx: &ExecutionContext,
    ) -> Result<LlmRequest> {
        let model = Self::pick_model(node, envelope, ctx)?;
        // Named here rather than at the call sites: this is the one point where
        // both the node override and the envelope fallback have been applied,
        // and it is shared by the blocking and the streaming path.
        ctx.usage_sink.record_model(&model);
        let messages = Self::build_messages(node, envelope);
        let (tools, tool_choice) = Self::pick_tools(envelope);
        let temperature = Self::pick_optional_f32(node, envelope, "temperature");
        let reasoning_effort = Self::pick_optional_string(node, envelope, "reasoning_effort");
        let max_tokens = Self::pick_optional_u32(node, envelope, "max_tokens");
        let top_p = Self::pick_optional_f32(node, envelope, "top_p");
        let frequency_penalty = Self::pick_optional_f32(node, envelope, "frequency_penalty");
        let presence_penalty = Self::pick_optional_f32(node, envelope, "presence_penalty");
        let stop = Self::pick_stop(node);
        if let (true, Some(call_id)) = (ctx.progress.wants_io(), crate::flow_engine::dispatchers::progress::StepInvocation::current()) {
            ctx.progress.emit(
                &ctx.progress_scope,
                crate::flow_engine::dispatchers::ProgressEvent::NodeModel {
                    call_id: call_id.clone(),
                    node_id: node.id.clone(),
                    requested: Some(model.clone()),
                    served: None,
                    prompt_tokens: None,
                    completion_tokens: None,
                },
            );
            // The exact request, not the envelope it was assembled from: the
            // messages (system prompt included), the tools offered and every
            // sampling parameter the model was given.
            ctx.progress.emit(
                &ctx.progress_scope,
                crate::flow_engine::dispatchers::ProgressEvent::NodeIo {
                    call_id: call_id.clone(),
                    node_id: node.id.clone(),
                    input: serde_json::to_string_pretty(&serde_json::json!({
                        "model": model,
                        "messages": messages,
                        "tools": tools
                            .iter()
                            .map(|tool| serde_json::json!({
                                "name": tool.name,
                                "description": tool.description,
                                "parameters": tool.parameters,
                            }))
                            .collect::<Vec<_>>(),
                        "tool_choice": tool_choice,
                        "temperature": temperature,
                        "max_tokens": max_tokens,
                        "top_p": top_p,
                        "frequency_penalty": frequency_penalty,
                        "presence_penalty": presence_penalty,
                        "stop": stop,
                        "reasoning_effort": reasoning_effort,
                    }))
                    .ok()
                    .map(crate::events::step_io::limit_side),
                    output: None,
                },
            );
        }
        Ok(LlmRequest {
            // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
            provenance: ctx.provenance(),
            model,
            messages,
            temperature,
            reasoning_effort,
            max_tokens,
            top_p,
            frequency_penalty,
            presence_penalty,
            stop,
            // Audio out is per-block config, not a model guess: the operator
            // decides that THIS step should speak. A model without the
            // capability is rejected by the resolver, not silently muted.
            audio_out: node
                .config
                .get("audio_output")
                .and_then(|v| v.as_object())
                .map(|o| crate::flow_engine::dispatchers::AudioOut {
                    voice: o
                        .get("voice")
                        .and_then(|v| v.as_str())
                        .unwrap_or("alloy")
                        .to_string(),
                    format: o
                        .get("format")
                        .and_then(|v| v.as_str())
                        .unwrap_or("wav")
                        .to_string(),
                }),
            tools,
            tool_choice,
            deadline: ctx.deadline,
            cancel_token: ctx.cancel_token.clone(),
            user_id: ctx.user_id.clone(),
            user_role: ctx.user_role.clone(),
            flow_id: Self::meta_string(envelope, "flow_id"),
            flow_node_id: Some(node.id.clone()),
            agent_id: Self::meta_string(envelope, "agent_id"),
            agent_run_id: Self::meta_string(envelope, "agent_run_id"),
            correlation_id: Self::meta_string(envelope, "correlation_id"),
        })
    }
}

/// Ile razy wolno powtorzyc JEDNO zadanie do modelu.
///
/// Ponowienie dzieje sie WEWNATRZ kroku, wiec nie zjada budzetu petli harnessu:
/// zerwane polaczenie nie moze kosztowac iteracji, ktora agent mial na prace.
const LLM_MAX_ATTEMPTS: u32 = 3;

/// Odstep przed pierwsza powtorka; kolejne podwajaja.
const LLM_RETRY_BACKOFF_MS: u64 = 250;

/// Czy ten blad ma sens powtarzac.
///
/// Klasyfikacja jest HEURYSTYKA po tekscie, bo `execute_chat` zwraca `anyhow`, a
/// nie typowany blad - i lepiej to powiedziec wprost, niz udawac precyzje.
/// Kierunek pomylki dobrany swiadomie: przy nieznanym bledzie NIE powtarzamy.
/// Powtorzenie deterministycznej odmowy (zly model, za dlugi kontekst, brak
/// uprawnien) to trzy razy ta sama porazka i trzy razy ten sam rachunek.
fn is_retryable_llm_error(err: &anyhow::Error) -> bool {
    let text = format!("{err:#}").to_lowercase();
    // Deterministyczne odmowy - powtorka nic nie zmieni.
    const PERMANENT: &[&str] = &[
        "context length",
        "context_length",
        "too many tokens",
        "invalid",
        "unsupported",
        "not found",
        "unauthorized",
        "forbidden",
        "400",
        "401",
        "403",
        "404",
        "422",
    ];
    if PERMANENT.iter().any(|m| text.contains(m)) {
        return false;
    }
    const TRANSIENT: &[&str] = &[
        "timeout",
        "timed out",
        "connection",
        "connect",
        "reset",
        "broken pipe",
        "eof",
        "unavailable",
        "overloaded",
        "temporarily",
        "429",
        "500",
        "502",
        "503",
        "504",
    ];
    TRANSIENT.iter().any(|m| text.contains(m))
}

impl LlmNodeAdapter {
    /// Wykonuje zadanie z ograniczona liczba powtorek bledow przejsciowych.
    ///
    /// Sciezka BLOKUJACA. Strumieniowa swiadomie nie ma powtorek: po wyslaniu
    /// pierwszego tokenu w dol nie da sie ich cofnac, wiec powtorka duplikowalaby
    /// odpowiedz u odbiorcy. To osobny problem i osobna zmiana.
    async fn execute_chat_with_retry(
        node: &FlowNode,
        ctx: &ExecutionContext,
        request: crate::flow_engine::dispatchers::LlmRequest,
    ) -> Result<crate::flow_engine::dispatchers::LlmResponse> {
        let max_attempts = node
            .config
            .get("max_request_attempts")
            .and_then(|v| v.as_u64())
            .map(|v| v.max(1) as u32)
            .unwrap_or(LLM_MAX_ATTEMPTS);
        let mut attempt = 1;
        loop {
            // Zadanie skladane jest raz i klonowane: powtorka ma isc DOKLADNIE
            // ta sama trescia, inaczej nie jest powtorka tylko nowym pytaniem.
            let result = ctx.llm.execute_chat(request.clone()).await;
            let err = match result {
                Ok(response) => return Ok(response),
                Err(e) => e,
            };
            let last = attempt >= max_attempts;
            if last || !is_retryable_llm_error(&err) || ctx.cancel_token.is_cancelled() {
                return Err(dispatcher_failure("llm adapter: dispatcher failed", err));
            }
            let backoff =
                std::time::Duration::from_millis(LLM_RETRY_BACKOFF_MS << (attempt - 1) as u32);
            // Deadline biegnie dalej podczas czekania, wiec powtorka, ktora i tak
            // by sie w nim nie zmiescila, jest bezcelowa.
            if ctx
                .effective_deadline()
                .is_some_and(|d| std::time::Instant::now() + backoff >= d)
            {
                return Err(anyhow!("llm adapter: dispatcher failed: {err}"));
            }
            tracing::warn!(
                node = %node.id,
                attempt,
                max_attempts,
                error = %err,
                "llm request failed, retrying inside the step"
            );
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = ctx.cancel_token.cancelled() => {
                    return Err(anyhow!("llm adapter: cancelled while retrying: {err}"));
                }
            }
            attempt += 1;
        }
    }
}

impl Default for LlmNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for LlmNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    /// Typed ports for every modality a chat model can be fed, mirroring how
    /// `output` carries six of them: a port is a promise about the DATA, not
    /// about the model, so the block advertises what it can carry and the
    /// resolver rejects a model that cannot take it (`required_input_modalities`).
    ///
    /// Declaring only `in: Text` made an image impossible to WIRE: the edge
    /// failed R6 before anyone could ask whether the model has vision. The
    /// Flow Builder greys out the ports the selected model does not accept,
    /// reading `input_modalities` off the catalog entry - so what changes with
    /// the model is the port's availability, not its type.
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("in", FlowDataType::Text),
            PortSpec::new("image", FlowDataType::Image),
            PortSpec::new("audio", FlowDataType::Audio),
        ]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        // Adapter umie wyprodukować obie formy outputu - streaming
        // (przez prepare_llm_request + ctx.llm.stream_chat) i blocking
        // (execute → ctx.llm.execute_chat). Wybór ścieżki zależy od
        // executora (compiled.is_streaming); end-shape validation
        // przyjdzie razem z executor rewrite w stage 1d.
        // Zarówno `stream` jak i `full` produkują Text. Multimodal LLM
        // (Vision/Omni) jest osobnym node type w Etap 3.
        vec![
            PortSpec::new("stream", FlowDataType::Text),
            PortSpec::new("full", FlowDataType::Text),
            // An omni model SPEAKS AND WRITES in one turn, so `audio` is not an
            // alternative to the text ports - it lights up alongside them. The
            // recording rides in `artifacts["audio"]` because an envelope has
            // one payload and that payload is the answer's text; a consumer
            // reads the artifact. `active_output_ports` keeps the port dark on
            // turns that produced no sound, so a text-only model never drags a
            // dead branch behind it.
            PortSpec::new("audio", FlowDataType::Audio),
        ]
    }

    /// Only light `audio` when this turn actually produced sound.
    fn active_output_ports(
        &self,
        _node: &FlowNode,
        result: &FlowEnvelope,
    ) -> Option<std::collections::HashSet<String>> {
        let mut ports: std::collections::HashSet<String> =
            ["stream", "full"].iter().map(|s| s.to_string()).collect();
        if result.artifacts.contains_key("audio") {
            ports.insert("audio".to_string());
        }
        Some(ports)
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let merged = Self::merge_inputs(inputs)?;
        let envelope: &FlowEnvelope = &merged;

        let node = &*library_prompt::as_system_prompt(node, envelope, ctx).await?;
        let request = Self::build_llm_request(node, envelope, ctx)?;
        let budget = request.max_tokens;
        let mut response = Self::execute_chat_with_retry(node, ctx, request).await?;
        if response.tools_unavailable {
            ctx.progress.emit(
                &ctx.progress_scope,
                crate::flow_engine::dispatchers::ProgressEvent::ToolsUnavailable {
                    node_id: node.id.clone(),
                },
            );
        }
        if Self::is_doris(envelope) {
            response.content = doris::Agreement::default().push(&response.content, true);
        }
        if Self::spoken_avatar(envelope) {
            response.content = Self::dialogue(envelope).push(&response.content, true, !response.tool_calls.is_empty());
        }

        ctx.usage_sink.record(&node.id, response.usage);
        if let (true, Some(call_id)) = (ctx.progress.wants_io(), crate::flow_engine::dispatchers::progress::StepInvocation::current()) {
            ctx.progress.emit(
                &ctx.progress_scope,
                crate::flow_engine::dispatchers::ProgressEvent::NodeModel {
                    call_id: call_id.clone(),
                    node_id: node.id.clone(),
                    requested: None,
                    served: response.model.clone(),
                    prompt_tokens: Some(response.usage.prompt_tokens),
                    completion_tokens: Some(response.usage.completion_tokens),
                },
            );
        }

        // A reasoning model can spend the whole output budget thinking and
        // return neither text nor a call. Read as a final answer, that ended an
        // agent turn as "completed" with nothing done and nothing said.
        if response.finish_reason == FinishReason::Length
            && response.content.trim().is_empty()
            && response.tool_calls.is_empty()
        {
            return Err(anyhow!(
                "llm node '{}': the model used its whole output budget{} before writing an \
                 answer or a tool call; raise max_tokens on this block (empty = the model's \
                 full budget) or lower its reasoning effort",
                node.id,
                budget.map(|n| format!(" (max_tokens = {n})")).unwrap_or_default()
            ));
        }

        // Uderzenie w sufit tokenow jest LEPKIE: raz ustawione, nie kasujemy go
        // nigdzie. Odpowiedz ucieta w polowie to fakt o calej turze, a nie o
        // jednym wywolaniu - pozniejsza iteracja, ktora zmiescila sie w limicie,
        // nie moze go zamaskowac. Dlatego zapisujemy WYLACZNIE `true`.
        let truncated_now = response.finish_reason == FinishReason::Length;

        // Output envelope: klon input + nadpisany payload + dopisana
        // assistant message. Provenance trzymamy tylko dla artifacts
        // bag (envelope.artifacts) - payload jest głównym slotem flow,
        // jego pochodzenie wynika z trace (executor produkuje TraceStep).
        let mut out: FlowEnvelope = envelope.clone();
        if truncated_now {
            out.meta.insert(
                crate::flow_engine::cache::LLM_TRUNCATED_META.to_string(),
                serde_json::Value::Bool(true),
            );
        }
        // Persist the prompt BEFORE overwriting the payload with the answer:
        // it lives only in `payload`, so a harness loop would otherwise drop
        // the user's request after the first iteration (see
        // `payload_user_message`).
        if let Some(user) = Self::payload_user_message(envelope, &envelope.context.messages) {
            out.context.messages.push(user);
        }
        out.payload = FlowValue::Text(response.content.clone());
        // Speech from an omni turn: the bytes go to the blob store and the
        // artifact bag, because `payload` already holds the answer's text and a
        // turn that both speaks and writes needs somewhere for the second half.
        // The `audio` output port lights up off this artifact
        // (`active_output_ports`).
        if let Some(audio) = &response.audio {
            match ctx.blobs.put(audio.bytes.clone(), &audio.mime).await {
                Ok(blob_ref) => {
                    out.artifacts.insert(
                        "audio".to_string(),
                        FlowValue::Audio {
                            blob_ref,
                            mime: audio.mime.clone(),
                            sample_rate: None,
                        },
                    );
                    if let Some(transcript) = &audio.transcript {
                        out.meta.insert(
                            "audio_transcript".into(),
                            serde_json::Value::String(transcript.clone()),
                        );
                    }
                }
                // Losing the recording must not lose the answer: the text half
                // of the turn is already valid and useful on its own.
                Err(e) => tracing::warn!(node = %node.id, "storing model audio failed: {e}"),
            }
        }
        let mut assistant = ChatMessage::assistant(response.content);
        assistant.reasoning_content = response.reasoning_content;
        // A truncated generation yields half a JSON object; keeping it poisons
        // every later turn (`sanitize_tool_calls`).
        let (calls, note) = Self::sanitize_tool_calls(response.tool_calls, response.finish_reason);
        // The final pass still lists the tools (`pick_tools`); a backend that
        // ignores `tool_choice: "none"` must not get one more round of calls.
        if !calls.is_empty() && !Self::is_final_pass(envelope) {
            // Tool calls ride on the assistant message so downstream nodes
            // (tool executor, converter) see them in conversation context.
            assistant.tool_calls = Some(calls);
        }
        out.context.messages.push(assistant);
        if let Some(note) = note {
            tracing::warn!(node = %node.id, "{note}");
            // As a user turn, so the loop keeps a valid alternation and the
            // model reads it as an instruction rather than as its own words.
            out.context.messages.push(ChatMessage::user(note));
        }
        Ok(out)
    }
}

impl LlmAdapter for LlmNodeAdapter {
    fn prepare_llm_request(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> LlmRequest {
        // prepare_llm_request jest sync - używany przez streaming branch
        // executora po wykonaniu wszystkich pre-LLM nodów. Brakujący input
        // albo brak modelu zwracają minimalny fallback z pustym modelem;
        // executor i tak złapie błąd w stream_chat (LlmDispatcher zwróci
        // 'no candidates' / 'model not found').
        let envelope_owned: FlowEnvelope;
        let envelope: &FlowEnvelope = match inputs.first() {
            Some(i) => &i.envelope,
            None => {
                envelope_owned = FlowEnvelope::empty();
                &envelope_owned
            }
        };
        Self::build_llm_request(node, envelope, ctx).unwrap_or_else(|_| {
            let (tools, tool_choice) = Self::pick_tools(envelope);
            LlmRequest {
                // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
                provenance: ctx.provenance(),
                audio_out: None,
                model: String::new(),
                messages: Self::build_messages(node, envelope),
                temperature: Self::pick_optional_f32(node, envelope, "temperature"),
                reasoning_effort: Self::pick_optional_string(node, envelope, "reasoning_effort"),
                max_tokens: Self::pick_optional_u32(node, envelope, "max_tokens"),
                top_p: Self::pick_optional_f32(node, envelope, "top_p"),
                frequency_penalty: Self::pick_optional_f32(node, envelope, "frequency_penalty"),
                presence_penalty: Self::pick_optional_f32(node, envelope, "presence_penalty"),
                stop: Self::pick_stop(node),
                tools,
                tool_choice,
                deadline: ctx.deadline,
                cancel_token: ctx.cancel_token.clone(),
                user_id: ctx.user_id.clone(),
                user_role: ctx.user_role.clone(),
                flow_id: Self::meta_string(envelope, "flow_id"),
                flow_node_id: Some(node.id.clone()),
                agent_id: Self::meta_string(envelope, "agent_id"),
                agent_run_id: Self::meta_string(envelope, "agent_run_id"),
                correlation_id: Self::meta_string(envelope, "correlation_id"),
            }
        })
    }
}

/// §3.11 B - LLM jest jednym z producentów strumienia. Ten impl owija
/// dotychczasową ścieżkę streamingu (`prepare_llm_request` + `ctx.llm.
/// stream_chat`) bez duplikacji budowania requestu - executor woła
/// `produce_stream` zamiast inline'owego `ctx.llm.stream_chat`, a slot
/// producenta jest teraz uniwersalny (`AdapterRegistry::stream_producer`).
#[async_trait]
impl StreamProducerAdapter for LlmNodeAdapter {
    async fn produce_stream(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<BoxStream<'static, Result<EnvelopeDelta>>> {
        let envelope = inputs.first().map(|input| &*input.envelope).unwrap_or(&ctx.initial_envelope);
        let node = &*library_prompt::as_system_prompt(node, envelope, ctx).await?;
        let request = self.prepare_llm_request(node, inputs, ctx);
        let (progress, scope, node_id) = (
            ctx.progress.clone(),
            ctx.progress_scope.clone(),
            node.id.clone(),
        );
        let adapter_stream = ctx
            .llm
            .stream_chat(request)
            .await
            .map_err(|e| dispatcher_failure("stream_chat failed", e))?
            .inspect(move |chunk| {
                if chunk.as_ref().is_ok_and(|chunk| chunk.tools_unavailable) {
                    progress.emit(
                        &scope,
                        crate::flow_engine::dispatchers::ProgressEvent::ToolsUnavailable {
                            node_id: node_id.clone(),
                        },
                    );
                }
            })
            .boxed();
        let is_doris = Self::is_doris(envelope);
        let dialogue = Self::spoken_avatar(envelope).then(|| Self::dialogue(envelope));
        if !is_doris && dialogue.is_none() {
            return Ok(adapter_stream.map(|res| res.map(EnvelopeDelta::Llm)).boxed());
        }
        // Filter before the executor forks the same delta to persistence,
        // the chat transcript and speech synthesis. Preserve tool and usage frames.
        let mut stream = adapter_stream;
        Ok(async_stream::try_stream! {
            let mut replies = std::collections::BTreeMap::new();
            while let Some(item) = stream.next().await {
                let mut chunk = item?;
                let (agreement, reply) = replies.entry(chunk.choice_index)
                    .or_insert_with(|| (is_doris.then(doris::Agreement::default), dialogue.clone()));
                let tool = !chunk.tool_calls.is_empty();
                let finished = chunk.finish_reason.is_some();
                if let Some(gate) = agreement {
                    chunk.text_delta = gate.push(&chunk.text_delta, finished || tool);
                }
                if let Some(gate) = reply {
                    chunk.text_delta = gate.push(&chunk.text_delta, finished, tool);
                    chunk.flush_speech = tool && !chunk.text_delta.is_empty();
                }
                yield EnvelopeDelta::Llm(chunk);
            }
            for (choice_index, (mut agreement, mut reply)) in replies {
                let mut text_delta = agreement.as_mut().map(|gate| gate.push("", true)).unwrap_or_default();
                if let Some(gate) = &mut reply {
                    text_delta = gate.push(&text_delta, true, false);
                }
                if !text_delta.is_empty() {
                    yield EnvelopeDelta::Llm(crate::flow_engine::envelope::LlmStreamChunk {
                        choice_index, text_delta, ..Default::default()
                    });
                }
            }
        }.boxed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    
    

    /// Regresja zmierzona na rig24: wiadomość `assistant` z niedokończonym
    /// JSON-em w `arguments` wywraca llama.cpp błędem 500 („invalid string:
    /// missing closing quote") przy RENDEROWANIU historii - zanim model cokolwiek
    /// wygeneruje. Zapisana raz, zatruwa sesję na stałe, bo wraca w każdym
    /// kolejnym żądaniu.
    #[test]
    fn a_truncated_tool_call_is_dropped_and_explained() {
        let calls = vec![
            LlmToolCall {
                id: "ok".into(),
                name: "core.fs_read".into(),
                arguments: r#"{"path":"a.rs"}"#.into(),
            },
            LlmToolCall {
                id: "cut".into(),
                name: "core.fs_write".into(),
                arguments: r#"{"path":"a.py","content":"niedokonczony"#.into(),
            },
        ];
        let (kept, note) = LlmNodeAdapter::sanitize_tool_calls(calls, FinishReason::Length);
        assert_eq!(kept.len(), 1, "only the parseable call survives");
        assert_eq!(kept[0].id, "ok");
        let note = note.expect("the model must be told why its call vanished");
        assert!(
            note.contains("core.fs_write"),
            "the note names the dropped call"
        );
        assert!(
            note.contains("ucięta"),
            "a length cut is explained as a cut"
        );
    }

}

#[cfg(test)]
#[path = "llm_tools_tests.rs"]
mod tools_tests;
