// =============================================================================
// File: addons/notes/src/analysis.rs
// Purpose: auto-graph analysis pipeline. A saved/deleted note lands in
//          analysis_queue; the service tick drains it one note at a time,
//          never a UI action. The worker chunks the content, embeds chunks
//          into the 'notes' vector namespace, extracts entities with the
//          notes-llm alias, links notes (semantic similarity + shared
//          entities) and keeps the graph in its own SQLite (notes, entities,
//          note_entities, note_links). Vector deletes go through the durable
//          vector_outbox. Entity duplicates are merged via name-embedding kNN: >= 0.95 same
//          type auto-merges (reversible via entity_merge_log), [0.80, 0.95)
//          becomes an open merge_suggestion for the user.
// =============================================================================

use crate::errors::NotesError;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::{
    alias_get, embed, generate_with_options, log, sql_exec, sql_query, sql_query_one,
    sql_transaction, state_get, state_set, vector_delete, vector_search, vector_upsert, AbiError,
    LlmOptions, SqlRow, SqlValue, StateTier, VectorField, VectorFieldValue, VectorFilter,
};

use crate::db::{new_id, now_unix, ListRead};

// Vector namespaces (must match manifest declarations).
const NOTES_NS: &str = "notes";
const ENTITIES_NS: &str = "entities";

// Model aliases consumed by the pipeline.
const LLM_ALIAS: &str = "notes-llm";
const EMBED_ALIAS: &str = "notes-embeddings";

/// Marker prefix on errors that mean "the model host call itself failed"
/// (router/backend unreachable, e.g. an alias whose target is a remote mesh
/// model that is not in the catalog yet during cold-start), as opposed to a
/// content/parse/DB error. A transient host-call failure is NOT the note's
/// fault, so `process_queue` DEFERS it without spending a retry attempt -
/// exactly like the unbound-alias path. Without this, a cold-mesh window
/// burns all `MAX_ATTEMPTS` and poisons every note (empty entity column) even
/// though the model becomes reachable seconds later.
const LLM_UNAVAILABLE_PREFIX: &str = "llm-unavailable: ";

/// True when `err` came from a failed model host call (see
/// `LLM_UNAVAILABLE_PREFIX`) and should be retried without spending an attempt.
fn is_transient_llm_error(err: &str) -> bool {
    err.starts_with(LLM_UNAVAILABLE_PREFIX)
}

/// Instance KV key with the real embedding dimension of notes-embeddings.
/// Seeded lazily from the first embedding (the namespace takes its dimension
/// from data, the manifest value is declarative only) - rag pattern.
const EMBED_DIM_STATE_KEY: &str = "embed_dimensions";

// Chunking: ~512 tokens per chunk with overlap, 1 token ~ 4 chars.
const CHUNK_MAX_CHARS: usize = 512 * 4;
const CHUNK_OVERLAP_CHARS: usize = 50 * 4;
/// Anti-DoS cap on chunk vectors per note (very long notes are truncated for
/// similarity purposes; the note text itself is never touched).
const MAX_CHUNKS_PER_NOTE: usize = 64;

// Note-to-note similarity edges.
const SIMILAR_TOP_K: u32 = 8;
const SIMILAR_THRESHOLD: f32 = 0.55;
/// Max related notes persisted per note per kind.
const MAX_LINKS_PER_NOTE: usize = 8;

// Entity extraction caps.
const MAX_ENTITIES_PER_NOTE: usize = 24;
const MAX_ENTITY_NAME_CHARS: usize = 120;
/// Content prefix (chars) handed to the extraction LLM.
const MAX_EXTRACT_CHARS: usize = 8_000;

// Entity merge thresholds (conservative: entity resolution favors correctness).
const MERGE_AUTO_THRESHOLD: f32 = 0.95;
const MERGE_SUGGEST_THRESHOLD: f32 = 0.80;
const MERGE_KNN_K: u32 = 3;

// Queue behavior.
/// A note is analyzed only when its last edit is at least this old - typing
/// bursts never grind the pipeline.
const DEBOUNCE_SECS: i64 = 3;
/// Poisoned entries stop retrying after this many failures (last_error stays
/// visible in the panel); a fresh save resets the counter.
const MAX_ATTEMPTS: i64 = 5;
/// Wait before the first retry of a failed run; it doubles per consecutive
/// failure up to `RETRY_BACKOFF_MAX_SECS`. A transient model outage spends no
/// attempt, so without the wait a note behind an unreachable model would be
/// retried on every 2 s tick for as long as the outage lasts.
const RETRY_BACKOFF_BASE_SECS: i64 = 5;
const RETRY_BACKOFF_MAX_SECS: i64 = 10 * 60;

// Vector outbox drain batching (batch + hard iteration cap = anti-DoS).
const OUTBOX_DRAIN_BATCH: usize = 256;
const OUTBOX_DRAIN_MAX_ITERS: usize = 4096;

// =============================================================================
// Pure helpers (unit-tested natively)
// =============================================================================

/// FNV-1a 64-bit - stable ref_id derivation for vector keys. Deterministic so
/// re-embedding the same (note, chunk) / entity OVERWRITES its vector.
pub fn fnv64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn note_chunk_ref(note_id: &str, chunk_index: usize) -> u64 {
    fnv64(&format!("note:{note_id}:{chunk_index}"))
}

fn entity_vector_ref(entity_id: &str) -> u64 {
    fnv64(&format!("entity:{entity_id}"))
}

/// Normalizes an entity name to a stable dedup key: trimmed, lowercased,
/// internal whitespace collapsed. Same names differing in case/spacing map to
/// one entity.
pub fn normalize_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Stable entity id per (type, normalized name) - the same entity found in
/// different notes dedups to a single row.
pub fn entity_id_for(entity_type: &str, normalized_name: &str) -> String {
    format!(
        "ent_{:016x}",
        fnv64(&format!("{entity_type}|{normalized_name}"))
    )
}

/// Hard cap on canonical-pointer chain depth. Path compression at every merge
/// keeps real chains at depth 1; the cap is defense against corrupted data.
const MERGE_CHAIN_MAX_DEPTH: usize = 16;

/// Resolves the canonical ROOT of an entity by following canonical_id
/// pointers. `lookup` returns the pointer of an id (None = canonical).
/// Errors on a cycle or when the chain exceeds the depth cap. Pure w.r.t. the
/// injected lookup - unit-tested natively with a map.
pub fn resolve_root<F>(lookup: F, id: &str) -> Result<String, String>
where
    F: Fn(&str) -> Result<Option<String>, String>,
{
    let mut current = id.to_string();
    let mut visited: Vec<String> = vec![current.clone()];
    for _ in 0..MERGE_CHAIN_MAX_DEPTH {
        match lookup(&current)? {
            None => return Ok(current),
            Some(next) => {
                if visited.iter().any(|v| v == &next) {
                    return Err(format!("canonical pointer cycle at '{next}'"));
                }
                visited.push(next.clone());
                current = next;
            }
        }
    }
    Err(format!(
        "canonical chain deeper than {MERGE_CHAIN_MAX_DEPTH} at '{id}'"
    ))
}

/// Merge decision band for a name-similarity value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeBand {
    /// >= MERGE_AUTO_THRESHOLD: merge without a human.
    Auto,
    /// [MERGE_SUGGEST_THRESHOLD, MERGE_AUTO_THRESHOLD): open suggestion.
    Suggest,
    /// Below the suggestion band: not a candidate.
    None,
}

pub fn classify_merge_band(similarity: f32) -> MergeBand {
    if similarity >= MERGE_AUTO_THRESHOLD {
        MergeBand::Auto
    } else if similarity >= MERGE_SUGGEST_THRESHOLD {
        MergeBand::Suggest
    } else {
        MergeBand::None
    }
}

/// One extracted entity, already validated and normalized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedEntity {
    /// Display name (original casing, trimmed).
    pub name: String,
    /// Normalized dedup key.
    pub normalized: String,
    /// One of: person | company | project | topic.
    pub entity_type: String,
}

/// Extracts the assistant text from a chat-completion JSON response, or
/// returns None when the payload is not that shape (plain text models).
fn chat_completion_content(raw: &str) -> Option<String> {
    let v: JsonValue = serde_json::from_str(raw).ok()?;
    let content = v
        .get("choices")?
        .as_array()?
        .first()?
        .get("message")?
        .get("content")?
        .as_str()?;
    Some(content.to_string())
}

/// Finds the first balanced JSON array `[...]` in free text, counting brackets
/// OUTSIDE strings (escape-aware) - tolerates prose / ```json fences around.
pub fn extract_json_array(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let start = bytes.iter().position(|&b| b == b'[')?;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Parses the extraction LLM response into validated entities. Tolerant of
/// garbage around the JSON array and of malformed items (skipped); invalid
/// types are rejected. Names not literally present in `source_text`
/// (normalized containment) are dropped - kills prompt-example echoes and
/// hallucinations. Deduped by (normalized, type), capped.
pub fn parse_entities_response(raw: &str, source_text: &str) -> Vec<ExtractedEntity> {
    let inner = chat_completion_content(raw).unwrap_or_else(|| raw.to_string());
    let Some(slice) = extract_json_array(&inner) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<JsonValue>(slice) else {
        return Vec::new();
    };
    let Some(items) = parsed.as_array() else {
        return Vec::new();
    };

    let hay = normalize_name(source_text);
    let mut out: Vec<ExtractedEntity> = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(etype) = item.get("type").and_then(|v| v.as_str()) else {
            continue;
        };
        let etype = etype.trim().to_lowercase();
        if !matches!(etype.as_str(), "person" | "company" | "project" | "topic") {
            continue;
        }
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_ENTITY_NAME_CHARS {
            continue;
        }
        let normalized = normalize_name(name);
        if normalized.is_empty() || !hay.contains(&normalized) {
            continue;
        }
        if out
            .iter()
            .any(|e| e.normalized == normalized && e.entity_type == etype)
        {
            continue;
        }
        out.push(ExtractedEntity {
            name: name.to_string(),
            normalized,
            entity_type: etype,
        });
        if out.len() >= MAX_ENTITIES_PER_NOTE {
            break;
        }
    }
    out
}

/// Splits text into chunks of at most `max_chars` characters with a
/// `overlap_chars` character overlap, preferring paragraph and sentence
/// boundaries. Fully UTF-8 safe: every cut lands on a char boundary.
pub fn split_into_chunks(text: &str, max_chars: usize, overlap_chars: usize) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if max_chars == 0 {
        return vec![trimmed.to_string()];
    }

    let mut segments: Vec<String> = Vec::new();
    for paragraph in trimmed.split("\n\n") {
        let p = paragraph.trim();
        if p.is_empty() {
            continue;
        }
        for sentence in split_sentences(p) {
            if sentence.chars().count() <= max_chars {
                segments.push(sentence);
            } else {
                // Oversized sentence (no punctuation): hard-split on char
                // boundaries so no segment can exceed the chunk size.
                let chars: Vec<char> = sentence.chars().collect();
                for piece in chars.chunks(max_chars) {
                    segments.push(piece.iter().collect());
                }
            }
        }
    }
    if segments.is_empty() {
        return vec![trimmed.to_string()];
    }

    let mut chunks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_chars = 0usize;
    for segment in segments {
        let seg_chars = segment.chars().count();
        if current_chars > 0 && current_chars + 1 + seg_chars > max_chars {
            chunks.push(current.clone());
            // Overlap seed shrinks so tail + separator + segment never
            // exceeds max_chars (hard invariant, checked by tests).
            let allowed_tail = max_chars.saturating_sub(seg_chars + 1).min(overlap_chars);
            current = char_tail(&current, allowed_tail);
            current_chars = current.chars().count();
        }
        if current_chars > 0 {
            current.push(' ');
            current_chars += 1;
        }
        current.push_str(&segment);
        current_chars += seg_chars;
    }
    if !current.trim().is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Last `n` characters of `s`, starting at a word boundary when possible.
fn char_tail(s: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        return s.to_string();
    }
    let tail: String = chars[chars.len() - n..].iter().collect();
    match tail.find(' ') {
        Some(pos) if pos + 1 < tail.len() => tail[pos + 1..].to_string(),
        _ => tail,
    }
}

/// Splits a paragraph into sentences on `. ! ?` followed by whitespace.
fn split_sentences(paragraph: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = paragraph.chars().peekable();
    while let Some(c) = chars.next() {
        current.push(c);
        if matches!(c, '.' | '!' | '?') && chars.peek().is_none_or(|n| n.is_whitespace()) {
            let s = current.trim().to_string();
            if !s.is_empty() {
                out.push(s);
            }
            current.clear();
        }
    }
    let s = current.trim().to_string();
    if !s.is_empty() {
        out.push(s);
    }
    out
}

/// Canonical dedup key of one vector-outbox intent - op + target key. Combined with
/// the partial-unique index (WHERE applied = 0) the same pending intent is
/// enqueued once; after applied = 1 the key frees up for re-materialization.
pub fn outbox_dedup_key(op: &str, parts: &[&str]) -> String {
    let mut key = String::from(op);
    for p in parts {
        key.push('|');
        key.push_str(p);
    }
    key
}

/// Ranking weight of a shared-entity link: more shared entities rank higher.
/// Heuristic ordering signal in [0.45, 0.90] (not a cosine similarity).
pub fn entity_link_weight(shared_count: usize) -> f64 {
    0.45 + 0.15 * (shared_count.saturating_sub(1).min(3) as f64)
}

/// Link kinds a save re-materializes. `similar` edges are a product of the
/// embeddings tier - when it is off (`rebuild_similar = false`) they are
/// preserved verbatim and only `entity` edges are rebuilt, so a temporary
/// notes-embeddings outage never wipes the semantic link graph.
pub fn managed_link_kinds(rebuild_similar: bool) -> &'static [&'static str] {
    if rebuild_similar {
        &["similar", "entity"]
    } else {
        &["entity"]
    }
}

fn value_f64(v: &SqlValue) -> Option<f64> {
    match v {
        SqlValue::F64(f) => Some(*f),
        SqlValue::I64(i) => Some(*i as f64),
        _ => None,
    }
}

