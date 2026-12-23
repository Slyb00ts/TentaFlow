// ===== File: vllm_recipes.rs - vendored vLLM deployment recipes (offline-first) =====
//
// Mirrors the expert launch flags + env vars that https://recipes.vllm.ai serves
// per model. The rendered JSON is vendored into `vllm-recipes/recipes.json.gz`
// (refresh via `scripts/update-vllm-recipes.sh`) and embedded here, so offline /
// HF-only deploys get the same recipe. `vllm-recipes/supplement.json` carries
// hand-curated entries for models the upstream index does not have yet; a
// snapshot refresh never drops them. When the network reaches recipes.vllm.ai,
// `fetch_live` overrides the embedded entry with a fresh copy for that one model.
//
// Resolution is a cascade (`resolve_embedded`): exact repo id → repo id with
// quantization/packaging suffixes stripped (same org, then any org) → per
// architecture family defaults (`resolve_for_architecture`), so a community
// NVFP4/FP8/AWQ repack still gets the tool-call and reasoning parsers. A recipe
// that names no tool-call parser gets one from the model's own chat template
// (`complete_flags`), whichever level of the cascade it came from.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

const EMBEDDED_GZ: &[u8] = include_bytes!("../../vllm-recipes/recipes.json.gz");
const SUPPLEMENT_JSON: &str = include_str!("../../vllm-recipes/supplement.json");
const RECIPES_BASE_URL: &str = "https://recipes.vllm.ai";

/// Repo-name tokens that describe weight packing, not the model. Stripping them
/// maps `Inferact/Qwen3.8-27B-NVFP4` onto the `qwen3.8-27b` recipe.
const PACKAGING_TOKENS: &[&str] = &[
    "fp8",
    "nvfp4",
    "fp4",
    "mxfp4",
    "awq",
    "gptq",
    "int4",
    "int8",
    "w4a16",
    "w8a8",
    "w8a16",
    "bnb",
    "4bit",
    "8bit",
    "bf16",
    "fp16",
    "unsloth",
    "dynamic",
    "compressed",
    "tensors",
    "autoround",
    "marlin",
    "exl2",
    "gguf",
];

/// Orgs whose recipe wins when several orgs publish the same base name.
const CANONICAL_ORGS: &[&str] = &[
    "qwen/",
    "meta-llama/",
    "google/",
    "deepseek-ai/",
    "mistralai/",
    "zai-org/",
    "moonshotai/",
    "nvidia/",
];

#[derive(Debug, Clone, Default, Deserialize)]
pub struct HwOverride {
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub extra_env: HashMap<String, String>,
}

/// One recipe normalized to the fields Core consumes. `base_argv` already has
/// the upstream `vllm serve <model>` prefix stripped by the vendor script.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RecipeEntry {
    #[serde(default)]
    pub hf_id: String,
    #[serde(default)]
    pub base_argv: Vec<String>,
    #[serde(default)]
    pub base_env: HashMap<String, String>,
    #[serde(default, deserialize_with = "object_overrides")]
    pub hardware_overrides: HashMap<String, HwOverride>,
    /// Extra env when the resolved id is a model variant (e.g. an FP4 repo).
    #[serde(default, rename = "_variant_env")]
    pub variant_env: HashMap<String, String>,
}

/// Upstream puts a status string where an override object belongs now and then
/// (`"dgx_spark_gb10": "verified"`). Such a value is not an override, and one of
/// them must not cost the recipe - let alone the whole snapshot - its flags.
fn object_overrides<'de, D>(deserializer: D) -> Result<HashMap<String, HwOverride>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = HashMap::<String, serde_json::Value>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|(gpu, value)| {
            serde_json::from_value(value)
                .ok()
                .map(|found| (gpu, found))
        })
        .collect())
}

