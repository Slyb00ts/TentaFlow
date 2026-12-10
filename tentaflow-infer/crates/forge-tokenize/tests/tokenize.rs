// ===== File: tokenize.rs - integration tests: GGUF vocab rebuild, streaming detok, chat templates =====

use forge_tokenize::{ChatTemplateEngine, Tokenizer};
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const QWEN_SNAPSHOTS: &str =
    "/home/critix/repos/rust/TentaFlow/.runtime/models/models--Qwen--Qwen3.5-0.8B/snapshots";

fn qwen_snapshot_dir() -> Option<PathBuf> {
    let entries = std::fs::read_dir(QWEN_SNAPSHOTS).ok()?;
    entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.join("tokenizer.json").is_file())
}

fn qwen_tokenizer() -> Option<Tokenizer> {
    let dir = qwen_snapshot_dir()?;
    Some(Tokenizer::from_file(dir.join("tokenizer.json")).expect("load qwen tokenizer.json"))
}

// ---------------------------------------------------------------------------
// GGUF gpt2-family reconstruction
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// GGUF llama/SPM reconstruction
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// StreamDecoder - hermetic byte-level tests
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Real Qwen tokenizer (gated on local model snapshot)
// ---------------------------------------------------------------------------

#[test]
fn qwen_roundtrip_encode_decode() {
    let Some(tok) = qwen_tokenizer() else { return };
    assert!(tok.vocab_size() > 100_000);
    for text in [
        "Hello, world!",
        "Zażółć gęślą jaźń - 123.45",
        "def main():\n    return {'k': [1, 2]}\n",
        // q + combining acute has no precomposed NFC form, so it survives the
        // tokenizer's NFC normalizer and still exercises combining marks.
        "你好世界 🌍 👩‍👩‍👧‍👧 q\u{0301}",
    ] {
        let ids = tok.encode(text, true).expect("encode");
        assert!(!ids.is_empty());
        assert_eq!(tok.decode(&ids, true).unwrap(), text, "roundtrip {text:?}");
    }
}

// ---------------------------------------------------------------------------
// Chat templating - real Qwen3.5 template
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Chat templating - builtins, pycompat, sandbox
// ---------------------------------------------------------------------------

#[test]
fn fuel_limit_stops_runaway_templates() {
    let engine = ChatTemplateEngine::with_fuel(10_000);
    let err = engine
        .render(
            "{% for i in range(100000) %}x{% endfor %}",
            &[],
            None,
            false,
            false,
            &serde_json::Map::new(),
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("render error"),
        "unexpected: {err}"
    );
}

#[test]
fn template_source_size_is_bounded() {
    let engine = ChatTemplateEngine::new();
    let big = "x".repeat(300 * 1024);
    let err = engine
        .render(&big, &[], None, false, false, &serde_json::Map::new())
        .unwrap_err();
    assert!(
        err.to_string().contains("source too large"),
        "unexpected: {err}"
    );
}
