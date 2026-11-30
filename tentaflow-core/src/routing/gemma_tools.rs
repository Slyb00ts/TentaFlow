// ===== File: routing/gemma_tools.rs — Gemma 4 conversations that carry tools, rendered the
// way the model's own chat template renders them: declarations in the system turn, calls and
// their responses inside the model turn, strings between `<|"|>` tokens. =====
//
// A Gemma 4 that is only told in prose to answer with `<tool_call>` JSON still opens its
// native `<|tool_call>` and, having seen no native declaration, improvises the rest: a
// different shape on every turn, none of them executable. Given its own format it writes
// the call it was trained to write.

use crate::api::openai::types::{Message, MessageContent, Tool};
use serde_json::Value;

/// Gemma's string delimiter: one token, so the text between two of them needs no escaping.
pub const QUOTE: &str = "<|\"|>";
pub const CALL_OPEN: &str = "<|tool_call>";
pub const CALL_CLOSE: &str = "<tool_call|>";
/// What the model writes after its calls to hand the turn over; generation ends on it.
pub const RESPONSE_OPEN: &str = "<|tool_response>";
const RESPONSE_CLOSE: &str = "<tool_response|>";
const THINK: &str = "<|think|>\n";
const CLOSED_THOUGHT: &str = "<|channel>thought\n<channel|>";

/// The prompt of a tool-carrying conversation. `closed_thought` and `thinking` mean what
/// they mean in `ChatTemplate::Gemma`.
pub fn render(messages: &[Message], tools: &[Tool], closed_thought: bool, thinking: bool) -> String {
    let mut out = String::from("<bos><|turn>system\n");
    if thinking {
        out.push_str(THINK);
    }
    let leading_system = messages.first().is_some_and(|m| m.role == "system");
    if leading_system {
        out.push_str(text_of(&messages[0]).trim());
    }
    for tool in tools {
        out.push_str("<|tool>");
        out.push_str(&declaration(tool));
        out.push_str("<tool|>");
    }
    out.push_str("<turn|>\n");

    // Whether the model turn is still open: a turn that ended with tool responses and no
    // text of its own is continued by the next model message, or by the generation.
    let mut model_turn_open = false;
    let rest = &messages[usize::from(leading_system)..];
    let mut index = 0;
    while index < rest.len() {
        let message = &rest[index];
        index += 1;
        if message.role == "tool" {
            // A response whose call is not in the conversation any more (the history was
            // cut between them) still has to reach the model as a response.
            if !model_turn_open {
                out.push_str("<|turn>model\n");
            }
            out.push_str(&response(message.name.as_deref().unwrap_or("unknown"), &text_of(message)));
            model_turn_open = true;
            continue;
        }
        let model = message.role == "assistant";
        if !(model && model_turn_open) {
            if model_turn_open {
                out.push_str("<turn|>\n");
            }
            out.push_str("<|turn>");
            out.push_str(if model { "model" } else { &message.role });
            out.push('\n');
        }
        let calls = message.tool_calls.as_deref().unwrap_or_default();
        for call in calls {
            out.push_str(CALL_OPEN);
            out.push_str("call:");
            out.push_str(&call.function.name);
            out.push_str(&call_arguments(&call.function.arguments));
            out.push_str(CALL_CLOSE);
        }
        let mut answered = false;
        while let Some(follow) = rest.get(index).filter(|m| m.role == "tool") {
            let name = calls
                .iter()
                .find(|c| Some(c.id.as_str()) == follow.tool_call_id.as_deref())
                .map(|c| c.function.name.as_str())
                .or(follow.name.as_deref())
                .unwrap_or("unknown");
            out.push_str(&response(name, &text_of(follow)));
            answered = true;
            index += 1;
        }
        let content = strip_thinking(&text_of(message), model);
        out.push_str(content.trim());
        model_turn_open = answered && content.trim().is_empty();
        if !model_turn_open {
            if !calls.is_empty() && !answered {
                out.push_str(RESPONSE_OPEN);
            } else {
                out.push_str("<turn|>\n");
            }
        }
    }

    if !model_turn_open {
        out.push_str("<|turn>model\n");
        if closed_thought && !thinking {
            out.push_str(CLOSED_THOUGHT);
        }
    }
    out
}