/// Entries are decoded one by one, so a single malformed upstream recipe is
/// dropped on its own instead of emptying the table for every model.
#[derive(Debug, Deserialize)]
struct Snapshot {
    #[serde(default)]
    recipes: HashMap<String, serde_json::Value>,
}

impl Snapshot {
    fn entries(self) -> impl Iterator<Item = (String, RecipeEntry)> {
        self.recipes.into_iter().filter_map(|(id, value)| {
            match serde_json::from_value::<RecipeEntry>(value) {
                Ok(entry) => Some((id, entry)),
                Err(error) => {
                    tracing::warn!(%id, %error, "skipping a vLLM recipe that does not decode");
                    None
                }
            }
        })
    }
}

fn embedded() -> &'static HashMap<String, RecipeEntry> {
    static CELL: OnceLock<HashMap<String, RecipeEntry>> = OnceLock::new();
    CELL.get_or_init(|| {
        use flate2::read::GzDecoder;
        use std::io::Read;
        let mut s = String::new();
        if GzDecoder::new(EMBEDDED_GZ).read_to_string(&mut s).is_err() {
            return HashMap::new();
        }
        let mut recipes: HashMap<String, RecipeEntry> = match serde_json::from_str::<Snapshot>(&s) {
            Ok(snapshot) => snapshot.entries().collect(),
            Err(error) => {
                tracing::warn!(%error, "the embedded vLLM recipe snapshot does not decode");
                HashMap::new()
            }
        };
        // Curated entries only fill gaps: a refreshed upstream snapshot that
        // gained the model keeps its own (more current) recipe.
        if let Ok(extra) = serde_json::from_str::<Snapshot>(SUPPLEMENT_JSON) {
            for (k, v) in extra.entries() {
                recipes.entry(k.to_lowercase()).or_insert(v);
            }
        }
        recipes
    })
}

/// vLLM kernel family for a GPU model name. Drives `hardware_overrides`
/// (Hopper FP8 MoE, Blackwell FP4 MoE, AMD AITER). Datacenter + Blackwell
/// consumer/Spark map to a family; pre-Blackwell consumer (RTX 30/40 = Ampere/
/// Ada) and unknowns return None → only the model's base recipe flags apply, no
/// MoE env (those kernels don't exist there, so injecting them would break load).
pub fn gpu_family(gpu_name: &str) -> Option<&'static str> {
    let n = gpu_name.to_lowercase();
    // Blackwell: B100/B200/B300, GB200/GB300, GB10 (DGX Spark, sm_121),
    // RTX 50xx + RTX PRO 6000 Blackwell.
    if n.contains("b300")
        || n.contains("b200")
        || n.contains("b100")
        || n.contains("gb300")
        || n.contains("gb200")
        || n.contains("gb10")
        || n.contains("spark")
        || n.contains("rtx 50")
        || n.contains("rtx pro 6000")
    {
        return Some("blackwell");
    }
    // Hopper: H100/H200/H800, GH200 (Grace-Hopper).
    if n.contains("h300")
        || n.contains("h200")
        || n.contains("h100")
        || n.contains("h800")
        || n.contains("gh200")
    {
        return Some("hopper");
    }
    if n.contains("mi300") || n.contains("mi325") || n.contains("mi355") || n.contains("instinct") {
        return Some("amd");
    }
    None
}

/// Which cascade level produced a recipe (debug logging + the GUI badge).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipeMatch {
    /// Exact lowercase repo id.
    Exact,
    /// Packaging suffixes stripped, same org.
    NormalizedSameOrg,
    /// Packaging suffixes stripped, recipe from another (preferably canonical) org.
    NormalizedAnyOrg,
    /// Architecture-family defaults (no repo-specific recipe at all).
    Architecture,
}

