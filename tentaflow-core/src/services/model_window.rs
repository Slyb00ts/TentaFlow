// ===== File: services/model_window.rs - the context window a model states about itself =====
//
// Three places say how long a model's context is: its Hugging Face
// `config.json` (also the layout of an MLX model directory), the metadata of
// its GGUF file, and the model list of the OpenAI-compatible server that
// serves it. Each reader here returns `None` when its source states no window,
// never a guess - the caller decides what an unknown window means.

use std::io::Read;
use std::path::Path;

/// The window a Hugging Face `config.json` says the model was trained for.
///
/// A multimodal model (Gemma 3/4, Qwen-VL, Llama 4) nests its language model
/// under `text_config`, and that is the window a chat runs in; the top-level
/// value, when present, belongs to the wrapper.
///
/// `rope_scaling` changes the answer only when the config itself declares the
/// extension: a YaRN block that names `original_max_position_embeddings` equal
/// to `max_position_embeddings` asks every engine that loads the config to
/// stretch that window by `factor` (vLLM multiplies the same way). When
/// `max_position_embeddings` is already above the original (Llama 3.1 style)
/// it IS the trained, extended length; a `factor` without the original length
/// (old linear or dynamic NTK entries) is an inference-time knob, not a
/// window the model was trained for, and is ignored.
pub fn from_hf_config(config: &serde_json::Value) -> Option<u32> {
    let section = config
        .get("text_config")
        .filter(|v| v.is_object())
        .unwrap_or(config);
    hf_section_window(section).or_else(|| hf_section_window(config))
}

fn hf_section_window(section: &serde_json::Value) -> Option<u32> {
    let max_positions = [
        "max_position_embeddings",
        "n_positions",
        "max_sequence_length",
    ]
    .iter()
    .find_map(|key| section.get(key)?.as_u64())
    .filter(|n| *n > 0)?;
    let window = section
        .get("rope_scaling")
        .and_then(|rope| {
            let original = rope.get("original_max_position_embeddings")?.as_u64()?;
            let factor = rope.get("factor")?.as_f64()?;
            (original == max_positions && factor > 1.0).then(|| (original as f64 * factor) as u64)
        })
        .unwrap_or(max_positions);
    u32::try_from(window).ok()
}

/// The window a model file or directory states: `<arch>.context_length` of a
/// GGUF file, or `config.json` of a model directory (HF snapshot, MLX).
pub fn from_model_path(path: &Path) -> Option<u32> {
    if path.is_dir() {
        let raw = std::fs::read(path.join("config.json")).ok()?;
        let config: serde_json::Value = serde_json::from_slice(&raw).ok()?;
        return from_hf_config(&config);
    }
    let file = std::fs::File::open(path).ok()?;
    match gguf_context_length(std::io::BufReader::new(file)) {
        Ok(window) => window,
        Err(e) => {
            tracing::debug!(path = %path.display(), "no GGUF context length: {e}");
            None
        }
    }
}

/// Longest string a GGUF metadata entry may carry before the file is treated
/// as damaged; a real key or value is far below it.
const GGUF_MAX_STRING: u64 = 64 * 1024 * 1024;

/// `<general.architecture>.context_length` from GGUF metadata. Streams the
/// header and stops at the first answer, so the tensor data is never read and
/// a tokenizer array is skipped without being kept in memory.
pub fn gguf_context_length<R: Read>(mut reader: R) -> std::io::Result<Option<u32>> {
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(invalid("not a GGUF file"));
    }
    let version = read_u32(&mut reader)?;
    if version < 2 {
        return Err(invalid("GGUF v1 carries no 64-bit counts"));
    }
    let _tensor_count = read_u64(&mut reader)?;
    let kv_count = read_u64(&mut reader)?;

    let mut architecture: Option<String> = None;
    let mut windows: Vec<(String, u64)> = Vec::new();
    for _ in 0..kv_count {
        let key = read_string(&mut reader)?;
        let value_type = read_u32(&mut reader)?;
        if key == "general.architecture" && value_type == GGUF_STRING {
            architecture = Some(read_string(&mut reader)?);
        } else if let Some(prefix) = key.strip_suffix(".context_length") {
            match read_unsigned(&mut reader, value_type)? {
                Some(n) => windows.push((prefix.to_string(), n)),
                None => continue,
            }
        } else {
            skip_value(&mut reader, value_type)?;
        }
        if let Some(arch) = &architecture {
            if let Some((_, n)) = windows.iter().find(|(prefix, _)| prefix == arch) {
                return Ok(u32::try_from(*n).ok().filter(|n| *n > 0));
            }
        }
    }
    Ok(None)
}

const GGUF_STRING: u32 = 8;
const GGUF_ARRAY: u32 = 9;

