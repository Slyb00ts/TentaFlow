// =============================================================================
// File: addons/notes/src/blocks.rs
// Purpose: Flow Builder blocks (blocks.json) and LLM tools of the Notes addon.
//          Reads use the acting user's full-text and link indexes;
//          Core owns semantic search and project federation. In this addon
//          every write of a note's text goes through its collaborative
//          document (collab_apply_v1). Blocks receive a FlowEnvelope-shaped JSON as params and
//          MUST return one: the input envelope is echoed with its payload
//          replaced by a Json FlowValue (context/artifacts travel through).
// =============================================================================

use crate::errors::NotesError;
use std::collections::BTreeSet;

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::{collab_apply, CollabApplyMode, CollabContent};

use crate::db::{self, UserCtx};
use crate::fts;
use crate::wikilinks;

/// Depth cap of get_related (1 = direct links, 2 = links of links).
const MAX_RELATED_DEPTH: u64 = 2;
/// Results of search_notes when the caller names no limit, and the cap.
const DEFAULT_SEARCH_LIMIT: u64 = 8;
const MAX_SEARCH_LIMIT: u64 = 12;
/// Explicit tags a create call passes on at most.
const MAX_TOOL_TAGS: usize = 32;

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
        obj.insert(
            "payload".to_string(),
            json!({"kind": "json", "data": result}),
        );
    }
    response
}

/// Tool reply of a failed data-layer call: the Polish sentence for the
/// agent; an internal failure names only its step and logs the detail.
fn tool_error(e: &NotesError) -> JsonValue {
    crate::ui::log_error(e);
    json!({"ok": false, "error": e.to_string()})
}

/// Plain text of an FTS snippet, whose runs carry their own spacing.
fn runs_text(runs: &[(String, bool)]) -> String {
    runs.iter().map(|(t, _)| t.as_str()).collect()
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

    let hits = match fts::search(ctx, &query, scope) {
        Ok(hits) => hits,
        Err(e) => return tool_error(&e),
    };
    let results: Vec<_> = hits
        .into_iter()
        .take(limit)
        .map(|h| {
            json!({
                "note_id": h.note_id,
                "title": h.title,
                "updated_at": h.updated_at,
                "snippet": runs_text(&h.snippet),
                "is_owner": h.is_owner,
            })
        })
        .collect();
    json!({"ok":true, "results":results})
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
    json!({"ok": true, "note_id": note_id, "tags": tags})
}

fn handle_minutes(ctx: &UserCtx, input: &JsonValue) -> JsonValue {
    let publish = || -> Result<JsonValue, NotesError> {
        let id = input["note_id"].as_str().ok_or(NotesError::PermissionDenied)?;
        let readers: Vec<String> = serde_json::from_value(input["readers"].clone())
            .map_err(|_| NotesError::PermissionDenied)?;
        // A retry after a host restart must keep the original document and any manual edits.
        match db::get_note(ctx, id)? {
            Some(note) if note.owner_user_id != ctx.user_id => return Err(NotesError::PermissionDenied),
            Some(_) => {}
            None => db::create_doc(ctx, id, &parse_new_note(input)?)?,
        }
        if !readers.is_empty() {
            let snapshot = db::share_snapshot(ctx, "note", id)?;
            if snapshot.direct.is_empty() {
                let entries: Vec<_> = readers.into_iter().map(|subject_id| db::ShareEntry {
                    subject_type: "user".into(),
                    subject_id,
                    access: "read".into(),
                }).collect();
                db::save_shares(ctx, "note", id, &snapshot.revision, &entries, |_, _| {})?;
            } else {
                // A previous attempt can commit the ACL before indexing fails.
                tentaflow_addon_sdk::knowledge_share_apply(crate::index::COLLAB_STORE, &[id.to_owned()])
                    .map_err(|e| NotesError::from_host("index minutes", e))?;
            }
        }
        Ok(json!({"ok":true,"note_id":id}))
    };
    publish().unwrap_or_else(|e| tool_error(&e))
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
    // Read with the acting user's access, then append through the note's
    // room: Core merges the new blocks after whatever the document holds
    // by then, so a concurrent edit is neither lost nor a conflict.
    let target = match db::write_target(ctx, note_id) {
        Ok(t) => t,
        Err(e) => return tool_error(&e),
    };
    if !target.can_write || target.trashed {
        return json!({"ok": false, "error": "Brak uprawnień do edycji tej notatki."});
    }
    if let Err(e) = db::check_size(None, Some(&format!("{}\n\n{content}", target.content))) {
        return json!({"ok": false, "error": format!("Po dopisaniu: {e}")});
    }
    let applied = collab_apply(
        note_id,
        CollabContent::Markdown {
            text: db::clean_text(content),
        },
        CollabApplyMode::Append,
        None,
        None,
        None,
    );
    match applied {
        Ok(_) => {
            json!({
                "ok": true,
                "note_id": note_id,
                "appended": content.chars().count(),
            })
        }
        Err(e) => tool_error(&NotesError::internal("note append", format!("{e:?}"))),
    }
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
    match related(ctx, note_id, depth) {
        Ok(rows) => json!({"ok": true, "related": rows}),
        Err(e) => tool_error(&e),
    }
}