/// Lowercase repo name with quantization/packaging tokens removed. Tokens are
/// separated by `-`/`_`; separators of the surviving tokens are preserved so
/// `internvl3_5-8b` keeps its underscore. Returns the name part only (no org).
pub fn normalize_repo_base(model_repo: &str) -> String {
    let lower = model_repo.trim().to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let mut out = String::with_capacity(name.len());
    let mut token = String::new();
    // Separator that preceded the token currently being collected.
    let mut sep: Option<char> = None;
    let flush = |out: &mut String, token: &mut String, sep: Option<char>| {
        if !token.is_empty() && !PACKAGING_TOKENS.contains(&token.as_str()) {
            if let (Some(c), false) = (sep, out.is_empty()) {
                out.push(c);
            }
            out.push_str(token);
        }
        token.clear();
    };
    for ch in name.chars() {
        if ch == '-' || ch == '_' {
            flush(&mut out, &mut token, sep);
            sep = Some(ch);
        } else {
            token.push(ch);
        }
    }
    flush(&mut out, &mut token, sep);
    out
}

/// Resolve the embedded recipe for a HF repo id (case-insensitive) through the
/// cascade: exact id → normalized id in the same org → normalized id in any org
/// (canonical orgs first). Variant model ids resolve to their parent recipe
/// with the variant env folded in. Architecture defaults are a separate step
/// (`resolve_for_architecture`) because they need the parsed config.
pub fn resolve_embedded(model_repo: &str) -> Option<(RecipeEntry, RecipeMatch)> {
    let table = embedded();
    let id = model_repo.trim().to_lowercase();
    if let Some(e) = table.get(&id) {
        return Some((e.clone(), RecipeMatch::Exact));
    }
    let base = normalize_repo_base(&id);
    if base.is_empty() {
        return None;
    }
    let (org, name) = match id.rsplit_once('/') {
        Some((o, n)) => (Some(o), n),
        None => (None, id.as_str()),
    };
    // With nothing stripped the same-org lookup would just repeat the exact miss.
    if base != name {
        if let Some(o) = org {
            if let Some(e) = table.get(&format!("{o}/{base}")) {
                return Some((e.clone(), RecipeMatch::NormalizedSameOrg));
            }
        }
    }
    let mut candidates: Vec<&String> = table
        .keys()
        .filter(|k| *k != &id)
        .filter(|k| k.rsplit('/').next() == Some(base.as_str()))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort();
    let pick = CANONICAL_ORGS
        .iter()
        .find_map(|org| candidates.iter().find(|k| k.starts_with(org)))
        .or_else(|| candidates.first())?;
    table
        .get(*pick)
        .map(|e| (e.clone(), RecipeMatch::NormalizedAnyOrg))
}

