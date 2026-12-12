// =============================================================================
// File: addons/notes/src/blocks.rs
// Purpose: Flow Builder blocks (blocks.json) and LLM tools of the Notes addon.
//          Both share one set of handlers: search (semantic engines fused
//          with word search by rank), note creation, append and
//          graph-related lookup - every path goes through the acting user's
//          UserCtx and the ACL predicates in db.rs / search.rs / fts.rs, and
//          every write follows the N3 write rules (ACL read, then a write by
//          key with last-writer-wins stamps). Blocks receive a FlowEnvelope-shaped JSON as params and
//          MUST return one: the input envelope is echoed with its payload
//          replaced by a Json FlowValue (context/artifacts travel through).
// =============================================================================

use crate::errors::NotesError;
use std::collections::HashMap;

use serde_json::{json, Value as JsonValue};

use crate::analysis;
use crate::db::{self, UserCtx};
use crate::fts;
use crate::search::{self, Method};

/// Depth cap of get_related (1 = direct links, 2 = links of links).
const MAX_RELATED_DEPTH: u64 = 2;
/// Results of search_notes when the caller names no limit, and the cap.
const DEFAULT_SEARCH_LIMIT: u64 = 8;
const MAX_SEARCH_LIMIT: u64 = 12;
/// RRF smoothing constant of the semantic + word fusion (standard k=60).
const SEARCH_RRF_K: f64 = 60.0;
/// Explicit tags a create call passes on at most.
const MAX_TOOL_TAGS: usize = 32;
/// Reads and saves of one append before it gives up on a note that keeps
/// changing under it.
const APPEND_ATTEMPTS: usize = 3;

// =============================================================================
// Pure envelope helpers (unit-tested natively)
// =============================================================================

/// Extracts the effective input object of a block: a Json payload passes its
/// data through; a Text payload becomes {"text": ...}; anything else (or a
/// plain tool call without an envelope) falls back to the params themselves.
pub fn block_input(params: &JsonValue) -> JsonValue {
    let Some(payload) = params.get("payload") else {
        return params.clone();
    };
    match payload.get("kind").and_then(|k| k.as_str()) {
        Some("json") => payload.get("data").cloned().unwrap_or(json!({})),
        Some("text") => json!({
            "text": payload.get("data").and_then(|d| d.as_str()).unwrap_or("")
        }),
        _ => json!({}),
    }
}

/// Builds the FlowEnvelope-shaped block response: the input envelope cloned
/// with `payload` set to a Json FlowValue carrying the handler result. A tool
/// call without an envelope returns the bare result.
pub fn block_response(params: &JsonValue, result: JsonValue) -> JsonValue {
    if params.get("payload").is_none() || params.get("schema_version").is_none() {
        return result;
    }
    let mut response = params.clone();
    if let Some(obj) = response.as_object_mut() {
        obj.insert("payload".to_string(), json!({"kind": "json", "data": result}));
    }
    response
}

/// Tool reply of a failed data-layer call: the Polish sentence for the
/// agent; an internal failure names only its step and logs the detail.
fn tool_error(e: &NotesError) -> JsonValue {
    crate::ui::log_error(e);
    json!({"ok": false, "error": e.to_string()})
}

fn method_wire(method: &Method) -> JsonValue {
    match method {
        Method::Vector => json!({"kind": "vector"}),
        Method::Graph { hops, entity, via } => {
            json!({"kind": "graph", "hops": hops, "entity": entity, "via": via})
        }
        Method::Text => json!({"kind": "text"}),
    }
}

