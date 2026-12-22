// =============================================================================
// File: addons/sdk-showcase/src/n2.rs
// Purpose: the "n2" panel - a workspace demo of every N2 mechanism, built so
//          browser tests can drive it: local tabs, a resizable Split with
//          its width in `__ui`, a Tree, a modal, Copy and Confirm, all
//          without a round trip; `__ui` persistence; a 10 000-row collection
//          in a virtual List with a client-side query, sent in chunked
//          CollectionDeltas; i18n texts; shortcuts; and a deliberately slow
//          serial action next to a fast one for the 2 s hard limit.
// Example:
//   n2::open(epoch);                                   // from on_panel_open("n2")
//   n2::handle_action("n2-row-touch", epoch, &params); // from on_request
// =============================================================================

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tentaflow_addon_sdk::prelude::*;
use tentaflow_addon_sdk::ui_v1 as ui;

use ui::Box as UiBox;
use ui::CachePolicy;
use ui::PanelOpenContext;
use ui::Value as CborValue;
use ui::{
    Accessibility, ActionLane, Badge, BadgeVariant, BindRef, BindSpec, BoxStyle, Button,
    ButtonSize, ButtonVariant, CborMap, CollectionDecl, CollectionDelta, CollectionQuery, Command,
    Component, Density, DimensionToken, EventKind, FailurePolicy, FlexAlign, FlexDirection,
    Handler, HandlerMap, Heading, I18nArg, Input, InputSize, InputType, IntoComponentError, List,
    LocalAction, Modal, ModalSize, Overflow, PanelShell, PatchOp, PatchOpKind, PersistField,
    PersistShape, QueryCondition,
    QueryOp, SearchBox, SearchVariant, ShortcutDecl, SlotContent, SlotDecl, SlotDefault,
    SlotSemantics, SlotVisibility, Spacing, Split, SplitDivider, SplitOrientation, SplitSize,
    StateEntry, StatePath, TabItem, Tabs, TabsVariant, TemplateDecl, TestId, Text, TextStyle, Tone,
    Tree, TreeVariant, UiDecl, UiPayload, COLLECTION_DELTA_MAX_ITEMS, COLLECTION_MAX_ITEMS,
};

// =============================================================================
// Identifiers a browser test targets
// =============================================================================

pub const PANEL_ID: &str = "n2";
/// Panel the "back" button returns to.
const CATALOG_PANEL_ID: &str = "main";

/// The keyed collection and its row template.
pub const COLLECTION_ID: &str = "rows";
const ROW_TEMPLATE_ID: &str = "n2-row";

/// Split panes (static slot fragments) and the modal body (overlay slot).
const SIDE_SLOT: &str = "n2-side";
const MAIN_SLOT: &str = "n2-main";
const MODAL_BODY_SLOT: &str = "n2-modal-body";
/// `Tabs.content_slot`: every tab renders a template, so nothing fills it.
const TAB_HOST_SLOT: &str = "n2-tab-host";

const TAB_LAYOUT: &str = "layout";
const TAB_ROWS: &str = "rows";
const TAB_LIMITS: &str = "limits";
const TAB_LAYOUT_TEMPLATE: &str = "n2-tab-layout";
const TAB_ROWS_TEMPLATE: &str = "n2-tab-rows";
const TAB_LIMITS_TEMPLATE: &str = "n2-tab-limits";

/// Backend actions of the panel.
const ACTION_ROW_TOUCH: &str = "n2-row-touch";
const ACTION_ROWS_REMOVE: &str = "n2-rows-remove";
const ACTION_ROWS_RESTORE: &str = "n2-rows-restore";
const ACTION_ROWS_RELOAD: &str = "n2-rows-reload";
const ACTION_SLOW: &str = "n2-slow";
const ACTION_FAST: &str = "n2-fast";

/// Client-owned view state (`__ui`), written only by the browser.
const UI_TAB: &str = "__ui.n2_tab";
const UI_SPLIT_SIZE: &str = "__ui.split_size";
const UI_TREE_EXPANDED: &str = "__ui.tree_expanded";
const UI_TREE_SELECTED: &str = "__ui.tree_selected";
const UI_SEARCH: &str = "__ui.search";
const UI_ID_PREFIX: &str = "__ui.id_prefix";
const UI_CATEGORY: &str = "__ui.category";
const UI_CONFIRMED: &str = "__ui.n2_confirmed";
/// Reserved path the dashboard watches for focus mode (plan G13).
const UI_FOCUS_MODE: &str = "__ui.__focus_mode";

/// Addon-owned state of the panel.
const STATE_TREE: &str = "n2.tree";
const STATE_ROWS_VERSION: &str = "n2.rows_version";
const STATE_FAST_RUNS: &str = "n2.fast_runs";
const STATE_SLOW_RUNS: &str = "n2.slow_runs";
const STATE_FAST_ECHO: &str = "n2.fast_echo";

const KV_FAST_RUNS: &str = "n2_fast_runs";
const KV_SLOW_RUNS: &str = "n2_slow_runs";

const SHORTCUT_FOCUS: &str = "Mod+Shift+E";
const SHORTCUT_DIALOG: &str = "Alt+Shift+D";

// =============================================================================
// Collection data and its sequence numbers
// =============================================================================

/// Rows of the demo collection; ids are `row-00000` .. `row-09999`.
pub const ROW_COUNT: u32 = COLLECTION_MAX_ITEMS;
/// Height of one virtual row in CSS pixels.
const ROW_HEIGHT_PX: u32 = 40;
/// Items per reset chunk. Every row is bounded (fixed-width id, title from a
/// fixed word list, small numbers), so 2500 rows stay far below
/// `COLLECTION_CHUNK_TARGET_BYTES`; the unit tests measure the worst case.
const RESET_CHUNK_ITEMS: usize = 2500;
/// `seq` of a collection version is `version * SEQ_STRIDE`. A reset of
/// version `v` takes the `seq`s just below `v * SEQ_STRIDE`, one per chunk,
/// so only a multiple of the stride is a complete version and a cursor of a
/// half-loaded reset is never mistaken for one.
const SEQ_STRIDE: u64 = 8;

const TITLE_WORDS: [&str; 12] = [
    "Żółw",
    "Łódź",
    "Kraków",
    "Gęś",
    "Źdźbło",
    "Ćma",
    "Ślimak",
    "Ożarów",
    "Orbit",
    "Kernel",
    "Vector",
    "Signal",
];
const CATEGORIES: [&str; 4] = ["alpha", "beta", "gamma", "delta"];

/// Wire `seq` of a complete collection version.
pub fn version_seq(version: u64) -> u64 {
    version * SEQ_STRIDE
}

pub fn row_id(index: u32) -> String {
    format!("row-{index:05}")
}

/// Index of a row id this collection holds, or `None` for anything else.
pub fn row_index(id: &str) -> Option<u32> {
    let digits = id.strip_prefix("row-")?;
    if digits.len() != 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok().filter(|i| *i < ROW_COUNT)
}

/// One collection item: a map with the text `id` the collection keys on.
pub fn row_item(index: u32, edits: u32) -> CborValue {
    let i = index as usize;
    let title = format!(
        "{} {} {index}",
        TITLE_WORDS[i % TITLE_WORDS.len()],
        TITLE_WORDS[(i / TITLE_WORDS.len()) % TITLE_WORDS.len()]
    );
    let text = |s: &str| CborValue::Text(s.into());
    CborValue::Map(vec![
        (text("id"), CborValue::Text(row_id(index))),
        (text("title"), CborValue::Text(title)),
        (
            text("category"),
            text(CATEGORIES[(i * 7) % CATEGORIES.len()]),
        ),
        (text("rank"), CborValue::U64(((index as u64) * 7919) % 1000)),
        (text("edits"), CborValue::U64(edits as u64)),
    ])
}

