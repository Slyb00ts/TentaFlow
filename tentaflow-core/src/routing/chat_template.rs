// =============================================================================
// Plik: routing/chat_template.rs
// Opis: System szablonow chatu - auto-detekcja i formatowanie promptow
//       dla roznych architektur modeli (ChatML, Llama3, Mistral, Plain).
// =============================================================================

use std::path::Path;
use tracing::{debug, warn};

/// The empty reasoning channel a Gemma template writes after the model turn,
/// and the way that same text is spelled inside the Jinja source.
const GEMMA_CLOSED_THOUGHT: &str = "<|channel>thought\n<channel|>";
/// What a reasoning ChatML template writes after the assistant header when
/// thinking is on: the answer starts inside the reasoning block.
const CHATML_OPEN_THOUGHT: &str = "<think>\n";
/// What a Gemma template writes at the top of the system turn when thinking
/// is on.
const GEMMA_THINK: &str = "<|think|>\n";
const GEMMA_CLOSED_THOUGHT_SOURCE: &str = r"<|channel>thought\n<channel|>";

/// The closed reasoning block a ChatML template writes after the assistant
/// header when thinking is off, as spelled in the Jinja source and as rendered.
/// A reasoning model left without it thinks aloud inside its answer.
const CHATML_CLOSED_THOUGHTS: [(&str, &str); 2] = [
    (r"<think>\n\n</think>\n\n", "<think>\n\n</think>\n\n"),
    ("<think></think>", "<think></think>"),
];

/// Szablon formatowania chatu - odpowiada architekturze modelu
#[derive(Debug, Clone, PartialEq)]
pub enum ChatTemplate {
    /// ChatML (Qwen, Bielik, Yi, OpenHermes) - <|im_start|>/<|im_end|>
    ChatML,
    /// ChatML of a reasoning model (Qwen 3.5, Granite 4.2): the answer opens
    /// with the closed reasoning block of the model's own template.
    ChatMLClosedThought(&'static str),
    /// Llama 3 - <|begin_of_text|>, <|start_header_id|>/<|end_header_id|>
    Llama3,
    /// Mistral / Mixtral - [INST]/[/INST]
    Mistral,
    /// Mistral with a system role of its own (Ministral 3):
    /// `<s>[SYSTEM_PROMPT]…[/SYSTEM_PROMPT][INST]…[/INST]`, no padding spaces.
    MistralSystemTags,
    /// Gemma 4 - <|turn>role ... <turn|>, the assistant role is `model`.
    /// `closed_thought`: the model's own template opens the answer with an
    /// empty reasoning channel when thinking is off (the 12B does, the E4B does
    /// not); without it such a model answers erratically.
    Gemma { closed_thought: bool },
    /// Alpaca - ### Instruction / ### Input / ### Response
    Alpaca,
    /// Fallback - prosty format tekstowy bez specjalnych tokenow
    Plain,
}

/// Pojedyncza wiadomosc w konwersacji
#[derive(Debug, Clone)]
pub struct ChatMessage {
    /// Rola: "system", "user", "assistant"
    pub role: String,
    /// Tresc wiadomosci
    pub content: String,
}

impl ChatTemplate {
    /// Zwraca nazwe szablonu jako string (do serializacji/logowania)
    pub fn name(&self) -> &str {
        match self {
            ChatTemplate::ChatML | ChatTemplate::ChatMLClosedThought(_) => "chatml",
            ChatTemplate::Llama3 => "llama3",
            ChatTemplate::Mistral | ChatTemplate::MistralSystemTags => "mistral",
            ChatTemplate::Gemma { .. } => "gemma",
            ChatTemplate::Alpaca => "alpaca",
            ChatTemplate::Plain => "plain",
        }
    }

    /// Whether the rendered prompt itself switches reasoning on and off: Gemma
    /// by `<|think|>` in the system turn, a reasoning ChatML template by the
    /// open or closed block after the assistant header.
    pub fn has_reasoning_switch(&self) -> bool {
        matches!(
            self,
            ChatTemplate::Gemma { .. } | ChatTemplate::ChatMLClosedThought(_)
        )
    }