fn related(ctx: &UserCtx, root: &str, depth: u64) -> Result<Vec<JsonValue>, NotesError> {
    let root_title = db::get_note(ctx, root)?.ok_or(NotesError::NotFound)?.title;
    let mut seen = BTreeSet::from([root.to_owned()]);
    let mut out = Vec::new();
    let mut current = vec![(root.to_owned(), root_title)];
    for level in 1..=depth {
        let mut next = Vec::new();
        for (src, title) in current {
            let rows = db::read_lists(&[
                wikilinks::links_list(&src),
                wikilinks::targets_list(ctx, &src),
                wikilinks::incoming_list(ctx, &src, &title),
                db::manual_links(ctx, &src),
            ])?;
            let outgoing = wikilinks::outgoing_from_rows(&rows[0], &rows[1], &ctx.user_id)
                .into_iter()
                .flat_map(|l| l.targets)
                .map(|t| (t.note_id, t.title, "outgoing"));
            let incoming = wikilinks::incoming_from_rows(&rows[2], &title)
                .into_iter()
                .map(|t| (t.note_id, t.title, "incoming"));
            let manual = rows[3].iter().filter_map(|row| {
                Some((
                    row.first()?.as_str()?.to_owned(),
                    row.get(1)?.as_str()?.to_owned(),
                    "manual",
                ))
            });
            for (id, name, reason) in outgoing.chain(incoming).chain(manual) {
                if seen.insert(id.clone()) {
                    let mut row = json!({"note_id":id,"title":name,"depth":level,"reason":reason});
                    if level > 1 {
                        row["via_note_id"] = json!(src);
                    }
                    out.push(row);
                    if out.len() == 48 {
                        return Ok(out);
                    }
                    next.push((id, name));
                }
            }
        }
        current = next;
    }
    Ok(out)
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
        "meeting.publish_minutes" => handle_minutes,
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
// Tests - envelope shaping and the write paths on SQLite with the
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

    /// Word search over notes written by the tool create path: the FTS list
    /// finds a note by its body and by an explicit tag,
    /// and leaves out trashed and unreadable notes.
    #[test]
    fn word_hits_of_created_notes_respect_acl_and_trash() {
        let conn = testdb::migrated();
        let u1 = ctx("u1");
        for (id, owner, title, content, tags) in [
            (
                "n1",
                "u1",
                "Umowa najmu",
                "Termin do piątku",
                vec!["Projekt X"],
            ),
            ("n2", "u1", "Kosz", "umowa w koszu", vec![]),
            ("n3", "u2", "Cudza", "umowa prywatna", vec![]),
        ] {
            let new =
                parse_new_note(&json!({"title": title, "content": content, "tags": tags})).unwrap();
            create(&conn, id, owner, &new);
        }
        testdb::exec_all(&conn, &crate::trash::trash_stmts("n2", 5, &stamp(5_000)));

        let found = |q: &str| -> Vec<String> {
            let expr = fts::match_expression(q).unwrap();
            testdb::rows(&conn, &fts::rank_stmt(&u1, &expr, fts::MAX_HITS, "all"))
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
            project_ids: Vec::new(),
        }
    }

    fn stamp(ms: i64) -> db::Stamp {
        db::Stamp {
            ms,
            node: "node".into(),
        }
    }

    /// What `db::create_note` writes for a tool call: Core's row insert,
    /// then the provisional view and the index.
    fn create(conn: &rusqlite::Connection, id: &str, owner: &str, new: &db::NewNote) {
        let tags = db::normalize_tags(&new.tags);
        let mut stmts = vec![
            db::insert_note_stmt(
                id,
                "org",
                owner,
                None,
                &db::props_with_tags_of(&new.props_json, &tags),
                &stamp(1_000_000),
            ),
            crate::index::provisional_view_stmt(id, &new.title, &new.content),
        ];
        stmts.extend(crate::index::index_stmts(
            id,
            &crate::index::derive(&new.title, &new.content, &tags),
            None,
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
            testdb::strings(
                &conn,
                "SELECT tag FROM note_tags WHERE note_id = 'n1' ORDER BY tag"
            ),
            vec!["projekt-x", "spotkanie"]
        );
        assert_eq!(
            testdb::strings(
                &conn,
                "SELECT target_title FROM note_wikilinks WHERE src_note_id = 'n1'"
            ),
            vec!["Budżet 2027"]
        );
        let t = target(&conn, "u1", "n1");
        assert!(t.is_owner && t.can_write);
        assert_eq!(t.content, "Ustalenia #spotkanie, patrz [[Budżet 2027]].");
        // The text lives in the document; the legacy columns stay empty.
        assert_eq!(
            testdb::strings(&conn, "SELECT title || content FROM notes WHERE id = 'n1'"),
            vec![""]
        );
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