/// What an action changed in one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowOverride {
    edits: u32,
    removed: bool,
}

/// The collection at one version: rows actions changed, keyed by index.
struct RowsState {
    version: u64,
    overrides: HashMap<u32, RowOverride>,
}

impl RowsState {
    fn items(&self) -> Vec<CborValue> {
        (0..ROW_COUNT)
            .filter_map(|index| match self.overrides.get(&index) {
                Some(o) if o.removed => None,
                Some(o) => Some(row_item(index, o.edits)),
                None => Some(row_item(index, 0)),
            })
            .collect()
    }
}

/// Every row fits one version's `seq` range in reset chunks, and a chunk
/// stays within the per-delta item cap.
const _: () = assert!(ROW_COUNT as usize <= RESET_CHUNK_ITEMS * SEQ_STRIDE as usize);
const _: () = assert!(RESET_CHUNK_ITEMS <= COLLECTION_DELTA_MAX_ITEMS);

/// Why a version's items cannot be sent as chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkError {
    /// Version 0 has no `seq` range: versions start at 1.
    NoVersion,
    /// More chunks than the `SEQ_STRIDE` `seq`s one version owns; the extra
    /// ones would reuse `seq`s of the previous version.
    TooManyChunks(usize),
}

/// The deltas that bring a client to `version` with `upserts`, at most
/// `RESET_CHUNK_ITEMS` each. They take the `seq`s just below the version's
/// own, so only the last ends on a complete version: a client cut off midway
/// holds a cursor `resume_plan` never mistakes for one. With `reset` the
/// first drops the client's copy; without it the first continues the
/// previous version. Each continues the one before (`base_seq` = previous
/// `seq`), and the last is the `final_chunk`.
pub fn version_chunks(
    epoch: u64,
    version: u64,
    reset: bool,
    upserts: Vec<CborValue>,
) -> Result<Vec<CollectionDelta>, ChunkError> {
    if version == 0 {
        return Err(ChunkError::NoVersion);
    }
    let chunks: Vec<Vec<CborValue>> = if upserts.is_empty() {
        vec![Vec::new()]
    } else {
        let mut rest = upserts;
        let mut out = Vec::with_capacity(rest.len().div_ceil(RESET_CHUNK_ITEMS));
        while !rest.is_empty() {
            let tail = rest.split_off(rest.len().min(RESET_CHUNK_ITEMS));
            out.push(std::mem::replace(&mut rest, tail));
        }
        out
    };
    let count = chunks.len() as u64;
    if count > SEQ_STRIDE {
        return Err(ChunkError::TooManyChunks(chunks.len()));
    }
    let target = version_seq(version);
    let first_seq = target + 1 - count;
    Ok(chunks
        .into_iter()
        .enumerate()
        .map(|(i, upserts)| {
            let seq = first_seq + i as u64;
            let base_seq = if i == 0 && !reset {
                version_seq(version - 1)
            } else {
                seq - 1
            };
            CollectionDelta {
                origin: None,
                addon_id: crate::ADDON_ID.into(),
                panel_id: PANEL_ID.into(),
                panel_epoch: epoch,
                collection_id: COLLECTION_ID.into(),
                base_seq,
                seq,
                upserts,
                removes: Vec::new(),
                reset: reset && i == 0,
                final_chunk: seq == target,
            }
        })
        .collect())
}

/// The deltas that replace a client's copy with `items` at `version`.
pub fn reset_chunks(
    epoch: u64,
    version: u64,
    items: Vec<CborValue>,
) -> Result<Vec<CollectionDelta>, ChunkError> {
    version_chunks(epoch, version, true, items)
}

/// The delta taking a client from complete version `from` to `version`.
pub fn change_delta(
    epoch: u64,
    from: u64,
    version: u64,
    upserts: Vec<CborValue>,
    removes: Vec<String>,
) -> CollectionDelta {
    CollectionDelta {
        origin: None,
        addon_id: crate::ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: epoch,
        collection_id: COLLECTION_ID.into(),
        base_seq: version_seq(from),
        seq: version_seq(version),
        upserts,
        removes,
        reset: false,
        final_chunk: true,
    }
}

// =============================================================================
// Durable collection storage (migration 002_n2_rows.sql)
// =============================================================================

fn sql_int(row: &SqlRow, i: usize) -> Option<i64> {
    row.get(i).and_then(SqlValue::as_i64)
}

fn load_rows() -> Result<RowsState, AbiError> {
    let version = current_version()?;
    let mut overrides = HashMap::new();
    for row in sql_query("SELECT id, edits, removed FROM n2_rows", &[])? {
        let Some(index) = row.first().and_then(SqlValue::as_str).and_then(row_index) else {
            continue;
        };
        overrides.insert(
            index,
            RowOverride {
                edits: sql_int(&row, 1).unwrap_or(0).clamp(0, u32::MAX as i64) as u32,
                removed: sql_int(&row, 2).unwrap_or(0) != 0,
            },
        );
    }
    Ok(RowsState { version, overrides })
}

fn current_version() -> Result<u64, AbiError> {
    let row = sql_query_one("SELECT version FROM n2_meta WHERE name = 'rows'", &[])?
        .ok_or(AbiError::SqlNoResult)?;
    sql_int(&row, 0)
        .filter(|v| *v > 0)
        .map(|v| v as u64)
        .ok_or(AbiError::Operation)
}

const BUMP_VERSION: &str = "UPDATE n2_meta SET version = version + 1 WHERE name = 'rows'";

/// Version and override of one row, read after the transaction that wrote
/// them. A concurrent change in between only costs the client a resync: its
/// next delta would not continue the cursor.
fn read_row(id: &str) -> Result<(u64, RowOverride), AbiError> {
    let row = sql_query_one(
        "SELECT version, edits, removed FROM n2_rows WHERE id = ?",
        &[SqlValue::String(id.into())],
    )?
    .ok_or(AbiError::SqlNoResult)?;
    let version = sql_int(&row, 0)
        .filter(|v| *v > 1)
        .ok_or(AbiError::Operation)? as u64;
    Ok((
        version,
        RowOverride {
            edits: sql_int(&row, 1).unwrap_or(0).clamp(0, u32::MAX as i64) as u32,
            removed: sql_int(&row, 2).unwrap_or(0) != 0,
        },
    ))
}

/// One more edit of a row (a removed row comes back): the new version and
/// the row's item.
fn touch_row(index: u32) -> Result<(u64, CborValue), AbiError> {
    let id = SqlValue::String(row_id(index));
    sql_transaction(&[
        (BUMP_VERSION, &[]),
        (
            "INSERT INTO n2_rows (id, edits, removed, version) \
             VALUES (?, 1, 0, (SELECT version FROM n2_meta WHERE name = 'rows')) \
             ON CONFLICT(id) DO UPDATE SET edits = edits + 1, removed = 0, \
             version = excluded.version",
            std::slice::from_ref(&id),
        ),
    ])?;
    let (version, row) = read_row(&row_id(index))?;
    Ok((version, row_item(index, row.edits)))
}

/// Removes the lowest row still present; `None` when every row is gone.
fn remove_first_row() -> Result<Option<(u64, String)>, AbiError> {
    let state = load_rows()?;
    let Some(index) = (0..ROW_COUNT).find(|i| !state.overrides.get(i).is_some_and(|o| o.removed))
    else {
        return Ok(None);
    };
    let id = SqlValue::String(row_id(index));
    sql_transaction(&[
        (BUMP_VERSION, &[]),
        (
            "INSERT INTO n2_rows (id, edits, removed, version) \
             VALUES (?, 0, 1, (SELECT version FROM n2_meta WHERE name = 'rows')) \
             ON CONFLICT(id) DO UPDATE SET removed = 1, version = excluded.version",
            std::slice::from_ref(&id),
        ),
    ])?;
    let (version, _) = read_row(&row_id(index))?;
    Ok(Some((version, row_id(index))))
}

