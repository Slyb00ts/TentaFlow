// ===== File: flow_engine/node_adapters/data_watch.rs - block "data_watch": is the data as it usually is =====
//
// Stands behind the block that brings the data. It counts rows and columns, compares them
// with the author's limits and with the runs before (`services::data_watch`) and hands the
// data on as it came. When something is off, port "odd" is open as well, so a letter with
// the remarks can go out from there; whoever is told of failed flows is told of this too.
//
// The remarks stand in `meta.data_watch`, as sentences in the language of the person the
// flow runs for.

use std::collections::HashSet;

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};

use super::settings::{require, SettingsError};
use crate::db::{repository, DbPool};
use crate::flow_engine::dispatcher::FlowOrigin;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, validate_syntax, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};
use crate::services::alerts::words;
use crate::services::data_watch::{
    judge, measure, rules, store, Columns, Measured, Remark, Rules, Then,
};

pub const NODE_TYPE: &str = "data_watch";
const META: &str = "data_watch";
/// A file up to this size is read to count its rows; a larger one is watched by its size.
const READ_MAX: u64 = 256 * 1024 * 1024;

/// Refuses at save what could never work, and a block that would watch nothing.
pub fn check_settings(config: &Value) -> Result<(), SettingsError> {
    let rules = rules(config)
        .map_err(|e| SettingsError::new("value", format!("a setting has a wrong value: {e}")))?;
    let Rules {
        rows_min,
        rows_max,
        rows_pct,
        minutes_max,
        minutes_pct,
        columns,
        empty,
        then: _,
    } = rules;
    if let (Some(least), Some(most)) = (rows_min, rows_max) {
        let says = "the least number of rows is above the most";
        require(least <= most, "rows_order", says)?;
    }
    for (name, value) in [
        ("rows_pct", rows_pct),
        ("minutes_max", minutes_max),
        ("minutes_pct", minutes_pct),
    ] {
        if value.is_some_and(|value| !value.is_finite() || value <= 0.0) {
            let says = format!("{name} has to be more than zero");
            return Err(SettingsError::about(name, "positive", says));
        }
    }
    let list = list(config);
    if !list.is_empty() {
        validate_syntax(list, None)
            .map_err(|e| SettingsError::about(list, "list", e.to_string()))?;
    }
    let limits = [
        rows_min.is_some(),
        rows_max.is_some(),
        rows_pct.is_some(),
        minutes_max.is_some(),
        minutes_pct.is_some(),
    ];
    let watches = limits.contains(&true) || empty || columns != Columns::No;
    require(watches, "nothing", "choose what to watch")
}

/// Where the rows are, when the data holds more than one list.
fn list(config: &Value) -> &str {
    config["list"].as_str().unwrap_or_default().trim()
}