    /// Formatuje liste wiadomosci wedlug szablonu modelu.
    /// `add_generation_prompt` - czy dodac poczatek odpowiedzi asystenta na koncu.
    /// `thinking` - the caller asked for reasoning; a template without a
    /// reasoning switch ignores it. The engine returns the reasoning apart
    /// from the answer, split by the markers of the same template.
    pub fn format_messages(
        &self,
        messages: &[ChatMessage],
        add_generation_prompt: bool,
        thinking: bool,
    ) -> String {
        match self {
            ChatTemplate::ChatML => Self::format_chatml(messages, add_generation_prompt, ""),
            ChatTemplate::ChatMLClosedThought(closed_thought) => Self::format_chatml(
                messages,
                add_generation_prompt,
                if thinking { CHATML_OPEN_THOUGHT } else { closed_thought },
            ),
            ChatTemplate::Llama3 => Self::format_llama3(messages, add_generation_prompt),
            ChatTemplate::Mistral => Self::format_mistral(messages, add_generation_prompt),
            ChatTemplate::MistralSystemTags => Self::format_mistral_system_tags(messages),
            ChatTemplate::Gemma { closed_thought } => {
                Self::format_gemma(messages, add_generation_prompt, *closed_thought, thinking)
            }
            ChatTemplate::Alpaca => Self::format_alpaca(messages, add_generation_prompt),
            ChatTemplate::Plain => Self::format_plain(messages, add_generation_prompt),
        }
    }

    /// The prompt of a conversation that carries tools, for a template whose
    /// model has a tool notation of its own. `None` for every other template:
    /// the caller then describes the tools in the system prompt instead.
    pub fn format_with_tools(
        &self,
        messages: &[crate::api::openai::types::Message],
        tools: &[crate::api::openai::types::Tool],
        thinking: bool,
    ) -> Option<String> {
        match self {
            ChatTemplate::Gemma { closed_thought } => Some(super::gemma_tools::render(
                messages,
                tools,
                *closed_thought,
                thinking,
            )),
            _ => None,
        }
    }

    /// Zwraca stop tokeny specyficzne dla szablonu
    pub fn stop_tokens(&self) -> Vec<String> {
        match self {
            // Pelny zestaw stop tokenow dla ChatML (zgodnie z mlx-swift na iOS,
            // gdzie Bielik 4.5B v3.0 dziala bez bełkotu). Sam <|im_end|> nie wystarczy,
            // bo niektore quantized modele wpadaja w <|endoftext|>/<s>/</s> i nigdy
            // nie konczyly.
            ChatTemplate::ChatML | ChatTemplate::ChatMLClosedThought(_) => vec![
                "<|im_end|>".to_string(),
                "<|endoftext|>".to_string(),
                "</s>".to_string(),
            ],
            ChatTemplate::Llama3 => vec!["<|eot_id|>".to_string()],
            ChatTemplate::Mistral => vec!["[/INST]".to_string()],
            ChatTemplate::MistralSystemTags => vec!["</s>".to_string()],
            // The second one ends a turn that called a tool: the model hands
            // over with it instead of closing the turn.
            ChatTemplate::Gemma { .. } => vec![
                "<turn|>".to_string(),
                super::gemma_tools::RESPONSE_OPEN.to_string(),
            ],
            ChatTemplate::Alpaca => vec!["### Instruction:".to_string(), "### Input:".to_string()],
            ChatTemplate::Plain => vec![],
        }
    }

    // ========================================================================
    // FORMATY SZABLONOW
    // ========================================================================

    /// ChatML - uzywany przez Qwen, Bielik, Yi, OpenHermes
    fn format_chatml(
        messages: &[ChatMessage],
        add_generation_prompt: bool,
        thought: &str,
    ) -> String {
        let mut output = String::new();

        for msg in messages {
            output.push_str("<|im_start|>");
            output.push_str(&msg.role);
            output.push('\n');
            output.push_str(&msg.content);
            output.push_str("<|im_end|>\n");
        }

        if add_generation_prompt {
            output.push_str("<|im_start|>assistant\n");
            output.push_str(thought);
        }

        output
    }

    /// Ministral 3 turns as the model's own template renders them. `<s>` is
    /// written here because the tokenizer adds nothing to a formatted prompt.
    fn format_mistral_system_tags(messages: &[ChatMessage]) -> String {
        let mut output = String::from("<s>");
        for msg in messages {
            match msg.role.as_str() {
                "system" => {
                    output.push_str("[SYSTEM_PROMPT]");
                    output.push_str(&msg.content);
                    output.push_str("[/SYSTEM_PROMPT]");
                }
                "assistant" => {
                    output.push_str(&msg.content);
                    output.push_str("</s>");
                }
                _ => {
                    output.push_str("[INST]");
                    output.push_str(&msg.content);
                    output.push_str("[/INST]");
                }
            }
        }
        output
    }

