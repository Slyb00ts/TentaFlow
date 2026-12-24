// ===== File: processes/blocks.rs - Flow Builder blocks a BPMN Service task may run on their own =====

use anyhow::{bail, ensure, Context, Result};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::flow_engine::envelope::FlowValue;
use crate::flow_engine::node_adapters::{external_service, send_email};
use crate::flow_engine::types::{FlowDataType, FlowDefinition, FlowEdge, FlowNode};

/// Largest serialized block configuration; it is part of the model and of the pin.
const MAX_CONFIG_BYTES: usize = 64 * 1024;

/// Node ids of the synthesized graph. Fixed, so the pin is a pure function of
/// the block type and its configuration.
const TRIGGER_NODE_ID: &str = "t1";
const BLOCK_NODE_ID: &str = "b1";
const OUTPUT_NODE_ID: &str = "o1";

#[derive(Clone, Copy)]
enum ConfigValue {
    Text {
        max_len: usize,
    },
    Number {
        min: f64,
        max: f64,
    },
    Count {
        min: u64,
        max: u64,
    },
    TextList {
        max_items: usize,
        max_len: usize,
    },
    Flag,
    /// Names with a text each.
    TextMap {
        max_items: usize,
        max_len: usize,
    },
    Choice(&'static [&'static str]),
    /// What the editor remembers to explain the form. Nothing here reads it.
    Note,
}

struct ConfigKey {
    name: &'static str,
    value: ConfigValue,
    required: bool,
}

/// A block that may be a Service task, with the ports its one-block graph is
/// wired through and the configuration keys it accepts.
pub struct AllowedBlock {
    pub node_type: &'static str,
    /// Trigger output port feeding the block's `in` port.
    entry_port: &'static str,
    /// The node that gives the block's `full` port as the answer: `output`, or
    /// `flow_result` for JSON, which `output` has no port for.
    exit_node: &'static str,
    exit_port: &'static str,
    keys: &'static [ConfigKey],
}

const MODEL: ConfigKey = ConfigKey {
    name: "model",
    value: ConfigValue::Text { max_len: 256 },
    required: true,
};

const EXTERNAL_TEXT: ConfigValue = ConfigValue::Text { max_len: 2048 };
const EXTERNAL_FIELDS: ConfigValue = ConfigValue::TextMap {
    max_items: 64,
    max_len: 4096,
};
/// The ranges are those of `external_service::Settings::parse`, which
/// `validate_block` asks as well.
const EXTERNAL_COUNT: ConfigValue = ConfigValue::Count {
    min: 0,
    max: u32::MAX as u64,
};

const fn optional(name: &'static str, value: ConfigValue) -> ConfigKey {
    ConfigKey {
        name,
        value,
        required: false,
    }
}

