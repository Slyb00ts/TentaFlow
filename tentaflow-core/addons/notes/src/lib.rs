// =============================================================================
// File: addons/notes/src/lib.rs
// Purpose: Notes addon (WASM) entry points and action dispatch. Notes CRUD
//          with ACL shares lives in db.rs; the three-column panel
//          (list | editor | links) is rendered in ui.rs via the ui_v1 catalog;
//          the auto-graph pipeline (chunk + embed, entity extraction, note
//          links, entity merge, vector outbox) lives in analysis.rs and is
//          driven by the service tick (on_tick), which also tells open panels
//          their links panel changed (links.rs). The note text is a
//          collaborative document whose room Core keeps: Core hands the
//          materialized documents to on_collab_materialize and asks
//          on_collab_access who may still open one and on_file_access who
//          may read a note's attachments (access.rs).
// =============================================================================

mod access;
mod analysis;
mod blocks;
pub mod db;
pub mod drafts;
pub mod errors;
pub mod feed;
pub mod folders;
pub mod fts;
mod index;
pub mod jobs;
mod links;
pub mod markup;
#[cfg(test)]
mod migration_tests;
pub mod node;
mod search;
pub mod tags;
#[cfg(test)]
mod testdb;
pub mod trash;
mod ui;
mod ui_graph;
mod ui_links;
mod ui_search;
mod ui_share;
mod ui_workspace;
pub mod wikilinks;

use serde_json::json;
use tentaflow_addon_sdk::{log, read_json_tool_request, read_string, write_json_response};

/// Id of the user this pooled instance currently acts for (the host binds the
/// instance to the opening/acting user before each lifecycle call).
fn current_user_id() -> Option<String> {
    tentaflow_addon_sdk::get_current_user()
        .ok()
        .and_then(|user| user.id)
        .filter(|id| !id.is_empty())
}

// =============================================================================
// Lifecycle exports
// =============================================================================

#[no_mangle]
pub extern "C" fn on_install() -> i32 {
    ui::begin_call();
    log::info("notes: installed");
    0
}

#[no_mangle]
pub extern "C" fn on_start() -> i32 {
    ui::begin_call();
    // The shell is NOT rendered here: on_start never receives the
    // host-assigned panel epoch. on_panel_open (called on every open,
    // including cold starts) is the single canonical render entry.
    log::info("notes: started");
    0
}

#[no_mangle]
pub extern "C" fn on_stop() -> i32 {
    ui::begin_call();
    log::info("notes: stopped");
    0
}

/// Events Core hands this addon directly: `collab.created` (the first edit
/// of a draft created the note) shows the note's controls in its author's
/// tabs and marks a note a dictation created. Anything else is not subscribed to and is ignored.
#[no_mangle]
pub extern "C" fn on_event(event_ptr: i32, event_len: i32) -> i32 {
    ui::begin_call();
    let delivery = match tentaflow_addon_sdk::read_event_delivery(event_ptr, event_len) {
        Ok(d) => d,
        Err(e) => {
            log::warn(&format!("notes: on_event input: {e}"));
            return 1;
        }
    };
    if let (Some(created), Some(author)) = (
        tentaflow_addon_sdk::collab_created(&delivery),
        delivery.source_user.as_deref(),
    ) {
        if created.store == index::COLLAB_STORE && crate::ui::valid_note_id(&created.doc_id) {
            ui_workspace::note_created(author, &created.doc_id);
        }
    }
    if let Some(dictated) = tentaflow_addon_sdk::collab_dictated(&delivery) {
        if dictated.store == index::COLLAB_STORE && crate::ui::valid_note_id(&dictated.doc_id) {
            db::mark_dictated(&dictated.doc_id);
        }
    }
    0
}

/// Panel (re)open: render the shell plus all three column slots under the
/// epoch of the opening tab.
#[no_mangle]
pub extern "C" fn on_panel_open(
    panel_id_ptr: i32,
    panel_id_len: i32,
    epoch: i64,
    ctx_ptr: i32,
    ctx_len: i32,
) -> i32 {
    ui::begin_call();
    let panel_id = read_string(panel_id_ptr, panel_id_len);
    if panel_id != ui::PANEL_ID {
        log::warn(&format!("notes: on_panel_open unknown panel '{panel_id}'"));
        return 0;
    }
    let user_id = current_user_id().unwrap_or_default();
    ui::set_session_user(Some(&user_id));
    ui::set_call_epoch(epoch as u64);
    let open_ctx = tentaflow_addon_sdk::ui_v1::panel_open_context(ctx_ptr, ctx_len);
    ui::open_panel(epoch as u64, open_ctx.as_ref());
    0
}