    /// Llama 3 - uzywany przez Meta Llama 3.x
    fn format_llama3(messages: &[ChatMessage], add_generation_prompt: bool) -> String {
        let mut output = String::from("<|begin_of_text|>");

        for msg in messages {
            output.push_str("<|start_header_id|>");
            output.push_str(&msg.role);
            output.push_str("<|end_header_id|>\n\n");
            output.push_str(&msg.content);
            output.push_str("<|eot_id|>");
        }

        if add_generation_prompt {
            output.push_str("<|start_header_id|>assistant<|end_header_id|>\n\n");
        }

        output
    }

    /// Gemma 4 turns, as the model's own template renders them: `<bos>` first
    /// (the tokenizer does NOT add it to an already formatted prompt, and a
    /// 12B without it answers with a fraction of what it reads) and every
    /// message trimmed. Thinking is switched on by `<|think|>` at the top of
    /// the system turn, which the template opens for that marker alone when
    /// the conversation has none; the answer then starts with the model's own
    /// reasoning channel instead of the closed one.
    fn format_gemma(
        messages: &[ChatMessage],
        add_generation_prompt: bool,
        closed_thought: bool,
        thinking: bool,
    ) -> String {
        let mut output = String::from("<bos>");
        let leading_system = messages.first().is_some_and(|msg| msg.role == "system");
        if thinking && !leading_system {
            output.push_str("<|turn>system\n");
            output.push_str(GEMMA_THINK);
            output.push_str("<turn|>\n");
        }

        for (index, msg) in messages.iter().enumerate() {
            output.push_str("<|turn>");
            output.push_str(if msg.role == "assistant" {
                "model"
            } else {
                &msg.role
            });
            output.push('\n');
            if thinking && leading_system && index == 0 {
                output.push_str(GEMMA_THINK);
            }
            output.push_str(msg.content.trim());
            output.push_str("<turn|>\n");
        }

        if add_generation_prompt {
            output.push_str("<|turn>model\n");
            if closed_thought && !thinking {
                output.push_str(GEMMA_CLOSED_THOUGHT);
            }
        }

        output
    }

    /// Mistral / Mixtral - format [INST]
    fn format_mistral(messages: &[ChatMessage], _add_generation_prompt: bool) -> String {
        let mut output = String::new();
        let mut system_text = String::new();

        // Zbierz system prompt
        for msg in messages {
            if msg.role == "system" {
                system_text = msg.content.clone();
            }
        }

        // Buduj konwersacje w parach user/assistant
        let mut in_inst = false;
        for msg in messages {
            match msg.role.as_str() {
                "system" => continue,
                "user" => {
                    output.push_str("[INST] ");
                    if !system_text.is_empty() {
                        output.push_str(&system_text);
                        output.push_str("\n\n");
                        // System prompt dodajemy tylko raz
                        system_text.clear();
                    }
                    output.push_str(&msg.content);
                    output.push_str(" [/INST]");
                    in_inst = true;
                }
                "assistant" => {
                    if in_inst {
                        output.push(' ');
                    }
                    output.push_str(&msg.content);
                    in_inst = false;
                }
                _ => {}
            }
        }

        output
    }

    /// Alpaca - prosty format instrukcji
    fn format_alpaca(messages: &[ChatMessage], add_generation_prompt: bool) -> String {
        let mut system_text = String::new();
        let mut user_text = String::new();

        for msg in messages {
            match msg.role.as_str() {
                "system" => system_text = msg.content.clone(),
                "user" => user_text = msg.content.clone(),
                _ => {}
            }
        }

        let mut output = String::new();

        if !system_text.is_empty() {
            output.push_str("### Instruction:\n");
            output.push_str(&system_text);
            output.push_str("\n\n");
        }

        if !user_text.is_empty() {
            output.push_str("### Input:\n");
            output.push_str(&user_text);
            output.push_str("\n\n");
        }

        if add_generation_prompt {
            output.push_str("### Response:\n");
        }

        output
    }