/// Architecture-family defaults for repos with no recipe at all: the parser
/// flags every model of the family needs, nothing hardware- or size-specific.
/// Parser names follow what recipes.vllm.ai publishes for the family: Qwen3.5+
/// use the XML tool format (`qwen3_coder`), older Qwen3/Qwen3-Next/Qwen3-VL
/// speak hermes JSON. Multimodal Qwen3.5+ also get the data-parallel vision
/// encoder like the upstream 27B recipe. Gemma stays out on purpose - the
/// gemma-4 flags are applied by the caller for the whole family.
pub fn resolve_for_architecture(
    architectures: &[String],
    model_type: &str,
    has_vision: bool,
) -> Option<RecipeEntry> {
    let arch = architectures.first().map(String::as_str).unwrap_or("");
    let arch_lc = arch.to_lowercase();
    let mt = model_type.to_lowercase();
    let s = |v: &str| v.to_string();
    let parsers = |tool: &str, reasoning: Option<&str>| -> Vec<String> {
        let mut v = vec![
            s("--enable-auto-tool-choice"),
            s("--tool-call-parser"),
            s(tool),
        ];
        if let Some(r) = reasoning {
            v.push(s("--reasoning-parser"));
            v.push(s(r));
        }
        v
    };
    let qwen35_plus = arch_lc.starts_with("qwen3_5")
        || arch_lc.starts_with("qwen3_6")
        || arch_lc.starts_with("qwen3_7")
        || arch_lc.starts_with("qwen3_8")
        || mt.starts_with("qwen3_5")
        || mt.starts_with("qwen3_6")
        || mt.starts_with("qwen3_7")
        || mt.starts_with("qwen3_8");
    let mut argv: Vec<String> = if qwen35_plus {
        let mut v = vec![s("--trust-remote-code")];
        v.extend(parsers("qwen3_coder", Some("qwen3")));
        if has_vision || arch_lc.contains("forconditionalgeneration") {
            v.push(s("--mm-encoder-tp-mode"));
            v.push(s("data"));
        }
        v
    } else if arch_lc.starts_with("qwen3vl") || mt.starts_with("qwen3_vl") {
        let mut v = parsers("hermes", Some("qwen3"));
        v.push(s("--mm-encoder-tp-mode"));
        v.push(s("data"));
        v
    } else if arch_lc.starts_with("qwen3") || mt.starts_with("qwen3") {
        parsers("hermes", Some("qwen3"))
    } else if arch_lc.starts_with("glm4") || mt.starts_with("glm4") {
        let mut v = vec![s("--trust-remote-code")];
        v.extend(parsers("glm45", Some("glm45")));
        v
    } else if arch_lc.starts_with("glm") || mt.starts_with("glm") {
        let mut v = vec![s("--trust-remote-code")];
        v.extend(parsers("glm47", Some("glm45")));
        v
    } else if mt == "kimi_k2" {
        // Shares DeepSeek V3's architecture, not its tool format.
        let mut v = vec![s("--trust-remote-code")];
        v.extend(parsers("kimi_k2", None));
        v
    } else if arch_lc.starts_with("deepseekv4") || mt == "deepseek_v4" {
        let mut v = vec![
            s("--trust-remote-code"),
            s("--tokenizer-mode"),
            s("deepseek_v4"),
        ];
        v.extend(parsers("deepseek_v4", Some("deepseek_v4")));
        v
    } else if arch_lc.starts_with("deepseekv3") || mt == "deepseek_v3" {
        let mut v = vec![s("--trust-remote-code")];
        v.extend(parsers("deepseek_v31", Some("deepseek_v3")));
        v
    } else if arch_lc.starts_with("llama4") || mt == "llama4" {
        parsers("llama4_pythonic", None)
    } else if arch_lc.starts_with("llama") || mt == "llama" {
        parsers("llama3_json", None)
    } else if arch_lc.starts_with("mistral") || arch_lc.starts_with("mixtral") || mt == "mistral" {
        parsers("mistral", None)
    } else if arch_lc.starts_with("gptoss") || mt == "gpt_oss" {
        parsers("openai", None)
    } else {
        return None;
    };
    argv.dedup();
    Some(RecipeEntry {
        hf_id: format!(
            "architecture:{}",
            if arch.is_empty() { model_type } else { arch }
        ),
        base_argv: argv,
        ..RecipeEntry::default()
    })
}

/// Fetch a fresh recipe straight from recipes.vllm.ai for a single model. Two
/// requests (index for the case-correct path, then the recipe). Returns None on
/// any network/parse error - callers fall back to `resolve_embedded`.
pub async fn fetch_live(client: &reqwest::Client, model_repo: &str) -> Option<RecipeEntry> {
    #[derive(Deserialize)]
    struct IndexEntry {
        hf_id: String,
        json: String,
    }
    let index: Vec<IndexEntry> = client
        .get(format!("{RECIPES_BASE_URL}/models.json"))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let target = model_repo.trim().to_lowercase();
    let json_path = index
        .iter()
        .find(|e| e.hf_id.to_lowercase() == target)
        .map(|e| e.json.clone())?;
    let raw: serde_json::Value = client
        .get(format!("{RECIPES_BASE_URL}{json_path}"))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    Some(parse_raw_recipe(&raw))
}