/// Text of a materialization batch up to which `on_collab_materialize`
/// indexes and fans out itself; a larger batch waits for the next tick.
const INLINE_INDEX_BYTES: usize = 1024 * 1024;

/// Core hands over materialized documents (title, canonical markdown, state
/// vector); they become the node-local note_view. 0 = stored, anything else
/// makes Core retry.
#[no_mangle]
pub extern "C" fn on_collab_materialize(in_ptr: i32, in_len: i32) -> i32 {
    ui::begin_call();
    let input = match tentaflow_addon_sdk::read_collab_materialize(in_ptr, in_len) {
        Ok(input) => input,
        Err(e) => {
            log::warn(&format!("notes: on_collab_materialize input: {e}"));
            return 1;
        }
    };
    match index::store_materialized(&input) {
        Ok(()) => {
            // The readers' open tabs get the new text now instead of on the
            // next tick; the index goes first, since a fan-out never passes
            // it. A large batch leaves both to the tick: this export runs
            // under a 10 s deadline, and indexing megabytes of text after
            // storing them would cut the call off and make Core retry a
            // write that already landed.
            let bytes: usize = input.docs.iter().map(|d| d.markdown.len()).sum();
            if bytes <= INLINE_INDEX_BYTES {
                index::run_batch();
                feed::fan_out();
            }
            0
        }
        Err(e) => {
            log::warn(&format!(
                "notes: on_collab_materialize ({} docs): {}",
                input.docs.len(),
                e.log_text()
            ));
            1
        }
    }
}

/// Core asks who may still open documents after a replicated write that may
/// change access (shares, trash, purge). A pair left out of the answer is no
/// access; the rule (trash = read-only) lives in access.rs.
#[no_mangle]
pub extern "C" fn on_collab_access(
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    ui::begin_call();
    let reply = match tentaflow_addon_sdk::read_collab_access(in_ptr, in_len) {
        Ok(input) => access::answer(&input),
        Err(e) => {
            log::warn(&format!("notes: on_collab_access input: {e}"));
            tentaflow_addon_sdk::CollabAccessOutput {
                answers: Vec::new(),
            }
        }
    };
    tentaflow_addon_sdk::write_collab_access(out_ptr, out_cap, out_len_ptr, &reply)
}

/// Core asks whether users may read the attachments of notes; the scope of
/// an attachment is its note.
#[no_mangle]
pub extern "C" fn on_file_access(
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    ui::begin_call();
    let reply = match tentaflow_addon_sdk::read_file_access(in_ptr, in_len) {
        Ok(input) => access::answer_files(&input),
        Err(e) => {
            log::warn(&format!("notes: on_file_access input: {e}"));
            tentaflow_addon_sdk::FileAccessOutput {
                answers: Vec::new(),
            }
        }
    };
    tentaflow_addon_sdk::write_file_access(out_ptr, out_cap, out_len_ptr, &reply)
}

/// Notes analysed per service tick. One embed + extract pass keeps a tick
/// short, so stopping the addon never waits behind a long batch.
const ANALYSIS_PER_TICK: usize = 1;

/// Service tick: the only place the analysis queue is drained. A click never
/// runs analysis, since one embed + extract pass takes longer than a UI
/// handler may. The tick acts for no tab, so it renders no panel content: it
/// flags the links panels whose data changed (by this analysis or by any
/// action) in the open panels of the notes' readers, and each tab repaints
/// its own panel from its own session.
///
/// Order: the derived index first (a fan-out never passes it, so every item
/// carries its tags), then the fan-out of changes to the readers' tabs,
/// which must not wait behind a slow analysis pass, and the membership
/// check, then analysis, the links-panel notices, the trash retention and
/// the expiry of abandoned draft ids.
#[no_mangle]
pub extern "C" fn on_tick(_timestamp_ms: i64) -> i32 {
    ui::begin_call();
    index::run_batch();
    feed::fan_out();
    feed::watch_members();
    analysis::process_queue(ANALYSIS_PER_TICK);
    links::announce_pending();
    trash::retention_batch();
    drafts::expire();
    0
}