/// The server-side allow-list. A block is here only when its whole contract
/// fits a process: it takes the activity input and gives back JSON the activity
/// result can carry. `external_service` and `send_email` take any JSON, the others text.
///
/// Left out on purpose: `stt` and `tts` (audio comes from, and goes to, the
/// blob store, which a process cannot read), `reranker` (JSON ports that the
/// trigger and output nodes of a one-block graph do not have), everything that
/// runs other flows, agents, commands or CLIs (`subflow`, `map`, `loop`,
/// `agent*`, `spawn`, `await_subagents`, `exec_command`, `delegate_cli`,
/// `workspace_context`), and everything that talks to a person or the bus
/// (`ask_user`, `bus_*`).
const ALLOWED: &[AllowedBlock] = &[
    AllowedBlock {
        node_type: "llm",
        entry_port: "text",
        exit_node: "output",
        exit_port: "text",
        keys: &[
            MODEL,
            ConfigKey {
                name: "system_prompt",
                value: ConfigValue::Text { max_len: 32 * 1024 },
                required: false,
            },
            ConfigKey {
                name: "temperature",
                value: ConfigValue::Number { min: 0.0, max: 2.0 },
                required: false,
            },
            ConfigKey {
                name: "top_p",
                value: ConfigValue::Number { min: 0.0, max: 1.0 },
                required: false,
            },
            ConfigKey {
                name: "frequency_penalty",
                value: ConfigValue::Number {
                    min: -2.0,
                    max: 2.0,
                },
                required: false,
            },
            ConfigKey {
                name: "presence_penalty",
                value: ConfigValue::Number {
                    min: -2.0,
                    max: 2.0,
                },
                required: false,
            },
            ConfigKey {
                name: "max_tokens",
                value: ConfigValue::Count {
                    min: 1,
                    max: 1_000_000,
                },
                required: false,
            },
            ConfigKey {
                name: "reasoning_effort",
                value: ConfigValue::Choice(&["low", "medium", "high", "xhigh", "max"]),
                required: false,
            },
            ConfigKey {
                name: "stop",
                value: ConfigValue::TextList {
                    max_items: 4,
                    max_len: 256,
                },
                required: false,
            },
        ],
    },
    AllowedBlock {
        node_type: "embeddings",
        entry_port: "text",
        exit_node: "output",
        exit_port: "embedding",
        keys: &[MODEL],
    },
    AllowedBlock {
        node_type: "pii_filter",
        entry_port: "text",
        exit_node: "output",
        exit_port: "text",
        keys: &[],
    },
    AllowedBlock {
        node_type: external_service::NODE_TYPE,
        entry_port: "text",
        exit_node: "flow_result",
        exit_port: "in",
        keys: &[
            ConfigKey {
                name: "service_id",
                value: EXTERNAL_TEXT,
                required: true,
            },
            optional("operation", ConfigValue::Note),
            optional("soap_operation", EXTERNAL_TEXT),
            optional("only_reads", ConfigValue::Flag),
            optional("method", EXTERNAL_TEXT),
            optional("path", EXTERNAL_TEXT),
            optional("path_params", EXTERNAL_FIELDS),
            optional("query", EXTERNAL_FIELDS),
            optional("headers", EXTERNAL_FIELDS),
            optional("body_mode", EXTERNAL_TEXT),
            optional("body_format", EXTERNAL_TEXT),
            optional("body_fields", EXTERNAL_FIELDS),
            optional(
                "skip_empty",
                ConfigValue::TextList {
                    max_items: 64,
                    max_len: 4096,
                },
            ),
            optional("timeout_secs", EXTERNAL_COUNT),
            optional("retries", EXTERNAL_COUNT),
            optional("wait", EXTERNAL_TEXT),
            optional("wait_limit_secs", EXTERNAL_COUNT),
            optional("poll_path", EXTERNAL_TEXT),
            optional("poll_every_secs", EXTERNAL_COUNT),
            optional("poll_field", EXTERNAL_TEXT),
            optional("poll_done", EXTERNAL_TEXT),
            optional("poll_failed", EXTERNAL_TEXT),
            optional("error_as_result", ConfigValue::Flag),
        ],
    },
    AllowedBlock {
        node_type: send_email::NODE_TYPE,
        entry_port: "text",
        exit_node: "flow_result",
        exit_port: "in",
        keys: &[
            ConfigKey {
                name: "to",
                value: ConfigValue::Text { max_len: 4096 },
                required: true,
            },
            ConfigKey {
                name: "subject",
                value: ConfigValue::Text { max_len: 1024 },
                required: true,
            },
            ConfigKey {
                name: "text",
                value: ConfigValue::Text { max_len: 32 * 1024 },
                required: true,
            },
        ],
    },
];

/// The allow-listed block types in catalogue order, for the designer palette.
pub fn allowed_block_types() -> impl Iterator<Item = &'static str> {
    ALLOWED.iter().map(|block| block.node_type)
}

pub fn allowed_block(node_type: &str) -> Option<&'static AllowedBlock> {
    ALLOWED.iter().find(|block| block.node_type == node_type)
}