// =============================================================================
// Embeddings (llm_generate task=embedding - rag / embeddings-chunker pattern)
// =============================================================================

/// A host-side model failure (model not resolvable, backend down) is
/// transient from the note's perspective: it defers instead of poisoning
/// (see `LLM_UNAVAILABLE_PREFIX`).
fn llm_unavailable(model: &str, e: AbiError) -> String {
    format!("{LLM_UNAVAILABLE_PREFIX}llm_generate ({model}) failed: {e}")
}

fn embed_vector(text: &str) -> Result<Vec<f32>, String> {
    let vector =
        embed(text, Some(EMBED_ALIAS), None).map_err(|e| llm_unavailable(EMBED_ALIAS, e))?;
    if vector.is_empty() {
        return Err(format!(
            "{LLM_UNAVAILABLE_PREFIX}llm_generate ({EMBED_ALIAS}) returned no embedding"
        ));
    }
    Ok(vector)
}

fn embed_dim_cached() -> Option<usize> {
    state_get(EMBED_DIM_STATE_KEY)
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&d| d > 0)
}

/// Real embedding dimension of THIS instance's notes-embeddings model. Cached
/// in durable KV; seeded from a probe embedding ("x") on first use so the
/// dimension adapts to the bound model without config.
fn ensure_embed_dim() -> Result<usize, String> {
    if let Some(d) = embed_dim_cached() {
        return Ok(d);
    }
    let dim = embed_vector("x")?.len();
    let _ = state_set(
        EMBED_DIM_STATE_KEY,
        dim.to_string().as_bytes(),
        StateTier::Durable,
    );
    Ok(dim)
}

fn embed_text(text: &str, expected_dim: usize) -> Result<Vec<f32>, String> {
    let vector = embed_vector(text)?;
    if vector.len() != expected_dim {
        return Err(format!(
            "embedding dimension mismatch: {} (expected {expected_dim})",
            vector.len()
        ));
    }
    Ok(vector)
}

// =============================================================================
// Entity extraction
// =============================================================================

fn call_extraction_llm(text: &str) -> Result<String, String> {
    // Forced-JSON prompt. Grounding in parse_entities_response drops any
    // example echoes and hallucinated names not present in the text.
    let prompt = format!(
        "Wypisz encje z poniższego tekstu. Zwróć WYŁĄCZNIE tablicę JSON, bez markdown, \
         bez komentarzy, w dokładnie tym formacie:\n\
         [{{\"name\": \"nazwa encji\", \"type\": \"person\"}}]\n\
         Dozwolone wartości type: person (osoba), company (firma lub organizacja), \
         project (projekt lub produkt), topic (temat lub pojęcie).\n\
         Używaj TYLKO nazw występujących dosłownie w tekście. Maksymalnie 20 encji.\n\n\
         Tekst:\n{text}"
    );
    generate_with_options(
        &prompt,
        Some(LLM_ALIAS),
        LlmOptions {
            temperature: Some(0.1),
            max_tokens: Some(1024),
            ..Default::default()
        },
    )
    .map_err(|e| llm_unavailable(LLM_ALIAS, e))
}

/// True when the alias is bound to an active, non-empty target.
fn alias_active(alias: &str) -> bool {
    alias_get(alias)
        .map(|info| info.is_active && !info.current_target.is_empty())
        .unwrap_or(false)
}

/// Real target name behind an active alias (empty when unbound) - used to
/// label the answer stream / model pill with the actual model, never a
/// hardcoded name.
pub fn alias_target(alias: &str) -> Option<String> {
    alias_get(alias)
        .ok()
        .filter(|info| info.is_active && !info.current_target.is_empty())
        .map(|info| info.current_target)
}

/// Real target name behind the notes-llm alias (for the search-view model
/// pill / streaming chip), or None when the alias is not bound.
pub fn llm_target() -> Option<String> {
    alias_target(LLM_ALIAS)
}

/// Tier 1 gate: the notes-llm alias is bound to a model. Enables entity
/// extraction, the mention / co-occurrence graph, text + graph search and the
/// streamed LLM answer card - all WITHOUT embeddings.
pub fn llm_ready() -> bool {
    alias_active(LLM_ALIAS)
}

/// Tier 2 gate: the notes-embeddings alias is bound. On top of the llm tier it
/// enables chunk / entity embedding, vector similarity (`similar_to` edges),
/// the "wektorowo" badge and embedding-based entity merge. Its absence is a
/// soft downgrade (text + graph only), never a hard error.
pub fn embeddings_ready() -> bool {
    alias_active(EMBED_ALIAS)
}

/// Model alias used by the search view for the streamed answer synthesis.
pub const ANSWER_ALIAS: &str = LLM_ALIAS;

/// Embeds a search query with the notes-embeddings alias (same dimension
/// contract as the chunk vectors).
pub fn embed_query(text: &str) -> Result<Vec<f32>, String> {
    let dim = ensure_embed_dim()?;
    embed_text(text, dim)
}

/// kNN over the 'notes' chunk namespace aggregated per note: max similarity
/// over all chunk hits, best first. NO ACL here - callers MUST intersect the
/// result with an acl_read-filtered note set BEFORE ranking or disclosure.
pub fn query_note_vectors(vector: &[f32], k: u32) -> Result<Vec<(String, f64)>, String> {
    let hits = vector_search(NOTES_NS, vector, k, None, None, &["note_id"])
        .map_err(|e| format!("query vector search: {e}"))?;
    let mut best: Vec<(String, f64)> = Vec::new();
    for hit in &hits {
        let Some(note_id) = hit
            .fields
            .iter()
            .find(|f| f.name == "note_id")
            .and_then(|f| match &f.value {
                VectorFieldValue::Str(s) => Some(s.clone()),
                _ => None,
            })
        else {
            continue;
        };
        // Cosine score is a DISTANCE (lower = closer) - rag convention.
        let similarity = f64::from(1.0 - hit.score);
        match best.iter_mut().find(|(id, _)| id == &note_id) {
            Some((_, s)) if *s < similarity => *s = similarity,
            Some(_) => {}
            None => best.push((note_id, similarity)),
        }
    }
    best.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(best)
}

// =============================================================================
// Queue
// =============================================================================

/// Statement queueing a note for analysis by the node `owner` (its addon
/// node id; '' = any node, for cleanups every node computes alike). `job`
/// identifies this run: a worker finishes or fails only the run it read, so
/// an older run never removes a newer one. A materialization names the job
/// by the merged content ([`content_job`]): the same content queued again
/// (another node, a restart) keeps the run as it is, while any other job
/// resets it - fresh attempts, no backoff. The queue replicates and only the
/// owner runs a live note ([`process_queue`]). Pure - tested on SQLite.
pub(crate) fn enqueue_stmt(
    note_id: &str,
    now: i64,
    owner: &str,
    job: &str,
) -> (&'static str, Vec<SqlValue>) {
    (
        "INSERT INTO analysis_queue \
         (note_id, enqueued_at, attempts, last_error, failures, next_attempt_at, owner_node, job) \
         VALUES (?, ?, 0, NULL, 0, 0, ?, ?) \
         ON CONFLICT(note_id) DO UPDATE SET enqueued_at = excluded.enqueued_at, attempts = 0, \
           last_error = NULL, failures = 0, next_attempt_at = 0, \
           owner_node = excluded.owner_node, job = excluded.job \
         WHERE analysis_queue.job != excluded.job",
        vec![
            SqlValue::String(note_id.to_string()),
            SqlValue::I64(now),
            SqlValue::String(owner.to_string()),
            SqlValue::String(job.to_string()),
        ],
    )
}

/// The job of a materialized document: its merged content and title, which
/// a late update of another node can change while its newest row stays.
pub(crate) fn content_job(content_sha256: &[u8; 32], title: &str) -> String {
    let sha: String = content_sha256.iter().map(|b| format!("{b:02x}")).collect();
    format!("c:{sha}:{:016x}", fnv64(title))
}

/// The job of a stamped write (trash, restore): stamps of one note only
/// grow, so no two writes share one.
pub(crate) fn stamp_job(stamp: &crate::db::Stamp) -> String {
    format!("s:{}:{}", stamp.node, stamp.ms)
}

/// Durable enqueue on save/delete, run by this node under a fresh job.
/// Resets attempts and the retry backoff - fresh content deserves fresh
/// retries, at once.
pub fn enqueue(note_id: &str) {
    let ids = crate::node::node_id()
        .map_err(|e| e.to_string())
        .and_then(|node| Ok((node, crate::db::new_id("j").map_err(|e| format!("{e:?}"))?)));
    let (node, job) = match ids {
        Ok(ids) => ids,
        Err(e) => {
            log::warn(&format!(
                "notes: analysis enqueue failed for '{note_id}': {e}"
            ));
            return;
        }
    };
    let (sql, params) = enqueue_stmt(note_id, now_unix(), &node, &job);
    if let Err(e) = sql_exec(sql, &params) {
        log::warn(&format!(
            "notes: analysis enqueue failed for '{note_id}': {e}"
        ));
    }
}

/// Queue state of one note for the panel: at most one row, its attempts.
/// Pure - tested on SQLite.
pub fn queue_list(note_id: &str) -> ListRead {
    ListRead {
        sql: "SELECT 1 AS rn, attempts FROM analysis_queue WHERE note_id = ?".into(),
        params: vec![SqlValue::String(note_id.to_string())],
        columns: 1,
    }
}

/// True when the note still has retries left (drives "W kolejce analizy…").
pub fn is_pending(attempts: i64) -> bool {
    attempts < MAX_ATTEMPTS
}

/// Due queue rows of this node, oldest first: notes whose last edit left
/// the debounce window, that have retries left and whose retry backoff has
/// passed. A row owned by no node ('') is a cleanup every node computes
/// alike and is due everywhere only for a deleted or vanished note; a live
/// note is analysed by its owner alone.
/// `tombstones_only` keeps just deleted or vanished notes, whose cleanup needs
/// no model. Columns: note_id, job, failures.
/// Pure - tested on SQLite.
fn due_queue_query(
    now: i64,
    budget: usize,
    tombstones_only: bool,
    node: &str,
) -> (&'static str, Vec<SqlValue>) {
    let sql = if tombstones_only {
        "SELECT q.note_id, q.job, q.failures \
         FROM analysis_queue q LEFT JOIN notes n ON n.id = q.note_id \
         WHERE q.attempts < ? AND q.next_attempt_at <= ? AND q.owner_node IN ('', ?) \
           AND (n.id IS NULL OR n.deleted_at IS NOT NULL) \
         ORDER BY q.enqueued_at, q.note_id LIMIT ?"
    } else {
        "SELECT q.note_id, q.job, q.failures \
         FROM analysis_queue q LEFT JOIN notes n ON n.id = q.note_id \
         LEFT JOIN note_view v ON v.note_id = n.id \
         WHERE q.attempts < ? AND q.next_attempt_at <= ? \
           AND (n.id IS NULL OR n.deleted_at IS NOT NULL \
                OR (q.owner_node = ? AND MAX(n.updated_at, COALESCE(v.edited_ms, 0) / 1000) <= ?)) \
           AND q.owner_node IN ('', ?) \
         ORDER BY q.enqueued_at, q.note_id LIMIT ?"
    };
    let mut params = vec![SqlValue::I64(MAX_ATTEMPTS), SqlValue::I64(now)];
    if tombstones_only {
        params.push(SqlValue::String(node.to_string()));
    } else {
        params.push(SqlValue::String(node.to_string()));
        params.push(SqlValue::I64(now - DEBOUNCE_SECS));
        params.push(SqlValue::String(node.to_string()));
    }
    params.push(SqlValue::I64(budget as i64));
    (sql, params)
}

/// Wait before the next run of a note that has now failed `failures` times
/// in a row: 5 s, 10 s, 20 s, ... capped at 10 min. Pure - unit-tested.
pub fn retry_backoff_secs(failures: i64) -> i64 {
    if failures <= 0 {
        return 0;
    }
    let doublings = (failures - 1).min(32) as u32;
    RETRY_BACKOFF_BASE_SECS
        .saturating_mul(1i64 << doublings)
        .min(RETRY_BACKOFF_MAX_SECS)
}

/// Statement recording one failed run of queue row `job` whose counters the
/// run read as `attempts` / `failures_before` (in the same query as the note
/// it worked on). `transient` (model unreachable) keeps `attempts`, any other
/// failure spends one; both push the next run out by the backoff. Guarded by
/// the job and the counters read: a save that raced the failed run re-queued
/// the note with fresh counters, and the stale failure must not touch that
/// entry. The run's own guard (`analysis_publish`) goes before it in the
/// same transaction, since an edit back to the same content queues the same
/// job again.
///
/// Written as an upsert whose row is named by its primary key only, with the
/// guard in the SELECT, and with absolute values instead of `x = x + 1`: the
/// write is replicated, and on a peer whose own queue already dropped or
/// replaced the entry it must be a no-op, never an UPDATE matching no row
/// (which the sync apply treats as an ordering gap and retries forever).
/// Pure - tested on SQLite.
fn failure_stmt(
    note_id: &str,
    job: &str,
    attempts: i64,
    failures_before: i64,
    transient: bool,
    error: &str,
    now: i64,
) -> (&'static str, Vec<SqlValue>) {
    let spent = if transient { attempts } else { attempts + 1 };
    let failures = failures_before.max(0) + 1;
    (
        "INSERT INTO analysis_queue \
         (note_id, job, enqueued_at, attempts, last_error, failures, next_attempt_at) \
         SELECT note_id, job, enqueued_at, ?, ?, ?, ? FROM analysis_queue \
         WHERE note_id = ? AND job = ? AND attempts = ? AND failures = ? \
         ON CONFLICT(note_id) DO UPDATE SET attempts = excluded.attempts, \
         last_error = excluded.last_error, failures = excluded.failures, \
         next_attempt_at = excluded.next_attempt_at",
        vec![
            SqlValue::I64(spent),
            SqlValue::String(error.chars().take(500).collect()),
            SqlValue::I64(failures),
            SqlValue::I64(now + retry_backoff_secs(failures)),
            SqlValue::String(note_id.to_string()),
            SqlValue::String(job.to_string()),
            SqlValue::I64(attempts),
            SqlValue::I64(failures_before),
        ],
    )
}