/// Normalize a raw recipes.vllm.ai recipe JSON into a `RecipeEntry` (strips the
/// `vllm serve <model>` argv prefix, keeps base env + hardware overrides).
fn parse_raw_recipe(v: &serde_json::Value) -> RecipeEntry {
    let rc = v.get("recommended_command");
    let argv: Vec<String> = rc
        .and_then(|r| r.get("argv"))
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let base_env: HashMap<String, String> = rc
        .and_then(|r| r.get("env"))
        .and_then(|e| serde_json::from_value(e.clone()).ok())
        .unwrap_or_default();
    let hardware_overrides: HashMap<String, HwOverride> = v
        .get("hardware_overrides")
        .and_then(|h| serde_json::from_value(h.clone()).ok())
        .unwrap_or_default();
    RecipeEntry {
        hf_id: v
            .get("hf_id")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string(),
        base_argv: strip_serve_prefix(argv),
        base_env,
        hardware_overrides,
        variant_env: HashMap::new(),
    }
}

fn strip_serve_prefix(argv: Vec<String>) -> Vec<String> {
    if argv.len() >= 3 && argv[0] == "vllm" && argv[1] == "serve" {
        return argv[3..].to_vec();
    }
    if argv.len() >= 2 && argv[0] == "vllm" && argv[1] == "serve" {
        return argv[2..].to_vec();
    }
    argv
}

/// Curated recipe CLI args + env for a model on a GPU family. Drops repo-relative
/// `--chat-template` paths (absent from our deploy tree), and forces TP/PP to the
/// values Core computed from the actual GPUs (recipe values are node-specific).
/// In vLLM a tool-call parser without `--enable-auto-tool-choice` is inert: the
/// server keeps the OpenAI `tools` field but never routes a generation through
/// the parser, so it answers with prose and NEVER emits `tool_calls`. Nothing
/// logs a complaint - an agent simply looks like a model that will not use its
/// tools.
///
/// The pairing is mechanical, so it is repaired rather than reported: a recipe
/// that names a parser meant tool calling. The upstream snapshot is regenerated
/// by `scripts/update-vllm-recipes.sh`, so patching the data would be undone on
/// the next refresh; normalising on load survives it.
fn normalise_tool_flags(argv: &mut Vec<String>) {
    let has_parser = argv.iter().any(|a| a == "--tool-call-parser");
    let has_auto = argv.iter().any(|a| a == "--enable-auto-tool-choice");
    if has_parser && !has_auto {
        argv.push("--enable-auto-tool-choice".to_string());
    }
}

/// The value that follows `flag` in an argv.
pub fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    let at = argv.iter().position(|a| a == flag)?;
    argv.get(at + 1).map(String::as_str)
}

/// Takes `flag` and the value that follows it out of an argv.
fn drop_flag(argv: &mut Vec<String>, flag: &str) {
    if let Some(at) = argv.iter().position(|a| a == flag) {
        argv.drain(at..(at + 2).min(argv.len()));
    }
}

/// Whether a recipe says itself how the model calls tools, or runs a model that
/// answers with numbers (`--runner pooling`) and calls none.
pub fn settles_tool_calls(recipe: &RecipeEntry) -> bool {
    recipe
        .base_argv
        .iter()
        .any(|a| a == "--tool-call-parser" || a == "--runner")
}

