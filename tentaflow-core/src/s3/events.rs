// =============================================================================
// File: s3/events.rs - object events of the buckets to TentaBus (plan §7.9,
//       S3-5, ML 61.2 "link with the data catalog").
//
//       The engine writes an outbox row in the transaction of every object
//       change a bucket reports (`ObjectCreated:*`, `ObjectRemoved:*`,
//       `LifecycleExpiration:*`). This loop publishes the rows of each bucket
//       with events to the configured topic of a TentaBus instance and drops
//       them only after the publish succeeded, so every event arrives at
//       least once, also across a crash or a stopped bus (it waits in the
//       outbox). It publishes as the user (or service key) who configured
//       the events: the topic ACL of the bus applies to them.
//
//       Record: key `bucket/key`, headers `s3.*`, payload JSON in the shape
//       of an S3 event record.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tentaflow_protocol::s3::{S3BucketEvents, S3EventsStatus};
use tentaflow_s3::store::events::{EventsConfig, ObjectEvent};
use tentaflow_s3::store::Engine;

use crate::auth::actor::ActorKind;
use crate::bus::{self, BusCallContext, PublishBatch, PublishRecord};

const TICK: Duration = Duration::from_secs(1);
const RESCAN: Duration = Duration::from_secs(60);
const BATCH: usize = 500;

/// Where a bucket's events go, kept opaque in the engine (`EventsConfig::target`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub bus_instance_id: String,
    pub topic: String,
    /// Who publishes: the user, or the API key uid of a service key.
    pub actor: String,
    /// `user` | `api_key`.
    pub actor_kind: String,
}

pub fn to_config(e: &S3BucketEvents, target: &Target) -> EventsConfig {
    EventsConfig {
        created: e.created,
        removed: e.removed,
        prefix: e.prefix.clone().filter(|p| !p.is_empty()),
        suffix: e.suffix.clone().filter(|s| !s.is_empty()),
        target: serde_json::to_value(target).unwrap_or_default(),
    }
}

pub fn to_wire(c: &EventsConfig) -> Option<S3BucketEvents> {
    let t: Target = serde_json::from_value(c.target.clone()).ok()?;
    Some(S3BucketEvents {
        bus_instance_id: t.bus_instance_id,
        topic: t.topic,
        created: c.created,
        removed: c.removed,
        prefix: c.prefix.clone(),
        suffix: c.suffix.clone(),
    })
}

pub fn call_context(target: &Target, instance_id: &str) -> anyhow::Result<BusCallContext> {
    Ok(BusCallContext {
        instance_id: bus::instance::BusInstanceId::parse(&target.bus_instance_id)?,
        org_id: crate::services::org::DEFAULT_ORG_ID.to_string(),
        actor: Some(target.actor.clone()),
        actor_kind: if target.actor_kind == "api_key" {
            ActorKind::ApiKey
        } else {
            ActorKind::User
        },
        correlation_id: None,
        origin: format!("s3:{instance_id}"),
    })
}

#[derive(Default, Clone)]
struct BucketState {
    last_delivered_ms: Option<i64>,
    last_error: Option<String>,
}

/// Delivery state of one instance on this node.
#[derive(Default)]
pub struct Delivery {
    state: Mutex<HashMap<String, BucketState>>,
    /// Buckets to look at before the next rescan (events just turned on).
    wake: Mutex<HashSet<String>>,
}

impl Delivery {
    pub fn watch(&self, bucket: &str) {
        self.wake.lock().insert(bucket.to_string());
    }

    pub fn status(&self, bucket: &str, pending: u64) -> S3EventsStatus {
        let s = self.state.lock().get(bucket).cloned().unwrap_or_default();
        S3EventsStatus {
            pending,
            last_delivered_ms: s.last_delivered_ms,
            last_error: s.last_error,
        }
    }
}