fn text_of(message: &Message) -> String {
    match &message.content {
        Some(MessageContent::Text(text)) => text.clone(),
        Some(MessageContent::Parts(parts)) => parts
            .iter()
            .filter_map(|part| match part {
                crate::api::openai::types::ContentPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" "),
        None => String::new(),
    }
}

/// A model turn is replayed without its reasoning channel, as the template does.
fn strip_thinking(text: &str, model: bool) -> String {
    if !model {
        return text.to_string();
    }
    let mut out = String::new();
    for part in text.split("<channel|>") {
        out.push_str(part.split("<|channel>").next().unwrap_or_default());
    }
    out
}

fn quoted(text: &str) -> String {
    // The delimiter inside a string would end it early.
    format!("{QUOTE}{}{QUOTE}", text.replace(QUOTE, ""))
}

fn response(name: &str, content: &str) -> String {
    format!("{RESPONSE_OPEN}response:{name}{{value:{}}}{RESPONSE_CLOSE}", quoted(content))
}

/// `{k:v,…}` of a call. Arguments arrive as a JSON document; one that is not an object is
/// passed through as the model wrote it.
fn call_arguments(arguments: &str) -> String {
    match serde_json::from_str::<Value>(arguments) {
        Ok(Value::Object(map)) => argument(&Value::Object(map)),
        _ => format!("{{{arguments}}}"),
    }
}

fn argument(value: &Value) -> String {
    match value {
        Value::String(text) => quoted(text),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{key}:{}", argument(&map[key])))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(argument).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

fn declaration(tool: &Tool) -> String {
    let function = &tool.function;
    let mut out = format!(
        "declaration:{}{{description:{}",
        function.name,
        quoted(function.description.as_deref().unwrap_or_default())
    );
    if let Some(params) = function.parameters.as_ref().filter(|p| p.is_object()) {
        out.push_str(",parameters:{");
        if let Some(properties) = params.get("properties").and_then(Value::as_object) {
            out.push_str(&format!("properties:{{{}}},", parameters(properties)));
        }
        if let Some(required) = required_list(params) {
            out.push_str(&format!("required:{required},"));
        }
        let kind = params.get("type").and_then(Value::as_str).unwrap_or("object");
        out.push_str(&format!("type:{}}}", quoted(&kind.to_uppercase())));
    }
    out.push('}');
    out
}

fn required_list(schema: &Value) -> Option<String> {
    let names: Vec<String> = schema
        .get("required")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(quoted)
        .collect();
    (!names.is_empty()).then(|| format!("[{}]", names.join(",")))
}

/// The properties of a schema object, each as `name:{description,…,type}`.
fn parameters(properties: &serde_json::Map<String, Value>) -> String {
    let mut names: Vec<&String> = properties.keys().collect();
    names.sort();
    names
        .into_iter()
        .map(|name| format!("{name}:{{{}}}", property(&properties[name])))
        .collect::<Vec<_>>()
        .join(",")
}

fn property(schema: &Value) -> String {
    let kind = schema.get("type").and_then(Value::as_str).unwrap_or("string").to_uppercase();
    let mut fields = Vec::new();
    if let Some(description) = schema.get("description").and_then(Value::as_str) {
        fields.push(format!("description:{}", quoted(description)));
    }
    match kind.as_str() {
        "STRING" => {
            if let Some(options) = schema.get("enum").filter(|e| e.is_array()) {
                fields.push(format!("enum:{}", argument(options)));
            }
        }
        "ARRAY" => {
            if let Some(items) = schema.get("items").and_then(Value::as_object) {
                fields.push(format!("items:{{{}}}", array_items(items)));
            }
        }
        "OBJECT" => {
            if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                fields.push(format!("properties:{{{}}}", parameters(properties)));
            }
            if let Some(required) = required_list(schema) {
                fields.push(format!("required:{required}"));
            }
        }
        _ => {}
    }
    if schema.get("nullable").and_then(Value::as_bool) == Some(true) {
        fields.push("nullable:true".to_string());
    }
    fields.push(format!("type:{}", quoted(&kind)));
    fields.join(",")
}

fn array_items(items: &serde_json::Map<String, Value>) -> String {
    let mut keys: Vec<&String> = items.keys().collect();
    keys.sort();
    keys.into_iter()
        .filter(|key| !items[*key].is_null())
        .map(|key| match (key.as_str(), &items[key]) {
            ("properties", Value::Object(properties)) => {
                format!("properties:{{{}}}", parameters(properties))
            }
            ("required", Value::Array(names)) => {
                let names: Vec<String> =
                    names.iter().filter_map(Value::as_str).map(quoted).collect();
                format!("required:[{}]", names.join(","))
            }
            ("type", Value::String(kind)) => format!("type:{}", quoted(&kind.to_uppercase())),
            (_, value) => format!("{key}:{}", argument(value)),
        })
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::openai::types::{FunctionCall, FunctionDefinition, ToolCall};
    use serde_json::json;

    fn message(role: &str, text: &str) -> Message {
        Message {
            role: role.to_string(),
            content: Some(MessageContent::Text(text.to_string())),
            ..Default::default()
        }
    }

    fn search_tool() -> Tool {
        Tool {
            tool_type: "function".to_string(),
            function: FunctionDefinition {
                name: "core.search".to_string(),
                description: Some("Search the documents.".to_string()),
                parameters: Some(json!({
                    "type": "object",
                    "properties": {
                        "queries": {"type": "array", "description": "What to look for.",
                                    "items": {"type": "string"}},
                        "limit": {"type": "integer"}
                    },
                    "required": ["queries"]
                })),
            },
        }
    }

    #[test]
    fn declarations_stand_in_the_system_turn_in_the_models_own_notation() {
        let prompt = render(
            &[message("system", " Be brief. "), message("user", "hi")],
            &[search_tool()],
            false,
            false,
        );
        assert_eq!(
            prompt,
            "<bos><|turn>system\nBe brief.<|tool>declaration:core.search{description:<|\"|>Search the documents.<|\"|>,parameters:{properties:{limit:{type:<|\"|>INTEGER<|\"|>},queries:{description:<|\"|>What to look for.<|\"|>,items:{type:<|\"|>STRING<|\"|>},type:<|\"|>ARRAY<|\"|>}},required:[<|\"|>queries<|\"|>],type:<|\"|>OBJECT<|\"|>}}<tool|><turn|>\n<|turn>user\nhi<turn|>\n<|turn>model\n"
        );
    }

    #[test]
    fn a_call_and_its_response_leave_the_model_turn_open_for_the_answer() {
        let call = Message {
            role: "assistant".to_string(),
            content: Some(MessageContent::Text(String::new())),
            tool_calls: Some(vec![ToolCall {
                id: "c1".to_string(),
                tool_type: "function".to_string(),
                function: FunctionCall {
                    name: "core.search".to_string(),
                    arguments: r#"{"queries":["a, b"],"limit":3}"#.to_string(),
                },
            }]),
            ..Default::default()
        };
        let result = Message {
            role: "tool".to_string(),
            content: Some(MessageContent::Text("{\"hits\":[]}".to_string())),
            tool_call_id: Some("c1".to_string()),
            ..Default::default()
        };
        let prompt = render(&[message("user", "find"), call, result], &[], true, false);
        assert!(prompt.ends_with(
            "<|turn>user\nfind<turn|>\n<|turn>model\n<|tool_call>call:core.search{limit:3,queries:[<|\"|>a, b<|\"|>]}<tool_call|><|tool_response>response:core.search{value:<|\"|>{\"hits\":[]}<|\"|>}<tool_response|>"
        ));
    }

    #[test]
    fn a_plain_turn_after_tool_work_closes_the_model_turn_first() {
        let result = Message {
            role: "tool".to_string(),
            content: Some(MessageContent::Text("done".to_string())),
            name: Some("core.search".to_string()),
            ..Default::default()
        };
        let prompt = render(&[result, message("user", "and now?")], &[], true, true);
        assert!(prompt.starts_with("<bos><|turn>system\n<|think|>\n<turn|>\n<|turn>model\n<|tool_response>response:core.search"));
        assert!(prompt.ends_with("<tool_response|><turn|>\n<|turn>user\nand now?<turn|>\n<|turn>model\n"));
    }
}