async fn measured(
    config: &Value,
    envelope: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Result<Measured> {
    let list = list(config);
    if !list.is_empty() {
        let payload = super::external_service::document(&envelope.payload);
        let scope = ExprScope {
            vars: &envelope.variables,
            payload: &payload,
            artifacts: &envelope.artifacts,
            meta: &envelope.meta,
            extras: &[],
        };
        let rows = evaluate(list, &scope, None).map_err(|e| anyhow!("{NODE_TYPE}.list: {e}"))?;
        let size = serde_json::to_vec(&rows)?.len() as u64;
        return Ok(measure::document(&rows, size));
    }
    let file = match &envelope.payload {
        FlowValue::Empty => return Ok(measure::document(&Value::Null, 0)),
        FlowValue::Text(text) => return Ok(measure::text(text)),
        FlowValue::Json(value) => {
            return Ok(measure::document(
                value,
                serde_json::to_vec(value)?.len() as u64,
            ));
        }
        FlowValue::Embedding(numbers) => {
            return Ok(measure::document(&json!(numbers), 4 * numbers.len() as u64));
        }
        FlowValue::Audio { blob_ref, .. }
        | FlowValue::Image { blob_ref, .. }
        | FlowValue::Video { blob_ref, .. } => blob_ref,
        FlowValue::Other { blob_ref, mime, .. } => {
            let mime = mime.split(';').next().unwrap_or_default().trim();
            let has_rows = mime.starts_with("text/")
                || [
                    "application/json",
                    "application/x-ndjson",
                    "application/csv",
                ]
                .contains(&mime);
            if has_rows && blob_ref.size_bytes <= READ_MAX {
                let bytes = ctx.blobs.get(blob_ref).await?;
                return Ok(measure::text(&String::from_utf8_lossy(&bytes)));
            }
            blob_ref
        }
    };
    Ok(Measured {
        size: file.size_bytes,
        ..Measured::default()
    })
}

/// The flow this run is of and for how long it has been going. `None` for a step of a
/// process and for a trial of a flow that is not saved: nothing came before them.
fn run(db: &DbPool, ctx: &ExecutionContext, node_id: &str) -> Result<Option<store::Run>> {
    // A step of a loop has no row of its own.
    let own = Some(ctx.execution_id).filter(|id| *id > 0);
    let Some(execution_id) = own.or(ctx.parent_execution_id) else {
        return Ok(None);
    };
    let found: Option<(String, Option<f64>)> = db
        .read()?
        .query_row(
            "SELECT f.id, (julianday('now') - julianday(e.started_at)) * 86400000.0 \
             FROM flow_executions e JOIN flows f ON f.id = e.flow_id WHERE e.id = ?1",
            [execution_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(found.map(|(flow_id, took_ms)| store::Run {
        flow_id,
        node_id: node_id.to_string(),
        execution_id,
        at_ms: chrono::Utc::now().timestamp_millis(),
        took_ms: took_ms.map(|ms| ms.max(0.0) as u64),
        by_hand: matches!(
            ctx.origin,
            FlowOrigin::Chat | FlowOrigin::Dashboard | FlowOrigin::CodeStudio
        ),
    }))
}

fn language(db: &DbPool, user_id: Option<&str>) -> Result<String> {
    let of_user = user_id.map(|id| repository::get_user_preferred_language(db, id));
    Ok(of_user
        .transpose()?
        .flatten()
        .unwrap_or_else(|| "en".into()))
}

pub struct DataWatchNodeAdapter;

#[async_trait]
impl NodeAdapter for DataWatchNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("full", FlowDataType::Any),
            PortSpec::new("odd", FlowDataType::Any),
        ]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("data_watch node requires exactly 1 input edge"))?;
        let rules = rules(&node.config).map_err(|e| anyhow!("{NODE_TYPE}.settings: {e}"))?;
        let now = measured(&node.config, &input.envelope, ctx).await?;
        let (db, _) = ctx
            .evidence
            .clone()
            .ok_or_else(|| anyhow!("data_watch: this run has no database"))?;
        let (ctx, node_id) = (ctx.clone(), node.id.clone());
        let look = move || -> Result<Value> {
            let run = run(&db, &ctx, &node_id)?;
            let found: Vec<Remark> = match &run {
                Some(run) => store::look(&db, run, &rules, &now).context("data_watch")?,
                None => judge::remarks(&rules, &now, None, &[]),
            };
            let text = words::remarks(&language(&db, ctx.user_id.as_deref())?, &found);
            Ok(json!({
                "rows": now.rows,
                "size": now.size,
                "columns": now.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
                "remarks": found,
                "text": text,
            }))
        };
        let said = tokio::task::spawn_blocking(look).await??;
        let mut out = (*input.envelope).clone();
        out.meta.insert(META.into(), said);
        Ok(out)
    }

    /// The data goes on through "full" unless the author wants odd data stopped; "odd" is
    /// open only when there is something to tell.
    fn active_output_ports(
        &self,
        node: &FlowNode,
        result: &FlowEnvelope,
    ) -> Option<HashSet<String>> {
        let remarks = result
            .meta
            .get(META)
            .and_then(|said| said["remarks"].as_array());
        let is_odd = remarks.is_some_and(|remarks| !remarks.is_empty());
        let stops = rules(&node.config).is_ok_and(|rules| rules.then == Then::Stop);
        let mut open = HashSet::new();
        if is_odd {
            open.insert("odd".to_string());
        }
        if !(is_odd && stops) {
            open.insert("full".to_string());
        }
        Some(open)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;

    fn node(config: Value) -> FlowNode {
        serde_json::from_value(json!({"id": "w", "type": NODE_TYPE, "config": config})).unwrap()
    }

    async fn passes(node: &FlowNode, payload: FlowValue) -> (FlowEnvelope, Vec<String>) {
        let mut ctx = stub_ctx();
        ctx.evidence = Some((
            crate::db::init(Path::new(":memory:")).unwrap(),
            "node".into(),
        ));
        let input = NodeInput {
            from_node_id: "t".into(),
            from_port: "full".into(),
            envelope: Arc::new(FlowEnvelope::with_payload(payload)),
        };
        let out = DataWatchNodeAdapter
            .execute(node, &[input], &ctx)
            .await
            .unwrap();
        let open = DataWatchNodeAdapter
            .active_output_ports(node, &out)
            .unwrap();
        let mut open: Vec<_> = open.into_iter().collect();
        open.sort();
        (out, open)
    }

    #[tokio::test]
    async fn data_goes_on_as_it_came_and_odd_data_opens_the_second_port() {
        let rows = FlowValue::Json(json!([{"numer": 1}, {"numer": 2}]));
        let (out, open) = passes(&node(json!({"rows_min": 2})), rows.clone()).await;
        assert_eq!(open, ["full"]);
        assert_eq!(out.payload, rows);
        assert_eq!(out.meta[META]["rows"], 2);
        assert_eq!(out.meta[META]["text"], "");

        let (out, open) = passes(&node(json!({"rows_min": 3})), rows.clone()).await;
        assert_eq!(open, ["full", "odd"]);
        assert_eq!(out.payload, rows);
        let remarks = &out.meta[META]["remarks"];
        assert_eq!(*remarks, json!([{"code": "rows_few", "is": 2, "limit": 3}]));

        let stops = node(json!({"rows_min": 3, "then": "stop"}));
        let (_, open) = passes(&stops, rows).await;
        assert_eq!(open, ["odd"]);
    }

    #[tokio::test]
    async fn the_author_says_which_of_two_lists_has_the_rows() {
        let payload = FlowValue::Json(json!({"wyniki": [1, 2, 3], "ostrzezenia": []}));
        let (out, _) = passes(&node(json!({"rows_min": 1})), payload.clone()).await;
        assert_eq!(out.meta[META]["rows"], 1);
        let config = json!({"rows_min": 1, "list": "payload.wyniki"});
        let (out, _) = passes(&node(config), payload).await;
        assert_eq!(out.meta[META]["rows"], 3);
    }

    #[test]
    fn settings_that_could_not_work_are_refused() {
        let code = |config: Value| check_settings(&config).err().map(|e| e.code);
        assert_eq!(code(json!({"rows_min": 100, "rows_pct": 50})), None);
        assert_eq!(code(json!({})), None);
        assert_eq!(code(json!({"columns": "no"})), Some("nothing"));
        assert_eq!(
            code(json!({"rows_min": 5, "rows_max": 4})),
            Some("rows_order")
        );
        assert_eq!(code(json!({"rows_pct": 0})), Some("positive"));
        assert_eq!(code(json!({"rows_min": "dużo"})), Some("value"));
        assert_eq!(code(json!({"list": "payload..x"})), Some("list"));
    }
}
