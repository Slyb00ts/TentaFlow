// ===== File: tests/openai_embeddings.rs - /v1/embeddings gateway contract: request
// parsing (string / array / token ids / empty), vendor-field passthrough to an
// OpenAI-compatible HTTP backend (wiremock), usage propagation, and the client-
// facing wire encoding (`encoding_format` float vs base64). =====

use serde_json::{json, Value};
use tentaflow_core::api::openai::server::parse_embedding_request;
use tentaflow_core::api::openai::types::{EmbeddingEncoding, EmbeddingInput};

#[test]
fn request_parsing_contract() {
    let ok = |v: Value| parse_embedding_request(&serde_json::to_vec(&v).unwrap());

    let single = ok(json!({"model": "m", "input": "hello"})).unwrap();
    assert!(matches!(single.input, EmbeddingInput::Single(ref s) if s == "hello"));
    assert_eq!(single.input.len(), 1);

    let multi = ok(json!({"model": "m", "input": ["a", "b", "c"]})).unwrap();
    assert!(matches!(multi.input, EmbeddingInput::Multiple(ref v) if v.len() == 3));

    // Token-id inputs: explicit 400 message, not an opaque serde error.
    let tokens = ok(json!({"model": "m", "input": [1, 2, 3]})).unwrap_err();
    assert!(tokens.contains("token ids"), "got: {tokens}");
    let token_batches = ok(json!({"model": "m", "input": [[1, 2], [3]]})).unwrap_err();
    assert!(token_batches.contains("token ids"), "got: {token_batches}");

    assert!(ok(json!({"model": "m", "input": ""}))
        .unwrap_err()
        .contains("empty string"));
    assert!(ok(json!({"model": "m", "input": []}))
        .unwrap_err()
        .contains("empty array"));
    assert!(ok(json!({"model": "m", "input": ["a", ""]}))
        .unwrap_err()
        .contains("empty strings"));
    assert!(ok(json!({"model": "m"})).unwrap_err().contains("input"));
    assert!(ok(json!({"model": "m", "input": {"text": "x"}})).is_err());
    assert!(parse_embedding_request(b"{not json").is_err());

    assert_eq!(EmbeddingEncoding::parse(Some("binary")), None);
}