    /// Plain - fallback bez specjalnych tokenow
    fn format_plain(messages: &[ChatMessage], add_generation_prompt: bool) -> String {
        let mut output = String::new();

        for msg in messages {
            match msg.role.as_str() {
                "system" => {
                    output.push_str("System: ");
                    output.push_str(&msg.content);
                    output.push_str("\n\n");
                }
                "user" => {
                    output.push_str("User: ");
                    output.push_str(&msg.content);
                    output.push('\n');
                }
                "assistant" => {
                    output.push_str("Assistant: ");
                    output.push_str(&msg.content);
                    output.push('\n');
                }
                other => {
                    output.push_str(other);
                    output.push_str(": ");
                    output.push_str(&msg.content);
                    output.push('\n');
                }
            }
        }

        if add_generation_prompt {
            output.push_str("Assistant: ");
        }

        output
    }
}

/// Auto-detekcja szablonu chatu na podstawie plikow konfiguracyjnych modelu.
/// Kolejnosc sprawdzania:
/// 1. tokenizer_config.json -> pole "chat_template" (Jinja2)
/// 2. tokenizer_config.json -> pole "added_tokens_decoder" (specjalne tokeny)
/// 3. Fallback: Plain
pub fn detect_chat_template(model_dir: &Path) -> ChatTemplate {
    let config_path = model_dir.join("tokenizer_config.json");

    // Proba wczytania tokenizer_config.json
    let config_content = match std::fs::read_to_string(&config_path) {
        Ok(content) => content,
        Err(e) => {
            warn!(
                "Nie udalo sie wczytac tokenizer_config.json z {}: {} - uzywam Plain",
                model_dir.display(),
                e,
            );
            return ChatTemplate::Plain;
        }
    };

    let config: serde_json::Value = match serde_json::from_str(&config_content) {
        Ok(v) => v,
        Err(e) => {
            warn!(
                "Blad parsowania tokenizer_config.json: {} - uzywam Plain",
                e
            );
            return ChatTemplate::Plain;
        }
    };

    // Newer repositories ship the Jinja template as a file of its own.
    let template_file = std::fs::read_to_string(model_dir.join("chat_template.jinja")).ok();
    let template_source = config
        .get("chat_template")
        .and_then(|v| v.as_str())
        .or(template_file.as_deref());
    let chatml = || {
        let closed_thought = template_source.and_then(|template| {
            CHATML_CLOSED_THOUGHTS
                .iter()
                .find(|(source, _)| template.contains(source))
                .map(|(_, rendered)| *rendered)
        });
        closed_thought.map_or(ChatTemplate::ChatML, ChatTemplate::ChatMLClosedThought)
    };

    if let Some(template_str) = template_source {
        if template_str.contains("im_start") {
            debug!("Wykryto szablon ChatML (im_start w chat_template)");
            return chatml();
        }

        if template_str.contains("start_header_id") {
            debug!("Wykryto szablon Llama3 (start_header_id w chat_template)");
            return ChatTemplate::Llama3;
        }

        if template_str.contains("[SYSTEM_PROMPT]") {
            return ChatTemplate::MistralSystemTags;
        }

        if template_str.contains("[INST]") {
            debug!("Wykryto szablon Mistral ([INST] w chat_template)");
            return ChatTemplate::Mistral;
        }

        if template_str.contains("### Instruction") {
            debug!("Wykryto szablon Alpaca (### Instruction w chat_template)");
            return ChatTemplate::Alpaca;
        }
    }

    // Gemma 4 ships its Jinja template outside tokenizer_config.json and names
    // its turn markers in dedicated fields instead.
    if config.get("sot_token").and_then(|v| v.as_str()) == Some("<|turn>") {
        let closed_thought = std::fs::read_to_string(model_dir.join("chat_template.jinja"))
            .is_ok_and(|template| template.contains(GEMMA_CLOSED_THOUGHT_SOURCE));
        debug!(closed_thought, "Wykryto szablon Gemma (sot_token = <|turn>)");
        return ChatTemplate::Gemma { closed_thought };
    }

    // Krok 2: Sprawdz added_tokens_decoder - szukaj specjalnych tokenow
    if let Some(added_tokens) = config.get("added_tokens_decoder") {
        let tokens_str = added_tokens.to_string();

        if tokens_str.contains("im_start") || tokens_str.contains("im_end") {
            debug!("Wykryto szablon ChatML (im_start/im_end w added_tokens_decoder)");
            return chatml();
        }

        if tokens_str.contains("start_header_id") || tokens_str.contains("end_header_id") {
            debug!("Wykryto szablon Llama3 (start_header_id w added_tokens_decoder)");
            return ChatTemplate::Llama3;
        }
    }

    // Krok 3: Sprawdz eos_token / bos_token jako dodatkowa heurystyke
    if let Some(eos) = config.get("eos_token").and_then(|v| v.as_str()) {
        if eos.contains("im_end") {
            debug!("Wykryto szablon ChatML (im_end jako eos_token)");
            return chatml();
        }
        if eos.contains("eot_id") {
            debug!("Wykryto szablon Llama3 (eot_id jako eos_token)");
            return ChatTemplate::Llama3;
        }
    }

    warn!(
        "Nie udalo sie wykryc szablonu chatu dla {} - uzywam Plain",
        model_dir.display(),
    );
    ChatTemplate::Plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemma_answer_opens_as_the_models_own_template_does() {
        let dir = tempfile::tempdir().expect("model dir");
        std::fs::write(
            dir.path().join("tokenizer_config.json"),
            r#"{"sot_token":"<|turn>"}"#,
        )
        .unwrap();
        assert_eq!(
            detect_chat_template(dir.path()),
            ChatTemplate::Gemma { closed_thought: false }
        );

        std::fs::write(
            dir.path().join("chat_template.jinja"),
            r"{{- '<|turn>model\n' -}}{{- '<|channel>thought\n<channel|>' -}}",
        )
        .unwrap();
        let template = detect_chat_template(dir.path());
        assert_eq!(template, ChatTemplate::Gemma { closed_thought: true });
        let user = [ChatMessage {
            role: "user".to_string(),
            content: "U".to_string(),
        }];
        assert_eq!(
            template.format_messages(&user, true, false),
            "<bos><|turn>user\nU<turn|>\n<|turn>model\n<|channel>thought\n<channel|>"
        );
    }

    #[test]
    fn gemma_thinks_when_asked_and_leaves_its_reasoning_channel_open() {
        let template = ChatTemplate::Gemma { closed_thought: true };
        assert_eq!(
            template.format_messages(&[turn("user", "U")], true, true),
            "<bos><|turn>system\n<|think|>\n<turn|>\n<|turn>user\nU<turn|>\n<|turn>model\n"
        );
        assert_eq!(
            template.format_messages(&[turn("system", "S"), turn("user", "U")], true, true),
            "<bos><|turn>system\n<|think|>\nS<turn|>\n<|turn>user\nU<turn|>\n<|turn>model\n"
        );
    }

    fn model_dir(tokenizer_config: &str, template: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("model dir");
        std::fs::write(dir.path().join("tokenizer_config.json"), tokenizer_config).unwrap();
        std::fs::write(dir.path().join("chat_template.jinja"), template).unwrap();
        dir
    }

    fn turn(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_string(),
            content: content.to_string(),
        }
    }