/// Brings every removed row back in one version; `None` when none was removed.
fn restore_rows() -> Result<Option<(u64, Vec<CborValue>)>, AbiError> {
    let removed: Vec<(u32, u32)> = load_rows()?
        .overrides
        .into_iter()
        .filter(|(_, o)| o.removed)
        .map(|(index, o)| (index, o.edits))
        .collect();
    if removed.is_empty() {
        return Ok(None);
    }
    sql_transaction(&[
        (BUMP_VERSION, &[]),
        (
            "UPDATE n2_rows SET removed = 0, \
             version = (SELECT version FROM n2_meta WHERE name = 'rows') WHERE removed = 1",
            &[],
        ),
    ])?;
    let version = current_version()?;
    let mut items: Vec<(u32, u32)> = removed;
    items.sort_unstable();
    Ok(Some((
        version,
        items
            .into_iter()
            .map(|(i, edits)| row_item(i, edits))
            .collect(),
    )))
}

/// Upserted items and removed ids of one delta.
type Changes = (Vec<CborValue>, Vec<String>);

/// Rows changed after complete version `from`: upserts of the present ones
/// and removes of the gone ones. Read after the version the delta claims, so
/// it may also carry a newer change; a later delta repeating it is harmless.
/// `None` when more changed than one delta may carry.
fn changes_since(from: u64) -> Result<Option<Changes>, AbiError> {
    let rows = sql_query(
        "SELECT id, edits, removed FROM n2_rows WHERE version > ? ORDER BY id",
        &[SqlValue::I64(from as i64)],
    )?;
    if rows.len() > COLLECTION_DELTA_MAX_ITEMS {
        return Ok(None);
    }
    let (mut upserts, mut removes) = (Vec::new(), Vec::new());
    for row in rows {
        let Some(index) = row.first().and_then(SqlValue::as_str).and_then(row_index) else {
            continue;
        };
        if sql_int(&row, 2).unwrap_or(0) != 0 {
            removes.push(row_id(index));
        } else {
            let edits = sql_int(&row, 1).unwrap_or(0).clamp(0, u32::MAX as i64) as u32;
            upserts.push(row_item(index, edits));
        }
    }
    Ok(Some((upserts, removes)))
}

// =============================================================================
// Sending
// =============================================================================

fn send(payload: &UiPayload) -> bool {
    match ui::render(payload) {
        Ok(()) => true,
        Err(e) => {
            log::warn(&format!("n2: ui message not delivered: {e}"));
            false
        }
    }
}

fn patch(epoch: u64, ops: Vec<(&str, CborValue)>) {
    let ops = ops
        .into_iter()
        .map(|(path, value)| PatchOp {
            path: ui::state_path(path),
            op: PatchOpKind::Set { value },
        })
        .collect();
    if let Err(e) = ui::render_state_patch(crate::ADDON_ID, PANEL_ID, epoch, ops) {
        log::warn(&format!("n2: state patch not delivered: {e}"));
    }
}

/// Sends deltas in order and reports whether Core accepted all of them.
/// Stops at the first refused one: the rest would not continue it.
fn send_deltas(deltas: Vec<CollectionDelta>) -> bool {
    deltas
        .into_iter()
        .all(|delta| send(&UiPayload::CollectionDelta(delta)))
}

/// Sends a version's chunks; `false` when they cannot be built or Core
/// refused one.
fn send_chunks(chunks: Result<Vec<CollectionDelta>, ChunkError>) -> bool {
    match chunks {
        Ok(deltas) => send_deltas(deltas),
        Err(e) => {
            log::error(&format!("n2: collection version not sendable: {e:?}"));
            false
        }
    }
}

/// Sends the whole collection as a reset, chunk by chunk.
fn send_reset(epoch: u64, state: &RowsState) -> bool {
    send_chunks(reset_chunks(epoch, state.version, state.items()))
}

/// The version patch follows a change only once the client was sent all of
/// it: a counter ahead of the rows the tab holds would claim a version the
/// collection never reached there.
fn patch_version_after(epoch: u64, delivered: bool, version: u64) -> bool {
    if delivered {
        patch(epoch, vec![(STATE_ROWS_VERSION, CborValue::U64(version))]);
    }
    delivered
}

/// Renders the panel for a tab that opened it: shell, modal body, then the
/// collection - as much of it as the tab is missing. `ctx` is the browser's
/// open context; `None` (an open from no browser) means the tab holds
/// nothing.
pub fn open(epoch: u64, ctx: Option<&PanelOpenContext>) {
    let version = current_version()
        .map_err(|e| log::warn(&format!("n2: collection unavailable: {e:?}")))
        .ok();
    let shell = match build_shell(
        epoch,
        version.unwrap_or(0),
        read_counter(KV_FAST_RUNS),
        read_counter(KV_SLOW_RUNS),
    ) {
        Ok(shell) => shell,
        Err(e) => {
            log::error(&format!("n2: panel shell does not encode: {e}"));
            return;
        }
    };
    if !send(&UiPayload::PanelShell(shell)) {
        return;
    }
    send_modal_body(epoch);
    let Some(version) = version else { return };
    let from = match resume_plan(rows_cursor(ctx), version) {
        Resume::Current => return,
        Resume::CatchUp { from } => from,
        Resume::Reset => return send_full(epoch),
    };
    match changes_since(from) {
        Ok(Some((upserts, removes))) => {
            send(&UiPayload::CollectionDelta(change_delta(
                epoch, from, version, upserts, removes,
            )));
        }
        // More changed than one delta carries: a reset is the shorter way.
        Ok(None) => send_full(epoch),
        Err(e) => log::warn(&format!(
            "n2: changes since version {from} unavailable: {e:?}"
        )),
    }
}

fn send_full(epoch: u64) {
    match load_rows() {
        Ok(state) => {
            send_reset(epoch, &state);
        }
        Err(e) => log::warn(&format!("n2: collection unavailable: {e:?}")),
    }
}

/// The `seq` the tab holds for the `rows` collection, if it holds any.
fn rows_cursor(ctx: Option<&PanelOpenContext>) -> Option<u64> {
    ctx?.collection_cursors
        .iter()
        .find(|c| c.collection_id == COLLECTION_ID)
        .map(|c| c.seq)
}

/// What a reopened tab needs of the collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// The tab holds the current version: send nothing.
    Current,
    /// The tab holds an older complete version: send what changed since.
    CatchUp { from: u64 },
    /// No cursor, a cursor inside an unfinished reset, or one this addon
    /// never issued (a newer version than it knows): start over.
    Reset,
}

pub fn resume_plan(cursor: Option<u64>, version: u64) -> Resume {
    let Some(cursor) = cursor else {
        return Resume::Reset;
    };
    if cursor == version_seq(version) {
        return Resume::Current;
    }
    let from = cursor / SEQ_STRIDE;
    if cursor % SEQ_STRIDE == 0 && from > 0 && from < version {
        Resume::CatchUp { from }
    } else {
        Resume::Reset
    }
}

/// The modal body carries the Copy button, which only an admin-approved
/// addon may use; Core refuses the fragment otherwise, and the body without
/// it says why.
fn send_modal_body(epoch: u64) {
    for with_copy in [true, false] {
        let fragment = match modal_body(with_copy) {
            Ok(fragment) => fragment,
            Err(e) => {
                log::error(&format!("n2: modal body does not encode: {e}"));
                return;
            }
        };
        let content = SlotContent {
            addon_id: crate::ADDON_ID.into(),
            panel_id: PANEL_ID.into(),
            panel_epoch: epoch,
            slot_id: MODAL_BODY_SLOT.into(),
            fragment,
            state_overlay: None,
        };
        if send(&UiPayload::SlotContent(content)) {
            return;
        }
    }
}

// =============================================================================
// Actions
// =============================================================================

