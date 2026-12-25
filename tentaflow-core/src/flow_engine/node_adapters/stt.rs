// =============================================================================
// Plik: flow_engine/node_adapters/stt.rs
// Opis: SttNodeAdapter - transkrypcja audio z payload na tekst. Wymaga
//       FlowValue::Audio jako payloadu (BlobRef). Output: payload =
//       Text(transcript), oryginalny audio blob_ref ląduje w
//       artifacts['source_audio'] żeby downstream node mógł się odwołać.
// =============================================================================

use anyhow::{anyhow, Context as _, Result};
use async_trait::async_trait;

use crate::flow_engine::dispatchers::SttRequest;
use crate::flow_engine::envelope::{ArtifactProvenance, FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "stt";

pub struct SttNodeAdapter;

impl SttNodeAdapter {
    pub fn new() -> Self {
        Self
    }

    fn pick_model(node: &FlowNode, envelope: &FlowEnvelope) -> Result<String> {
        if let Some(m) = node
            .config
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        if let Some(m) = envelope
            .meta
            .get("stt_model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Ok(m.to_string());
        }
        Err(anyhow!(
            "stt adapter: no model - node config 'model' nor envelope.meta['stt_model']"
        ))
    }

    /// Stage 3d-0b-4-fix: language/prompt/response_format priorytet
    /// `node.config` > `envelope.meta`. Operator pin'uje wartości w
    /// node config, ale request seedy mają fallback na meta.
    fn pick_optional_str(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<String> {
        if let Some(s) = node
            .config
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
        envelope
            .meta
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    }

    fn pick_optional_f32(node: &FlowNode, envelope: &FlowEnvelope, key: &str) -> Option<f32> {
        if let Some(n) = node.config.get(key).and_then(|v| v.as_f64()) {
            return Some(n as f32);
        }
        envelope
            .meta
            .get(key)
            .and_then(|v| v.as_f64())
            .map(|n| n as f32)
    }
}

impl Default for SttNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for SttNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Audio)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("full", FlowDataType::Text)]
    }

    fn produced_artifacts(&self) -> &[(&'static str, FlowDataType)] {
        &[("source_audio", FlowDataType::Audio)]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("stt adapter: missing input edge"))?;
        let envelope = &input.envelope;

        let (blob_ref, audio_mime, sample_rate) = match &envelope.payload {
            FlowValue::Audio {
                blob_ref,
                mime,
                sample_rate,
            } => (blob_ref.clone(), mime.clone(), *sample_rate),
            other => {
                return Err(anyhow!(
                    "stt adapter: payload must be Audio, got {}",
                    other.kind()
                ));
            }
        };

        let model = Self::pick_model(node, envelope)?;
        // A block set to "auto" states no language: the caller's (dictation
        // always sends the user's) wins, and only without one does the
        // engine choose.
        let pinned = node
            .config
            .get("language")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty() && *s != "auto");
        let language = pinned
            .or_else(|| {
                envelope
                    .meta
                    .get("language")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty() && *s != "auto")
            })
            .map(str::to_string);
        let language_preferred = pinned.is_none()
            && envelope.meta.get("language_preferred") == Some(&serde_json::Value::Bool(true));
        let prompt = Self::pick_optional_str(node, envelope, "prompt");
        let temperature = Self::pick_optional_f32(node, envelope, "temperature");
        let response_format = Self::pick_optional_str(node, envelope, "response_format");

        let req = SttRequest {
            model,
            audio: blob_ref.clone(),
            recognized: ctx
                .settle
                .heard
                .get()
                .filter(|heard| heard.audio_sha256 == blob_ref.sha256)
                .map(|heard| heard.recognition.clone()),
            language,
            language_preferred,
            prompt,
            temperature,
            response_format,
            user_id: ctx.user_id.clone(),
            user_role: ctx.user_role.clone(),
            // §2.5 - the run's stamp, from `ctx`, never from `envelope.meta`.
            provenance: ctx.provenance(),
        };

        let response = ctx
            .stt
            .transcribe(req)
            .await
            .context("stt adapter: dispatcher failed")?;

        // Output envelope: payload Text(transcript), audio blob ląduje w
        // artifacts['source_audio']. Verbose pola (duration/segments/speakers)
        // lądują w meta - flow_outcome_to_stt_response je rozpakowuje gdy
        // klient prosił o response_format=verbose_json.
        let mut out: FlowEnvelope = (**envelope).clone();
        // The transcript also rides in meta so a handler can read it from the
        // streaming producer's input envelope after the payload moved on.
        out.meta.insert(
            "stt_transcript".into(),
            serde_json::Value::String(response.text.clone()),
        );
        out.payload = FlowValue::Text(response.text);
        out.put_artifact(
            "source_audio",
            FlowValue::Audio {
                blob_ref,
                mime: audio_mime,
                sample_rate,
            },
            ArtifactProvenance {
                producer_node_id: node.id.clone(),
                producer_node_type: NODE_TYPE.to_string(),
                timestamp_ms: ctx.clock.now_ms(),
            },
        )
        .map_err(|e| anyhow!("stt adapter: {e}"))?;
        if let Some(lang) = response.detected_language {
            out.meta.insert(
                "detected_language".into(),
                serde_json::Value::String(lang.clone()),
            );
            // Wykryty jezyk niesiemy dalej jako `language` dla downstream (TTS),
            // ale TYLKO gdy nikt go wczesniej nie przypial - preferencja usera
            // lub jawny request (seedowane w `flow_envelope_from_inputs`) maja
            // priorytet. Bez tego polska wypowiedz konczyla sie angielskim TTS.
            if !out.meta.contains_key("language") {
                out.meta
                    .insert("language".into(), serde_json::Value::String(lang));
            }
        }
        if let Some(dur) = response.duration {
            if let Some(num) = serde_json::Number::from_f64(dur as f64) {
                out.meta
                    .insert("duration".into(), serde_json::Value::Number(num));
            }
        }
        if let Some(segs_json) = response.segments_json {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&segs_json) {
                out.meta.insert("segments".into(), parsed);
            }
        }
        if let Some(sp_json) = response.speakers_json {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&sp_json) {
                out.meta.insert("speakers".into(), parsed);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::blob_store::BlobRef;
    use crate::flow_engine::dispatchers::{Recognition, SttDispatcher, SttResponse};
    use crate::flow_engine::node_adapter::{test_support::stub_ctx, Heard};
    use std::sync::Arc;

    #[derive(Default)]
    struct Recorder(parking_lot::Mutex<Vec<SttRequest>>);

    #[async_trait]
    impl SttDispatcher for Recorder {
        async fn transcribe(&self, req: SttRequest) -> Result<SttResponse> {
            self.0.lock().push(req);
            Ok(SttResponse::default())
        }
    }

    /// Text taken from `meta` would skip the recognition of the audio, its record and the
    /// policy, and any block may write there.
    #[tokio::test]
    async fn only_core_says_what_a_bot_heard_and_in_which_audio() {
        let recorder = Arc::new(Recorder::default());
        let mut ctx = stub_ctx();
        ctx.stt = recorder.clone();
        let heard = Recognition {
            model: "recorded".into(),
            language: None,
            text: "heard".into(),
        };
        let _ = ctx.settle.heard.set(Heard {
            audio_sha256: "segment".into(),
            recognition: heard.clone(),
        });
        let node = FlowNode {
            id: "stt".into(),
            node_type: NODE_TYPE.into(),
            config: serde_json::json!({"model": "alias"}),
            position: None,
            label: None,
            region: None,
        };
        for sha256 in ["segment", "other"] {
            let mut envelope = FlowEnvelope::empty();
            envelope.payload = FlowValue::Audio {
                blob_ref: BlobRef {
                    sha256: sha256.into(),
                    ..Default::default()
                },
                mime: "audio/wav".into(),
                sample_rate: None,
            };
            envelope
                .meta
                .insert("recognized_text".into(), "planted".into());
            let input = NodeInput {
                from_node_id: "trigger".into(),
                from_port: "full".into(),
                envelope: Arc::new(envelope),
            };
            SttNodeAdapter::new()
                .execute(&node, &[input], &ctx)
                .await
                .unwrap();
        }
        let asked: Vec<_> = recorder.0.lock().drain(..).map(|req| req.recognized).collect();
        assert_eq!(asked, [Some(heard), None]);
    }

    /// The language a block names is the operator's demand; the one that rides
    /// with the run is as strong as whoever put it there said.
    #[tokio::test]
    async fn only_the_language_of_the_users_settings_is_a_preference() {
        let recorder = Arc::new(Recorder::default());
        let mut ctx = stub_ctx();
        ctx.stt = recorder.clone();
        for (block, preferred) in [("", true), ("auto", true), ("de", true), ("", false)] {
            let node = FlowNode {
                id: "stt".into(),
                node_type: NODE_TYPE.into(),
                config: serde_json::json!({"model": "alias", "language": block}),
                position: None,
                label: None,
                region: None,
            };
            let mut envelope = FlowEnvelope::with_payload(FlowValue::Audio {
                blob_ref: BlobRef::default(),
                mime: "audio/wav".into(),
                sample_rate: None,
            });
            envelope.meta.insert("language".into(), "pl".into());
            envelope
                .meta
                .insert("language_preferred".into(), preferred.into());
            let input = NodeInput {
                from_node_id: "trigger".into(),
                from_port: "full".into(),
                envelope: Arc::new(envelope),
            };
            SttNodeAdapter::new()
                .execute(&node, &[input], &ctx)
                .await
                .unwrap();
        }
        let asked: Vec<_> = recorder
            .0
            .lock()
            .drain(..)
            .map(|req| (req.language.unwrap(), req.language_preferred))
            .collect();
        assert_eq!(
            asked,
            [
                ("pl".to_string(), true),
                ("pl".to_string(), true),
                ("de".to_string(), false),
                ("pl".to_string(), false),
            ]
        );
    }
}