    #[test]
    fn a_reasoning_chatml_model_answers_past_its_closed_thought() {
        let dir = model_dir(
            r#"{"eos_token":"<|im_end|>"}"#,
            r"{{- '<|im_start|>assistant\n<think>\n' }}{{- '<|im_start|>assistant\n<think></think>' }}",
        );
        let template = detect_chat_template(dir.path());
        assert_eq!(template, ChatTemplate::ChatMLClosedThought("<think></think>"));
        assert_eq!(
            template.format_messages(&[turn("user", "U")], true, false),
            "<|im_start|>user\nU<|im_end|>\n<|im_start|>assistant\n<think></think>"
        );
        assert_eq!(
            template.format_messages(&[turn("user", "U")], true, true),
            "<|im_start|>user\nU<|im_end|>\n<|im_start|>assistant\n<think>\n"
        );

        let dir = model_dir(
            r#"{"eos_token":"<|im_end|>"}"#,
            r"{{- '<|im_start|>assistant\n' }}{{- '<think>\n\n</think>\n\n' }}",
        );
        assert_eq!(
            detect_chat_template(dir.path()),
            ChatTemplate::ChatMLClosedThought("<think>\n\n</think>\n\n")
        );
    }

    #[test]
    fn a_mistral_template_with_system_tags_is_rendered_as_the_model_writes_it() {
        let dir = model_dir(
            r#"{"eos_token":"</s>"}"#,
            "{{- '[SYSTEM_PROMPT]' }}{{- '[INST]' + message['content'] + '[/INST]' }}",
        );
        let template = detect_chat_template(dir.path());
        assert_eq!(template, ChatTemplate::MistralSystemTags);
        assert_eq!(
            template.format_messages(
                &[turn("system", "S"), turn("user", "U"), turn("assistant", "A"), turn("user", "V")],
                true,
                false
            ),
            "<s>[SYSTEM_PROMPT]S[/SYSTEM_PROMPT][INST]U[/INST]A</s>[INST]V[/INST]"
        );
    }