/// Plain text of a word-level snippet (one word per run).
fn snippet_text(snippet: &[(String, bool)]) -> String {
    snippet
        .iter()
        .map(|(w, _)| w.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Plain text of an FTS snippet, whose runs carry their own spacing.
fn runs_text(runs: &[(String, bool)]) -> String {
    runs.iter().map(|(t, _)| t.as_str()).collect()
}

// =============================================================================
// Search: semantic engines fused with word search
// =============================================================================

/// Rank of a note in each engine that found it.
#[derive(Debug, Clone, PartialEq)]
pub struct FusedHit {
    pub note_id: String,
    /// Fused RRF score scaled to 0..100 against the best hit of the list.
    pub score: i64,
    /// Index into the semantic hit list.
    pub semantic: Option<usize>,
    /// Index into the word hit list.
    pub words: Option<usize>,
}

/// Fuses the semantic ranking with the word ranking by reciprocal rank
/// (ties by note id) and keeps the first `limit`. Both lists must already
/// hold only notes the reader may see in the requested scope; fusion adds
/// no id of its own. Pure - unit-tested.
pub fn fuse_rankings(semantic: &[&str], words: &[&str], limit: usize) -> Vec<FusedHit> {
    let lists = [
        semantic.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        words.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
    ];
    let fused = search::rrf_fuse(&lists, SEARCH_RRF_K);
    let best = fused.first().map(|(_, s)| *s).unwrap_or(1.0);
    fused
        .into_iter()
        .take(limit)
        .map(|(note_id, s)| FusedHit {
            score: ((s / best).clamp(0.0, 1.0) * 100.0).round() as i64,
            semantic: semantic.iter().position(|id| *id == note_id),
            words: words.iter().position(|id| *id == note_id),
            note_id,
        })
        .collect()
}

/// Word hits that passed the scope filter, in their FTS order.
fn scoped_word_hits<'a>(
    hits: &'a [fts::Hit],
    meta: &HashMap<String, db::SearchNoteMeta>,
) -> Vec<&'a fts::Hit> {
    hits.iter().filter(|h| meta.contains_key(&h.note_id)).collect()
}

/// Result entries of one fused page. Pure - unit-tested.
fn search_results(
    semantic: &[search::SearchHit],
    words: &[&fts::Hit],
    word_meta: &HashMap<String, db::SearchNoteMeta>,
    limit: usize,
) -> Vec<JsonValue> {
    let semantic_ids: Vec<&str> = semantic.iter().map(|h| h.note_id.as_str()).collect();
    let word_ids: Vec<&str> = words.iter().map(|h| h.note_id.as_str()).collect();
    fuse_rankings(&semantic_ids, &word_ids, limit)
        .into_iter()
        .filter_map(|f| {
            let sem = f.semantic.map(|i| &semantic[i]);
            let word = f.words.map(|i| words[i]);
            let meta = word_meta.get(&f.note_id);
            // The word snippet marks the exact words that matched; the
            // semantic snippet is the fallback for meaning-only hits.
            let snippet = match (word, sem) {
                (Some(w), _) => runs_text(&w.snippet),
                (None, Some(s)) => snippet_text(&s.snippet),
                (None, None) => return None,
            };
            let title = sem
                .map(|s| s.title.clone())
                .or_else(|| word.map(|w| w.title.clone()))
                .unwrap_or_default();
            let updated_at = sem
                .map(|s| s.updated_at)
                .or_else(|| word.map(|w| w.updated_at))
                .unwrap_or(0);
            let scope = sem
                .map(|s| s.scope.clone())
                .or_else(|| meta.map(|m| m.scope.clone()))
                .unwrap_or_else(|| "private".to_string());
            let method = sem
                .map(|s| method_wire(&s.method))
                .unwrap_or_else(|| json!({"kind": "words"}));
            Some(json!({
                "note_id": f.note_id,
                "title": title,
                "snippet": snippet,
                "updated_at": updated_at,
                "scope": scope,
                "score": f.score,
                "method": method,
                "word_match": word.is_some(),
            }))
        })
        .collect()
}

fn search_limit(input: &JsonValue) -> usize {
    input
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT) as usize
}

fn search_scope(input: &JsonValue) -> &str {
    match input.get("scope").and_then(|v| v.as_str()) {
        Some(s @ ("all" | "mine" | "shared" | "group" | "org")) => s,
        _ => "all",
    }
}

// =============================================================================
// Handlers (shared by blocks and tools)
// =============================================================================