/// The settings `validate_block` refuses a block without, for the designer to
/// seed a new task with.
pub fn required_settings(node_type: &str) -> Vec<String> {
    allowed_block(node_type)
        .map(|block| {
            block
                .keys
                .iter()
                .filter(|key| key.required)
                .map(|key| key.name.to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Why a process may not run a block right now. `Unavailable` is "cannot tell":
/// a failed read is never a verdict on the initiator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BlockAccessError {
    #[error("process block is not available")]
    NotAllowed,
    // Same text as `NotAllowed`: a refused model must not tell the initiator
    // whether the model exists, as the chat endpoint does not.
    #[error("process block is not available")]
    ModelDenied,
    #[error("the process initiator may not use the external service of this block")]
    ServiceDenied,
    #[error("process initiator is inactive or outside the organization")]
    Initiator,
    #[error("process block access could not be determined")]
    Unavailable,
}

/// Checks a block type and its configuration against the allow-list: known
/// keys only, each of the right type and within range, required keys present.
pub fn validate_block(node_type: &str, config: &Value) -> Result<&'static AllowedBlock> {
    let block = allowed_block(node_type)
        .with_context(|| format!("block {node_type} cannot be run as a service task"))?;
    let object = config
        .as_object()
        .context("block configuration must be an object")?;
    ensure!(
        serde_json::to_vec(config)?.len() <= MAX_CONFIG_BYTES,
        "block configuration exceeds 64 KiB"
    );
    for key in object.keys() {
        ensure!(
            block.keys.iter().any(|allowed| allowed.name == key),
            "block {node_type} does not accept the setting {key}"
        );
    }
    for key in block.keys {
        match object.get(key.name) {
            None if key.required => bail!("block {node_type} requires the setting {}", key.name),
            None => {}
            Some(value) => validate_value(node_type, key, value)?,
        }
    }
    if node_type == external_service::NODE_TYPE {
        external_service::Settings::parse(config)
            .with_context(|| format!("block {node_type} has a setting that cannot work"))?;
    }
    if node_type == send_email::NODE_TYPE {
        send_email::check_settings(config, None)
            .with_context(|| format!("block {node_type} has a setting that cannot work"))?;
    }
    Ok(block)
}

fn validate_value(node_type: &str, key: &ConfigKey, value: &Value) -> Result<()> {
    let name = key.name;
    let valid = match key.value {
        ConfigValue::Text { max_len } => value.as_str().is_some_and(|text| {
            text.len() <= max_len && (!key.required || !text.trim().is_empty())
        }),
        ConfigValue::Number { min, max } => value
            .as_f64()
            .is_some_and(|number| number.is_finite() && (min..=max).contains(&number)),
        ConfigValue::Count { min, max } => value
            .as_u64()
            .is_some_and(|count| (min..=max).contains(&count)),
        ConfigValue::TextList { max_items, max_len } => value.as_array().is_some_and(|items| {
            items.len() <= max_items
                && items
                    .iter()
                    .all(|item| item.as_str().is_some_and(|text| text.len() <= max_len))
        }),
        ConfigValue::Flag => value.is_boolean(),
        ConfigValue::TextMap { max_items, max_len } => value.as_object().is_some_and(|items| {
            items.len() <= max_items
                && items
                    .values()
                    .all(|item| item.as_str().is_some_and(|text| text.len() <= max_len))
        }),
        ConfigValue::Choice(choices) => value.as_str().is_some_and(|text| choices.contains(&text)),
        ConfigValue::Note => value.is_object(),
    };
    ensure!(valid, "block {node_type} setting {name} is invalid");
    Ok(())
}

fn graph_node(id: &str, node_type: &str, config: Value) -> FlowNode {
    FlowNode {
        id: id.to_owned(),
        node_type: node_type.to_owned(),
        config,
        position: None,
        label: None,
        region: None,
    }
}

fn graph_edge(from: &str, to: &str, from_port: &str, to_port: &str) -> FlowEdge {
    FlowEdge {
        id: None,
        from: from.to_owned(),
        to: to.to_owned(),
        label: None,
        condition: None,
        from_port: from_port.to_owned(),
        to_port: to_port.to_owned(),
        data_type: FlowDataType::Any,
        kind: None,
    }
}

fn block_graph(node_type: &str, config: Value, block: &AllowedBlock) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            graph_node(TRIGGER_NODE_ID, "trigger", Value::Null),
            graph_node(BLOCK_NODE_ID, node_type, config),
            graph_node(OUTPUT_NODE_ID, block.exit_node, Value::Null),
        ],
        edges: vec![
            graph_edge(TRIGGER_NODE_ID, BLOCK_NODE_ID, block.entry_port, "in"),
            graph_edge(BLOCK_NODE_ID, OUTPUT_NODE_ID, "full", block.exit_port),
        ],
        variables: Vec::new(),
        agent_tool: None,
        rest_service: None,
        app: None,
    }
}