    #[test]
    fn gemma_format_renames_assistant_to_model() {
        let messages = [
            ChatMessage {
                role: "system".to_string(),
                content: "S".to_string(),
            },
            ChatMessage {
                role: "user".to_string(),
                content: "U".to_string(),
            },
            ChatMessage {
                role: "assistant".to_string(),
                content: "A".to_string(),
            },
        ];
        assert_eq!(
            ChatTemplate::Gemma { closed_thought: false }.format_messages(&messages, true, false),
            "<bos><|turn>system\nS<turn|>\n<|turn>user\nU<turn|>\n<|turn>model\nA<turn|>\n<|turn>model\n"
        );
    }

    #[test]
    fn test_chatml_format() {
        let messages = vec![
            ChatMessage {
                role: "system".into(),
                content: "Jestes pomocnym asystentem.".into(),
            },
            ChatMessage {
                role: "user".into(),
                content: "Czesc!".into(),
            },
        ];

        let result = ChatTemplate::ChatML.format_messages(&messages, true, false);
        assert!(result.contains("<|im_start|>system\nJestes pomocnym asystentem.<|im_end|>"));
        assert!(result.contains("<|im_start|>user\nCzesc!<|im_end|>"));
        assert!(result.ends_with("<|im_start|>assistant\n"));
    }

    #[test]
    fn test_chatml_without_generation_prompt() {
        let messages = vec![ChatMessage {
            role: "user".into(),
            content: "Test".into(),
        }];

        let result = ChatTemplate::ChatML.format_messages(&messages, false, false);
        assert!(!result.contains("<|im_start|>assistant"));
        assert!(result.ends_with("<|im_end|>\n"));
    }

    #[test]
    fn test_llama3_format() {
        let messages = vec![
            ChatMessage {
                role: "system".into(),
                content: "System.".into(),
            },
            ChatMessage {
                role: "user".into(),
                content: "Pytanie.".into(),
            },
        ];

        let result = ChatTemplate::Llama3.format_messages(&messages, true, false);
        assert!(result.starts_with("<|begin_of_text|>"));
        assert!(result.contains("<|start_header_id|>system<|end_header_id|>"));
        assert!(result.contains("<|eot_id|>"));
        assert!(result.ends_with("<|start_header_id|>assistant<|end_header_id|>\n\n"));
    }

    #[test]
    fn test_plain_format() {
        let messages = vec![
            ChatMessage {
                role: "system".into(),
                content: "Instrukcja.".into(),
            },
            ChatMessage {
                role: "user".into(),
                content: "Hej.".into(),
            },
        ];

        let result = ChatTemplate::Plain.format_messages(&messages, true, false);
        assert!(result.contains("System: Instrukcja."));
        assert!(result.contains("User: Hej."));
        assert!(result.ends_with("Assistant: "));
    }

    #[test]
    fn test_stop_tokens() {
        assert_eq!(
            ChatTemplate::ChatML.stop_tokens(),
            vec!["<|im_end|>", "<|endoftext|>", "</s>"]
        );
        assert_eq!(ChatTemplate::Llama3.stop_tokens(), vec!["<|eot_id|>"]);
        assert!(ChatTemplate::Plain.stop_tokens().is_empty());
    }

    #[test]
    fn test_template_name() {
        assert_eq!(ChatTemplate::ChatML.name(), "chatml");
        assert_eq!(ChatTemplate::Llama3.name(), "llama3");
        assert_eq!(ChatTemplate::Plain.name(), "plain");
    }
}