/// Runs a backend action of the "n2" panel. Every answer goes to the tab
/// that called, under its epoch.
pub fn handle_action(action_id: &str, epoch: u64, params: &Value) -> Value {
    match action_id {
        ACTION_ROW_TOUCH => {
            let Some(index) = params.get("id").and_then(Value::as_str).and_then(row_index) else {
                return json!({"ok": false, "error": "id must name a row of the collection"});
            };
            match touch_row(index) {
                Ok((version, item)) => {
                    let sent = send_deltas(vec![change_delta(
                        epoch,
                        version - 1,
                        version,
                        vec![item],
                        Vec::new(),
                    )]);
                    let delivered = patch_version_after(epoch, sent, version);
                    json!({"ok": true, "version": version, "id": row_id(index), "delivered": delivered})
                }
                Err(e) => sql_failure("touch", e),
            }
        }
        ACTION_ROWS_REMOVE => match remove_first_row() {
            Ok(Some((version, id))) => {
                let sent = send_deltas(vec![change_delta(
                    epoch,
                    version - 1,
                    version,
                    Vec::new(),
                    vec![id.clone()],
                )]);
                let delivered = patch_version_after(epoch, sent, version);
                json!({"ok": true, "version": version, "removed": id, "delivered": delivered})
            }
            Ok(None) => json!({"ok": true, "removed": null}),
            Err(e) => sql_failure("remove", e),
        },
        ACTION_ROWS_RESTORE => match restore_rows() {
            Ok(Some((version, items))) => {
                // Every row may have been removed, far more than one delta
                // carries: the restore goes out in chunks of one version.
                let restored = items.len();
                let sent = send_chunks(version_chunks(epoch, version, false, items));
                let delivered = patch_version_after(epoch, sent, version);
                json!({"ok": true, "version": version, "restored": restored, "delivered": delivered})
            }
            Ok(None) => json!({"ok": true, "restored": 0}),
            Err(e) => sql_failure("restore", e),
        },
        ACTION_ROWS_RELOAD => match load_rows() {
            Ok(state) => {
                let sent = send_reset(epoch, &state);
                let delivered = patch_version_after(epoch, sent, state.version);
                json!({"ok": true, "version": state.version, "delivered": delivered})
            }
            Err(e) => sql_failure("reload", e),
        },
        ACTION_SLOW => run_slow(epoch),
        ACTION_FAST => {
            let runs = bump_counter(KV_FAST_RUNS);
            // `include_state` delivers the `__ui` value keyed by its dotted path.
            let node = params
                .get(UI_TREE_SELECTED)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            patch(
                epoch,
                vec![
                    (STATE_FAST_RUNS, CborValue::U64(runs)),
                    (STATE_FAST_ECHO, CborValue::Text(node.clone())),
                ],
            );
            json!({"ok": true, "runs": runs, "node": node})
        }
        other => json!({"ok": false, "error": format!("unknown n2 action: {other}")}),
    }
}

fn sql_failure(stage: &str, e: AbiError) -> Value {
    log::warn(&format!("n2: {stage} failed: {e:?}"));
    json!({"ok": false, "stage": stage, "abi_error": e.as_i32()})
}

/// How long the slow action keeps working, past the 2 s budget of the
/// serial lane.
const SLOW_ACTION_RUN: Duration = Duration::from_secs(3);
/// One wait of the slow action. The epoch deadline interrupts guest code
/// only, so the action returns to its own loop every millisecond; a single
/// 3 s host wait would run to its end before the trap could fire. Waiting
/// instead of spinning keeps the run far below the call's fuel budget,
/// which a 3 s compute loop would exhaust first.
const SLOW_ACTION_SLICE: Duration = Duration::from_millis(1);

fn run_slow(epoch: u64) -> Value {
    let started = Instant::now();
    while started.elapsed() < SLOW_ACTION_RUN {
        std::thread::sleep(SLOW_ACTION_SLICE);
    }
    // Reached only where the hard limit is not enforced.
    let runs = bump_counter(KV_SLOW_RUNS);
    patch(epoch, vec![(STATE_SLOW_RUNS, CborValue::U64(runs))]);
    json!({"ok": true, "runs": runs, "elapsed_ms": started.elapsed().as_millis() as u64})
}