fn invalid(msg: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg.to_string())
}

fn read_u32<R: Read>(r: &mut R) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64<R: Read>(r: &mut R) -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn read_string<R: Read>(r: &mut R) -> std::io::Result<String> {
    let len = read_u64(r)?;
    if len > GGUF_MAX_STRING {
        return Err(invalid("GGUF string longer than any real metadata entry"));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|_| invalid("GGUF string is not UTF-8"))
}

/// Reads an integer value; any other type is skipped and yields `None`.
fn read_unsigned<R: Read>(r: &mut R, value_type: u32) -> std::io::Result<Option<u64>> {
    Ok(match value_type {
        0 => Some(read_bytes::<1, _>(r)?[0] as u64),
        2 => Some(u16::from_le_bytes(read_bytes::<2, _>(r)?) as u64),
        4 => Some(read_u32(r)? as u64),
        5 => u64::try_from(i32::from_le_bytes(read_bytes::<4, _>(r)?)).ok(),
        10 => Some(read_u64(r)?),
        11 => u64::try_from(i64::from_le_bytes(read_bytes::<8, _>(r)?)).ok(),
        other => {
            skip_value(r, other)?;
            None
        }
    })
}

fn read_bytes<const N: usize, R: Read>(r: &mut R) -> std::io::Result<[u8; N]> {
    let mut b = [0u8; N];
    r.read_exact(&mut b)?;
    Ok(b)
}