/// Canonical JSON of the one-block graph (`trigger -> block -> answer`) and its
/// SHA-256. Keys are sorted, so the same type and configuration always give the
/// same bytes; this is what publication pins.
pub fn block_pin(node_type: &str, config: &Value) -> Result<(String, String)> {
    let block = validate_block(node_type, config)?;
    let definition = block_graph(node_type, config.clone(), block);
    let canonical = super::repository::canonical_json_value(&serde_json::to_value(&definition)?);
    let graph_json = serde_json::to_string(&canonical)?;
    let sha256 = hex::encode(Sha256::digest(graph_json.as_bytes()));
    Ok((graph_json, sha256))
}

/// The model a block calls, for the blocks that call one: what the model-access
/// check and the quota check are asked about.
pub fn block_model<'a>(node_type: &str, config: &'a Value) -> Option<&'a str> {
    if !needs_model(node_type) {
        return None;
    }
    config.get("model")?.as_str()
}

/// The answer of the quota check made before a block's job starts. `Unavailable`
/// is "cannot tell" (the check itself could not read what it needs) and, like
/// every such answer, is never reported as a spent quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaCheck {
    Within,
    Exceeded,
    Unavailable,
}

impl QuotaCheck {
    /// Only the gateway's own refusal means the quota is spent; a
    /// `QuotaReadError` and any other error are infrastructure.
    pub fn from_gateway(result: Result<()>) -> Self {
        match result {
            Ok(()) => Self::Within,
            Err(error)
                if matches!(
                    error.downcast_ref::<crate::error::CoreError>(),
                    Some(crate::error::CoreError::RateLimitExceeded { .. })
                ) =>
            {
                Self::Exceeded
            }
            Err(_) => Self::Unavailable,
        }
    }
}

/// Whether the block calls a model, so that its settings must name one.
pub fn needs_model(node_type: &str) -> bool {
    allowed_block(node_type).is_some_and(|block| block.keys.iter().any(|key| key.name == "model"))
}

/// A pinned graph read back by its structure: three nodes (`trigger`, one block,
/// the answer) joined by two plain edges, nothing else. It is deliberately NOT
/// compared with what today's code would build, so a later change to the graph
/// builder or the allow-list cannot make a published process unrunnable: what
/// is run is the pinned bytes (their SHA-256 is checked by the caller), and
/// whether the block may still run is an authorization question.
#[derive(Debug)]
pub struct PinnedBlock {
    pub node_type: String,
    pub config: Value,
    definition: FlowDefinition,
}