fn handle_search(ctx: &UserCtx, input: &JsonValue) -> JsonValue {
    let query = input
        .get("query")
        .or_else(|| input.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if query.is_empty() {
        return json!({"ok": false, "error": "Brak zapytania (query)."});
    }
    let scope = search_scope(input);
    let limit = search_limit(input);

    let semantic = search::run_hybrid(ctx, &query, scope, None, false);
    // fts::search applies the read ACL and drops trashed notes; the meta
    // read narrows its hits to the requested scope through the same
    // accessible-set filter the semantic engines use.
    let words = fts::search(ctx, &query).and_then(|hits| {
        let ids: Vec<String> = hits.iter().map(|h| h.note_id.clone()).collect();
        db::search_notes_meta(ctx, &ids, scope, None).map(|meta| (hits, meta))
    });

    // One engine failing degrades the answer instead of failing it.
    let (semantic_hits, text_fallback, semantic_error) = match semantic {
        Ok(out) => (out.hits, out.text_fallback, None),
        Err(e) => (Vec::new(), true, Some(e)),
    };
    let (word_hits, word_meta, word_error) = match words {
        Ok((hits, meta)) => (hits, meta, None),
        Err(e) => (Vec::new(), HashMap::new(), Some(e)),
    };
    if let (Some(e), Some(_)) = (&semantic_error, &word_error) {
        return tool_error(e);
    }
    let scoped = scoped_word_hits(&word_hits, &word_meta);
    json!({
        "ok": true,
        "results": search_results(&semantic_hits, &scoped, &word_meta, limit),
        "text_fallback": text_fallback,
    })
}

/// The note a create call asks for, within the size caps. Pure -
/// unit-tested.
fn parse_new_note(input: &JsonValue) -> Result<db::NewNote, NotesError> {
    let title = input.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let content = input
        .get("content")
        .or_else(|| input.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if title.trim().is_empty() && content.trim().is_empty() {
        return Err(NotesError::EmptyNote);
    }
    db::check_size(Some(title), Some(content))?;
    let tags: Vec<String> = input
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .take(MAX_TOOL_TAGS)
                .collect()
        })
        .unwrap_or_default();
    Ok(db::NewNote {
        title: title.to_string(),
        content: content.to_string(),
        tags,
        ..db::NewNote::default()
    })
}

fn handle_create(ctx: &UserCtx, input: &JsonValue) -> JsonValue {
    let new = match parse_new_note(input) {
        Ok(n) => n,
        Err(e) => return tool_error(&e),
    };
    // create_note stores the explicit tags in props_json and writes the
    // derived index (explicit plus #tags, wiki-links, title form) in the
    // same transaction as the row.
    let tags = db::normalize_tags(&new.tags);
    let note_id = match db::create_note(ctx, new) {
        Ok(id) => id,
        Err(e) => return tool_error(&e),
    };
    analysis::enqueue(&note_id);
    json!({"ok": true, "note_id": note_id, "tags": tags})
}

/// Content after appending `addition`: one blank line between the stored
/// text and the new part. Pure - unit-tested.
pub fn appended_content(existing: &str, addition: &str) -> String {
    if existing.trim().is_empty() {
        addition.to_string()
    } else {
        format!("{}\n\n{addition}", existing.trim_end())
    }
}