fn record(bucket: &str, e: &ObjectEvent) -> PublishRecord {
    let time = chrono::DateTime::from_timestamp_millis(e.time_ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let payload = serde_json::json!({
        "eventVersion": "2.1",
        "eventSource": "tentaflow:s3",
        "eventTime": time,
        "eventName": e.kind,
        "userIdentity": { "principalId": e.actor },
        "s3": {
            "bucket": { "name": bucket },
            "object": {
                "key": e.key,
                "size": e.size,
                "eTag": e.etag,
                "versionId": e.version_id,
                "sequencer": format!("{:016X}", e.seq),
            }
        }
    });
    let mut headers = vec![
        ("s3.event".to_string(), Bytes::from(e.kind.clone())),
        ("s3.bucket".to_string(), Bytes::from(bucket.to_string())),
        ("s3.size".to_string(), Bytes::from(e.size.to_string())),
    ];
    if let Some(v) = &e.version_id {
        headers.push(("s3.version-id".to_string(), Bytes::from(v.clone())));
    }
    if let Some(t) = &e.etag {
        headers.push(("s3.etag".to_string(), Bytes::from(t.clone())));
    }
    if let Some(a) = &e.actor {
        headers.push(("s3.actor".to_string(), Bytes::from(a.clone())));
    }
    headers.push((
        "content-type".to_string(),
        Bytes::from_static(b"application/json"),
    ));
    PublishRecord {
        key: Some(Bytes::from(format!("{bucket}/{}", e.key))),
        headers,
        payload: Bytes::from(payload.to_string()),
        timestamp_ms: e.time_ms,
        schema_id: 0,
        seq: None,
    }
}

/// Publishes the pending events of one bucket: how many went out.
async fn deliver(engine: &Engine, instance_id: &str, bucket: &str) -> Result<usize, String> {
    let cfg = engine
        .bucket_config(bucket)
        .await
        .map_err(|e| e.to_string())?;
    let Some(events) = cfg.events else {
        return Ok(0);
    };
    let pending = engine
        .pending_events(bucket, BATCH)
        .await
        .map_err(|e| e.to_string())?;
    let Some(last) = pending.last().map(|e| e.seq) else {
        return Ok(0);
    };
    let target: Target = serde_json::from_value(events.target)
        .map_err(|_| "the event target is unreadable".to_string())?;
    let bctx = call_context(&target, instance_id).map_err(|e| e.to_string())?;
    let svc = bus::instance(&bctx.instance_id).ok_or_else(|| {
        format!(
            "TentaBus instance {} is not running on this node",
            target.bus_instance_id
        )
    })?;
    let batch = PublishBatch {
        partition: None,
        producer: None,
        records: pending.iter().map(|e| record(bucket, e)).collect(),
    };
    let topic = target.topic.clone();
    // `BusService::publish` blocks (see `bus::mod`).
    tokio::task::spawn_blocking(move || svc.publish(&bctx, &topic, batch))
        .await
        .map_err(|e| format!("publish task: {e}"))?
        .map_err(|e| e.to_string())?;
    engine
        .ack_events(bucket, last)
        .await
        .map_err(|e| e.to_string())?;
    Ok(pending.len())
}

async fn buckets_with_events(engine: &Engine) -> Vec<String> {
    let Ok(all) = engine.list_buckets().await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for b in all {
        if let Ok(cfg) = engine.bucket_config(&b.name).await {
            if cfg.events.is_some() {
                out.push(b.name);
            }
        }
    }
    out
}

/// The delivery loop of one instance; aborted when the instance stops.
pub fn spawn(
    engine: Arc<Engine>,
    instance_id: String,
    delivery: Arc<Delivery>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut buckets: Vec<String> = Vec::new();
        let mut scanned: Option<Instant> = None;
        loop {
            // The acknowledgement is a write: while writes are paused it
            // would fail and the next tick would publish the batch again.
            if engine.writes_paused() {
                tokio::time::sleep(TICK).await;
                continue;
            }
            if scanned.is_none_or(|t| t.elapsed() >= RESCAN) {
                buckets = buckets_with_events(&engine).await;
                scanned = Some(Instant::now());
            }
            let woken: Vec<String> = delivery.wake.lock().drain().collect();
            for b in woken {
                if !buckets.contains(&b) {
                    buckets.push(b);
                }
            }
            for b in &buckets {
                loop {
                    let r = deliver(&engine, &instance_id, b).await;
                    let mut st = delivery.state.lock();
                    let s = st.entry(b.clone()).or_default();
                    match r {
                        Ok(n) => {
                            s.last_error = None;
                            if n > 0 {
                                s.last_delivered_ms = Some(chrono::Utc::now().timestamp_millis());
                            }
                            if n == BATCH {
                                continue;
                            }
                        }
                        Err(e) => {
                            if s.last_error.as_deref() != Some(e.as_str()) {
                                tracing::warn!(bucket = %b, "s3 events: {e}");
                            }
                            s.last_error = Some(e);
                        }
                    }
                    break;
                }
            }
            tokio::time::sleep(TICK).await;
        }
    })
}