fn scalar_size(value_type: u32) -> Option<u64> {
    match value_type {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

fn discard<R: Read>(r: &mut R, n: u64) -> std::io::Result<()> {
    let copied = std::io::copy(&mut r.by_ref().take(n), &mut std::io::sink())?;
    if copied == n {
        Ok(())
    } else {
        Err(std::io::ErrorKind::UnexpectedEof.into())
    }
}

fn skip_value<R: Read>(r: &mut R, value_type: u32) -> std::io::Result<()> {
    if let Some(size) = scalar_size(value_type) {
        return discard(r, size);
    }
    match value_type {
        GGUF_STRING => {
            let len = read_u64(r)?;
            discard(r, len)
        }
        GGUF_ARRAY => {
            let element_type = read_u32(r)?;
            let count = read_u64(r)?;
            if let Some(size) = scalar_size(element_type) {
                let bytes = count
                    .checked_mul(size)
                    .ok_or_else(|| invalid("GGUF array size overflows"))?;
                return discard(r, bytes);
            }
            for _ in 0..count {
                skip_value(r, element_type)?;
            }
            Ok(())
        }
        other => Err(invalid(&format!("unknown GGUF value type {other}"))),
    }
}

/// The window one entry of an OpenAI-compatible `GET /models` list states.
/// vLLM reports the length it was started with (`max_model_len`, i.e. its
/// `--max-model-len`), OpenRouter and LM Studio `context_length`, other
/// servers `context_window` or `max_context_length`.
pub fn from_listed_model(model: &serde_json::Value) -> Option<u32> {
    [
        "max_model_len",
        "context_length",
        "context_window",
        "max_context_length",
    ]
    .iter()
    .find_map(|key| model.get(key)?.as_u64())
    .and_then(|n| u32::try_from(n).ok())
    .filter(|n| *n > 0)
}

/// Where the weights of a local service live: `model_path` (an embedded
/// engine's GGUF file or MLX directory), else the Hugging Face snapshot of the
/// repo it was deployed from.
pub fn local_model_location(
    engine_id: &str,
    config: &serde_json::Value,
) -> Option<std::path::PathBuf> {
    if let Some(path) = config
        .get("model_path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        return Some(std::path::PathBuf::from(path));
    }
    let manifest = crate::services::manifest::registry().by_id(engine_id)?;
    let repo = crate::services::deploy::resolve_model_repo(manifest, config)?;
    crate::services::deploy::distributed::model_snapshot_dir(&repo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_multimodal_config_states_the_window_of_its_language_model() {
        // Gemma 4 E4B as shipped: the language model's window is under
        // `text_config`, its RoPE lives in `rope_parameters` (no scaling).
        let gemma4 = json!({
            "architectures": ["Gemma4ForConditionalGeneration"],
            "model_type": "gemma4",
            "text_config": {
                "model_type": "gemma4_text",
                "max_position_embeddings": 131072,
                "rope_scaling": null,
                "sliding_window": 512
            },
            "vision_config": { "max_position_embeddings": 2048 }
        });
        assert_eq!(from_hf_config(&gemma4), Some(131_072));
        assert_eq!(
            from_hf_config(&json!({ "max_position_embeddings": 32768 })),
            Some(32_768)
        );
        assert_eq!(from_hf_config(&json!({ "hidden_size": 4096 })), None);
    }

    #[test]
    fn rope_scaling_counts_only_when_the_config_declares_the_extension() {
        // YaRN enabled in the config itself: 32k stretched by 4.
        let yarn = json!({
            "max_position_embeddings": 32768,
            "rope_scaling": {
                "type": "yarn", "factor": 4.0,
                "original_max_position_embeddings": 32768
            }
        });
        assert_eq!(from_hf_config(&yarn), Some(131_072));
        // Llama 3.1: the stated length already is the extended one.
        let llama31 = json!({
            "max_position_embeddings": 131072,
            "rope_scaling": {
                "rope_type": "llama3", "factor": 8.0,
                "original_max_position_embeddings": 8192
            }
        });
        assert_eq!(from_hf_config(&llama31), Some(131_072));
        // A bare factor is an inference-time knob, not a trained window.
        let linear = json!({
            "max_position_embeddings": 4096,
            "rope_scaling": { "type": "linear", "factor": 2.0 }
        });
        assert_eq!(from_hf_config(&linear), Some(4096));
    }

    fn gguf_string(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u64).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }

    fn gguf_header(kv: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
        let mut buf = b"GGUF".to_vec();
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes());
        buf.extend_from_slice(&(kv.len() as u64).to_le_bytes());
        for (key, value_type, value) in kv {
            gguf_string(&mut buf, key);
            buf.extend_from_slice(&value_type.to_le_bytes());
            buf.extend_from_slice(value);
        }
        buf
    }

    #[test]
    fn gguf_metadata_states_the_window_of_its_own_architecture() {
        let mut arch = Vec::new();
        gguf_string(&mut arch, "gemma4");
        let mut tokens = Vec::new();
        tokens.extend_from_slice(&GGUF_STRING.to_le_bytes());
        tokens.extend_from_slice(&3u64.to_le_bytes());
        for t in ["<bos>", "a", "b"] {
            gguf_string(&mut tokens, t);
        }
        let header = gguf_header(&[
            // A context length of another architecture (a projector) must
            // not be taken for the model's.
            ("clip.context_length", 4, 2048u32.to_le_bytes().to_vec()),
            ("tokenizer.ggml.tokens", GGUF_ARRAY, tokens),
            ("general.architecture", GGUF_STRING, arch),
            (
                "gemma4.context_length",
                4,
                262_144u32.to_le_bytes().to_vec(),
            ),
        ]);
        assert_eq!(
            gguf_context_length(std::io::Cursor::new(header)).unwrap(),
            Some(262_144)
        );

        let mut arch = Vec::new();
        gguf_string(&mut arch, "llama");
        let without = gguf_header(&[("general.architecture", GGUF_STRING, arch)]);
        assert_eq!(
            gguf_context_length(std::io::Cursor::new(without)).unwrap(),
            None
        );
        assert!(gguf_context_length(std::io::Cursor::new(b"NOPE".to_vec())).is_err());
    }

    #[test]
    fn a_model_directory_or_gguf_file_states_its_window() {
        let dir = tempfile::tempdir().unwrap();
        let mlx = dir.path().join("gemma-4-e4b-it-4bit");
        std::fs::create_dir(&mlx).unwrap();
        std::fs::write(
            mlx.join("config.json"),
            r#"{"text_config":{"max_position_embeddings":131072}}"#,
        )
        .unwrap();
        assert_eq!(from_model_path(&mlx), Some(131_072));

        let mut arch = Vec::new();
        gguf_string(&mut arch, "qwen2");
        let gguf = dir.path().join("m.gguf");
        std::fs::write(
            &gguf,
            gguf_header(&[
                ("general.architecture", GGUF_STRING, arch),
                ("qwen2.context_length", 4, 32768u32.to_le_bytes().to_vec()),
            ]),
        )
        .unwrap();
        assert_eq!(from_model_path(&gguf), Some(32_768));
        assert_eq!(from_model_path(&dir.path().join("missing")), None);
    }

    #[test]
    fn a_listed_model_states_the_window_its_server_runs() {
        // vLLM `GET /v1/models` entry of a server started with
        // `--max-model-len 32768`.
        let vllm = json!({
            "id": "gemma-4-31b-it",
            "object": "model",
            "owned_by": "vllm",
            "root": "google/gemma-4-31b-it",
            "max_model_len": 32768,
            "permission": []
        });
        assert_eq!(from_listed_model(&vllm), Some(32_768));
        assert_eq!(
            from_listed_model(&json!({ "id": "x", "context_length": 200000 })),
            Some(200_000)
        );
        assert_eq!(
            from_listed_model(&json!({ "id": "x", "context_window": 128000 })),
            Some(128_000)
        );
        assert_eq!(from_listed_model(&json!({ "id": "gpt-5" })), None);
    }
}