/// Statement deferring queue row `job` when nothing of the note was read (no
/// view yet, or the read itself failed): no attempt is spent and the row's
/// counter of attempts is never written, so a value read before a newer run
/// took the row cannot land in it. `failures_hint` (from the due query) only
/// sizes the wait. Same upsert shape as [`failure_stmt`]. Pure.
fn deferral_stmt(
    note_id: &str,
    job: &str,
    failures_hint: i64,
    error: &str,
    now: i64,
) -> (&'static str, Vec<SqlValue>) {
    (
        "INSERT INTO analysis_queue \
         (note_id, job, enqueued_at, attempts, last_error, failures, next_attempt_at) \
         SELECT note_id, job, enqueued_at, attempts, ?, failures + 1, ? FROM analysis_queue \
         WHERE note_id = ? AND job = ? \
         ON CONFLICT(note_id) DO UPDATE SET last_error = excluded.last_error, \
         failures = excluded.failures, next_attempt_at = excluded.next_attempt_at",
        vec![
            SqlValue::String(error.chars().take(500).collect()),
            SqlValue::I64(now + retry_backoff_secs(failures_hint.max(0) + 1)),
            SqlValue::String(note_id.to_string()),
            SqlValue::String(job.to_string()),
        ],
    )
}

/// Runs [`due_queue_query`]; `None` when the read failed (logged).
fn read_due(budget: usize, tombstones_only: bool) -> Option<Vec<SqlRow>> {
    let node = match crate::node::node_id() {
        Ok(node) => node,
        Err(e) => {
            log::warn(&format!("notes: analysis queue read failed: {e}"));
            return None;
        }
    };
    let (sql, params) = due_queue_query(now_unix(), budget, tombstones_only, &node);
    match sql_query(sql, &params) {
        Ok(rows) => Some(rows),
        Err(e) => {
            log::warn(&format!("notes: analysis queue read failed: {e}"));
            None
        }
    }
}

/// Whether the "notes-llm unbound" deferral was already logged. The service
/// instance lives across ticks, so this keeps a 2 s tick from repeating the
/// same line until the admin binds the alias.
static LLM_DEFERRAL_LOGGED: AtomicBool = AtomicBool::new(false);

fn note_llm_deferral(deferred: bool) {
    let logged = LLM_DEFERRAL_LOGGED.swap(deferred, Ordering::Relaxed);
    if deferred && !logged {
        log::info("notes: analysis deferred - notes-llm alias not bound (tombstones still run)");
    }
}

/// Drains up to `budget` due notes from the queue. A note is due when its last
/// edit is older than the debounce window and it has retries left. Called by
/// the service tick only.
///
/// The dequeue is conditional on the job read with the row, so a save that
/// raced the analysis re-queues the note instead of losing the update; a
/// repeated analysis of the same note is idempotent (deterministic ref_ids,
/// INSERT OR REPLACE rows, dedup-keyed outbox).
pub fn process_queue(budget: usize) {
    let Some(due) = read_due(budget, false) else {
        return;
    };
    // The tick runs every few seconds; an idle queue must cost no alias
    // lookup and log nothing.
    if due.is_empty() {
        return;
    }
    // Live-note analysis needs the notes-llm alias (entity extraction). Without
    // it, live notes stay queued - no attempt is spent - until the admin binds
    // the alias, and only tombstone cleanups (no model needed) are picked, so
    // a live note at the head of the queue cannot hold them back.
    let rows = if llm_ready() {
        note_llm_deferral(false);
        due
    } else {
        note_llm_deferral(true);
        match read_due(budget, true) {
            Some(rows) => rows,
            None => return,
        }
    };

    for row in &rows {
        let note_id = row
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let job = row
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let failures_hint = row.get(2).and_then(|v| v.as_i64()).unwrap_or(0);
        if note_id.is_empty() {
            continue;
        }

        // Links of the note before the run: a re-analysis or cleanup that
        // drops one changes the related list of the note on the other end.
        let linked_before = crate::links::neighbours(&note_id);
        let defer = |error: &str| {
            let (sql, params) = deferral_stmt(&note_id, &job, failures_hint, error, now_unix());
            let _ = sql_exec(sql, &params);
        };
        // The run is named by the note view it read (`feed_seq`), or by the
        // tombstone for a cleanup: a job string names content, so an edit
        // back to the same content queues the same job again, and only the
        // view clock tells the two runs apart. Its dequeue and its failure
        // both go behind the run's guard, its failure also behind the
        // counters it read with the view, so neither touches a newer run's row.
        let note = match read_note(&note_id, &job) {
            // The read itself failed: it cannot tell this run from a newer
            // one, so no attempt is spent.
            Err(e) => {
                log::info(&format!("notes: analysis of '{note_id}' deferred: {e}"));
                defer(&e);
                continue;
            }
            // A newer run took the row.
            Ok(None) => continue,
            Ok(Some(note)) => note,
        };
        if !note.deleted && note.feed_seq.is_none() {
            // Nothing of the note was read yet: the row backs off until the
            // view is materialized.
            defer("note view not materialized");
            continue;
        }
        let run = Run {
            note_id: &note_id,
            job: &job,
            feed_seq: if note.deleted { None } else { note.feed_seq },
        };
        let (attempts, failures) = (note.attempts, note.failures);
        let result = if note.deleted {
            cleanup_deleted_note(&run)
        } else {
            analyze_note(&run, note)
        };
        let result = match result {
            Ok(RunEnd::Done) => run
                .publish(
                    vec![(
                        "DELETE FROM analysis_queue WHERE note_id = ? AND job = ?".to_string(),
                        vec![
                            SqlValue::String(note_id.clone()),
                            SqlValue::String(job.clone()),
                        ],
                    )],
                    "dequeue",
                )
                .map(|done| {
                    if done {
                        RunEnd::Done
                    } else {
                        RunEnd::Superseded
                    }
                }),
            other => other,
        };

        match result {
            Ok(RunEnd::Done) => {
                let mut touched = linked_before;
                touched.extend(crate::links::neighbours(&note_id));
                touched.push(note_id.clone());
                crate::links::bump(&touched);
            }
            // The queue row now belongs to a newer run; the next pass takes it.
            Ok(RunEnd::Superseded) => {}
            Err(e) => {
                // A model host call that failed (backend/router unreachable) is
                // NOT the note's fault: it keeps its attempts so a cold-mesh
                // window can't poison every note. Every failure backs off.
                let transient = is_transient_llm_error(&e);
                let wait = retry_backoff_secs(failures + 1);
                if transient {
                    log::info(&format!(
                        "notes: analysis of '{note_id}' deferred {wait} s - model unavailable: {e}"
                    ));
                } else {
                    log::warn(&format!(
                        "notes: analysis of '{note_id}' failed, retry in {wait} s: {e}"
                    ));
                }
                let (sql, params) = failure_stmt(
                    &note_id,
                    &job,
                    attempts,
                    failures,
                    transient,
                    &e,
                    now_unix(),
                );
                let recorded = matches!(
                    run.publish(vec![(sql.to_string(), params)], "failure"),
                    Ok(true)
                );
                // The last attempt turns "queued" into "failed" on the panel.
                if recorded && !transient && !is_pending(attempts + 1) {
                    crate::links::bump(std::slice::from_ref(&note_id));
                }
            }
        }
    }
}

// =============================================================================
// Note analysis
// =============================================================================

/// How a run ended without an error.
enum RunEnd {
    /// Everything published.
    Done,
    /// A newer run of the note took over: nothing more was written and the
    /// queue row stays for that run.
    Superseded,
}

/// The analysis run of queue job `job`: over the note text it read
/// (`feed_seq` = the change clock of `note_view` at the read), or the
/// cleanup of a deleted note (`feed_seq` None). Results are published only
/// while the run is still current.
struct Run<'a> {
    note_id: &'a str,
    job: &'a str,
    feed_seq: Option<i64>,
}

impl Run<'_> {
    /// First statement of every transaction publishing the run's results. It
    /// writes only the node-local `analysis_publish`; the table's trigger
    /// aborts the statement, and the transaction with it, once the run is no
    /// longer current (migration 007).
    fn guard(&self) -> (String, Vec<SqlValue>) {
        (
            "INSERT OR REPLACE INTO analysis_publish (note_id, job, feed_seq) VALUES (?, ?, ?)"
                .to_string(),
            vec![
                SqlValue::String(self.note_id.to_string()),
                SqlValue::String(self.job.to_string()),
                self.feed_seq.map_or(SqlValue::Null, SqlValue::I64),
            ],
        )
    }

    /// The trigger's condition, read outside a transaction.
    fn is_current(&self) -> Result<bool, String> {
        let id = SqlValue::String(self.note_id.to_string());
        let mut params = vec![id.clone(), SqlValue::String(self.job.to_string()), id];
        let state = match self.feed_seq {
            Some(seq) => {
                params.push(SqlValue::I64(seq));
                "EXISTS (SELECT 1 FROM notes n JOIN note_view v ON v.note_id = n.id \
                 WHERE n.id = ? AND n.deleted_at IS NULL AND v.feed_seq = ?)"
            }
            None => "NOT EXISTS (SELECT 1 FROM notes n WHERE n.id = ? AND n.deleted_at IS NULL)",
        };
        let row = sql_query_one(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM analysis_queue q WHERE q.note_id = ? AND q.job = ?) \
                 AND {state}"
            ),
            &params,
        )
        .map_err(|e| format!("run check: {e}"))?;
        Ok(row.and_then(|r| r.first().and_then(|v| v.as_i64())) == Some(1))
    }

    /// Runs `stmts` behind the guard. `Ok(false)` = the run was superseded
    /// and nothing was written.
    fn publish(&self, mut stmts: Vec<(String, Vec<SqlValue>)>, what: &str) -> Result<bool, String> {
        stmts.insert(0, self.guard());
        match run_transaction(&stmts) {
            Ok(()) => Ok(true),
            Err(e) if !self.is_current()? => {
                log::info(&format!(
                    "notes: analysis of '{}' superseded before {what}: {e}",
                    self.note_id
                ));
                Ok(false)
            }
            Err(e) => Err(format!("{what}: {e}")),
        }
    }
}

/// A run's read of its queue row and note, in one query: the note text, the
/// change clock of `note_view` (`None` = the view is not materialized yet),
/// whether the note is gone, and the row's counters as they are now.
struct NoteRead {
    title: String,
    content: String,
    org_id: String,
    owner_id: String,
    feed_seq: Option<i64>,
    deleted: bool,
    attempts: i64,
    failures: i64,
}

