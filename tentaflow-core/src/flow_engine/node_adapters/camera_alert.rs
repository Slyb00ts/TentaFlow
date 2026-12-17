// =============================================================================
// Plik: flow_engine/node_adapters/camera_alert.rs
// Opis: camera_alert node - gdy poprzedni verdict to "alarm", publikuje
//       strukturalny event "camera.alarm" na globalnym EventBusie. Zasubskrybowane
//       addony (TentaVision) dostają go przez on_event i zapisują alarm w swojej
//       bazie. Node jest core (stabilny node_type, seedowalny), a własność danych
//       alarmów zostaje po stronie addonu. Payload przepuszczany bez zmian;
//       meta["alert"] zapisuje czy event poszedł (obserwowalne w testach/overlay).
// =============================================================================

use anyhow::{anyhow, Result};
use async_trait::async_trait;

use crate::addon::event_bus::{publish_global_event, Event};
use crate::flow_engine::envelope::{FlowEnvelope, NodeInput};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

const NODE_TYPE: &str = "camera_alert";
/// Event type emitted on an alarm verdict. Addons subscribe to this to ingest
/// alarms (TentaVision `on_event` → `db::insert_alarm`).
const ALARM_EVENT: &str = "camera.alarm";

pub struct CameraAlertNodeAdapter;

impl CameraAlertNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl NodeAdapter for CameraAlertNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("out", FlowDataType::Any)]
    }

    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let envelope = inputs
            .first()
            .map(|i| i.envelope.clone())
            .unwrap_or_else(|| ctx.initial_envelope.clone());
        let mut out = (*envelope).clone();

        let verdict = out.meta.get("verdict");
        let is_alarm = verdict
            .and_then(|v| v.get("decision"))
            .and_then(|d| d.as_str())
            == Some("alarm");

        if !is_alarm {
            out.meta
                .insert("alert".into(), serde_json::json!({ "emitted": false }));
            return Ok(out);
        }

        let camera_id = out
            .meta
            .get("camera_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let reason = verdict
            .and_then(|v| v.get("reason"))
            .and_then(|r| r.as_str())
            .unwrap_or("")
            .to_string();
        if camera_id.is_empty() {
            return Err(anyhow!(
                "camera_alert: alarm verdict but meta[camera_id] missing"
            ));
        }

        let payload = serde_json::json!({
            "camera_id": camera_id,
            "reason": reason,
            "severity": "high",
            "detections": out.meta.get("detections").cloned().unwrap_or(serde_json::Value::Null),
        });
        publish_global_event(Event {
            org_id: ctx
                .org_id
                .as_deref()
                .unwrap_or(crate::services::org::DEFAULT_ORG_ID)
                .to_owned(),
            event_type: ALARM_EVENT.to_string(),
            source_addon: None,
            source_user: None,
            payload,
            timestamp: chrono::Utc::now(),
        });

        out.meta.insert(
            "alert".into(),
            serde_json::json!({ "emitted": true, "reason": reason }),
        );
        Ok(out)
    }
}