/// The recipe a model starts with: its own, else its family's defaults, with
/// the tool-call flags completed. vLLM refuses every request that carries tools
/// when it was started without a parser, and many recipes, exact ones too, name
/// none, so a chat with such a model broke on its first message.
///
/// `template` is the model's chat template. It is what turns tools into a
/// prompt, so a model whose template never mentions them cannot be told about
/// any: it gets no parser, and the refusal tells the chat to do without.
///
/// The template also settles whether the family's reasoning parser fits: a
/// family has thinking models and plain ones under one architecture, and that
/// parser files everything a plain one writes under reasoning, so its answer
/// comes out empty.
pub fn complete_flags(
    recipe: Option<RecipeEntry>,
    family: Option<RecipeEntry>,
    template: Option<&str>,
) -> Option<RecipeEntry> {
    if recipe.as_ref().is_some_and(settles_tool_calls) {
        return recipe;
    }
    let parser = tool_call_parser(template, family.as_ref());
    let guessed = recipe.is_none();
    let mut entry = recipe.or(family).unwrap_or_default();
    if guessed && template.is_some_and(|template| !template.contains("think")) {
        drop_flag(&mut entry.base_argv, "--reasoning-parser");
    }
    drop_flag(&mut entry.base_argv, "--tool-call-parser");
    entry.base_argv.retain(|a| a != "--enable-auto-tool-choice");
    if let Some(parser) = parser {
        entry.base_argv.extend([
            "--enable-auto-tool-choice".to_string(),
            "--tool-call-parser".to_string(),
            parser,
        ]);
    }
    (!entry.base_argv.is_empty() || !entry.base_env.is_empty()).then_some(entry)
}

/// The format the model writes its tool calls in, by vLLM's name. Fine-tunes
/// and siblings of one family differ in it (Qwen3 and Qwen3-Coder, Llama and
/// Hermes), so the template goes first; without one the family has to do.
fn tool_call_parser(template: Option<&str>, family: Option<&RecipeEntry>) -> Option<String> {
    let of_family = family.and_then(|f| flag_value(&f.base_argv, "--tool-call-parser"));
    let parser = match template {
        None => of_family?,
        Some(template) if !template.contains("tools") => return None,
        Some(template) if template.contains("<function=") => "qwen3_coder",
        Some(template) if template.contains("[TOOL_CALLS]") => "mistral",
        Some(template) if template.contains("<|tool_call>call:") => "gemma4",
        // GLM opens a call with the same tag and lists arguments its own way.
        Some(template) if template.contains("<tool_call>") && !template.contains("<arg_key>") => {
            "hermes"
        }
        Some(_) => of_family?,
    };
    Some(parser.to_string())
}

pub fn build_args(
    entry: &RecipeEntry,
    family: Option<&str>,
    tensor_parallel: u32,
    pipeline_parallel: u32,
) -> (Vec<String>, HashMap<String, String>) {
    let mut env = entry.base_env.clone();
    let mut raw = entry.base_argv.clone();
    if let Some(f) = family {
        if let Some(o) = entry.hardware_overrides.get(f) {
            raw.extend(o.extra_args.clone());
            for (k, v) in &o.extra_env {
                env.insert(k.clone(), v.clone());
            }
        }
    }
    for (k, v) in &entry.variant_env {
        env.insert(k.clone(), v.clone());
    }

    let mut argv: Vec<String> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "--chat-template" => {
                let val = raw.get(i + 1).map(String::as_str).unwrap_or("");
                // Repo-relative example templates ship with the vLLM source, not
                // our bundle - keep only absolute/explicit template paths.
                if val.starts_with("examples/") || val.ends_with(".jinja") {
                    i += 2;
                    continue;
                }
                argv.push(raw[i].clone());
                i += 1;
            }
            "--tensor-parallel-size" | "-tp" => {
                // Recipe value is for its reference node; Core owns parallelism.
                i += 2;
            }
            "--pipeline-parallel-size" | "-pp" => {
                i += 2;
            }
            _ => {
                argv.push(raw[i].clone());
                i += 1;
            }
        }
    }
    if tensor_parallel > 1 {
        argv.push("--tensor-parallel-size".to_string());
        argv.push(tensor_parallel.to_string());
    }
    if pipeline_parallel > 1 {
        argv.push("--pipeline-parallel-size".to_string());
        argv.push(pipeline_parallel.to_string());
    }
    // After the merge, so a hardware override that adds the parser is seen too.
    normalise_tool_flags(&mut argv);
    (argv, env)
}