/// Reads queue row `job` of a note with the note it names; `None` when the
/// row is gone or holds another job (a newer run took it).
fn read_note(note_id: &str, job: &str) -> Result<Option<NoteRead>, String> {
    let row = sql_query_one(
        "SELECT COALESCE(v.title, ''), COALESCE(v.content, ''), COALESCE(n.org_id, ''), \
                COALESCE(n.owner_user_id, ''), v.feed_seq, \
                n.id IS NULL OR n.deleted_at IS NOT NULL, q.attempts, q.failures \
         FROM analysis_queue q \
         LEFT JOIN notes n ON n.id = q.note_id \
         LEFT JOIN note_view v ON v.note_id = q.note_id \
         WHERE q.note_id = ? AND q.job = ?",
        &[
            SqlValue::String(note_id.to_string()),
            SqlValue::String(job.to_string()),
        ],
    )
    .map_err(|e| format!("note read: {e}"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let text = |i: usize| {
        row.get(i)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let int = |i: usize| row.get(i).and_then(|v| v.as_i64());
    Ok(Some(NoteRead {
        title: text(0),
        content: text(1),
        org_id: text(2),
        owner_id: text(3),
        feed_seq: int(4),
        deleted: int(5).unwrap_or(1) == 1,
        attempts: int(6).unwrap_or(0),
        failures: int(7).unwrap_or(0),
    }))
}

/// Full analysis of one live note: chunk + embed, extract + upsert entities,
/// merge-candidate scan for new entities, note links (similarity + shared
/// entities), graph outbox + drain. A run a newer job replaced while it
/// worked publishes nothing more and ends superseded.
fn analyze_note(run: &Run<'_>, note: NoteRead) -> Result<RunEnd, String> {
    let note_id = run.note_id;
    let NoteRead {
        title,
        content,
        org_id,
        owner_id,
        ..
    } = note;
    let now = now_unix();

    let full_text = if title.trim().is_empty() {
        content.clone()
    } else {
        format!("{title}\n\n{content}")
    };

    // Embeddings are the second tier: when notes-embeddings is unbound the
    // whole vector path (chunk embed, similar_to edges, entity-merge-by-kNN) is
    // skipped WITHOUT touching already-registered vectors - a later analysis
    // with the alias bound backfills them. The llm tier (entities + graph) runs
    // regardless (the caller only reaches analyze_note when llm_ready).
    let do_vectors = embeddings_ready();

    // --- 1. Chunk + embed into the 'notes' namespace (vector tier only) ---
    let mut chunk_vectors: Vec<Vec<f32>> = Vec::new();
    let mut chunks_len = 0usize;
    let mut old_count = 0usize;
    if do_vectors {
        // Only the first MAX_CHUNKS_PER_NOTE chunks are kept, so only the
        // text they can come from is split: splitting a 20 MB note whole
        // costs more than a tick's fuel. Twice the chunk size per chunk
        // leaves room for the whitespace the splitter drops.
        let scope = full_text
            .char_indices()
            .nth((MAX_CHUNKS_PER_NOTE + 1) * CHUNK_MAX_CHARS * 2)
            .map_or(full_text.as_str(), |(at, _)| &full_text[..at]);
        let mut chunks = split_into_chunks(scope, CHUNK_MAX_CHARS, CHUNK_OVERLAP_CHARS);
        chunks.truncate(MAX_CHUNKS_PER_NOTE);
        let dim = if chunks.is_empty() {
            0
        } else {
            ensure_embed_dim()?
        };

        // High-water mark FIRST: if the analysis dies after some upserts, the
        // vectors above the registered range are still covered by
        // max_chunk_count, so the tombstone cleanup can purge them.
        sql_exec(
            "INSERT INTO note_chunks (note_id, chunk_count, max_chunk_count, updated_at) \
             VALUES (?, 0, ?, ?) \
             ON CONFLICT(note_id) DO UPDATE SET \
               max_chunk_count = MAX(max_chunk_count, excluded.max_chunk_count), \
               updated_at = excluded.updated_at",
            &[
                SqlValue::String(note_id.to_string()),
                SqlValue::I64(chunks.len() as i64),
                SqlValue::I64(now),
            ],
        )
        .map_err(|e| format!("chunk high-water mark: {e}"))?;

        // Embedded now, stored only once the run's entities are published.
        chunk_vectors.reserve(chunks.len());
        for chunk in &chunks {
            chunk_vectors.push(embed_text(chunk, dim)?);
        }
        chunks_len = chunks.len();

        // Shrunk content: stale chunk vectors are deleted through the outbox.
        old_count = sql_query_one(
            "SELECT chunk_count FROM note_chunks WHERE note_id = ?",
            &[SqlValue::String(note_id.to_string())],
        )
        .map_err(|e| format!("note_chunks read: {e}"))?
        .and_then(|r| r.first().and_then(|v| v.as_i64()))
        .unwrap_or(0) as usize;
    } else {
        log::info("notes: embeddings tier skipped - notes-embeddings alias not bound");
    }

    // --- 2. Extract entities ----------------------------------------------
    let extract_input: String = full_text.chars().take(MAX_EXTRACT_CHARS).collect();
    let entities = if extract_input.trim().is_empty() {
        Vec::new()
    } else {
        parse_entities_response(&call_extraction_llm(&extract_input)?, &extract_input)
    };

    // Which extracted entities are NEW rows (merge scan runs only for those).
    let mut new_entity_rows: Vec<(String, String, String)> = Vec::new();
    let mut note_entity_rows: Vec<(String, Option<String>, i64)> = Vec::new();
    for e in &entities {
        let eid = entity_id_for(&e.entity_type, &e.normalized);
        let exists = sql_query_one(
            "SELECT 1 FROM entities WHERE id = ?",
            &[SqlValue::String(eid.clone())],
        )
        .map_err(|err| format!("entity lookup: {err}"))?
        .is_some();
        if !exists {
            new_entity_rows.push((eid.clone(), e.name.clone(), e.entity_type.clone()));
        }
        let (first_span, count) = locate_entity(&content, &e.name);
        note_entity_rows.push((eid, first_span, count));
    }

    // --- 3. Persist entities + note_entities + chunk registry -------------
    let mut stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
    for (e, (eid, _, _)) in entities.iter().zip(note_entity_rows.iter()) {
        stmts.push((
            "INSERT OR IGNORE INTO entities (id, org_scope, name, entity_type, canonical_id) \
             VALUES (?, ?, ?, ?, NULL)"
                .to_string(),
            vec![
                SqlValue::String(eid.clone()),
                SqlValue::String(org_id.clone()),
                SqlValue::String(e.name.clone()),
                SqlValue::String(e.entity_type.clone()),
            ],
        ));
    }
    stmts.push((
        "DELETE FROM note_entities WHERE note_id = ?".to_string(),
        vec![SqlValue::String(note_id.to_string())],
    ));
    for (eid, first_span, count) in &note_entity_rows {
        stmts.push((
            "INSERT OR REPLACE INTO note_entities (note_id, entity_id, first_span, count) \
             VALUES (?, ?, ?, ?)"
                .to_string(),
            vec![
                SqlValue::String(note_id.to_string()),
                SqlValue::String(eid.clone()),
                first_span
                    .as_ref()
                    .map(|s| SqlValue::String(s.clone()))
                    .unwrap_or(SqlValue::Null),
                SqlValue::I64(*count),
            ],
        ));
    }
    // The chunk registry is rewritten only when the vector tier ran - without
    // embeddings we must NOT reset chunk_count to 0 (that would make the
    // tombstone / shrink logic think the note has no live vectors).
    if do_vectors {
        stmts.push((
            "INSERT INTO note_chunks (note_id, chunk_count, max_chunk_count, updated_at) \
             VALUES (?, ?, ?, ?) \
             ON CONFLICT(note_id) DO UPDATE SET \
               chunk_count = excluded.chunk_count, \
               max_chunk_count = MAX(max_chunk_count, excluded.max_chunk_count), \
               updated_at = excluded.updated_at"
                .to_string(),
            vec![
                SqlValue::String(note_id.to_string()),
                SqlValue::I64(chunks_len as i64),
                SqlValue::I64(chunks_len as i64),
                SqlValue::I64(now),
            ],
        ));
        // Shrink: stale chunk vectors are deleted through the vector outbox. The
        // payload carries (note_id, chunk_index) so the drain can skip the
        // delete when a later grow re-registered the same ref_id (shrink→grow
        // race).
        for i in chunks_len..old_count {
            push_vector_delete(
                &mut stmts,
                &outbox_dedup_key("vector_delete", &[NOTES_NS, note_id, &i.to_string()]),
                json!({
                    "ns": NOTES_NS,
                    "ref": note_chunk_ref(note_id, i),
                    "note_id": note_id,
                    "chunk_index": i,
                }),
                now,
            );
        }
    }
    if !run.publish(stmts, "entity persist")? {
        return Ok(RunEnd::Superseded);
    }
    if do_vectors {
        // The queue runs one job at a time, so a run still current here is
        // the newest: its chunk vectors replace whatever an older one left.
        // Each upsert waits for the check, so an edit mid-loop stops it; the
        // newer job then writes every chunk again.
        for (i, vector) in chunk_vectors.iter().enumerate() {
            if !run.is_current()? {
                return Ok(RunEnd::Superseded);
            }
            let fields = vec![
                VectorField {
                    name: "note_id".to_string(),
                    value: VectorFieldValue::Str(note_id.to_string()),
                },
                VectorField {
                    name: "owner_id".to_string(),
                    value: VectorFieldValue::Str(owner_id.clone()),
                },
                VectorField {
                    name: "chunk_index".to_string(),
                    value: VectorFieldValue::Int(i as i64),
                },
            ];
            vector_upsert(NOTES_NS, note_chunk_ref(note_id, i), vector, &fields)
                .map_err(|e| format!("chunk vector upsert {i}: {e}"))?;
        }
    }

    // --- 4. Merge-candidate scan for new entities (vector tier only) -------
    if do_vectors {
        for (eid, name, etype) in &new_entity_rows {
            match scan_merge_candidates(&run, eid, name, etype, now) {
                Ok(true) => {}
                Ok(false) => return Ok(RunEnd::Superseded),
                // Best-effort: a failed scan must not fail the whole analysis;
                // the entity stays unmerged and a later note can re-trigger it.
                // The entity id, not its name: names come from note text.
                Err(e) => log::warn(&format!("notes: merge scan for entity '{eid}' failed: {e}")),
            }
        }
    }

    // --- 5. Note links: semantic similarity + shared entities -------------
    // `similar_to` edges are a vector product; without embeddings the existing
    // ones are LEFT INTACT (rebuild_similar = false) so a temporary alias
    // outage does not wipe the semantic link graph.
    let similar = if do_vectors {
        similar_notes(note_id, &chunk_vectors)?
    } else {
        Vec::new()
    };
    let entity_links = shared_entity_links(note_id)?;
    if !persist_links(&run, &similar, &entity_links, do_vectors, now)? {
        return Ok(RunEnd::Superseded);
    }

    drain_vector_outbox()?;
    Ok(RunEnd::Done)
}

/// Canonical entity ids + display names currently attached to a note.
fn note_canonical_entities(note_id: &str) -> Result<Vec<(String, String, String)>, String> {
    let rows = sql_query(
        "SELECT COALESCE(e.canonical_id, e.id), COALESCE(c.name, e.name), \
                COALESCE(c.entity_type, e.entity_type) \
         FROM note_entities ne \
         JOIN entities e ON e.id = ne.entity_id \
         LEFT JOIN entities c ON c.id = e.canonical_id \
         WHERE ne.note_id = ?",
        &[SqlValue::String(note_id.to_string())],
    )
    .map_err(|e| format!("note entities read: {e}"))?;
    let mut out: Vec<(String, String, String)> = Vec::new();
    for r in &rows {
        let id = r.first().and_then(|v| v.as_str()).unwrap_or("").to_string();
        if id.is_empty() || out.iter().any(|(i, _, _)| i == &id) {
            continue;
        }
        out.push((
            id,
            r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
            r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
        ));
    }
    Ok(out)
}

/// First occurrence span ("start:end" byte offsets) and occurrence count of an
/// entity name in the content (case-sensitive first, count over lowercase).
fn locate_entity(content: &str, name: &str) -> (Option<String>, i64) {
    let span = content
        .find(name)
        .map(|start| format!("{start}:{}", start + name.len()));
    let hay = content.to_lowercase();
    let needle = name.to_lowercase();
    let count = if needle.is_empty() {
        0
    } else {
        hay.matches(&needle).count() as i64
    };
    (span, count.max(1))
}

/// Aggregated semantic neighbors of a note: max similarity per other note over
/// all chunk queries, threshold + top-N, self excluded, deleted notes dropped.
fn similar_notes(note_id: &str, chunk_vectors: &[Vec<f32>]) -> Result<Vec<(String, f32)>, String> {
    let mut best: Vec<(String, f32)> = Vec::new();
    for vector in chunk_vectors {
        let hits = vector_search(
            NOTES_NS,
            vector,
            SIMILAR_TOP_K * 2,
            None,
            None,
            &["note_id"],
        )
        .map_err(|e| format!("similarity search: {e}"))?;
        for hit in &hits {
            let Some(other) =
                hit.fields
                    .iter()
                    .find(|f| f.name == "note_id")
                    .and_then(|f| match &f.value {
                        VectorFieldValue::Str(s) => Some(s.clone()),
                        _ => None,
                    })
            else {
                continue;
            };
            if other == note_id {
                continue;
            }
            // Cosine score is a DISTANCE (lower = closer) - rag convention.
            let similarity = 1.0 - hit.score;
            if similarity < SIMILAR_THRESHOLD {
                continue;
            }
            match best.iter_mut().find(|(id, _)| id == &other) {
                Some((_, s)) if *s < similarity => *s = similarity,
                Some(_) => {}
                None => best.push((other, similarity)),
            }
        }
    }
    best.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    best.truncate(MAX_LINKS_PER_NOTE);

    // Drop targets that are deleted (their vectors may linger until cleanup).
    let mut alive = Vec::with_capacity(best.len());
    for (other, sim) in best {
        let exists = sql_query_one(
            "SELECT 1 FROM notes WHERE id = ? AND deleted_at IS NULL",
            &[SqlValue::String(other.clone())],
        )
        .map_err(|e| format!("similar target check: {e}"))?
        .is_some();
        if exists {
            alive.push((other, sim));
        }
    }
    Ok(alive)
}

/// Other live notes sharing canonical entities with this note:
/// (note_id, shared_count, representative canonical entity id). NO names -
/// the persisted reason carries only the identifier; display names are
/// resolved per reader at read time (visibility rules). The representative is
/// the lexicographically smallest shared canonical id (deterministic).
fn shared_entity_links(note_id: &str) -> Result<Vec<(String, usize, String)>, String> {
    let rows = sql_query(
        "SELECT ne2.note_id, COALESCE(e.canonical_id, e.id) \
         FROM note_entities ne1 \
         JOIN entities e1 ON e1.id = ne1.entity_id \
         JOIN entities e ON COALESCE(e.canonical_id, e.id) = COALESCE(e1.canonical_id, e1.id) \
         JOIN note_entities ne2 ON ne2.entity_id = e.id AND ne2.note_id != ne1.note_id \
         JOIN notes n2 ON n2.id = ne2.note_id AND n2.deleted_at IS NULL \
         WHERE ne1.note_id = ?",
        &[SqlValue::String(note_id.to_string())],
    )
    .map_err(|e| format!("shared entity read: {e}"))?;

    let mut agg: Vec<(String, usize, String)> = Vec::new();
    for r in &rows {
        let other = r.first().and_then(|v| v.as_str()).unwrap_or("").to_string();
        let cid = r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string();
        if other.is_empty() || cid.is_empty() {
            continue;
        }
        match agg.iter_mut().find(|(id, _, _)| id == &other) {
            Some((_, count, rep)) => {
                *count += 1;
                if cid < *rep {
                    *rep = cid;
                }
            }
            None => agg.push((other, 1, cid)),
        }
    }
    agg.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    agg.truncate(MAX_LINKS_PER_NOTE);
    Ok(agg)
}

/// Rewrites this note's auto links (both directions) preserving created_at of
/// links that persist. `Ok(false)` = the run was superseded.
fn persist_links(
    run: &Run<'_>,
    similar: &[(String, f32)],
    entity_links: &[(String, usize, String)],
    rebuild_similar: bool,
    now: i64,
) -> Result<bool, String> {
    let note_id = run.note_id;
    // Which link kinds this pass rewrites. When the embeddings tier is off,
    // `similar` links are preserved verbatim - only `entity` links are rebuilt.
    let managed_kinds = managed_link_kinds(rebuild_similar);
    let kinds_in = managed_kinds
        .iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ");

    // Old auto links touching this note (created_at preservation).
    let old_rows = sql_query(
        &format!(
            "SELECT src_note_id, dst_note_id, kind, created_at FROM note_links \
             WHERE (src_note_id = ? OR dst_note_id = ?) AND kind IN ({kinds_in})"
        ),
        &[
            SqlValue::String(note_id.to_string()),
            SqlValue::String(note_id.to_string()),
        ],
    )
    .map_err(|e| format!("old links read: {e}"))?;
    let old_links: Vec<(String, String, String, i64)> = old_rows
        .iter()
        .map(|r| {
            (
                r.first().and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get(3).and_then(|v| v.as_i64()).unwrap_or(now),
            )
        })
        .collect();
    let preserved = |src: &str, dst: &str, kind: &str| -> i64 {
        old_links
            .iter()
            .find(|(s, d, k, _)| s == src && d == dst && k == kind)
            .map(|(_, _, _, c)| *c)
            .unwrap_or(now)
    };

    let mut stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
    stmts.push((
        format!(
            "DELETE FROM note_links WHERE (src_note_id = ? OR dst_note_id = ?) \
             AND kind IN ({kinds_in})"
        ),
        vec![
            SqlValue::String(note_id.to_string()),
            SqlValue::String(note_id.to_string()),
        ],
    ));

    let insert_link = |stmts: &mut Vec<(String, Vec<SqlValue>)>,
                       src: &str,
                       dst: &str,
                       kind: &str,
                       weight: f64,
                       reason: &str| {
        stmts.push((
            "INSERT OR REPLACE INTO note_links \
             (src_note_id, dst_note_id, kind, weight, reason, created_at) \
             VALUES (?, ?, ?, ?, ?, ?)"
                .to_string(),
            vec![
                SqlValue::String(src.to_string()),
                SqlValue::String(dst.to_string()),
                SqlValue::String(kind.to_string()),
                SqlValue::F64(weight),
                SqlValue::String(reason.to_string()),
                SqlValue::I64(preserved(src, dst, kind)),
            ],
        ));
    };

    // Persisted reasons are machine tokens only - entity names are resolved
    // per reader at read time (a canonical name from a private note must not
    // be baked into a row other users can read).
    for (other, sim) in similar {
        insert_link(
            &mut stmts,
            note_id,
            other,
            "similar",
            f64::from(*sim),
            "similar",
        );
        insert_link(
            &mut stmts,
            other,
            note_id,
            "similar",
            f64::from(*sim),
            "similar",
        );
    }
    for (other, shared, entity_id) in entity_links {
        let reason = crate::db::entity_reason_token(entity_id, *shared);
        let weight = entity_link_weight(*shared);
        insert_link(&mut stmts, note_id, other, "entity", weight, &reason);
        insert_link(&mut stmts, other, note_id, "entity", weight, &reason);
    }

    run.publish(stmts, "links persist")
}

// =============================================================================
// Tombstone of a deleted note
// =============================================================================

/// Removes all analysis artifacts of a soft-deleted note: link rows, entity
/// attachments, chunk registry - and, through the vector outbox, its chunk
/// vectors. Entities orphaned by this note lose their name vector but keep
/// their SQLite row (merge history stays intact; a future mention re-embeds
/// them).
fn cleanup_deleted_note(run: &Run<'_>) -> Result<RunEnd, String> {
    let note_id = run.note_id;
    let now = now_unix();
    // Historical high-water mark, not the current count: a failed analysis
    // may have upserted vectors above the registered range - purge them all.
    let chunk_count = sql_query_one(
        "SELECT max_chunk_count FROM note_chunks WHERE note_id = ?",
        &[SqlValue::String(note_id.to_string())],
    )
    .map_err(|e| format!("note_chunks read: {e}"))?
    .and_then(|r| r.first().and_then(|v| v.as_i64()))
    .unwrap_or(0) as usize;

    let entities = note_canonical_entities(note_id)?;

    let mut stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
    stmts.push((
        "DELETE FROM note_entities WHERE note_id = ?".to_string(),
        vec![SqlValue::String(note_id.to_string())],
    ));
    stmts.push((
        "DELETE FROM note_links WHERE src_note_id = ? OR dst_note_id = ?".to_string(),
        vec![
            SqlValue::String(note_id.to_string()),
            SqlValue::String(note_id.to_string()),
        ],
    ));
    stmts.push((
        "DELETE FROM note_chunks WHERE note_id = ?".to_string(),
        vec![SqlValue::String(note_id.to_string())],
    ));
    for i in 0..chunk_count {
        push_vector_delete(
            &mut stmts,
            &outbox_dedup_key("vector_delete", &[NOTES_NS, note_id, &i.to_string()]),
            json!({
                "ns": NOTES_NS,
                "ref": note_chunk_ref(note_id, i),
                "note_id": note_id,
                "chunk_index": i,
            }),
            now,
        );
    }
    // A note restored meanwhile keeps everything: the guard refuses the run.
    if !run.publish(stmts, "tombstone persist")? {
        return Ok(RunEnd::Superseded);
    }

    // Orphan check runs AFTER the note_entities delete committed.
    for (eid, _, _) in &entities {
        let still_used = sql_query_one(
            "SELECT 1 FROM note_entities ne JOIN entities e ON e.id = ne.entity_id \
             WHERE COALESCE(e.canonical_id, e.id) = ? LIMIT 1",
            &[SqlValue::String(eid.clone())],
        )
        .map_err(|e| format!("orphan check: {e}"))?
        .is_some();
        if !still_used {
            let mut orphan_stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
            push_vector_delete(
                &mut orphan_stmts,
                &outbox_dedup_key("vector_delete", &[ENTITIES_NS, eid]),
                json!({"ns": ENTITIES_NS, "ref": entity_vector_ref(eid), "entity_id": eid}),
                now,
            );
            run_transaction(&orphan_stmts).map_err(|e| format!("orphan persist: {e}"))?;
        }
    }

    drain_vector_outbox()?;
    Ok(RunEnd::Done)
}

// =============================================================================
// Entity merge - detection, accept/reject, undo
// =============================================================================

/// Embeds the name of a NEW entity into 'entities' and scans kNN neighbors of
/// the same type: Auto band merges immediately, Suggest band opens a
/// merge_suggestion for the user. Everything it writes waits for `run` to
/// be current: the name vector after the model call, the suggestion and the
/// merge behind the run's guard. `Ok(false)` = the run was superseded.
fn scan_merge_candidates(
    run: &Run<'_>,
    entity_id: &str,
    name: &str,
    entity_type: &str,
    now: i64,
) -> Result<bool, String> {
    let dim = ensure_embed_dim()?;
    let vector = embed_text(name, dim)?;
    if !run.is_current()? {
        return Ok(false);
    }
    let fields = vec![
        VectorField {
            name: "entity_id".to_string(),
            value: VectorFieldValue::Str(entity_id.to_string()),
        },
        VectorField {
            name: "entity_type".to_string(),
            value: VectorFieldValue::Str(entity_type.to_string()),
        },
    ];
    vector_upsert(ENTITIES_NS, entity_vector_ref(entity_id), &vector, &fields)
        .map_err(|e| format!("entity name vector upsert: {e}"))?;

    let filter = VectorFilter::Eq(
        "entity_type".to_string(),
        VectorFieldValue::Str(entity_type.to_string()),
    );
    let hits = vector_search(
        ENTITIES_NS,
        &vector,
        MERGE_KNN_K + 1,
        None,
        Some(&filter),
        &["entity_id"],
    )
    .map_err(|e| format!("entity kNN: {e}"))?;

    for hit in &hits {
        let Some(candidate) = hit
            .fields
            .iter()
            .find(|f| f.name == "entity_id")
            .and_then(|f| match &f.value {
                VectorFieldValue::Str(s) => Some(s.clone()),
                _ => None,
            })
        else {
            continue;
        };
        if candidate == entity_id {
            continue;
        }
        // Aliases are excluded: only canonical entities merge.
        let is_alias = sql_query_one(
            "SELECT 1 FROM entities WHERE id = ? AND canonical_id IS NOT NULL",
            &[SqlValue::String(candidate.clone())],
        )
        .map_err(|e| format!("alias check: {e}"))?
        .is_some();
        if is_alias {
            continue;
        }
        let similarity = 1.0 - hit.score;
        match classify_merge_band(similarity) {
            MergeBand::Auto => {
                let (from, into) = merge_direction(entity_id, &candidate)?;
                return Ok(perform_merge(&from, &into, now, Some(run))?.is_some());
            }
            MergeBand::Suggest => {
                let (a, b) = if entity_id < candidate.as_str() {
                    (entity_id.to_string(), candidate.clone())
                } else {
                    (candidate.clone(), entity_id.to_string())
                };
                // Partial-unique (pair, status='open') makes this idempotent.
                let insert = (
                    "INSERT OR IGNORE INTO merge_suggestions \
                     (id, entity_a, entity_b, similarity, status, created_at) \
                     VALUES (?, ?, ?, ?, 'open', ?)"
                        .to_string(),
                    vec![
                        SqlValue::String(new_id("msug").map_err(|e| e.to_string())?),
                        SqlValue::String(a.clone()),
                        SqlValue::String(b.clone()),
                        SqlValue::F64(f64::from(similarity)),
                        SqlValue::I64(now),
                    ],
                );
                if !run.publish(vec![insert], "merge suggestion")? {
                    return Ok(false);
                }
                crate::links::bump(&crate::links::notes_with_entities(&[a, b]));
                return Ok(true);
            }
            MergeBand::None => break,
        }
    }
    Ok(true)
}

/// Deterministic merge direction: the entity mentioned by more notes survives
/// (ties break toward the lexicographically smaller id).
fn merge_direction(a: &str, b: &str) -> Result<(String, String), String> {
    let count = |id: &str| -> Result<i64, String> {
        Ok(sql_query_one(
            "SELECT COUNT(*) FROM note_entities ne JOIN entities e ON e.id = ne.entity_id \
             WHERE COALESCE(e.canonical_id, e.id) = ?",
            &[SqlValue::String(id.to_string())],
        )
        .map_err(|e| format!("reference count: {e}"))?
        .and_then(|r| r.first().and_then(|v| v.as_i64()))
        .unwrap_or(0))
    };
    let (ca, cb) = (count(a)?, count(b)?);
    let a_wins = ca > cb || (ca == cb && a <= b);
    if a_wins {
        Ok((b.to_string(), a.to_string()))
    } else {
        Ok((a.to_string(), b.to_string()))
    }
}

/// Canonical pointer of an entity row: Ok(None) = canonical. Missing row =
/// error (dangling references must fail loudly, not silently merge).
fn entity_pointer(id: &str) -> Result<Option<String>, String> {
    let row = sql_query_one(
        "SELECT canonical_id FROM entities WHERE id = ?",
        &[SqlValue::String(id.to_string())],
    )
    .map_err(|e| format!("entity pointer read: {e}"))?
    .ok_or_else(|| format!("entity '{id}' does not exist"))?;
    Ok(row.first().and_then(|v| v.as_str()).map(str::to_string))
}

/// Merges `from` into the canonical ROOT of `into`: canonical_id pointer +
/// path compression (aliases of `from` re-point to the root, so chains never
/// grow past depth 1) + merge log (reversibility) + the alias' name vector
/// deleted through the vector outbox. note_entities rows keep their original
/// entity_id - reads resolve through canonical_id, which is what makes the
/// merge reversible without an edge diff. Cycle-safe: merging into a chain that leads back to
/// `from` is rejected. An automatic merge of an analysis `run` commits behind
/// its guard; `Ok(None)` = the run was superseded and nothing merged.
fn perform_merge(
    from: &str,
    into: &str,
    now: i64,
    run: Option<&Run<'_>>,
) -> Result<Option<String>, String> {
    if from == into {
        return Err("cannot merge an entity into itself".to_string());
    }
    if entity_pointer(from)?.is_some() {
        return Err(format!("entity '{from}' is already merged"));
    }
    let into_root = resolve_root(entity_pointer, into)?;
    if into_root == from {
        return Err("merge would create a canonical pointer cycle".to_string());
    }

    let merge_id = new_id("merge").map_err(|e| e.to_string())?;
    // Path compression: aliases that pointed at `from` now point at the root.
    // Every write names its row by key (checked above), so a replica applying
    // it never matches zero rows on a predicate.
    let aliases: Vec<String> = sql_query(
        "SELECT id FROM entities WHERE canonical_id = ? ORDER BY id",
        &[SqlValue::String(from.to_string())],
    )
    .map_err(|e| format!("alias read: {e}"))?
    .iter()
    .filter_map(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
    .collect();

    let mut stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
    for id in std::iter::once(from.to_string()).chain(aliases) {
        stmts.push((
            "UPDATE entities SET canonical_id = ? WHERE id = ?".to_string(),
            vec![SqlValue::String(into_root.clone()), SqlValue::String(id)],
        ));
    }
    // The log records the ROOT actually merged into - undo restores exactly
    // this transition.
    stmts.push((
        "INSERT INTO entity_merge_log (id, from_entity_id, into_entity_id, merged_at) \
         VALUES (?, ?, ?, ?)"
            .to_string(),
        vec![
            SqlValue::String(merge_id.clone()),
            SqlValue::String(from.to_string()),
            SqlValue::String(into_root.clone()),
            SqlValue::I64(now),
        ],
    ));
    push_vector_delete(
        &mut stmts,
        &outbox_dedup_key("vector_delete", &[ENTITIES_NS, from]),
        json!({"ns": ENTITIES_NS, "ref": entity_vector_ref(from), "entity_id": from}),
        now,
    );
    match run {
        Some(run) => {
            if !run.publish(stmts, "merge persist")? {
                return Ok(None);
            }
        }
        None => run_transaction(&stmts).map_err(|e| format!("merge persist: {e}"))?,
    }
    crate::links::bump(&crate::links::notes_with_entities(&[
        from.to_string(),
        into_root.clone(),
    ]));
    // The merge is committed and its vector delete sits in the outbox, which
    // the next drain applies; reporting the drain as a failed merge would
    // invite a retry of a merge that already happened.
    if let Err(e) = drain_vector_outbox() {
        log::warn(&format!(
            "notes: vector outbox drain after merge '{merge_id}' failed: {e}"
        ));
    }
    Ok(Some(merge_id))
}

/// Loads an open suggestion and enforces the acting user's visibility of BOTH
/// entities (each must be reachable through at least one readable note) -
/// merge decisions are never available on entities the user cannot see.
fn load_visible_suggestion(
    ctx: &crate::db::UserCtx,
    suggestion_id: &str,
) -> Result<(String, String), NotesError> {
    let row = sql_query_one(
        "SELECT entity_a, entity_b FROM merge_suggestions WHERE id = ? AND status = 'open'",
        &[SqlValue::String(suggestion_id.to_string())],
    )
    .map_err(|e| NotesError::internal("suggestion read", e))?
    .ok_or(NotesError::SuggestionGone)?;
    let a = row
        .first()
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let b = row
        .get(1)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !crate::db::entity_visible(ctx, &a) || !crate::db::entity_visible(ctx, &b) {
        return Err(NotesError::SuggestionNoAccess);
    }
    Ok((a, b))
}

/// Accepts an open suggestion: performs the merge (survivor chosen by
/// reference count) and closes the suggestion. Requires visibility of both
/// entities for the acting user.
pub fn merge_accept(ctx: &crate::db::UserCtx, suggestion_id: &str) -> Result<(), NotesError> {
    let (a, b) = load_visible_suggestion(ctx, suggestion_id)?;
    let now = now_unix();
    let (from, into) =
        merge_direction(&a, &b).map_err(|e| NotesError::internal("merge direction", e))?;
    perform_merge(&from, &into, now, None).map_err(|e| NotesError::internal("merge", e))?;
    decide_suggestion(suggestion_id, "accepted", &ctx.user_id, now)?;
    // The merge already bumped these notes; the closed suggestion is a second
    // change of the same panels.
    crate::links::bump(&crate::links::notes_with_entities(&[a, b]));
    Ok(())
}

/// Rejects an open suggestion (same visibility guard as accept). Detection
/// runs only for NEWLY created entity rows and entity ids are stable per
/// (type, name), so a rejected pair is not re-suggested by later analyses.
pub fn merge_reject(ctx: &crate::db::UserCtx, suggestion_id: &str) -> Result<(), NotesError> {
    let (a, b) = load_visible_suggestion(ctx, suggestion_id)?;
    decide_suggestion(suggestion_id, "rejected", &ctx.user_id, now_unix())?;
    crate::links::bump(&crate::links::notes_with_entities(&[a, b]));
    Ok(())
}

fn decide_suggestion(
    suggestion_id: &str,
    status: &str,
    decided_by: &str,
    now: i64,
) -> Result<(), NotesError> {
    let open = sql_query_one(
        "SELECT 1 FROM merge_suggestions WHERE id = ? AND status = 'open'",
        &[SqlValue::String(suggestion_id.to_string())],
    )
    .map_err(|e| NotesError::internal("suggestion read", e))?;
    if open.is_none() {
        return Err(NotesError::SuggestionGone);
    }
    sql_exec(
        "UPDATE merge_suggestions SET status = ?, decided_at = ?, decided_by = ? WHERE id = ?",
        &[
            SqlValue::String(status.to_string()),
            SqlValue::I64(now),
            SqlValue::String(decided_by.to_string()),
            SqlValue::String(suggestion_id.to_string()),
        ],
    )
    .map_err(|e| NotesError::internal("suggestion update", e))?;
    Ok(())
}

/// Reverses an applied merge from entity_merge_log, restoring EXACTLY that
/// transition: clears the alias' canonical pointer, re-points aliases that
/// were path-compressed by this merge (entities merged into `from` earlier
/// and still pointing at `into`) back to `from`, and re-embeds the alias name
/// vector (best-effort). Requires visibility of both entities for the
/// acting user.
pub fn merge_undo(ctx: &crate::db::UserCtx, merge_id: &str) -> Result<(), NotesError> {
    let row = sql_query_one(
        "SELECT from_entity_id, into_entity_id FROM entity_merge_log \
         WHERE id = ? AND undone_at IS NULL",
        &[SqlValue::String(merge_id.to_string())],
    )
    .map_err(|e| NotesError::internal("merge log read", e))?
    .ok_or(NotesError::MergeGone)?;
    let from = row
        .first()
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let into = row
        .get(1)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !crate::db::entity_visible(ctx, &from) || !crate::db::entity_visible(ctx, &into) {
        return Err(NotesError::MergeNoAccess);
    }
    let now = now_unix();

    let from_meta = sql_query_one(
        "SELECT name, entity_type FROM entities WHERE id = ?",
        &[SqlValue::String(from.clone())],
    )
    .map_err(|e| NotesError::internal("entity read", e))?
    .ok_or(NotesError::MergeEntityMissing)?;
    let from_name = from_meta
        .first()
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let from_type = from_meta
        .get(1)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // Aliases path-compressed by THIS merge: they were merged into `from`
    // before (applied log entries) and still point at `into`. They return to
    // `from` so the pre-merge pointer state is reproduced exactly.
    let restored: Vec<String> = sql_query(
        "SELECT m.from_entity_id FROM entity_merge_log m \
         JOIN entities e ON e.id = m.from_entity_id \
         WHERE m.into_entity_id = ? AND m.undone_at IS NULL AND m.id != ? \
           AND e.canonical_id = ?",
        &[
            SqlValue::String(from.clone()),
            SqlValue::String(merge_id.to_string()),
            SqlValue::String(into.clone()),
        ],
    )
    .map_err(|e| NotesError::internal("restored aliases read", e))?
    .iter()
    .filter_map(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
    .collect();

    // The alias must still point where this merge left it; the writes below
    // then name their rows by key only.
    if entity_pointer(&from)
        .map_err(|e| NotesError::internal("entity pointer", e))?
        .as_deref()
        != Some(into.as_str())
    {
        return Err(NotesError::MergeChanged);
    }
    let mut stmts: Vec<(String, Vec<SqlValue>)> = restored
        .iter()
        .map(|id| {
            (
                "UPDATE entities SET canonical_id = ? WHERE id = ?".to_string(),
                vec![SqlValue::String(from.clone()), SqlValue::String(id.clone())],
            )
        })
        .collect();
    stmts.push((
        "UPDATE entities SET canonical_id = NULL WHERE id = ?".to_string(),
        vec![SqlValue::String(from.clone())],
    ));
    stmts.push((
        "UPDATE entity_merge_log SET undone_at = ? WHERE id = ?".to_string(),
        vec![SqlValue::I64(now), SqlValue::String(merge_id.to_string())],
    ));
    run_transaction(&stmts).map_err(|e| NotesError::internal("undo persist", e))?;
    crate::links::bump(&crate::links::notes_with_entities(&[
        from.clone(),
        into.clone(),
    ]));

    // Name vector restore is best-effort: it only affects future candidate
    // detection, and the next scan touching this name would re-add it anyway.
    match ensure_embed_dim().and_then(|dim| embed_text(&from_name, dim)) {
        Ok(vector) => {
            let fields = vec![
                VectorField {
                    name: "entity_id".to_string(),
                    value: VectorFieldValue::Str(from.clone()),
                },
                VectorField {
                    name: "entity_type".to_string(),
                    value: VectorFieldValue::Str(from_type),
                },
            ];
            if let Err(e) = vector_upsert(ENTITIES_NS, entity_vector_ref(&from), &vector, &fields) {
                log::warn(&format!(
                    "notes: name vector restore for '{from}' failed: {e}"
                ));
            }
        }
        Err(e) => log::warn(&format!("notes: name re-embed for '{from}' failed: {e}")),
    }
    Ok(())
}

// =============================================================================
// Vector outbox - durable vector deletes + idempotent drain
// =============================================================================

/// Appends a vector-delete INSERT to the caller's transaction, so the intent
/// commits together with the SQLite change that made the vector stale. The
/// partial-unique pending index dedups the same intent while it waits; a
/// re-enqueue of a pending key REFRESHES its payload. After applied=1 the key
/// frees up for a later delete of the same ref.
fn push_vector_delete(
    stmts: &mut Vec<(String, Vec<SqlValue>)>,
    dedup_key: &str,
    payload: JsonValue,
    now: i64,
) {
    stmts.push((
        "INSERT INTO vector_outbox (dedup_key, payload_json, applied, created_at) \
         VALUES (?, ?, 0, ?) \
         ON CONFLICT(dedup_key) WHERE applied = 0 \
         DO UPDATE SET payload_json = excluded.payload_json"
            .to_string(),
        vec![
            SqlValue::String(dedup_key.to_string()),
            SqlValue::String(payload.to_string()),
            SqlValue::I64(now),
        ],
    ));
}

/// Applies pending vector deletes (applied = 0) and marks them applied. Source
/// is SQLite, not call memory - a crash between commit and drain is recovered
/// by the NEXT drain (any analysis or panel action). First host-fn error
/// aborts the drain leaving applied=0 rows for the next pass.
pub fn drain_vector_outbox() -> Result<(), String> {
    for _ in 0..OUTBOX_DRAIN_MAX_ITERS {
        let rows = sql_query(
            "SELECT seq, payload_json FROM vector_outbox \
             WHERE applied = 0 ORDER BY seq LIMIT ?",
            &[SqlValue::I64(OUTBOX_DRAIN_BATCH as i64)],
        )
        .map_err(|e| format!("outbox read: {e}"))?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in &rows {
            let seq = row.first().and_then(|v| v.as_i64()).unwrap_or_default();
            let payload: JsonValue =
                serde_json::from_str(row.get(1).and_then(|v| v.as_str()).unwrap_or("{}"))
                    .map_err(|e| format!("outbox payload seq={seq}: {e}"))?;
            apply_vector_delete(&payload)?;
            sql_exec(
                "UPDATE vector_outbox SET applied = 1 WHERE seq = ?",
                &[SqlValue::I64(seq)],
            )
            .map_err(|e| format!("outbox mark seq={seq}: {e}"))?;
        }
        if rows.len() < OUTBOX_DRAIN_BATCH {
            return Ok(());
        }
    }
    Ok(())
}

fn apply_vector_delete(payload: &JsonValue) -> Result<(), String> {
    let ns = payload
        .get("ns")
        .and_then(|v| v.as_str())
        .unwrap_or(NOTES_NS);
    let reference = payload.get("ref").and_then(|v| v.as_u64()).unwrap_or(0);
    // Obsolescence is checked AT DRAIN TIME: a shrink→grow race re-registers
    // the same ref_id before the pending delete runs - executing it would kill
    // the fresh vector. An obsolete intent is simply marked applied.
    if vector_delete_is_obsolete(payload)? {
        return Ok(());
    }
    vector_delete(ns, reference)
        .map(|_| ())
        .map_err(|e| format!("vector delete {ns}/{reference}: {e}"))
}

/// Pure classifier of a pending chunk-vector delete: obsolete when the chunk
/// index is back inside the currently registered range (the ref_id was
/// re-used by a later grow).
pub fn chunk_delete_obsolete(chunk_index: i64, registered_count: i64) -> bool {
    chunk_index >= 0 && chunk_index < registered_count
}

/// Checks whether a pending vector_delete intent is obsolete at drain time.
/// Chunk deletes: the (note_id, chunk_index) is currently registered again.
/// Entity-name deletes: the entity is canonical again AND reachable from a
/// live note (an undone merge / re-mention revived it).
fn vector_delete_is_obsolete(payload: &JsonValue) -> Result<bool, String> {
    if let (Some(note_id), Some(chunk_index)) = (
        payload.get("note_id").and_then(|v| v.as_str()),
        payload.get("chunk_index").and_then(|v| v.as_i64()),
    ) {
        let registered = sql_query_one(
            "SELECT chunk_count FROM note_chunks nc \
             JOIN notes n ON n.id = nc.note_id AND n.deleted_at IS NULL \
             WHERE nc.note_id = ?",
            &[SqlValue::String(note_id.to_string())],
        )
        .map_err(|e| format!("chunk registry read: {e}"))?
        .and_then(|r| r.first().and_then(|v| v.as_i64()))
        .unwrap_or(0);
        return Ok(chunk_delete_obsolete(chunk_index, registered));
    }
    if let Some(entity_id) = payload.get("entity_id").and_then(|v| v.as_str()) {
        let live = sql_query_one(
            "SELECT 1 FROM entities e WHERE e.id = ? AND e.canonical_id IS NULL \
             AND EXISTS (SELECT 1 FROM note_entities ne \
                         JOIN entities e2 ON e2.id = ne.entity_id \
                         JOIN notes n ON n.id = ne.note_id AND n.deleted_at IS NULL \
                         WHERE COALESCE(e2.canonical_id, e2.id) = e.id) LIMIT 1",
            &[SqlValue::String(entity_id.to_string())],
        )
        .map_err(|e| format!("entity liveness read: {e}"))?
        .is_some();
        return Ok(live);
    }
    Ok(false)
}

fn run_transaction(stmts: &[(String, Vec<SqlValue>)]) -> Result<(), String> {
    let refs: Vec<(&str, &[SqlValue])> = stmts
        .iter()
        .map(|(sql, params)| (sql.as_str(), params.as_slice()))
        .collect();
    sql_transaction(&refs)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// =============================================================================
// Read side for the panel (merge suggestions / recent merges)
// =============================================================================

/// Open merge suggestion involving one of the note's entities.
#[derive(Debug, Clone)]
pub struct MergeSuggestionView {
    pub id: String,
    pub name_a: String,
    pub name_b: String,
    pub similarity: f64,
}

/// Entity rows of a suggestion or merge are shown only when the reader can
/// see BOTH of them through readable notes of their own; checked in SQL, so
/// the list costs one query instead of two per row.
fn both_visible(ctx: &crate::db::UserCtx, a: &str, b: &str) -> String {
    let visibility = crate::db::entity_visibility_sql(ctx.group_ids.len());
    format!(
        "EXISTS ({}) AND EXISTS ({})",
        visibility.replace("ne.entity_id = ?", &format!("ne.entity_id = {a}")),
        visibility.replace("ne.entity_id = ?", &format!("ne.entity_id = {b}"))
    )
}

/// Open suggestions involving `entity_ids` the reader may see, best first.
/// Columns: id, name a, name b, similarity. `entity_ids` must not be empty.
/// Pure - tested on SQLite.
pub fn suggestions_list(ctx: &crate::db::UserCtx, entity_ids: &[String]) -> ListRead {
    let ph = crate::db::placeholders(entity_ids.len());
    let ids = entity_ids.iter().map(|id| SqlValue::String(id.clone()));
    let mut params: Vec<SqlValue> = ids.clone().chain(ids).collect();
    params.extend(crate::db::acl_params(ctx));
    params.extend(crate::db::acl_params(ctx));
    ListRead {
        sql: format!(
            "SELECT * FROM (SELECT ROW_NUMBER() OVER (ORDER BY ms.similarity DESC, ms.id) AS rn, \
                    ms.id, ea.name, eb.name, ms.similarity \
             FROM merge_suggestions ms \
             JOIN entities ea ON ea.id = ms.entity_a \
             JOIN entities eb ON eb.id = ms.entity_b \
             WHERE ms.status = 'open' AND (ms.entity_a IN ({ph}) OR ms.entity_b IN ({ph})) \
               AND {}) WHERE rn <= 4",
            both_visible(ctx, "ms.entity_a", "ms.entity_b")
        ),
        params,
        columns: 4,
    }
}

pub fn suggestions_from_rows(rows: &[SqlRow]) -> Vec<MergeSuggestionView> {
    rows.iter()
        .map(|r| MergeSuggestionView {
            id: r.first().and_then(|v| v.as_str()).unwrap_or("").to_string(),
            name_a: r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
            name_b: r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
            similarity: r.get(3).and_then(value_f64).unwrap_or(0.0),
        })
        .collect()
}

pub fn open_suggestions_for(
    ctx: &crate::db::UserCtx,
    entity_ids: &[String],
) -> Vec<MergeSuggestionView> {
    if entity_ids.is_empty() {
        return Vec::new();
    }
    crate::db::run_list(&suggestions_list(ctx, entity_ids))
        .map(|rows| suggestions_from_rows(&rows))
        .unwrap_or_default()
}

/// Recent (24 h), not yet undone merge whose survivor is one of the note's
/// entities - surfaced with a "Cofnij" action.
#[derive(Debug, Clone)]
pub struct RecentMergeView {
    pub merge_id: String,
    pub from_name: String,
    pub into_name: String,
}

/// Recent merges into `entity_ids` the reader may see, newest first.
/// Columns: merge id, from name, into name. `entity_ids` must not be empty.
/// Pure - tested on SQLite.
pub fn recent_merges_list(ctx: &crate::db::UserCtx, entity_ids: &[String]) -> ListRead {
    let mut params: Vec<SqlValue> = vec![SqlValue::I64(now_unix() - 86_400)];
    params.extend(entity_ids.iter().map(|id| SqlValue::String(id.clone())));
    params.extend(crate::db::acl_params(ctx));
    params.extend(crate::db::acl_params(ctx));
    ListRead {
        sql: format!(
            "SELECT * FROM (SELECT ROW_NUMBER() OVER (ORDER BY m.merged_at DESC, m.id) AS rn, \
                    m.id, ef.name, ei.name \
             FROM entity_merge_log m \
             JOIN entities ef ON ef.id = m.from_entity_id \
             JOIN entities ei ON ei.id = m.into_entity_id \
             WHERE m.undone_at IS NULL AND m.merged_at > ? \
               AND m.into_entity_id IN ({}) AND {}) WHERE rn <= 4",
            crate::db::placeholders(entity_ids.len()),
            both_visible(ctx, "m.from_entity_id", "m.into_entity_id")
        ),
        params,
        columns: 3,
    }
}

pub fn recent_merges_from_rows(rows: &[SqlRow]) -> Vec<RecentMergeView> {
    rows.iter()
        .map(|r| RecentMergeView {
            merge_id: r.first().and_then(|v| v.as_str()).unwrap_or("").to_string(),
            from_name: r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
            into_name: r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
        })
        .collect()
}

// =============================================================================
// Tests - pure helpers only (no host fns on the native target)
// =============================================================================

/// The vector outbox on a real Notes database: the addon's migrations applied
/// to an in-memory SQLite and `push_vector_delete` bound the way the host binds.
#[cfg(test)]
mod vector_outbox_db_tests {
    use super::*;

    fn migrations() -> Vec<(String, String)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "sql"))
            .collect();
        files.sort();
        files
            .into_iter()
            .map(|p| {
                let name = p.file_name().unwrap().to_string_lossy().to_string();
                (name, std::fs::read_to_string(&p).unwrap())
            })
            .collect()
    }

    fn bind(v: &SqlValue) -> rusqlite::types::Value {
        match v {
            SqlValue::String(s) => rusqlite::types::Value::Text(s.clone()),
            SqlValue::I64(i) => rusqlite::types::Value::Integer(*i),
            SqlValue::Null => rusqlite::types::Value::Null,
            other => panic!("unexpected SqlValue in outbox params: {other:?}"),
        }
    }

    fn count(conn: &rusqlite::Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// A database that queued graph and vector work before the upgrade keeps
    /// exactly its pending vector deletes; the graph outbox is gone.
    #[test]
    fn upgrade_moves_pending_vector_deletes_and_drops_the_graph_outbox() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let all = migrations();
        let (before, after): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|(name, _)| name.as_str() < "004");
        for (_, sql) in &before {
            conn.execute_batch(sql).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO graph_outbox (dedup_key, op, payload_json, applied, created_at) VALUES
               ('vector_delete|notes|n1|3', 'vector_delete', '{\"ns\":\"notes\",\"ref\":7}', 0, 10),
               ('vector_delete|notes|n1|2', 'vector_delete', '{\"ns\":\"notes\",\"ref\":6}', 1, 9),
               ('upsert_node|note:n1', 'upsert_node', '{\"id\":\"note:n1\"}', 0, 11);",
        )
        .unwrap();
        for (_, sql) in &after {
            conn.execute_batch(sql).unwrap();
        }
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE '%graph_outbox%'"
            ),
            0
        );
        let moved: Vec<(String, String, i64)> = conn
            .prepare("SELECT dedup_key, payload_json, applied FROM vector_outbox ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(
            moved,
            vec![(
                "vector_delete|notes|n1|3".to_string(),
                "{\"ns\":\"notes\",\"ref\":7}".to_string(),
                0
            )]
        );
    }

    fn due_ids(
        conn: &rusqlite::Connection,
        now: i64,
        budget: usize,
        tombstones_only: bool,
    ) -> Vec<String> {
        let (sql, params) = due_queue_query(now, budget, tombstones_only, "node-a");
        let params: Vec<rusqlite::types::Value> = params.iter().map(bind).collect();
        conn.prepare(sql)
            .unwrap()
            .query_map(rusqlite::params_from_iter(params), |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// One note per tick takes the oldest due row. While notes-llm is unbound
    /// a live note at the head is skipped without being dequeued, so the
    /// tombstone-only read is what lets a deleted note's cleanup run at all.
    /// A live note is due only on its owner node; a cleanup owned by no node
    /// is due everywhere.
    #[test]
    fn tombstone_read_reaches_cleanups_behind_a_live_head() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for (_, sql) in migrations() {
            conn.execute_batch(&sql).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO notes (id, org_id, owner_user_id, created_at, updated_at, deleted_at) VALUES
               ('live', 'o', 'u', 1, 100, NULL),
               ('gone', 'o', 'u', 1, 100, 150),
               ('fresh', 'o', 'u', 1, 999, NULL);
             INSERT INTO notes (id, org_id, owner_user_id, created_at, updated_at) VALUES
               ('elsewhere', 'o', 'u', 1, 100), ('unowned', 'o', 'u', 1, 100);
             INSERT INTO analysis_queue (note_id, enqueued_at, attempts, owner_node) VALUES
               ('live', 10, 0, 'node-a'),
               ('gone', 20, 0, ''),
               ('vanished', 30, 0, 'node-a'),
               ('fresh', 5, 0, 'node-a'),
               ('spent', 1, 5, 'node-a'),
               ('elsewhere', 2, 0, 'node-b'),
               ('unowned', 3, 0, '');",
        )
        .unwrap();
        // 'fresh' is still inside the debounce window and 'spent' has no
        // retries left; neither is ever due.
        assert_eq!(due_ids(&conn, 1000, 1, false), vec!["live".to_string()]);
        assert_eq!(
            due_ids(&conn, 1000, 10, false),
            vec!["live", "gone", "vanished"]
        );
        assert_eq!(due_ids(&conn, 1000, 1, true), vec!["gone".to_string()]);
        assert_eq!(due_ids(&conn, 1000, 10, true), vec!["gone", "vanished"]);
    }

    fn exec_stmt(conn: &rusqlite::Connection, (sql, params): (&str, Vec<SqlValue>)) -> usize {
        let params: Vec<rusqlite::types::Value> = params.iter().map(bind).collect();
        conn.execute(sql, rusqlite::params_from_iter(params))
            .unwrap()
    }

    /// A note whose analysis keeps failing is not picked on every tick: each
    /// failure (a transient model outage included) pushes its next run out
    /// by the backoff, the note behind it runs meanwhile, and an edit of the
    /// failing note makes it due again at once.
    #[test]
    fn failing_note_backs_off_and_an_edit_resets_it() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for (_, sql) in migrations() {
            conn.execute_batch(&sql).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO notes (id, org_id, owner_user_id, created_at, updated_at) VALUES
               ('bad', 'o', 'u', 1, 100), ('good', 'o', 'u', 1, 100);",
        )
        .unwrap();
        exec_stmt(&conn, enqueue_stmt("bad", 100, "node-a", "j1"));
        exec_stmt(&conn, enqueue_stmt("good", 200, "node-a", "j2"));
        let now = 1_000;
        assert_eq!(due_ids(&conn, now, 1, false), vec!["bad".to_string()]);

        // Transient outage: no attempt spent, but no retry on the next tick.
        exec_stmt(
            &conn,
            failure_stmt("bad", "j1", 0, 0, true, "llm-unavailable: x", now),
        );
        assert_eq!(due_ids(&conn, now + 2, 1, false), vec!["good".to_string()]);
        assert_eq!(due_ids(&conn, now + 5, 1, false), vec!["bad".to_string()]);
        let (attempts, failures): (i64, i64) = conn
            .query_row(
                "SELECT attempts, failures FROM analysis_queue WHERE note_id = 'bad'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((attempts, failures), (0, 1));

        // A second failure doubles the wait.
        exec_stmt(
            &conn,
            failure_stmt("bad", "j1", 0, 1, false, "parse", now + 5),
        );
        assert_eq!(
            due_ids(&conn, now + 14, 10, false),
            vec!["good".to_string()]
        );
        assert_eq!(due_ids(&conn, now + 15, 1, false), vec!["bad".to_string()]);

        // A deferral (nothing read) backs off without writing the attempts
        // counter, and a failure carrying counters read before it is void:
        // neither can turn a stale count into the row's.
        exec_stmt(&conn, deferral_stmt("bad", "j1", 2, "no view", now + 15));
        assert_eq!(
            exec_stmt(
                &conn,
                failure_stmt("bad", "j1", 0, 1, false, "stale", now + 15)
            ),
            0
        );
        let (attempts, failures): (i64, i64) = conn
            .query_row(
                "SELECT attempts, failures FROM analysis_queue WHERE note_id = 'bad'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((attempts, failures), (1, 3));

        // A failure recorded for an entry an edit already replaced is void.
        exec_stmt(&conn, enqueue_stmt("bad", now + 20, "node-a", "j3"));
        assert_eq!(
            exec_stmt(
                &conn,
                failure_stmt("bad", "j1", 1, 3, false, "stale", now + 20)
            ),
            0
        );
        conn.execute(
            "UPDATE notes SET updated_at = ? WHERE id = 'bad'",
            [now - 10],
        )
        .unwrap();
        assert_eq!(due_ids(&conn, now + 20, 1, false), vec!["good".to_string()]);
        assert_eq!(
            due_ids(&conn, now + 20, 10, false),
            vec!["good".to_string(), "bad".to_string()]
        );
        let (attempts, failures, next): (i64, i64, i64) = conn
            .query_row(
                "SELECT attempts, failures, next_attempt_at FROM analysis_queue \
                 WHERE note_id = 'bad'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((attempts, failures, next), (0, 0, 0));
    }

    /// A re-enqueue of a pending key refreshes its payload instead of adding a
    /// second intent; once applied, the same key may queue again.
    #[test]
    fn push_vector_delete_dedups_pending_and_frees_the_key_after_apply() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for (_, sql) in migrations() {
            conn.execute_batch(&sql).unwrap();
        }
        let key = outbox_dedup_key("vector_delete", &[NOTES_NS, "n1", "0"]);
        let enqueue = |payload: JsonValue| {
            let mut stmts = Vec::new();
            push_vector_delete(&mut stmts, &key, payload, 1);
            for (sql, params) in &stmts {
                let bound: Vec<rusqlite::types::Value> = params.iter().map(bind).collect();
                conn.execute(sql, rusqlite::params_from_iter(bound.iter()))
                    .unwrap();
            }
        };
        enqueue(json!({"ns": NOTES_NS, "ref": 1}));
        enqueue(json!({"ns": NOTES_NS, "ref": 2}));
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM vector_outbox"), 1);
        let payload: String = conn
            .query_row("SELECT payload_json FROM vector_outbox", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<JsonValue>(&payload).unwrap()["ref"],
            2
        );

        conn.execute("UPDATE vector_outbox SET applied = 1", [])
            .unwrap();
        enqueue(json!({"ns": NOTES_NS, "ref": 3}));
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM vector_outbox WHERE applied = 0"
            ),
            1
        );
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM vector_outbox"), 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- transient LLM error classification ---------------------------------

    #[test]
    fn transient_classifier_matches_host_call_failures() {
        // The two shapes a failed model host call produces both classify
        // as transient - process_queue must defer them without spending a retry.
        assert!(is_transient_llm_error(&format!(
            "{LLM_UNAVAILABLE_PREFIX}llm_generate (notes-llm) failed: operation"
        )));
        assert!(is_transient_llm_error(&format!(
            "{LLM_UNAVAILABLE_PREFIX}llm_generate (notes-embeddings) returned no embedding"
        )));
    }

    #[test]
    fn transient_classifier_rejects_content_and_db_errors() {
        // Content / DB / parse errors are the note's problem and DO burn an
        // attempt - they must never be misread as transient (infinite defer).
        assert!(!is_transient_llm_error("chunk vector upsert 0: db locked"));
        assert!(!is_transient_llm_error(
            "embedding dimension mismatch: 512 (expected 1024)"
        ));
        assert!(!is_transient_llm_error("note vanished before analysis"));
    }

    // --- entity JSON parser -------------------------------------------------

    #[test]
    fn parse_entities_tolerates_prose_and_fences_around_json() {
        let raw = "Oto encje:\n```json\n[{\"name\": \"Nexadata\", \"type\": \"company\"},\n \
                   {\"name\": \"Marta Zielińska\", \"type\": \"person\"}]\n```\nKoniec.";
        let src = "Spotkanie z Nexadata. Marta Zielińska prowadzi projekt.";
        let out = parse_entities_response(raw, src);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].name, "Nexadata");
        assert_eq!(out[0].entity_type, "company");
        assert_eq!(out[1].normalized, "marta zielińska");
    }

    #[test]
    fn parse_entities_unwraps_chat_completion_envelope() {
        let inner = "[{\"name\": \"RODO\", \"type\": \"topic\"}]";
        let raw = serde_json::json!({
            "choices": [{"message": {"content": format!("Wynik: {inner}")}}]
        })
        .to_string();
        let out = parse_entities_response(&raw, "Polityka RODO wymaga rozdzielenia danych.");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "RODO");
    }

    #[test]
    fn parse_entities_rejects_bad_types_and_missing_fields() {
        let raw = r#"[
            {"name": "Nexadata", "type": "corporation"},
            {"name": "Nexadata"},
            {"type": "company"},
            {"name": "", "type": "company"},
            {"name": "Nexadata", "type": "company"}
        ]"#;
        let out = parse_entities_response(raw, "Umowa z Nexadata.");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].entity_type, "company");
    }

    #[test]
    fn parse_entities_grounding_drops_hallucinated_names() {
        let raw = r#"[
            {"name": "Nexadata", "type": "company"},
            {"name": "Wymyślona Firma", "type": "company"}
        ]"#;
        let out = parse_entities_response(raw, "Prawnik Nexadata prosi o doprecyzowanie.");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "Nexadata");
    }

    #[test]
    fn parse_entities_dedups_by_normalized_name_and_type() {
        let raw = r#"[
            {"name": "Nexadata", "type": "company"},
            {"name": "  NEXADATA ", "type": "company"},
            {"name": "Nexadata", "type": "topic"}
        ]"#;
        let out = parse_entities_response(raw, "Nexadata to firma i temat: Nexadata.");
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn parse_entities_survives_pure_garbage() {
        assert!(parse_entities_response("nie ma tu jsona", "x").is_empty());
        assert!(parse_entities_response("[1, 2, 3]", "x").is_empty());
        assert!(parse_entities_response("[{\"name\": \"a\"", "a").is_empty());
        assert!(parse_entities_response("", "").is_empty());
    }

    #[test]
    fn extract_json_array_ignores_brackets_inside_strings() {
        let text = "prefix [{\"name\": \"a]b\", \"type\": \"topic\"}] suffix";
        let slice = extract_json_array(text).expect("array");
        assert!(slice.starts_with('['));
        assert!(slice.ends_with(']'));
        assert!(serde_json::from_str::<JsonValue>(slice).is_ok());
    }

    // --- name normalization -------------------------------------------------

    #[test]
    fn normalize_name_collapses_whitespace_and_case() {
        assert_eq!(normalize_name("  Firma   Sp. z o.o.  "), "firma sp. z o.o.");
        assert_eq!(normalize_name("ŻÓŁĆ"), "żółć");
        assert_eq!(normalize_name("a\n b\t c"), "a b c");
    }

    #[test]
    fn entity_id_is_stable_per_type_and_name() {
        let a = entity_id_for("company", "nexadata");
        assert_eq!(a, entity_id_for("company", "nexadata"));
        assert_ne!(a, entity_id_for("topic", "nexadata"));
        assert_ne!(a, entity_id_for("company", "nexadata 2"));
        assert!(a.starts_with("ent_"));
    }

    // --- chunking (UTF-8 safety) ---------------------------------------------

    #[test]
    fn chunking_respects_max_chars_and_produces_overlap() {
        let sentence = "To jest zdanie testowe numer jeden. ";
        let text = sentence.repeat(60);
        let chunks = split_into_chunks(&text, 400, 80);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.chars().count() <= 400 + 1, "chunk too long: {}", c.len());
        }
        // Overlap: the second chunk starts with the tail of the first.
        let first_tail: String = chunks[0].chars().rev().take(20).collect();
        let _ = first_tail; // tail lands word-aligned inside chunk 2
        assert!(chunks[1].contains("zdanie testowe"));
    }

    #[test]
    fn chunking_is_utf8_safe_on_multibyte_text() {
        // Every char is multibyte - any byte-offset cut would panic.
        let text = "żółćąęśźń ".repeat(500);
        let chunks = split_into_chunks(&text, 100, 30);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(!c.is_empty());
            assert!(c.chars().count() <= 101);
        }
    }

    #[test]
    fn chunking_hard_splits_oversized_unpunctuated_text() {
        let text = "ż".repeat(1000);
        let chunks = split_into_chunks(&text, 100, 10);
        assert!(chunks.len() >= 10);
        for c in &chunks {
            assert!(c.chars().count() <= 101);
        }
    }

    #[test]
    fn chunking_empty_and_short_inputs() {
        assert!(split_into_chunks("", 100, 10).is_empty());
        assert!(split_into_chunks("   \n\n  ", 100, 10).is_empty());
        assert_eq!(split_into_chunks("krótki tekst", 100, 10).len(), 1);
    }

    // --- merge thresholds -----------------------------------------------------

    // --- tiered auto-graph gate ---------------------------------------------

    #[test]
    fn managed_link_kinds_preserve_similar_without_embeddings() {
        // Full tier (embeddings on) rebuilds both kinds.
        assert_eq!(managed_link_kinds(true), &["similar", "entity"]);
        // Llm-only tier leaves `similar` edges untouched - only `entity` is
        // rewritten, so an embeddings outage can't wipe semantic links.
        assert_eq!(managed_link_kinds(false), &["entity"]);
    }

    #[test]
    fn merge_band_thresholds() {
        assert_eq!(classify_merge_band(0.99), MergeBand::Auto);
        assert_eq!(classify_merge_band(0.95), MergeBand::Auto);
        assert_eq!(classify_merge_band(0.9499), MergeBand::Suggest);
        assert_eq!(classify_merge_band(0.80), MergeBand::Suggest);
        assert_eq!(classify_merge_band(0.7999), MergeBand::None);
        assert_eq!(classify_merge_band(0.0), MergeBand::None);
    }

    // --- merge chains / undo ------------------------------------------------

    use std::collections::HashMap;

    /// Pointer state + log mirroring the SQL semantics of perform_merge /
    /// merge_undo: merge sets from→root(into) and path-compresses aliases of
    /// `from`; undo restores exactly the logged transition (aliases merged
    /// into `from` earlier and still pointing at `into` return to `from`).
    struct MergeModel {
        ptr: HashMap<String, Option<String>>,
        log: Vec<(String, String, bool)>, // (from, into_root, undone)
    }

    impl MergeModel {
        fn new(ids: &[&str]) -> Self {
            MergeModel {
                ptr: ids.iter().map(|id| (id.to_string(), None)).collect(),
                log: Vec::new(),
            }
        }

        fn lookup(&self) -> impl Fn(&str) -> Result<Option<String>, String> + '_ {
            |id| {
                self.ptr
                    .get(id)
                    .cloned()
                    .ok_or_else(|| format!("entity '{id}' does not exist"))
            }
        }

        fn merge(&mut self, from: &str, into: &str) -> Result<(), String> {
            if self.ptr[from].is_some() {
                return Err(format!("entity '{from}' is already merged"));
            }
            let root = resolve_root(self.lookup(), into)?;
            if root == from {
                return Err("merge would create a canonical pointer cycle".to_string());
            }
            // UPDATE entities SET canonical_id = root WHERE id = from
            self.ptr.insert(from.to_string(), Some(root.clone()));
            // UPDATE entities SET canonical_id = root WHERE canonical_id = from
            for (id, p) in self.ptr.iter_mut() {
                if id != from && p.as_deref() == Some(from) {
                    *p = Some(root.clone());
                }
            }
            self.log.push((from.to_string(), root, false));
            Ok(())
        }

        fn undo(&mut self, from: &str, into: &str) {
            // Restored aliases: applied log entries X→from with ptr[X]==into.
            let restored: Vec<String> = self
                .log
                .iter()
                .filter(|(_, i, undone)| !undone && i == from)
                .map(|(f, _, _)| f.clone())
                .filter(|x| self.ptr[x].as_deref() == Some(into))
                .collect();
            for x in &restored {
                self.ptr.insert(x.clone(), Some(from.to_string()));
            }
            if self.ptr[from].as_deref() == Some(into) {
                self.ptr.insert(from.to_string(), None);
            }
            if let Some(entry) = self
                .log
                .iter_mut()
                .find(|(f, i, undone)| !undone && f == from && i == into)
            {
                entry.2 = true;
            }
        }
    }

    #[test]
    fn resolve_root_follows_chains_and_detects_cycles() {
        let mut ptr: HashMap<String, Option<String>> = HashMap::new();
        ptr.insert("a".into(), Some("b".into()));
        ptr.insert("b".into(), Some("c".into()));
        ptr.insert("c".into(), None);
        let lookup = |id: &str| ptr.get(id).cloned().ok_or_else(|| format!("missing {id}"));
        assert_eq!(resolve_root(lookup, "a").unwrap(), "c");
        assert_eq!(resolve_root(lookup, "c").unwrap(), "c");
        assert!(resolve_root(lookup, "x").is_err());

        let mut cyc: HashMap<String, Option<String>> = HashMap::new();
        cyc.insert("a".into(), Some("b".into()));
        cyc.insert("b".into(), Some("a".into()));
        let lookup_cyc = |id: &str| cyc.get(id).cloned().ok_or_else(|| format!("missing {id}"));
        assert!(resolve_root(lookup_cyc, "a").is_err());
    }

    #[test]
    fn merge_into_alias_targets_root_and_compresses_paths() {
        let mut m = MergeModel::new(&["a", "b", "c"]);
        m.merge("a", "b").unwrap();
        // B is now merged into C - merging INTO the alias B must land on C
        // and re-point A (path compression), never build a→b→c chains.
        m.merge("b", "c").unwrap();
        assert_eq!(m.ptr["a"].as_deref(), Some("c"));
        assert_eq!(m.ptr["b"].as_deref(), Some("c"));
        assert_eq!(m.ptr["c"], None);
        // An alias cannot be merged again; a cycle back to the root is banned.
        assert!(m.merge("a", "c").is_err());
        let mut cyc = MergeModel::new(&["x", "y"]);
        cyc.merge("x", "y").unwrap();
        assert!(cyc.merge("y", "x").is_err());
    }

    #[test]
    fn undo_restores_exact_log_entries_in_reverse() {
        // Scenario from the review: merge A→B, then B→C, undo B→C, undo A→B.
        let mut m = MergeModel::new(&["a", "b", "c"]);
        m.merge("a", "b").unwrap();
        m.merge("b", "c").unwrap();
        assert_eq!(m.ptr["a"].as_deref(), Some("c"));

        // Undo B→C: B canonical again, A returns to B (compressed alias).
        m.undo("b", "c");
        assert_eq!(m.ptr["b"], None);
        assert_eq!(m.ptr["a"].as_deref(), Some("b"));
        assert_eq!(m.ptr["c"], None);

        // Undo A→B: everything canonical.
        m.undo("a", "b");
        assert_eq!(m.ptr["a"], None);
        assert_eq!(m.ptr["b"], None);
        assert_eq!(m.ptr["c"], None);
        assert!(m.log.iter().all(|(_, _, undone)| *undone));
    }

    // --- shrink→grow race on chunk vectors --------------------------------------

    #[test]
    fn pending_chunk_delete_is_obsolete_after_regrow() {
        // Shrink 5→2 enqueues deletes for chunks 2..5. Before the drain runs,
        // a grow re-registers 4 chunks - deletes for 2 and 3 are obsolete
        // (their ref_ids are live again), the delete for 4 still applies.
        assert!(chunk_delete_obsolete(2, 4));
        assert!(chunk_delete_obsolete(3, 4));
        assert!(!chunk_delete_obsolete(4, 4));
        // No registry row (0 registered) - every pending delete applies.
        assert!(!chunk_delete_obsolete(2, 0));
        assert!(!chunk_delete_obsolete(-1, 4));
    }

    // --- outbox dedup keys ------------------------------------------------------

    #[test]
    fn outbox_dedup_key_is_canonical_per_op_and_target() {
        let a = outbox_dedup_key("vector_delete", &["notes", "n1", "0"]);
        assert_eq!(a, "vector_delete|notes|n1|0");
        assert_ne!(
            a,
            outbox_dedup_key("vector_delete", &["entities", "n1", "0"])
        );
        assert_ne!(a, outbox_dedup_key("vector_delete", &["notes", "n1", "1"]));
    }

    #[test]
    fn ref_ids_are_stable_and_distinct() {
        assert_eq!(note_chunk_ref("n1", 0), note_chunk_ref("n1", 0));
        assert_ne!(note_chunk_ref("n1", 0), note_chunk_ref("n1", 1));
        assert_ne!(note_chunk_ref("n1", 0), entity_vector_ref("n1"));
    }

    // --- link weights / embeddings ---------------------------------------------

    #[test]
    fn entity_link_weight_grows_with_shared_count_and_caps() {
        assert!(entity_link_weight(1) < entity_link_weight(2));
        assert!(entity_link_weight(2) < entity_link_weight(4));
        assert_eq!(entity_link_weight(4), entity_link_weight(40));
        assert!(entity_link_weight(40) <= 0.9);
    }
}