fn read_counter(key: &str) -> u64 {
    store_get(key)
        .ok()
        .flatten()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn bump_counter(key: &str) -> u64 {
    let next = read_counter(key) + 1;
    if let Err(e) = store_set(key, &next.to_string()) {
        log::warn(&format!("n2: counter {key} not stored: {e}"));
    }
    next
}

// =============================================================================
// Component helpers
// =============================================================================

type Built<T> = Result<T, IntoComponentError>;

fn t(key: &str) -> BindRef {
    BindRef::I18n {
        key: key.into(),
        args: Vec::new(),
    }
}

fn t_arg(key: &str, name: &str, path: &str) -> BindRef {
    BindRef::I18n {
        key: key.into(),
        args: vec![I18nArg {
            name: name.into(),
            value: ui::bound(path),
        }],
    }
}

fn path(dotted: &str) -> StatePath {
    ui::state_path(dotted)
}

fn text_value(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

/// Sets `test_id` (rendered as `data-testid`); ids follow the same grammar.
fn tested(mut c: Component, test_id: &str) -> Component {
    c.test_id = TestId::new(test_id).ok();
    c
}

fn local(action: LocalAction) -> Handler {
    Handler::Local(action)
}

fn backend(action_id: &str, params: Vec<(&str, CborValue)>) -> Handler {
    Handler::Backend {
        action_id: action_id.into(),
        params: CborMap(
            params
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        ),
        optimistic: None,
        on_failure: FailurePolicy::Toast,
        lane: ActionLane::Serial,
        include_state: Vec::new(),
    }
}

fn set_state(dotted: &str, value: CborValue) -> Handler {
    local(LocalAction::SetState {
        path: path(dotted),
        value,
    })
}

fn heading(id: &str, key: &str, level: u8) -> Built<Component> {
    Heading {
        content: t(key),
        level,
        tone: None,
        align: None,
    }
    .into_component(id)
}

fn text(id: &str, content: BindRef, style: TextStyle) -> Built<Component> {
    Text {
        content,
        style,
        tone: None,
        align: None,
        wrap: None,
        max_lines: None,
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component(id)
}

fn button(id: &str, key: &str, variant: ButtonVariant, on_click: Handler) -> Built<Component> {
    let mut c = Button {
        variant,
        tone: Tone::Neutral,
        label: t(key),
        icon_leading: None,
        icon_trailing: None,
        size: ButtonSize::Sm,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Default,
        icon_position: None,
    }
    .into_component(id)?;
    c.handlers = Some(HandlerMap(vec![(EventKind::Click, on_click)]));
    Ok(tested(c, id))
}

/// A flex container; `grow` = fill the parent along its main axis, `padding`
/// = inner spacing of a pane.
struct Flex {
    style: Option<BoxStyle>,
    grow: bool,
    padding: Option<Spacing>,
}

const PLAIN: Flex = Flex {
    style: None,
    grow: false,
    padding: None,
};

fn flex(
    id: &str,
    direction: FlexDirection,
    children: Vec<Component>,
    opts: Flex,
) -> Built<Component> {
    let Flex {
        style,
        grow,
        padding,
    } = opts;
    UiBox {
        width: None,
        grow: grow.then_some(true),
        align_self: None,
        padding,
        margin: None,
        children,
        style,
        direction: Some(direction),
        gap: Some(Spacing::Sm),
        align: Some(if direction == FlexDirection::Row {
            FlexAlign::Center
        } else {
            FlexAlign::Stretch
        }),
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component(id)
}

fn padded_column(id: &str, children: Vec<Component>) -> Built<Component> {
    let mut style = BoxStyle::new();
    style.overflow_y = Some(Overflow::Auto);
    flex(
        id,
        FlexDirection::Column,
        children,
        Flex {
            style: Some(style),
            grow: true,
            padding: Some(Spacing::Md),
        },
    )
}

// =============================================================================
// Panel shell
// =============================================================================

fn tree_nodes() -> CborValue {
    fn node(id: &str, label: &str, children: Vec<CborValue>) -> CborValue {
        let mut entries = vec![
            (text_value("id"), text_value(id)),
            (text_value("label"), text_value(label)),
        ];
        if !children.is_empty() {
            entries.push((text_value("children"), CborValue::Array(children)));
        }
        CborValue::Map(entries)
    }
    CborValue::Array(vec![node(
        "workspace",
        "Workspace",
        vec![
            node(
                "panels",
                "Panels",
                vec![
                    node("panel-main", "Catalog", vec![]),
                    node("panel-n2", "N2 demo", vec![]),
                ],
            ),
            node(
                "collections",
                "Collections",
                vec![node("rows", "rows", vec![])],
            ),
            node(
                "lanes",
                "Lanes",
                vec![
                    node("lane-serial", "serial", vec![]),
                    node("lane-latest", "latest", vec![]),
                    node("lane-stream", "stream", vec![]),
                ],
            ),
        ],
    )])
}

/// Every node id of [`tree_nodes`], in tree order.
fn tree_node_ids() -> Vec<String> {
    fn walk(nodes: &CborValue, out: &mut Vec<String>) {
        let CborValue::Array(nodes) = nodes else { return };
        for node in nodes {
            let CborValue::Map(entries) = node else { continue };
            for (key, value) in entries {
                match (key, value) {
                    (CborValue::Text(k), CborValue::Text(id)) if k == "id" => out.push(id.clone()),
                    (CborValue::Text(k), children) if k == "children" => walk(children, out),
                    _ => {}
                }
            }
        }
    }
    let mut ids = Vec::new();
    walk(&tree_nodes(), &mut ids);
    ids
}

/// Shapes of the persisted `__ui` paths, in the order of `UiDecl.persist`:
/// the tab and the tree hold only their fixed ids, the split its pixel size.
fn persist_shapes() -> Vec<PersistShape> {
    let tree_id = || PersistShape::Enum {
        values: tree_node_ids(),
    };
    vec![
        PersistShape::Enum {
            values: vec![TAB_LAYOUT.into(), TAB_ROWS.into(), TAB_LIMITS.into()],
        },
        PersistShape::Record {
            fields: vec![
                PersistField {
                    key: "kind".into(),
                    shape: PersistShape::Enum {
                        values: vec!["px".into()],
                    },
                    optional: false,
                },
                PersistField {
                    key: "value".into(),
                    shape: PersistShape::Int { min: 0, max: 10_000 },
                    optional: false,
                },
            ],
        },
        PersistShape::List {
            max_len: 64,
            element: std::boxed::Box::new(tree_id()),
        },
        tree_id(),
    ]
}

fn header() -> Built<Component> {
    flex(
        "n2-header",
        FlexDirection::Row,
        vec![
            heading("n2-title", "n2.title", 2)?,
            button(
                "n2-btn-focus",
                "n2.focus",
                ButtonVariant::Secondary,
                local(LocalAction::Toggle {
                    path: path(UI_FOCUS_MODE),
                }),
            )?,
            button(
                "n2-btn-modal",
                "n2.modal.open",
                ButtonVariant::Secondary,
                local(LocalAction::ShowModal {
                    slot_id: MODAL_BODY_SLOT.into(),
                }),
            )?,
            button(
                "n2-btn-back",
                "n2.back",
                ButtonVariant::Ghost,
                local(LocalAction::Navigate {
                    panel_id: CATALOG_PANEL_ID.into(),
                }),
            )?,
            text("n2-shortcuts", t("n2.shortcuts"), TextStyle::Caption)?,
        ],
        PLAIN,
    )
}

fn side_pane() -> Built<Component> {
    let mut tree = Tree {
        nodes_path: path(STATE_TREE),
        expanded_ids: ui::bound(UI_TREE_EXPANDED),
        selected_id: Some(ui::bound(UI_TREE_SELECTED)),
        variant: TreeVariant::Default,
        lazy_load: false,
        row_menu: None,
    }
    .into_component("n2-tree")?;
    tree.a11y = Some(Accessibility {
        label: Some(t("n2.tree.label")),
        ..Accessibility::default()
    });
    padded_column("n2-side-pane", vec![tested(tree, "n2-tree")])
}

fn main_pane() -> Built<Component> {
    let tab = |id: &str, key: &str, template: &str| TabItem {
        id: id.into(),
        label: t(key),
        icon: None,
        badge: None,
        locked: false,
        content_template_id: Some(template.into()),
        visible_when: None,
    };
    let tabs = Tabs {
        variant: TabsVariant::Underlined,
        items: vec![
            tab(TAB_LAYOUT, "n2.tab.layout", TAB_LAYOUT_TEMPLATE),
            tab(TAB_ROWS, "n2.tab.rows", TAB_ROWS_TEMPLATE),
            tab(TAB_LIMITS, "n2.tab.limits", TAB_LIMITS_TEMPLATE),
        ],
        active_id: ui::bound(UI_TAB),
        content_slot: TAB_HOST_SLOT.into(),
        density: Density::Default,
    }
    .into_component("n2-tabs")?;
    padded_column("n2-main-pane", vec![tested(tabs, "n2-tabs")])
}

fn layout_tab() -> Built<Component> {
    padded_column(
        "n2-layout-tab",
        vec![
            heading("n2-layout-heading", "n2.layout.heading", 3)?,
            text("n2-layout-hint", t("n2.layout.hint"), TextStyle::Body)?,
            tested(
                text(
                    "n2-selected",
                    t_arg("n2.layout.selected", "id", UI_TREE_SELECTED),
                    TextStyle::BodyStrong,
                )?,
                "n2-selected",
            ),
            tested(
                text(
                    "n2-confirmed",
                    t_arg("n2.modal.confirmed", "value", UI_CONFIRMED),
                    TextStyle::Body,
                )?,
                "n2-confirmed",
            ),
        ],
    )
}

/// Search, id prefix and category filter, all bound to `__ui` and read by
/// the List query in the browser; the buttons change the collection.
fn rows_toolbar() -> Built<Component> {
    let mut search = SearchBox {
        bind_path: path(UI_SEARCH),
        placeholder: t("n2.rows.search"),
        debounce_ms: 0,
        variant: SearchVariant::Default,
        shortcut_hint: None,
        on_search_action_id: None,
        lane: None,
        size: None,
        icon: None,
    }
    .into_component("n2-search")?;
    search.bind = Some(BindSpec::TwoWay {
        path: path(UI_SEARCH),
    });
    search.a11y = Some(Accessibility {
        label: Some(t("n2.rows.search")),
        ..Accessibility::default()
    });

    let mut prefix = Input {
        r#type: InputType::Text,
        bind_path: path(UI_ID_PREFIX),
        placeholder: Some(t("n2.rows.prefix")),
        label: None,
        hint: None,
        leading_icon: None,
        trailing_icon: None,
        prefix: None,
        suffix: None,
        validators: Vec::new(),
        max_length: Some(9),
        min_length: None,
        pattern: None,
        autocomplete: None,
        input_mode: None,
        disabled: None,
        readonly: None,
        error: None,
        size: InputSize::Sm,
        variant: None,
    }
    .into_component("n2-prefix")?;
    prefix.bind = Some(BindSpec::TwoWay {
        path: path(UI_ID_PREFIX),
    });
    prefix.a11y = Some(Accessibility {
        label: Some(t("n2.rows.prefix")),
        ..Accessibility::default()
    });

    let mut category_buttons = vec![button(
        "n2-cat-all",
        "n2.rows.all",
        ButtonVariant::Tertiary,
        local(LocalAction::DeleteState {
            path: path(UI_CATEGORY),
        }),
    )?];
    for category in CATEGORIES {
        category_buttons.push(button(
            &format!("n2-cat-{category}"),
            &format!("n2.rows.{category}"),
            ButtonVariant::Tertiary,
            set_state(UI_CATEGORY, text_value(category)),
        )?);
    }

    let remove = local(LocalAction::Confirm {
        title: "Remove a row".into(),
        message: "Removes the first row still in the collection; restore brings it back.".into(),
        destructive: true,
        then: std::boxed::Box::new(backend(ACTION_ROWS_REMOVE, Vec::new())),
    });

    Ok(tested(
        flex(
            "n2-rows-toolbar",
            FlexDirection::Column,
            vec![
                flex(
                    "n2-rows-filters",
                    FlexDirection::Row,
                    vec![tested(search, "n2-search"), tested(prefix, "n2-prefix")],
                    PLAIN,
                )?,
                flex(
                    "n2-rows-categories",
                    FlexDirection::Row,
                    category_buttons,
                    PLAIN,
                )?,
                flex(
                    "n2-rows-actions",
                    FlexDirection::Row,
                    vec![
                        button(
                            "n2-rows-touch",
                            "n2.rows.touch",
                            ButtonVariant::Secondary,
                            backend(ACTION_ROW_TOUCH, vec![("id", text_value("row-05000"))]),
                        )?,
                        button(
                            "n2-rows-remove",
                            "n2.rows.remove",
                            ButtonVariant::Destructive,
                            remove,
                        )?,
                        button(
                            "n2-rows-restore",
                            "n2.rows.restore",
                            ButtonVariant::Secondary,
                            backend(ACTION_ROWS_RESTORE, Vec::new()),
                        )?,
                        button(
                            "n2-rows-reload",
                            "n2.rows.reload",
                            ButtonVariant::Ghost,
                            backend(ACTION_ROWS_RELOAD, Vec::new()),
                        )?,
                    ],
                    PLAIN,
                )?,
            ],
            PLAIN,
        )?,
        "n2-rows-toolbar",
    ))
}

fn rows_query() -> CollectionQuery {
    CollectionQuery {
        conditions: vec![
            // Absent until a category is picked; a null value switches the
            // condition off.
            QueryCondition {
                field: "category".into(),
                op: QueryOp::Eq,
                value: ui::bound(UI_CATEGORY),
            },
            QueryCondition {
                field: "id".into(),
                op: QueryOp::Prefix,
                value: ui::bound(UI_ID_PREFIX),
            },
            // Case- and diacritic-insensitive: "zolw" finds "Żółw".
            QueryCondition {
                field: "title".into(),
                op: QueryOp::Contains,
                value: ui::bound(UI_SEARCH),
            },
        ],
        sort: Vec::new(),
        text_fields: Vec::new(),
        text: None,
        sort_presets: Vec::new(),
        sort_preset_path: None,
    }
}

fn rows_tab() -> Built<Component> {
    let mut list = List {
        items_path: StatePath::new(Vec::new()),
        item_template_id: ROW_TEMPLATE_ID.into(),
        divider: true,
        density: Density::Compact,
        virtualize: true,
        empty_state: None,
        max_visible: None,
        collection_id: Some(COLLECTION_ID.into()),
        query: Some(rows_query()),
        row_height_px: Some(ROW_HEIGHT_PX),
        selected_path: None,
        orientation: None,
    }
    .into_component("n2-rows-list")?;
    // The click carries `{ id, index }` of the row.
    list.handlers = Some(HandlerMap(vec![(
        EventKind::ItemClick,
        backend(ACTION_ROW_TOUCH, Vec::new()),
    )]));

    // A virtual list needs a bounded viewport: the column has a fixed height
    // and the list, its only child, shrinks into it.
    let mut viewport = BoxStyle::new();
    viewport.height = Some(DimensionToken::Vh { value: 60 });
    viewport.min_height = Some(DimensionToken::Px { value: 240 });

    padded_column(
        "n2-rows-tab",
        vec![
            heading("n2-rows-heading", "n2.rows.heading", 3)?,
            text("n2-rows-hint", t("n2.rows.hint"), TextStyle::Caption)?,
            tested(
                text(
                    "n2-rows-version",
                    t_arg("n2.rows.version", "version", STATE_ROWS_VERSION),
                    TextStyle::Caption,
                )?,
                "n2-rows-version",
            ),
            rows_toolbar()?,
            flex(
                "n2-rows-viewport",
                FlexDirection::Column,
                vec![tested(list, "n2-rows-list")],
                Flex {
                    style: Some(viewport),
                    grow: false,
                    padding: None,
                },
            )?,
        ],
    )
}

fn row_template() -> Built<Component> {
    let category = Badge {
        variant: BadgeVariant::Soft,
        tone: Tone::Info,
        label: ui::bound("__item.category"),
        icon: None,
        count: None,
        max: 99,
        pulse: false,
    }
    .into_component("n2-row-category")?;
    Ok(tested(
        flex(
            "n2-row",
            FlexDirection::Row,
            vec![
                tested(
                    text("n2-row-id", ui::bound("__item.id"), TextStyle::Caption)?,
                    "n2-row-id",
                ),
                tested(
                    text("n2-row-title", ui::bound("__item.title"), TextStyle::Body)?,
                    "n2-row-title",
                ),
                category,
                tested(
                    text(
                        "n2-row-edits",
                        t_arg("n2.rows.edits", "count", "__item.edits"),
                        TextStyle::Caption,
                    )?,
                    "n2-row-edits",
                ),
            ],
            PLAIN,
        )?,
        "n2-row",
    ))
}

fn limits_tab() -> Built<Component> {
    let mut fast = backend(ACTION_FAST, Vec::new());
    if let Handler::Backend { include_state, .. } = &mut fast {
        include_state.push(path(UI_TREE_SELECTED));
    }
    padded_column(
        "n2-limits-tab",
        vec![
            heading("n2-limits-heading", "n2.limits.heading", 3)?,
            text("n2-limits-hint", t("n2.limits.hint"), TextStyle::Body)?,
            flex(
                "n2-limits-actions",
                FlexDirection::Row,
                vec![
                    button(
                        "n2-btn-slow",
                        "n2.limits.slow",
                        ButtonVariant::Primary,
                        backend(ACTION_SLOW, Vec::new()),
                    )?,
                    button(
                        "n2-btn-fast",
                        "n2.limits.fast",
                        ButtonVariant::Secondary,
                        fast,
                    )?,
                ],
                PLAIN,
            )?,
            tested(
                text(
                    "n2-slow-runs",
                    t_arg("n2.limits.slow_runs", "count", STATE_SLOW_RUNS),
                    TextStyle::Body,
                )?,
                "n2-slow-runs",
            ),
            tested(
                text(
                    "n2-fast-runs",
                    t_arg("n2.limits.fast_runs", "count", STATE_FAST_RUNS),
                    TextStyle::Body,
                )?,
                "n2-fast-runs",
            ),
            tested(
                text(
                    "n2-fast-echo",
                    t_arg("n2.limits.echo", "node", STATE_FAST_ECHO),
                    TextStyle::Body,
                )?,
                "n2-fast-echo",
            ),
        ],
    )
}

fn modal() -> Built<Component> {
    let c = Modal {
        title: t("n2.modal.title"),
        subtitle: None,
        body_slot: MODAL_BODY_SLOT.into(),
        footer_slot: None,
        size: ModalSize::Md,
        dismissible: true,
        prevent_scroll: false,
        closable: true,
        icon: None,
    }
    .into_component("n2-modal")?;
    Ok(tested(c, "n2-modal"))
}

/// Body of the local dialog. `with_copy` = false is the variant for an addon
/// whose Copy capability the admin has not approved.
pub fn modal_body(with_copy: bool) -> Built<Component> {
    let confirm = local(LocalAction::Confirm {
        title: "Confirm locally".into(),
        message: "Confirming writes __ui.n2_confirmed in the browser; nothing is sent.".into(),
        destructive: false,
        then: std::boxed::Box::new(set_state(UI_CONFIRMED, CborValue::Bool(true))),
    });
    let copy = if with_copy {
        button(
            "n2-btn-copy",
            "n2.copy",
            ButtonVariant::Secondary,
            local(LocalAction::Copy {
                value: format!("<bind:{UI_TREE_SELECTED}>"),
            }),
        )?
    } else {
        tested(
            text(
                "n2-copy-unapproved",
                t("n2.copy.unapproved"),
                TextStyle::Caption,
            )?,
            "n2-copy-unapproved",
        )
    };
    padded_column(
        "n2-modal-content",
        vec![
            text("n2-modal-text", t("n2.modal.body"), TextStyle::Body)?,
            tested(
                text(
                    "n2-modal-confirmed",
                    t_arg("n2.modal.confirmed", "value", UI_CONFIRMED),
                    TextStyle::Caption,
                )?,
                "n2-modal-confirmed",
            ),
            flex(
                "n2-modal-actions",
                FlexDirection::Row,
                vec![
                    copy,
                    button(
                        "n2-btn-confirm",
                        "n2.modal.confirm",
                        ButtonVariant::Secondary,
                        confirm,
                    )?,
                    button(
                        "n2-btn-modal-close",
                        "n2.modal.close",
                        ButtonVariant::Primary,
                        local(LocalAction::HideModal {
                            slot_id: MODAL_BODY_SLOT.into(),
                        }),
                    )?,
                ],
                PLAIN,
            )?,
        ],
    )
}

fn static_slot(id: &str, fragment: Component) -> SlotDecl {
    SlotDecl {
        id: id.into(),
        semantics: SlotSemantics::SidePanel,
        default_state: SlotDefault::Static { fragment },
        cache_policy: CachePolicy::None,
        visibility: SlotVisibility::Always,
        max_payload_bytes: None,
        owner: None,
    }
}

/// The whole panel. Everything a local interaction touches is in here, so
/// switching tabs, dragging the split, expanding the tree and opening the
/// dialog send nothing to Core.
pub fn build_shell(
    epoch: u64,
    rows_version: u64,
    fast_runs: u64,
    slow_runs: u64,
) -> Built<PanelShell> {
    let split = Split {
        orientation: SplitOrientation::Horizontal,
        primary_size: SplitSize::Px { value: 280 },
        min_primary: 180,
        max_primary: 640,
        resizable: true,
        primary_slot: SIDE_SLOT.into(),
        secondary_slot: MAIN_SLOT.into(),
        collapse_below: None,
        divider: Some(SplitDivider::Handle),
        grow: Some(true),
        size_path: Some(path(UI_SPLIT_SIZE)),
    }
    .into_component("n2-split")?;

    let mut root_style = BoxStyle::new();
    root_style.height = Some(DimensionToken::Full);
    let layout = flex(
        "n2-root",
        FlexDirection::Column,
        vec![header()?, tested(split, "n2-split"), modal()?],
        Flex {
            style: Some(root_style),
            grow: true,
            padding: None,
        },
    )?;

    let ui_default = |dotted: &str, value: CborValue| StateEntry {
        path: path(dotted),
        value,
    };
    let state = |dotted: &str, value: CborValue| StateEntry {
        path: path(dotted),
        value,
    };

    Ok(PanelShell {
        addon_id: crate::ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: epoch,
        layout,
        slots: vec![
            static_slot(SIDE_SLOT, side_pane()?),
            static_slot(MAIN_SLOT, main_pane()?),
            SlotDecl {
                id: MODAL_BODY_SLOT.into(),
                semantics: SlotSemantics::Modal,
                default_state: SlotDefault::Empty,
                cache_policy: CachePolicy::None,
                visibility: SlotVisibility::Hidden,
                max_payload_bytes: None,
                owner: None,
            },
        ],
        initial_state: vec![
            state(STATE_TREE, tree_nodes()),
            state(STATE_ROWS_VERSION, CborValue::U64(rows_version)),
            state(STATE_FAST_RUNS, CborValue::U64(fast_runs)),
            state(STATE_SLOW_RUNS, CborValue::U64(slow_runs)),
            state(STATE_FAST_ECHO, text_value("")),
        ],
        // The Modal renders open; the panel starts with it closed.
        initial_commands: vec![Command::HideModal {
            slot_id: MODAL_BODY_SLOT.into(),
        }],
        ui: Some(UiDecl {
            defaults: vec![
                ui_default(UI_TAB, text_value(TAB_LAYOUT)),
                ui_default(
                    UI_TREE_EXPANDED,
                    CborValue::Array(vec![text_value("workspace")]),
                ),
                ui_default(UI_TREE_SELECTED, text_value("workspace")),
                ui_default(UI_SEARCH, text_value("")),
                ui_default(UI_ID_PREFIX, text_value("")),
                ui_default(UI_CONFIRMED, CborValue::Bool(false)),
                ui_default(UI_FOCUS_MODE, CborValue::Bool(false)),
            ],
            persist: vec![
                path(UI_TAB),
                path(UI_SPLIT_SIZE),
                path(UI_TREE_EXPANDED),
                path(UI_TREE_SELECTED),
            ],
            persist_shapes: persist_shapes(),
        }),
        templates: vec![
            TemplateDecl {
                id: TAB_LAYOUT_TEMPLATE.into(),
                root: layout_tab()?,
            },
            TemplateDecl {
                id: TAB_ROWS_TEMPLATE.into(),
                root: rows_tab()?,
            },
            TemplateDecl {
                id: TAB_LIMITS_TEMPLATE.into(),
                root: limits_tab()?,
            },
            TemplateDecl {
                id: ROW_TEMPLATE_ID.into(),
                root: row_template()?,
            },
        ],
        collections: vec![CollectionDecl {
            id: COLLECTION_ID.into(),
            max_items: ROW_COUNT,
            derive: None,
        }],
        i18n: None,
        shortcuts: vec![
            ShortcutDecl {
                chord: SHORTCUT_FOCUS.into(),
                handler: local(LocalAction::Toggle {
                    path: path(UI_FOCUS_MODE),
                }),
                in_editable: false,
            },
            ShortcutDecl {
                chord: SHORTCUT_DIALOG.into(),
                handler: local(LocalAction::ShowModal {
                    slot_id: MODAL_BODY_SLOT.into(),
                }),
                in_editable: false,
            },
        ],
        palette: None,
        client: None,
        client_unavailable: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use tentaflow_sdk_spec::protocol::ui::collection::{
        DeltaContinuity, DeltaCursor, COLLECTION_CHUNK_TARGET_BYTES,
    };
    use tentaflow_sdk_spec::protocol::ui::walk::{validate_shell, validate_tree, TreeScope};

    /// Discriminants of the kinds `[local_capabilities] declarations` of the
    /// manifest lists, resolved through the spec's variant table (its names
    /// are the manifest spelling).
    fn declared_local_kinds() -> BTreeSet<u16> {
        let manifest = include_str!("../manifest.toml");
        let line = manifest
            .lines()
            .skip_while(|l| l.trim() != "[local_capabilities]")
            .find(|l| l.trim_start().starts_with("declarations"))
            .expect("manifest declares local capabilities");
        line.split('"').skip(1).step_by(2).map(local_kind).collect()
    }

    /// Wire discriminant of a local action named as in the manifest.
    fn local_kind(name: &str) -> u16 {
        LocalAction::META
            .variants
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("unknown local capability '{name}'"))
            .discriminant
    }

    fn i18n_keys(locale: &str) -> BTreeSet<String> {
        let path = format!("{}/i18n/{locale}.json", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("table");
        let table: serde_json::Map<String, Value> = serde_json::from_str(&text).expect("json");
        table.keys().cloned().collect()
    }

    fn shell() -> PanelShell {
        build_shell(7, 3, 0, 0).expect("shell encodes")
    }

    #[test]
    fn shell_passes_the_spec_walk_with_declared_capabilities_and_texts() {
        let report = validate_shell(&shell()).expect("shell is valid");
        let declared = declared_local_kinds();
        for kind in &report.local_actions {
            assert!(
                declared.contains(kind),
                "manifest does not declare local action {kind}"
            );
        }
        assert!(
            !report.local_actions.contains(&local_kind("copy")),
            "Copy needs approval and must stay out of the shell"
        );
        let en = i18n_keys("en");
        for key in &report.i18n_keys {
            assert!(en.contains(key), "missing i18n key '{key}'");
        }
        assert_eq!(
            report.collection_refs,
            BTreeSet::from([COLLECTION_ID.to_string()])
        );
        for action in [
            ACTION_ROW_TOUCH,
            ACTION_ROWS_REMOVE,
            ACTION_ROWS_RESTORE,
            ACTION_ROWS_RELOAD,
            ACTION_SLOW,
            ACTION_FAST,
        ] {
            assert_eq!(
                report.backend_actions.get(action),
                Some(&ActionLane::Serial),
                "action {action}"
            );
        }
    }

    #[test]
    fn modal_bodies_are_valid_and_only_one_copies() {
        let declared = declared_local_kinds();
        let en = i18n_keys("en");
        for with_copy in [true, false] {
            let body = modal_body(with_copy).expect("body encodes");
            let report = validate_tree(&body, TreeScope::Panel).expect("body is valid");
            assert_eq!(
                report.local_actions.contains(&local_kind("copy")),
                with_copy
            );
            for kind in &report.local_actions {
                assert!(
                    declared.contains(kind),
                    "manifest does not declare local action {kind}"
                );
            }
            for key in &report.i18n_keys {
                assert!(en.contains(key), "missing i18n key '{key}'");
            }
        }
    }

    #[test]
    fn every_locale_has_the_same_keys() {
        let en = i18n_keys("en");
        for locale in ["de", "es", "fr", "pl"] {
            assert_eq!(i18n_keys(locale), en, "locale {locale}");
        }
    }

    #[test]
    fn a_full_reset_is_chunked_and_each_chunk_continues_the_previous() {
        let state = RowsState {
            version: 5,
            overrides: HashMap::from([
                (
                    0,
                    RowOverride {
                        edits: 0,
                        removed: true,
                    },
                ),
                (
                    17,
                    RowOverride {
                        edits: u32::MAX,
                        removed: false,
                    },
                ),
            ]),
        };
        let items = state.items();
        assert_eq!(items.len(), ROW_COUNT as usize - 1);
        let chunks = reset_chunks(9, state.version, items).expect("fits one version");
        assert_eq!(chunks.len(), 4);
        assert!(chunks.len() < SEQ_STRIDE as usize);
        assert!(chunks[0].reset);
        assert!(chunks.iter().skip(1).all(|c| !c.reset));
        for pair in chunks.windows(2) {
            assert_eq!(pair[1].base_seq, pair[0].seq);
            assert_eq!(pair[1].seq, pair[0].seq + 1);
        }
        let last = chunks.last().expect("chunks");
        assert_eq!(last.seq, version_seq(5));
        assert!(last.final_chunk);
        assert!(chunks[..chunks.len() - 1].iter().all(|c| !c.final_chunk));
        assert_eq!(
            chunks.iter().map(|c| c.upserts.len()).sum::<usize>(),
            ROW_COUNT as usize - 1
        );
        for chunk in &chunks {
            chunk.validate().expect("chunk is valid");
            let bytes =
                minicbor::to_vec(UiPayload::CollectionDelta(chunk.clone())).expect("encode");
            assert!(
                bytes.len() < COLLECTION_CHUNK_TARGET_BYTES / 2,
                "chunk of {} bytes",
                bytes.len()
            );
        }
        // A change after the reset continues the version's seq.
        let next = change_delta(9, 5, 6, vec![row_item(17, 1)], Vec::new());
        next.validate().expect("valid");
        assert_eq!(
            next.continuity(last.cursor_after(None)),
            DeltaContinuity::Apply
        );
    }

    #[test]
    fn a_reopened_tab_gets_only_what_it_is_missing() {
        assert_eq!(resume_plan(None, 4), Resume::Reset);
        assert_eq!(resume_plan(Some(version_seq(4)), 4), Resume::Current);
        assert_eq!(
            resume_plan(Some(version_seq(2)), 4),
            Resume::CatchUp { from: 2 }
        );
        // Inside a reset that never finished.
        assert_eq!(resume_plan(Some(version_seq(4) - 1), 4), Resume::Reset);
        // Ahead of this addon (its database was replaced) or before version 1.
        assert_eq!(resume_plan(Some(version_seq(5)), 4), Resume::Reset);
        assert_eq!(resume_plan(Some(0), 4), Resume::Reset);
    }

    /// More items than one version's `seq` range holds are refused, never
    /// sent under `seq`s of the previous version; version 0 has no range.
    #[test]
    fn a_version_never_takes_more_seqs_than_it_owns() {
        let rows = |n: u32| {
            (0..n)
                .map(|i| row_item(i % ROW_COUNT, i / ROW_COUNT))
                .collect()
        };
        let most = RESET_CHUNK_ITEMS as u32 * SEQ_STRIDE as u32;
        let chunks = reset_chunks(1, 3, rows(most)).expect("exactly SEQ_STRIDE chunks");
        assert_eq!(chunks.len(), SEQ_STRIDE as usize);
        assert_eq!(
            chunks[0].seq,
            version_seq(2) + 1,
            "the first seq stays above version 2"
        );
        assert_eq!(
            reset_chunks(1, 3, rows(most + 1)),
            Err(ChunkError::TooManyChunks(SEQ_STRIDE as usize + 1))
        );
        assert_eq!(reset_chunks(1, 0, Vec::new()), Err(ChunkError::NoVersion));
    }

    /// Restoring every row is more than one delta may carry: it goes out as
    /// chunks of one version, the first continuing the previous version and
    /// none over the item cap, so Core accepts each.
    #[test]
    fn a_restore_of_every_row_is_chunked_from_the_previous_version() {
        let items: Vec<CborValue> = (0..ROW_COUNT).map(|i| row_item(i, 0)).collect();
        assert!(items.len() > COLLECTION_DELTA_MAX_ITEMS);
        let chunks = version_chunks(4, 7, false, items).expect("fits one version");
        assert!(chunks.len() > 1);
        let mut cursor = DeltaCursor::at(version_seq(6));
        assert!(chunks.iter().all(|c| !c.reset));
        for chunk in &chunks {
            assert_eq!(chunk.continuity(cursor), DeltaContinuity::Apply);
            cursor = chunk.cursor_after(Some(cursor));
        }
        for chunk in &chunks {
            chunk.validate().expect("within the item cap");
        }
        let last = chunks.last().expect("chunks");
        assert!(last.final_chunk && last.seq == version_seq(7));
        assert!(
            chunks[..chunks.len() - 1]
                .iter()
                .all(|c| { !c.final_chunk && c.seq % SEQ_STRIDE != 0 }),
            "a client cut off midway never holds a complete version"
        );
    }

    #[test]
    fn an_empty_collection_resets_in_one_final_chunk() {
        let chunks = reset_chunks(1, 2, Vec::new()).expect("one chunk");
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0].reset && chunks[0].final_chunk);
        assert_eq!(chunks[0].seq, version_seq(2));
        chunks[0].validate().expect("valid");
    }
}