#[cfg(test)]
mod tests {
    use super::*;

    const QWEN3_VL: &str = "{% if tools %}...<tool_call>\\n{\"name\": <function-name>, ...";
    const QWEN3_CODER: &str = "{% if tools %}...<tool_call>\n<function=example>";
    const LLAMA: &str = "{% if tools is not none %}{\"name\": name, \"parameters\": ...}";
    const NO_TOOLS: &str = "{% for message in messages %}{{ message['content'] }}{% endfor %}";

    fn launch_flags(model: &str, arch: &str, model_type: &str, template: Option<&str>) -> String {
        let family = resolve_for_architecture(&[arch.to_string()], model_type, false);
        let recipe = resolve_embedded(model).map(|(entry, _)| entry);
        complete_flags(recipe, family, template)
            .map(|entry| build_args(&entry, None, 1, 1).0.join(" "))
            .unwrap_or_default()
    }

    // Regression: the exact recipe of Qwen3-VL names no parser and hid the
    // family defaults, so every chat with that model was refused.
    #[test]
    fn a_model_that_calls_tools_starts_ready_for_them() {
        let (vl, coder) = ("Qwen3VLForConditionalGeneration", "Qwen3MoeForCausalLM");
        for (model, arch, model_type, template, parser) in [
            (
                "Qwen/Qwen3-VL-4B-Instruct",
                vl,
                "qwen3_vl",
                Some(QWEN3_VL),
                "hermes",
            ),
            (
                "Qwen/Qwen3-VL-30B-A3B-Instruct",
                vl,
                "qwen3_vl_moe",
                None,
                "hermes",
            ),
            (
                "someone/Qwen3-Coder-tuned",
                coder,
                "qwen3_moe",
                Some(QWEN3_CODER),
                "qwen3_coder",
            ),
            (
                "Qwen/Qwen2.5-0.5B-Instruct",
                "Qwen2ForCausalLM",
                "qwen2",
                Some(QWEN3_VL),
                "hermes",
            ),
            (
                "someone/llama-tuned",
                "LlamaForCausalLM",
                "llama",
                Some(LLAMA),
                "llama3_json",
            ),
        ] {
            let flags = launch_flags(model, arch, model_type, template);
            assert!(
                flags.contains(&format!("--tool-call-parser {parser}"))
                    && flags.contains("--enable-auto-tool-choice"),
                "{model}: {flags}"
            );
        }
    }

    // Regression: Qwen3-VL-2B-Instruct, a repo without a recipe, got the parser
    // of its thinking relatives and the chat showed its answers as reasoning.
    #[test]
    fn only_a_model_that_thinks_gets_the_reasoning_parser_of_its_family() {
        let vl = "Qwen3VLForConditionalGeneration";
        let thinking = format!("{QWEN3_VL}<think>");
        for (model, template, thinks) in [
            ("someone/vl-instruct", Some(QWEN3_VL), false),
            ("someone/vl-thinking", Some(thinking.as_str()), true),
            ("someone/vl-unknown", None, true),
        ] {
            let flags = launch_flags(model, vl, "qwen3_vl", template);
            assert_eq!(flags.contains("--reasoning-parser qwen3"), thinks, "{model}: {flags}");
            assert!(flags.contains("--tool-call-parser hermes"), "{model}: {flags}");
        }
    }

    #[test]
    fn a_model_that_cannot_call_tools_gets_no_parser() {
        let flags = launch_flags("a/plain", "LlamaForCausalLM", "llama", Some(NO_TOOLS));
        assert!(!flags.contains("tool"), "{flags}");
        let pooling = launch_flags(
            "Qwen/Qwen3-Embedding-0.6B",
            "Qwen3ForCausalLM",
            "qwen3",
            None,
        );
        assert!(
            pooling.contains("pooling") && !pooling.contains("tool"),
            "{pooling}"
        );
    }
}