pub fn parse_pinned_block(graph_json: &str) -> Result<PinnedBlock> {
    let definition: FlowDefinition = serde_json::from_str(graph_json)?;
    ensure!(
        definition.nodes.len() == 3
            && definition.edges.len() == 2
            && definition.variables.is_empty(),
        "pinned block graph is not a one-block graph"
    );
    let node = |id: &str, node_type: Option<&str>| -> Result<&FlowNode> {
        let node = definition
            .nodes
            .iter()
            .find(|node| node.id == id)
            .with_context(|| format!("pinned block graph has no node {id}"))?;
        ensure!(
            node.region.is_none() && node_type.is_none_or(|expected| node.node_type == expected),
            "pinned block graph node {id} is not what a one-block graph holds"
        );
        Ok(node)
    };
    let trigger = node(TRIGGER_NODE_ID, Some("trigger"))?;
    let block = node(BLOCK_NODE_ID, None)?;
    // The ports are those of the canonical graph. A block that has since left
    // the allow-list has no table entry; it is refused by authorization, not here.
    let ports = allowed_block(&block.node_type);
    let output = node(OUTPUT_NODE_ID, ports.map(|block| block.exit_node))?;
    ensure!(
        [trigger, output]
            .iter()
            .all(|node| node.config.is_null() || node.config == Value::Object(Map::new())),
        "pinned block graph configures its trigger or output"
    );
    let joins = |from: &str, to: &str, from_port: Option<&str>, to_port: Option<&str>| {
        definition
            .edges
            .iter()
            .filter(|edge| {
                edge.from == from
                    && edge.to == to
                    && edge.condition.is_none()
                    && edge.kind.is_none()
                    && edge.data_type == FlowDataType::Any
                    && from_port.is_none_or(|port| edge.from_port == port)
                    && to_port.is_none_or(|port| edge.to_port == port)
            })
            .count()
            == 1
    };
    ensure!(
        joins(
            TRIGGER_NODE_ID,
            BLOCK_NODE_ID,
            ports.map(|block| block.entry_port),
            Some("in")
        ) && joins(
            BLOCK_NODE_ID,
            OUTPUT_NODE_ID,
            Some("full"),
            ports.map(|block| block.exit_port)
        ),
        "pinned block graph is not trigger, block, answer"
    );
    let config = match &block.config {
        Value::Null => Value::Object(Map::new()),
        other => other.clone(),
    };
    Ok(PinnedBlock {
        node_type: block.node_type.clone(),
        config,
        definition,
    })
}

impl PinnedBlock {
    /// The pin is the model's own block: same type, same settings.
    pub fn ensure_is(&self, node_type: &str, config: &Value) -> Result<()> {
        ensure!(
            self.node_type == node_type && &self.config == config,
            "the pinned block differs from the one the service task names"
        );
        Ok(())
    }

    /// The graph to compile for a run. Limits that must hold for every process
    /// run apply here, whatever an older pin carries: the platform never repeats
    /// a request after the dispatch boundary, so the LLM block's own retry loop
    /// is held to a single attempt.
    pub fn into_run_definition(mut self) -> FlowDefinition {
        if let Some(node) = self
            .definition
            .nodes
            .iter_mut()
            .find(|node| node.id == BLOCK_NODE_ID && node.node_type == "llm")
        {
            if let Value::Object(settings) = &mut node.config {
                settings.insert("max_request_attempts".to_owned(), Value::from(1));
            } else {
                node.config = serde_json::json!({ "max_request_attempts": 1 });
            }
        }
        self.definition
    }
}