fn handle_append(ctx: &UserCtx, input: &JsonValue) -> JsonValue {
    let note_id = input.get("note_id").and_then(|v| v.as_str()).unwrap_or("");
    let content = input
        .get("content")
        .or_else(|| input.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if note_id.is_empty() {
        return json!({"ok": false, "error": "Brak note_id."});
    }
    if content.trim().is_empty() {
        return json!({"ok": false, "error": "Brak treści do dopisania."});
    }
    if let Err(e) = db::check_size(None, Some(content)) {
        return tool_error(&e);
    }
    // Rule R3: read the note with the acting user's access, then write by
    // key with a last-writer-wins stamp. The read stamp makes a save that
    // raced another edit a conflict; the append is then rebuilt on the
    // newer text instead of overwriting it.
    for _ in 0..APPEND_ATTEMPTS {
        let target = match db::write_target(ctx, note_id) {
            Ok(t) => t,
            Err(e) => return tool_error(&e),
        };
        if !target.can_write || target.trashed || target.purged {
            return json!({"ok": false, "error": "Brak uprawnień do edycji tej notatki."});
        }
        let combined = appended_content(&target.content, content);
        if let Err(e) = db::check_size(None, Some(&combined)) {
            return json!({"ok": false, "error": format!("Po dopisaniu: {e}")});
        }
        let edit = db::NoteEdit {
            content: Some(combined.clone()),
            seen_content_ms: Some(target.content_ms),
            ..db::NoteEdit::default()
        };
        match db::save_note(ctx, note_id, edit, |_, _| {}) {
            Ok(db::SaveOutcome::Conflict(_)) => continue,
            Ok(db::SaveOutcome::Saved) => {
                analysis::enqueue(note_id);
                return json!({
                    "ok": true,
                    "note_id": note_id,
                    "length": combined.chars().count(),
                });
            }
            Err(e) => return tool_error(&e),
        }
    }
    json!({
        "ok": false,
        "error": "Notatka zmienia się w trakcie dopisywania - spróbuj ponownie."
    })
}

fn handle_get_related(ctx: &UserCtx, input: &JsonValue) -> JsonValue {
    let note_id = input.get("note_id").and_then(|v| v.as_str()).unwrap_or("");
    if note_id.is_empty() {
        return json!({"ok": false, "error": "Brak note_id."});
    }
    let depth = input
        .get("depth")
        .and_then(|v| v.as_u64())
        .unwrap_or(1)
        .clamp(1, MAX_RELATED_DEPTH);
    if db::get_note(ctx, note_id).ok().flatten().is_none() {
        return json!({"ok": false, "error": "Notatka nie istnieje lub brak dostępu."});
    }

    let direct = db::related_notes(ctx, note_id).unwrap_or_default();
    let mut items: Vec<JsonValue> = Vec::new();
    let mut seen: Vec<String> = vec![note_id.to_string()];
    for r in &direct {
        seen.push(r.id.clone());
        items.push(json!({
            "note_id": r.id,
            "title": r.title,
            "weight": r.weight,
            "reason": r.reason,
            "depth": 1,
        }));
    }
    if depth >= 2 {
        for r in &direct {
            for r2 in db::related_notes(ctx, &r.id).unwrap_or_default() {
                if seen.iter().any(|s| s == &r2.id) {
                    continue;
                }
                seen.push(r2.id.clone());
                items.push(json!({
                    "note_id": r2.id,
                    "title": r2.title,
                    "weight": r2.weight,
                    "reason": r2.reason,
                    "depth": 2,
                    "via_note_id": r.id,
                }));
            }
        }
    }
    let entities: Vec<JsonValue> = db::note_entities(ctx, note_id)
        .unwrap_or_default()
        .iter()
        .map(|e| json!({"id": e.id, "name": e.name, "type": e.entity_type}))
        .collect();
    json!({"ok": true, "related": items, "entities": entities})
}

// =============================================================================
// Dispatch (lib.rs entry points)
// =============================================================================

fn resolve_ctx(user_id: &str) -> Result<UserCtx, NotesError> {
    db::resolve_user_ctx(user_id)
}

/// Flow block entry: `block_type` without the "block." prefix, params are the
/// FlowEnvelope JSON. The acting user is the flow execution's user.
pub fn handle_flow_block(block_type: &str, params: &JsonValue, user_id: &str) -> JsonValue {
    let ctx = match resolve_ctx(user_id) {
        Ok(c) => c,
        Err(e) => return tool_error(&e),
    };
    let input = block_input(params);
    let result = match block_type {
        "notes.search" => handle_search(&ctx, &input),
        "notes.create" => handle_create(&ctx, &input),
        "notes.append" => handle_append(&ctx, &input),
        "notes.get_related" => handle_get_related(&ctx, &input),
        other => json!({"ok": false, "error": format!("Nieznany blok: {other}")}),
    };
    block_response(params, result)
}

/// LLM tool entry (same handlers, plain params).
pub fn handle_tool(tool_name: &str, params: &JsonValue, user_id: &str) -> Option<JsonValue> {
    let handler: fn(&UserCtx, &JsonValue) -> JsonValue = match tool_name {
        "search_notes" => handle_search,
        "create_note" => handle_create,
        "append_note" => handle_append,
        "get_related_notes" => handle_get_related,
        _ => return None,
    };
    let ctx = match resolve_ctx(user_id) {
        Ok(c) => c,
        Err(e) => return Some(tool_error(&e)),
    };
    Some(handler(&ctx, params))
}

// =============================================================================
// Tests - envelope shaping, fusion, and the write paths on SQLite with the
// real migrations (host functions do not run natively, so the tests drive
// the same statement builders the host-side calls use)
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    fn envelope(payload: JsonValue) -> JsonValue {
        json!({
            "schema_version": 1,
            "payload": payload,
            "artifacts": {},
            "provenance": {},
            "context": {"messages": []},
            "meta": {"flow_id": "f1"},
            "trace": [],
        })
    }

    #[test]
    fn block_input_maps_text_and_json_payloads() {
        let text_env = envelope(json!({"kind": "text", "data": "co ustalono?"}));
        assert_eq!(block_input(&text_env), json!({"text": "co ustalono?"}));

        let json_env = envelope(json!({"kind": "json", "data": {"query": "q", "limit": 3}}));
        assert_eq!(block_input(&json_env), json!({"query": "q", "limit": 3}));

        // Plain tool params (no envelope) pass through untouched.
        let plain = json!({"query": "abc"});
        assert_eq!(block_input(&plain), plain);

        // Unsupported payload kinds yield an empty object, not a crash.
        let audio_env = envelope(json!({"kind": "audio", "data": {"blob_ref": "x"}}));
        assert_eq!(block_input(&audio_env), json!({}));
    }

    #[test]
    fn block_response_preserves_envelope_shape_and_swaps_payload() {
        let input = envelope(json!({"kind": "text", "data": "pytanie"}));
        let out = block_response(&input, json!({"ok": true, "results": []}));
        // Envelope invariants: schema_version + typed payload survive.
        assert_eq!(out["schema_version"], 1);
        assert_eq!(out["payload"]["kind"], "json");
        assert_eq!(out["payload"]["data"]["ok"], true);
        // Context / meta travel through unchanged.
        assert_eq!(out["meta"]["flow_id"], "f1");
        assert!(out.get("artifacts").is_some());
        assert!(out.get("trace").is_some());
    }

    #[test]
    fn block_response_without_envelope_returns_bare_result() {
        let out = block_response(&json!({"query": "x"}), json!({"ok": true}));
        assert_eq!(out, json!({"ok": true}));
    }

    #[test]
    fn method_wire_shapes() {
        assert_eq!(method_wire(&Method::Vector)["kind"], "vector");
        let g = method_wire(&Method::Graph {
            hops: 2,
            entity: "Firma".into(),
            via: Some("Spotkanie".into()),
        });
        assert_eq!(g["hops"], 2);
        assert_eq!(g["via"], "Spotkanie");
        assert_eq!(method_wire(&Method::Text)["kind"], "text");
    }

    #[test]
    fn snippet_text_joins_words() {
        let s = vec![("…".to_string(), false), ("pipeline".to_string(), true)];
        assert_eq!(snippet_text(&s), "… pipeline");
    }

    // --- search fusion -----------------------------------------------------

    fn semantic_hit(id: &str, method: Method) -> search::SearchHit {
        search::SearchHit {
            note_id: id.into(),
            title: format!("T {id}"),
            snippet: vec![("znaczenie".into(), false)],
            updated_at: 10,
            owner_user_id: "u1".into(),
            scope: "private".into(),
            is_owner: true,
            group_name: None,
            percent: 80,
            method,
            content: String::new(),
        }
    }

    fn word_hit(id: &str) -> fts::Hit {
        fts::Hit {
            note_id: id.into(),
            title: format!("W {id}"),
            snippet: vec![("Spotkanie o ".into(), false), ("umowie".into(), true)],
            owner_id: "u2".into(),
            updated_at: 20,
            is_owner: false,
        }
    }

    fn meta(id: &str, scope: &str) -> (String, db::SearchNoteMeta) {
        (
            id.into(),
            db::SearchNoteMeta {
                id: id.into(),
                title: String::new(),
                content: String::new(),
                updated_at: 0,
                owner_user_id: "u2".into(),
                scope: scope.into(),
                group_name: None,
            },
        )
    }

    #[test]
    fn fusion_ranks_by_reciprocal_rank_with_ties_by_id() {
        // "b" is second in both lists and beats "a" and "c", each first in
        // only one; "a" and "c" tie and are ordered by id.
        let f = fuse_rankings(&["a", "b"], &["c", "b"], 10);
        let ids: Vec<&str> = f.iter().map(|h| h.note_id.as_str()).collect();
        assert_eq!(ids, vec!["b", "a", "c"]);
        assert_eq!(f[0].score, 100);
        assert_eq!((f[0].semantic, f[0].words), (Some(1), Some(1)));
        assert_eq!((f[1].semantic, f[1].words), (Some(0), None));
        assert_eq!((f[2].semantic, f[2].words), (None, Some(0)));
        assert!(f[1].score < 100 && f[1].score == f[2].score);
        // The limit cuts after fusion.
        assert_eq!(fuse_rankings(&["a", "b"], &["c", "b"], 1).len(), 1);
        assert!(fuse_rankings(&[], &[], 5).is_empty());
    }

    #[test]
    fn search_results_merge_engines_and_drop_out_of_scope_word_hits() {
        let semantic = vec![semantic_hit("a", Method::Vector), semantic_hit("b", Method::Text)];
        let words = vec![word_hit("b"), word_hit("w"), word_hit("out")];
        // "out" is absent from the scope filter (another scope, no access,
        // or trashed): it must not surface.
        let meta: HashMap<_, _> = [meta("b", "private"), meta("w", "group")].into_iter().collect();
        let scoped = scoped_word_hits(&words, &meta);
        let results = search_results(&semantic, &scoped, &meta, 10);
        let ids: Vec<&str> = results.iter().map(|r| r["note_id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["b", "a", "w"]);
        // Found by both: the semantic method, the word snippet.
        assert_eq!(results[0]["method"]["kind"], "text");
        assert_eq!(results[0]["word_match"], true);
        assert_eq!(results[0]["snippet"], "Spotkanie o umowie");
        // Meaning only.
        assert_eq!(results[1]["method"]["kind"], "vector");
        assert_eq!(results[1]["word_match"], false);
        assert_eq!(results[1]["snippet"], "znaczenie");
        // Words only: title and time from the FTS hit, scope from the filter.
        assert_eq!(results[2]["method"]["kind"], "words");
        assert_eq!(results[2]["title"], "W w");
        assert_eq!(results[2]["updated_at"], 20);
        assert_eq!(results[2]["scope"], "group");
    }

    #[test]
    fn search_input_defaults() {
        assert_eq!(search_limit(&json!({})), 8);
        assert_eq!(search_limit(&json!({"limit": 0})), 1);
        assert_eq!(search_limit(&json!({"limit": 99})), 12);
        assert_eq!(search_scope(&json!({"scope": "shared"})), "shared");
        assert_eq!(search_scope(&json!({"scope": "x' OR 1"})), "all");
        assert_eq!(search_scope(&json!({})), "all");
    }

    /// Word search over notes written by the tool create path: the FTS list
    /// that feeds the fusion finds a note by its body and by an explicit tag,
    /// and leaves out trashed and unreadable notes.
    #[test]
    fn word_hits_of_created_notes_respect_acl_and_trash() {
        let conn = testdb::migrated();
        let u1 = ctx("u1");
        for (id, owner, title, content, tags) in [
            ("n1", "u1", "Umowa najmu", "Termin do piątku", vec!["Projekt X"]),
            ("n2", "u1", "Kosz", "umowa w koszu", vec![]),
            ("n3", "u2", "Cudza", "umowa prywatna", vec![]),
        ] {
            let new = parse_new_note(&json!({"title": title, "content": content, "tags": tags}))
                .unwrap();
            create(&conn, id, owner, &new);
        }
        testdb::exec_all(&conn, &crate::trash::trash_stmts("n2", 5, &stamp(5_000)));

        let found = |q: &str| -> Vec<String> {
            let expr = fts::match_expression(q).unwrap();
            testdb::rows(&conn, &fts::rank_stmt(&u1, &expr, fts::MAX_HITS))
                .iter()
                .map(|r| r[0].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(found("umow"), vec!["n1"]);
        assert_eq!(found("projekt"), vec!["n1"]);
        assert_eq!(found("piatku"), vec!["n1"]);
    }

    // --- create / append write paths ---------------------------------------

    fn ctx(user: &str) -> UserCtx {
        UserCtx {
            user_id: user.into(),
            display_name: user.into(),
            group_ids: vec![],
        }
    }

    fn stamp(ms: i64) -> db::Stamp {
        db::Stamp {
            ms,
            node: "node".into(),
        }
    }

    /// The statements `db::create_note` runs for a tool call.
    fn create(conn: &rusqlite::Connection, id: &str, owner: &str, new: &db::NewNote) {
        let tags = db::normalize_tags(&new.tags);
        let mut stmts = vec![db::insert_note_stmt(id, "org", owner, new, &tags, &stamp(1_000_000))];
        stmts.extend(crate::index::index_stmts(
            id,
            &crate::index::derive(&new.title, &new.content, &tags),
        ));
        testdb::exec_all(conn, &stmts);
    }

    fn target(conn: &rusqlite::Connection, user: &str, id: &str) -> db::WriteTarget {
        let rows = testdb::rows(conn, &db::write_target_stmt(&ctx(user), id));
        db::parse_write_target(&rows[0])
    }

    #[test]
    fn parse_new_note_requires_title_or_content_and_caps_tags() {
        assert!(parse_new_note(&json!({"title": " ", "content": ""})).is_err());
        let n = parse_new_note(&json!({"text": "z bloku"})).unwrap();
        assert_eq!((n.title.as_str(), n.content.as_str()), ("", "z bloku"));
        let many: Vec<String> = (0..40).map(|i| format!("t{i}")).collect();
        let n = parse_new_note(&json!({"title": "x", "tags": many})).unwrap();
        assert_eq!(n.tags.len(), MAX_TOOL_TAGS);
        // Size caps hold for tool calls too.
        let big = "a".repeat(db::MAX_CONTENT_BYTES + 1);
        assert!(parse_new_note(&json!({"content": big})).is_err());
        let long_title = "t".repeat(db::MAX_TITLE_CHARS + 1);
        assert!(parse_new_note(&json!({"title": long_title})).is_err());
        assert!(parse_new_note(&json!({"content": "a".repeat(db::MAX_CONTENT_BYTES)})).is_ok());
    }

    /// An append is refused when the stored text plus the addition passes
    /// the cap, even though each part alone fits.
    #[test]
    fn combined_append_is_capped() {
        let half = "a".repeat(db::MAX_CONTENT_BYTES / 2 + 1);
        assert!(db::check_size(None, Some(&half)).is_ok());
        assert!(db::check_size(None, Some(&appended_content(&half, &half))).is_err());
    }

    /// Explicit tags land normalized in props_json; the derived index holds
    /// them together with #tags and wiki-links of the content.
    #[test]
    fn create_stores_explicit_tags_in_props_and_indexes_markup() {
        let conn = testdb::migrated();
        let new = parse_new_note(&json!({
            "title": "Plan",
            "content": "Ustalenia #spotkanie, patrz [[Budżet 2027]].",
            "tags": ["#Projekt X", "projekt x", "", "123"],
        }))
        .unwrap();
        create(&conn, "n1", "u1", &new);

        let props = testdb::strings(&conn, "SELECT props_json FROM notes WHERE id = 'n1'");
        assert_eq!(crate::index::explicit_tags(&props[0]), vec!["projekt-x"]);
        assert_eq!(
            testdb::strings(&conn, "SELECT tag FROM note_tags WHERE note_id = 'n1' ORDER BY tag"),
            vec!["projekt-x", "spotkanie"]
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT target_title FROM note_wikilinks WHERE src_note_id = 'n1'"),
            vec!["Budżet 2027"]
        );
        let t = target(&conn, "u1", "n1");
        assert!(t.is_owner && t.can_write);
        assert!(t.content_ms > 0 && t.title_ms > 0);
    }

    /// Append through the save path: the write is by key with a newer
    /// content stamp, the index follows the new text, explicit tags stay,
    /// a concurrent save since the read is a conflict (the handler then
    /// re-reads), and an older replicated write cannot undo the append.
    #[test]
    fn append_saves_by_key_with_lww_stamp_and_reindexes() {
        let conn = testdb::migrated();
        let new = parse_new_note(&json!({"title": "Dziennik", "content": "start", "tags": ["praca"]}))
            .unwrap();
        create(&conn, "n1", "u1", &new);
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at)
               VALUES ('n1', 'user', 'u2', 'write', 'u1', 1);",
        )
        .unwrap();

        // u2 holds write access through a share.
        let t = target(&conn, "u2", "n1");
        assert!(t.can_write && !t.is_owner);
        let edit = db::NoteEdit {
            content: Some(appended_content(&t.content, "dopisek #wazne")),
            seen_content_ms: Some(t.content_ms),
            ..db::NoteEdit::default()
        };
        assert_eq!(db::find_conflict(&t, &edit), None);
        let stmts = db::save_stmts(&t, &edit, &stamp(2_000_000), false);
        // The note row is written by key only (rule R1/R3, no ACL in WHERE).
        assert!(stmts[0].0.starts_with("UPDATE notes SET") && stmts[0].0.ends_with("WHERE id = ?"));
        testdb::exec_all(&conn, &stmts);
        let content_ms = 2_000_000;
        // The index follows what is stored, as `db::reindex_stored` does.
        let after = target(&conn, "u2", "n1");
        testdb::exec_all(
            &conn,
            &crate::index::index_stmts(
                "n1",
                &crate::index::derive(&after.title, &after.content, &crate::index::explicit_tags(&after.props_json)),
            ),
        );

        let after = target(&conn, "u2", "n1");
        assert_eq!(after.content, "start\n\ndopisek #wazne");
        assert_eq!(after.content_ms, content_ms);
        assert!(content_ms > t.content_ms);
        assert_eq!(
            testdb::strings(&conn, "SELECT tag FROM note_tags WHERE note_id = 'n1' ORDER BY tag"),
            vec!["praca", "wazne"]
        );
        let expr = fts::match_expression("dopisek").unwrap();
        assert_eq!(testdb::rows(&conn, &fts::rank_stmt(&ctx("u1"), &expr, 10)).len(), 1);

        // The same read stamp after someone else saved: conflict, nothing
        // written; the handler retries on the newer text.
        assert!(db::find_conflict(&after, &edit).is_none(), "own result is not a conflict");
        let stale = db::NoteEdit {
            content: Some(appended_content(&t.content, "drugi")),
            seen_content_ms: Some(t.content_ms),
            ..db::NoteEdit::default()
        };
        assert_eq!(db::find_conflict(&after, &stale).map(|c| c.field), Some("content"));

        // An older write replicated late matches the row but loses.
        testdb::exec(
            &conn,
            &db::lww_update_stmt("n1", &[db::Field::Content("stara wersja")], None, &stamp(t.content_ms), 1),
        );
        assert_eq!(target(&conn, "u1", "n1").content, "start\n\ndopisek #wazne");
    }

    /// A reader without write access is refused before any statement runs,
    /// and a trashed note is not appended to.
    #[test]
    fn append_targets_refuse_read_only_and_trashed_notes() {
        let conn = testdb::migrated();
        let new = parse_new_note(&json!({"title": "Tylko odczyt", "content": "x"})).unwrap();
        create(&conn, "n1", "u1", &new);
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at)
               VALUES ('n1', 'user', 'u2', 'read', 'u1', 1);",
        )
        .unwrap();
        let t = target(&conn, "u2", "n1");
        assert!(t.can_read && !t.can_write);
        let stranger = target(&conn, "u3", "n1");
        assert!(!stranger.is_owner && !stranger.can_read);

        testdb::exec_all(&conn, &crate::trash::trash_stmts("n1", 5, &stamp(5_000)));
        assert!(target(&conn, "u1", "n1").trashed);
    }
}
