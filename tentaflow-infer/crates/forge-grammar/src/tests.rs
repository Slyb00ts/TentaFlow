// ===== File: tests.rs - grammar engine unit tests =====

use std::sync::Arc;

use crate::grammar::Grammar;
use crate::vocab::GrammarVocab;
use crate::{program, GrammarProgram};

/// Feed a whole string through the automaton; returns whether every codepoint
/// was accepted and the grammar ended in an accepting state.
fn accepts(g: &Grammar, s: &str) -> bool {
    let mut stacks = g.init_stacks();
    for c in s.chars() {
        stacks = g.accept(&stacks, c as u32);
        if stacks.is_empty() {
            return false;
        }
    }
    Grammar::is_complete(&stacks)
}

#[test]
fn json_schema_object() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "name": {"type": "string"},
            "age": {"type": "integer"}
        },
        "required": ["name", "age"]
    });
    let g = Grammar::from_json_schema(&schema).unwrap();
    assert!(accepts(&g, r#"{"name": "Ada", "age": 36}"#));
    assert!(accepts(&g, r#"{ "name":"x" , "age":0 }"#));
    // Wrong type for age.
    assert!(!accepts(&g, r#"{"name": "Ada", "age": "old"}"#));
    // Missing required key.
    assert!(!accepts(&g, r#"{"name": "Ada"}"#));
    // Not an object.
    assert!(!accepts(&g, r#"[1,2,3]"#));
}

/// A tiny vocab: byte tokens 0..=255 map to their own single byte, plus a few
/// multi-byte word tokens, plus an EOS id.
fn toy_vocab() -> (
    Vec<Option<Vec<u8>>>,
    u32,
    std::collections::HashMap<String, u32>,
) {
    let mut table: Vec<Option<Vec<u8>>> = Vec::new();
    let mut names = std::collections::HashMap::new();
    // 0..256 single-byte tokens.
    for b in 0u16..256 {
        table.push(Some(vec![b as u8]));
    }
    let add = |s: &str,
               table: &mut Vec<Option<Vec<u8>>>,
               names: &mut std::collections::HashMap<String, u32>| {
        let id = table.len() as u32;
        table.push(Some(s.as_bytes().to_vec()));
        names.insert(s.to_string(), id);
    };
    add("true", &mut table, &mut names);
    add("false", &mut table, &mut names);
    add("\"name\"", &mut table, &mut names);
    // Greek omega as a single 2-byte token, plus a fragment token (first byte).
    add("ω", &mut table, &mut names);
    let frag_id = table.len() as u32;
    table.push(Some(vec![0xCF])); // lead byte of ω (U+03C9 = CF 89)
    names.insert("wfrag".into(), frag_id);
    let eos = table.len() as u32;
    table.push(None); // EOS is special, no bytes
    (table, eos, names)
}

#[test]
fn token_mask_soundness_ascii() {
    let (table, eos, _names) = toy_vocab();
    let g = Grammar::from_gbnf(r#"root ::= "true" | "false""#).unwrap();
    let vocab = Arc::new(GrammarVocab::new(table, &[eos]));
    let prog: GrammarProgram = program(g, vocab.clone());
    let m = prog.matcher();
    // At the start, only bytes that begin "true"/"false" are allowed: 't','f'.
    let mut logits = vec![0.0f32; vocab.len()];
    m.apply_mask(&mut logits);
    assert!(logits[b't' as usize].is_finite());
    assert!(logits[b'f' as usize].is_finite());
    assert!(logits[b'x' as usize] == f32::NEG_INFINITY);
    // EOS not allowed at start (grammar not complete).
    assert!(logits[eos as usize] == f32::NEG_INFINITY);
}