// =============================================================================
// Tool / UI action dispatcher
// =============================================================================

#[no_mangle]
pub extern "C" fn on_request(
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    ui::begin_call();
    let request = match read_json_tool_request(input_ptr, input_len) {
        Ok(request) => request,
        Err(e) => {
            let error = json!({"ok": false, "error": format!("request parse error: {e}")});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error);
        }
    };

    let tool_name = request.tool.as_str();
    let params = request.params;

    // UI actions arrive as tool "ui.<panel>.<action>". The per-call user id and
    // the host-validated panel epoch must be adopted BEFORE the action runs -
    // pooled instances may carry another session's statics.
    if let Some(action_id) = tool_name.strip_prefix("ui.main.") {
        ui::set_session_user(Some(&request.user_id));
        // Without its tab's epoch an action could only address the epoch the
        // previous call left behind, i.e. another tab.
        let Some(epoch) = params.get("__panel_epoch").and_then(|v| v.as_u64()) else {
            let error = json!({"ok": false, "error": "UI action without __panel_epoch"});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error);
        };
        ui::set_call_epoch(epoch);
        let result = ui::handle_ui_action(action_id, &params);
        return write_json_response(out_ptr, out_cap, out_len_ptr, &result);
    }

    // Background jobs started by a panel action (`job.<name>`). Core runs them
    // as the user whose action started them; the epoch in the params
    // addresses the job's progress to the tab that started it.
    if let Some(job) = tool_name.strip_prefix("job.") {
        let user_id = request.user_id.as_str();
        ui::set_session_user(Some(user_id));
        let Some(epoch) = params.get(jobs::JOB_EPOCH_PARAM).and_then(|v| v.as_u64()) else {
            let error = json!({"ok": false, "error": "job without panel epoch"});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error);
        };
        ui::set_call_epoch(epoch);
        let result = jobs::handle(job, &params, user_id);
        return write_json_response(out_ptr, out_cap, out_len_ptr, &result);
    }

    // Flow Builder blocks: tool "block.notes.*", params = the FlowEnvelope,
    // the acting user is the flow execution's user (never system).
    let request_user = request.user_id.as_str();
    if let Some(block_type) = tool_name.strip_prefix("block.") {
        let result = blocks::handle_flow_block(block_type, &params, request_user);
        return write_json_response(out_ptr, out_cap, out_len_ptr, &result);
    }

    // LLM tools sharing the block handlers (search/create/append/related).
    if let Some(result) = blocks::handle_tool(tool_name, &params, request_user) {
        return write_json_response(out_ptr, out_cap, out_len_ptr, &result);
    }

    let result = json!({"ok": false, "error": format!("unknown tool: {tool_name}")});
    write_json_response(out_ptr, out_cap, out_len_ptr, &result)
}

#[cfg(test)]
mod tests {
    /// A click must never run analysis: the UI modules hold no call of the
    /// queue drain, and the crate root calls it once, from `on_tick`. The
    /// needle is assembled so this test does not count itself.
    #[test]
    fn analysis_runs_from_the_tick_only() {
        let needle = concat!("process_", "queue(");
        for (name, source) in [
            ("ui.rs", include_str!("ui.rs")),
            ("ui_search.rs", include_str!("ui_search.rs")),
            ("ui_graph.rs", include_str!("ui_graph.rs")),
            ("ui_share.rs", include_str!("ui_share.rs")),
            ("ui_workspace.rs", include_str!("ui_workspace.rs")),
            ("ui_links.rs", include_str!("ui_links.rs")),
            ("blocks.rs", include_str!("blocks.rs")),
        ] {
            assert!(!source.contains(needle), "{name} drains the analysis queue");
        }
        let root = include_str!("lib.rs");
        assert_eq!(root.matches(needle).count(), 1);
        let tick = root.find("fn on_tick").expect("on_tick export");
        let call = root.find(needle).expect("queue drain");
        assert!(call > tick, "the queue drain is not inside on_tick");
    }
}