/// The payload a block takes: what the `payload` mapping produced. A text block
/// takes only a string; anything else cannot be a prompt and is refused before
/// the block runs.
pub fn block_payload(node_type: &str, input: &Value) -> Result<FlowValue> {
    match input.get("payload") {
        Some(Value::String(text)) => Ok(FlowValue::Text(text.clone())),
        Some(value)
            if [external_service::NODE_TYPE, send_email::NODE_TYPE].contains(&node_type) =>
        {
            Ok(FlowValue::Json(value.clone()))
        }
        _ => bail!("a block service task needs its payload mapping to produce a string"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_listed_blocks_with_known_settings_pass() {
        assert!(validate_block("llm", &json!({"model": "m", "max_tokens": 10})).is_ok());
        assert!(validate_block("embeddings", &json!({"model": "e"})).is_ok());
        assert!(validate_block("pii_filter", &json!({})).is_ok());
        for refused in [
            "agent",
            "agent_router",
            "spawn",
            "await_subagents",
            "subflow",
            "map",
            "loop",
            "exec_command",
            "delegate_cli",
            "workspace_context",
            "bus_publish",
            "bus_consume",
            "ask_user",
            "stt",
            "tts",
            "reranker",
            "output",
            "trigger",
            "addon.notes.search",
        ] {
            assert!(
                validate_block(refused, &json!({"model": "m"})).is_err(),
                "{refused}"
            );
        }
        for (config, why) in [
            (json!({}), "model is required"),
            (json!({"model": ""}), "blank model"),
            (json!({"model": "m", "tools": []}), "unknown setting"),
            (
                json!({"model": "m", "audio_output": {"voice": "x"}}),
                "audio output is not offered",
            ),
            (
                json!({"model": "m", "temperature": 3}),
                "temperature out of range",
            ),
            (
                json!({"model": "m", "max_tokens": 0}),
                "max_tokens below range",
            ),
            (json!({"model": "m", "stop": [1]}), "stop item not text"),
            (json!({"model": 5}), "model not text"),
            (json!([]), "config not an object"),
        ] {
            assert!(validate_block("llm", &config).is_err(), "{why}");
        }
        assert!(validate_block("pii_filter", &json!({"model": "m"})).is_err());

        let call = json!({"service_id": "s", "method": "POST", "body_mode": "fields",
            "body_fields": {"pesel": "payload.pesel"}, "skip_empty": ["pesel"], "operation": {"summary": "Karta"}});
        assert!(validate_block("external_service", &call).is_ok());
        for refused in [
            json!({}),
            json!({"service_id": "s", "address": "https://example.com"}),
            json!({"service_id": "s", "headers": {"X-A": 1}}),
            json!({"service_id": "s", "path": "/{name}"}),
            json!({"service_id": "s", "operation": "Karta"}),
            json!({"service_id": "s", "skip_empty": "pesel"}),
        ] {
            assert!(
                validate_block("external_service", &refused).is_err(),
                "{refused}"
            );
        }

        let letter = json!({"to": "{payload.email}", "subject": "Przyjęte", "text": "Dzień dobry"});
        assert!(validate_block("send_email", &letter).is_ok());
        let to_nobody = json!({"to": " ", "subject": "Przyjęte", "text": "Dzień dobry"});
        assert!(validate_block("send_email", &to_nobody).is_err());
        let input = json!({"payload": {"email": "anna@szpital.pl"}});
        assert!(block_payload("send_email", &input).is_ok());
    }

    /// The literal bytes of what publication has pinned for each allowed block.
    /// They must stay readable (and the builder must keep producing them for the
    /// same settings) whatever the graph builder or a node type looks like later.
    const GOLDEN: [(&str, &str, &str, &str); 5] = [
        (
            "llm",
            r#"{"model":"m"}"#,
            r#"{"edges":[{"condition":null,"from_node":"t1","from_port":"text","id":null,"label":null,"to_node":"b1"},{"condition":null,"from_node":"b1","id":null,"label":null,"to_node":"o1","to_port":"text"}],"nodes":[{"config":null,"id":"t1","label":null,"position":null,"type":"trigger"},{"config":{"model":"m"},"id":"b1","label":null,"position":null,"type":"llm"},{"config":null,"id":"o1","label":null,"position":null,"type":"output"}]}"#,
            "9901bd2b8da535637d93fdbe0d400dcda1044e784110bdcf042115cb48787c27",
        ),
        (
            "embeddings",
            r#"{"model":"e"}"#,
            r#"{"edges":[{"condition":null,"from_node":"t1","from_port":"text","id":null,"label":null,"to_node":"b1"},{"condition":null,"from_node":"b1","id":null,"label":null,"to_node":"o1","to_port":"embedding"}],"nodes":[{"config":null,"id":"t1","label":null,"position":null,"type":"trigger"},{"config":{"model":"e"},"id":"b1","label":null,"position":null,"type":"embeddings"},{"config":null,"id":"o1","label":null,"position":null,"type":"output"}]}"#,
            "5f898f9c30438ce6aaf6d76de49c2230f3dbff14c96eb77f9f970fa66be5cf01",
        ),
        (
            "pii_filter",
            "{}",
            r#"{"edges":[{"condition":null,"from_node":"t1","from_port":"text","id":null,"label":null,"to_node":"b1"},{"condition":null,"from_node":"b1","id":null,"label":null,"to_node":"o1","to_port":"text"}],"nodes":[{"config":null,"id":"t1","label":null,"position":null,"type":"trigger"},{"config":{},"id":"b1","label":null,"position":null,"type":"pii_filter"},{"config":null,"id":"o1","label":null,"position":null,"type":"output"}]}"#,
            "4fa2be9dfb5dc62f7c79369f9c90b06e2fa75847aeccee4bef30a0549927d07c",
        ),
        (
            "external_service",
            r#"{"service_id":"s"}"#,
            r#"{"edges":[{"condition":null,"from_node":"t1","from_port":"text","id":null,"label":null,"to_node":"b1"},{"condition":null,"from_node":"b1","id":null,"label":null,"to_node":"o1"}],"nodes":[{"config":null,"id":"t1","label":null,"position":null,"type":"trigger"},{"config":{"service_id":"s"},"id":"b1","label":null,"position":null,"type":"external_service"},{"config":null,"id":"o1","label":null,"position":null,"type":"flow_result"}]}"#,
            "3726e79247783d9cd6ad9ce4e9dcc4271574ac5fb15f4c0aacd1e999d9e933dc",
        ),
        (
            "send_email",
            r#"{"subject":"Przyjęte","text":"Zgłoszenie {payload.numer} jest przyjęte.","to":"{payload.email}"}"#,
            r#"{"edges":[{"condition":null,"from_node":"t1","from_port":"text","id":null,"label":null,"to_node":"b1"},{"condition":null,"from_node":"b1","id":null,"label":null,"to_node":"o1"}],"nodes":[{"config":null,"id":"t1","label":null,"position":null,"type":"trigger"},{"config":{"subject":"Przyjęte","text":"Zgłoszenie {payload.numer} jest przyjęte.","to":"{payload.email}"},"id":"b1","label":null,"position":null,"type":"send_email"},{"config":null,"id":"o1","label":null,"position":null,"type":"flow_result"}]}"#,
            "6032ce5141ea2a190a0e408ad2a9c6603f6765beee1a4f0333e1b12d8aba0c09",
        ),
    ];

    #[test]
    fn golden_pins_are_built_and_read_byte_for_byte() {
        assert_eq!(
            GOLDEN.len(),
            ALLOWED.len(),
            "every allowed block has a golden pin"
        );
        for (node_type, config, graph, sha256) in GOLDEN {
            let config: Value = serde_json::from_str(config).unwrap();
            assert_eq!(
                block_pin(node_type, &config).unwrap(),
                (graph.to_owned(), sha256.to_owned())
            );
            assert_eq!(hex::encode(Sha256::digest(graph.as_bytes())), sha256);
            let pinned = parse_pinned_block(graph).unwrap();
            assert_eq!(
                (pinned.node_type.as_str(), &pinned.config),
                (node_type, &config)
            );
            pinned.ensure_is(node_type, &config).unwrap();
        }
    }

    #[test]
    fn a_pin_is_read_by_structure_not_by_todays_builder() {
        let golden = GOLDEN[0].2;
        // A field a later FlowNode grows, another key order, a block narrowed out
        // of the allow-list: none of them makes a published pin unreadable.
        let mut grown: Value = serde_json::from_str(golden).unwrap();
        grown["nodes"][1]["future_field"] = json!(1);
        assert!(parse_pinned_block(&grown.to_string()).is_ok());
        let pretty =
            serde_json::to_string_pretty(&serde_json::from_str::<Value>(golden).unwrap()).unwrap();
        assert!(parse_pinned_block(&pretty).is_ok());
        let mut eight_stops: Value = serde_json::from_str(golden).unwrap();
        eight_stops["nodes"][1]["config"]["stop"] = json!(["1", "2", "3", "4", "5", "6", "7", "8"]);
        assert!(validate_block("llm", &eight_stops["nodes"][1]["config"]).is_err());
        assert!(parse_pinned_block(&eight_stops.to_string()).is_ok());
        let mut removed: Value = serde_json::from_str(golden).unwrap();
        removed["nodes"][1]["type"] = json!("a_block_no_longer_allowed");
        assert_eq!(
            parse_pinned_block(&removed.to_string()).unwrap().node_type,
            "a_block_no_longer_allowed"
        );
    }
}
