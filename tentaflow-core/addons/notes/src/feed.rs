// =============================================================================
// File: addons/notes/src/feed.rs
// Purpose: the `notes` collection of the workspace panel, per reader. Its
//          version is the node's change clock (note_feed_clock.seq, moved
//          only by triggers, so local writes, replicated writes and
//          migrations count alike). Three senders keep a tab current:
//          * catch_up - panel open: a delta from the tab's cursor, or a reset
//            when a note left some reader since then, the cursor is not ours
//            or the gap is too big;
//          * send_own - right after an action: the acting tab gets every
//            change it may see since the last fan-out, plus the touched
//            notes, or a reset when a note left a reader in that window;
//          * fan_out - service tick: one delta per batch of changes to every
//            active user (empty for users who see none of them), so every
//            open tab's cursor moves with the batch and continuity holds
//            (delta accepted when base_seq <= cursor < seq);
//          * watch_members - service tick: a user whose directory groups
//            shrank (or who left) gets a reset, since a share they stopped
//            matching changed no note row.
//          Wire seq = (clock + 1) * SEQ_STRIDE: only a multiple of the stride
//          is a complete version, so a tab cut off inside a chunked send
//          holds a cursor catch_up refuses (reset) instead of trusting it.
// Example: feed::catch_up(&ctx, cursor)?;  feed::send_own(&ctx, &[note_id])?;
// =============================================================================

use crate::errors::NotesError;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use tentaflow_addon_sdk::ui_v1::{
    self as ui, CollectionDelta, UiPayload, Value as CborValue, COLLECTION_CHUNK_TARGET_BYTES,
    COLLECTION_DELTA_MAX_ITEMS, COLLECTION_MAX_ITEMS,
};
use tentaflow_addon_sdk::{directory_users, log, sql_query, SqlRow, SqlValue};

use crate::db::{acl_params, acl_read_clause, acl_write_clause, UserCtx, UPDATED_SQL};
use crate::links::{readers_of, Reader};

/// Collection id the workspace panel declares.
pub const COLLECTION_ID: &str = "notes";
/// Wire seqs per clock tick (see the file header).
pub const SEQ_STRIDE: u64 = 32;
/// Notes one fan-out batch covers.
pub const FANOUT_BATCH: usize = 256;
/// Mark names in note_feed_marks.
pub const MARK_INDEXED: &str = "indexed";
pub const MARK_FANOUT: &str = "fanout";
/// Unix time of the last membership check, in note_feed_marks.
pub const MARK_MEMBERS: &str = "members";
/// Highest seq of a pruned removal row, in note_feed_marks.
pub const MARK_REMOVALS_FLOOR: &str = "removals_floor";
/// Removal rows kept for catch-ups from older cursors.
pub const REMOVALS_KEPT: i64 = 20_000;
/// Removal note id of a user who lost directory membership.
const LOST_ALL: &str = "*";
/// Seconds between membership checks.
pub const MEMBERS_EVERY_SECS: i64 = 30;

const TITLE_MAX_CHARS: usize = 200;
const PREVIEW_CHARS: usize = 120;
/// Body characters the list reads for a preview: twice the preview leaves room
/// for collapsed whitespace, and the list never carries whole bodies (with 10 000
/// long notes the reply would pass the SDK's reply cap). A prefix that collapses
/// below the preview length just gives a shorter preview.
const PREVIEW_INPUT_CHARS: usize = 2 * PREVIEW_CHARS;
/// Room left in a chunk for the delta envelope.
const CHUNK_ENVELOPE_BYTES: usize = 8 * 1024;

/// Wire seq of a complete collection version at clock value `clock`.
pub fn wire_seq(clock: i64) -> u64 {
    (clock.max(0) as u64 + 1) * SEQ_STRIDE
}

/// Clock value of a cursor, `None` for a cursor that is no complete version
/// of ours (cut-off chunked send, or none at all).
pub fn clock_of(cursor: u64) -> Option<i64> {
    if cursor >= SEQ_STRIDE && cursor.is_multiple_of(SEQ_STRIDE) {
        Some((cursor / SEQ_STRIDE - 1) as i64)
    } else {
        None
    }
}

// =============================================================================
// Marks
// =============================================================================

/// Progress of the service tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marks {
    pub indexed: i64,
    pub fanout: i64,
}

pub fn read_marks() -> Result<Marks, NotesError> {
    let rows = sql_query("SELECT name, seq FROM note_feed_marks", &[])
        .map_err(|e| NotesError::internal("feed marks read", e))?;
    Ok(parse_marks(&rows))
}

fn parse_marks(rows: &[SqlRow]) -> Marks {
    let get = |name: &str| {
        rows.iter()
            .find(|r| r.first().and_then(|v| v.as_str()) == Some(name))
            .and_then(|r| r.get(1).and_then(|v| v.as_i64()))
            .unwrap_or(0)
    };
    Marks {
        indexed: get(MARK_INDEXED),
        fanout: get(MARK_FANOUT),
    }
}

/// Moves one mark (node-local table, by key).
pub fn mark_stmt(name: &str, seq: i64) -> (String, Vec<SqlValue>) {
    (
        "UPDATE note_feed_marks SET seq = ? WHERE name = ?".into(),
        vec![SqlValue::I64(seq), SqlValue::String(name.into())],
    )
}

// =============================================================================
// Rows and items
// =============================================================================

/// Widest share of note `n`, as the item's `scope`.
const SCOPE_SQL: &str = "CASE \
    WHEN EXISTS (SELECT 1 FROM note_shares x WHERE x.note_id = n.id AND x.revoked = 0 AND x.subject_type = 'org') THEN 'org' \
    WHEN EXISTS (SELECT 1 FROM note_shares x WHERE x.note_id = n.id AND x.revoked = 0 AND x.subject_type = 'group') THEN 'group' \
    WHEN EXISTS (SELECT 1 FROM note_shares x WHERE x.note_id = n.id AND x.revoked = 0 AND x.subject_type = 'user') THEN 'user' \
    ELSE 'private' END";

/// Clock value of note `n`'s last visible change: the later of its row's
/// (`notes.feed_seq`) and its materialized text's (`note_view.feed_seq`,
/// the view joined as `v`). The text has its own column because a write to
/// the node-local view may not fire a write to the replicated notes.
const SEQ_SQL: &str = "MAX(n.feed_seq, COALESCE(v.feed_seq, 0))";

/// Join of note `n`'s materialized text, which [`row_cols`] reads.
const VIEW_JOIN: &str = "LEFT JOIN note_view v ON v.note_id = n.id";

/// Condition on `n`: the row or the text changed after `bound` (an SQL
/// expression, evaluated twice). Each clock column is found through its own
/// index.
fn changed_after(bound: &str) -> String {
    format!(
        "n.id IN (SELECT id FROM notes WHERE feed_seq > {bound} \
                  UNION SELECT note_id FROM note_view WHERE feed_seq > {bound})"
    )
}

/// Columns of one note as the collection needs them ([`FeedRow::parse`]),
/// title, text and last edit from the view joined by [`VIEW_JOIN`].
fn row_cols() -> String {
    format!(
        "n.id, v.title, substr(v.content, 1, {PREVIEW_INPUT_CHARS}), n.created_at, \
         {UPDATED_SQL}, \
         n.owner_user_id, n.folder_id, n.pinned, n.deleted_at, n.purged_at, {SEQ_SQL}, \
         (SELECT group_concat(t.tag, char(31) ORDER BY t.tag) FROM note_tags t WHERE t.note_id = n.id), \
         {SCOPE_SQL}, length(v.content) > {PREVIEW_INPUT_CHARS}"
    )
}
const ROW_COL_COUNT: usize = 14;

/// One note as read for the collection.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedRow {
    pub id: String,
    pub title: String,
    pub preview: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub owner_id: String,
    pub folder_id: Option<String>,
    pub pinned: bool,
    pub trashed_at: Option<i64>,
    pub purged: bool,
    pub feed_seq: i64,
    pub tags: Vec<String>,
    pub scope: String,
}

impl FeedRow {
    /// The [`row_cols`] columns starting at `at`; `None` for a NULL note
    /// (the empty side of a LEFT JOIN).
    fn parse(row: &SqlRow, at: usize) -> Option<FeedRow> {
        let s = |i: usize| row.get(at + i).and_then(|v| v.as_str());
        let n = |i: usize| row.get(at + i).and_then(|v| v.as_i64());
        Some(FeedRow {
            id: s(0)?.to_string(),
            title: s(1).unwrap_or("").to_string(),
            preview: crate::db::note_preview_of_prefix(
                s(2).unwrap_or(""),
                PREVIEW_CHARS,
                n(13) == Some(1),
            ),
            created_at: n(3).unwrap_or(0),
            updated_at: n(4).unwrap_or(0),
            owner_id: s(5).unwrap_or("").to_string(),
            folder_id: s(6).map(str::to_string),
            pinned: n(7).unwrap_or(0) != 0,
            trashed_at: n(8),
            purged: n(9).is_some(),
            feed_seq: n(10).unwrap_or(0),
            tags: s(11)
                .map(|t| t.split('\u{1f}').map(str::to_string).collect())
                .unwrap_or_default(),
            scope: s(12).unwrap_or("private").to_string(),
        })
    }
}

/// What the reader may do with a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ItemAccess {
    pub is_owner: bool,
    pub can_write: bool,
}

/// The collection item of `row` for one reader. A folder is the owner's, so
/// only the owner sees `folder_id`; a trashed note is never writable.
pub fn item(row: &FeedRow, access: ItemAccess, owner_name: &str) -> CborValue {
    let text = |s: &str| CborValue::Text(s.into());
    // Milliseconds: the date formats of the renderer read epoch ms.
    let time = |t: i64| CborValue::U64((t.max(0) as u64) * 1000);
    let title: String = row.title.chars().take(TITLE_MAX_CHARS).collect();
    let folder = match (&row.folder_id, access.is_owner) {
        (Some(f), true) => text(f),
        _ => CborValue::Null,
    };
    // Keys in canonical CBOR order (length, then bytes), so the encoder
    // takes them as they are instead of sorting every item of the list.
    CborValue::Map(vec![
        (text("id"), text(&row.id)),
        (
            text("tags"),
            CborValue::Array(row.tags.iter().map(|t| text(t)).collect()),
        ),
        (text("scope"), text(&row.scope)),
        (text("title"), CborValue::Text(title)),
        (text("pinned"), CborValue::Bool(row.pinned)),
        (text("preview"), text(&row.preview)),
        (text("trashed"), CborValue::Bool(row.trashed_at.is_some())),
        (text("is_owner"), CborValue::Bool(access.is_owner)),
        (text("owner_id"), text(&row.owner_id)),
        (
            text("can_write"),
            CborValue::Bool(access.can_write && row.trashed_at.is_none()),
        ),
        (text("folder_id"), folder),
        (text("created_at"), time(row.created_at)),
        (text("owner_name"), text(owner_name)),
        (
            text("trashed_at"),
            row.trashed_at.map(time).unwrap_or(CborValue::Null),
        ),
        (text("updated_at"), time(row.updated_at)),
    ])
}

// =============================================================================
// Reader queries (catch-up, reset, own changes)
// =============================================================================

/// What a reader query selects.
#[derive(Debug, Clone, Copy)]
pub enum ReaderFilter<'a> {
    /// Every visible note, newest first (reset).
    All,
    /// Visible notes changed after the clock value (catch-up).
    After(i64),
    /// Visible notes changed after the fan-out mark, plus `ids` whatever
    /// their visibility (own changes).
    Own(&'a [String]),
}

/// Visibility of note `n` for the reader: readable and not trashed, or the
/// reader's own trashed note; never purged. Placeholders: `acl_params`,
/// then the reader id.
fn visible_sql(ctx: &UserCtx) -> (String, Vec<SqlValue>) {
    let mut params = acl_params(ctx);
    params.push(SqlValue::String(ctx.user_id.clone()));
    (
        format!(
            "(n.purged_at IS NULL AND ((n.deleted_at IS NULL AND {}) \
             OR (n.deleted_at IS NOT NULL AND n.owner_user_id = ?)))",
            acl_read_clause(ctx.group_ids.len())
        ),
        params,
    )
}

/// One-snapshot query of the clock, the fan-out mark and the reader's
/// notes. Columns: clock, fan-out mark, [`row_cols`],
/// can_write, visible. Pure - tested on SQLite.
pub fn reader_stmt(ctx: &UserCtx, filter: ReaderFilter, limit: usize) -> (String, Vec<SqlValue>) {
    let (visible, visible_params) = visible_sql(ctx);
    let mut params = acl_params(ctx);
    params.extend(visible_params.clone());
    let (cond, order) = match filter {
        ReaderFilter::All => {
            params.extend(visible_params);
            (visible.clone(), "n.updated_at DESC, n.id")
        }
        ReaderFilter::After(clock) => {
            params.extend([SqlValue::I64(clock), SqlValue::I64(clock)]);
            params.extend(visible_params);
            (format!("{} AND {visible}", changed_after("?")), SEQ_SQL)
        }
        ReaderFilter::Own(ids) => {
            params.extend(visible_params);
            params.extend(ids.iter().map(|id| SqlValue::String(id.clone())));
            let ph = vec!["?"; ids.len().max(1)].join(", ");
            if ids.is_empty() {
                params.push(SqlValue::Null);
            }
            (
                format!(
                    "({} AND {visible}) OR n.id IN ({ph})",
                    changed_after("m.seq")
                ),
                SEQ_SQL,
            )
        }
    };
    params.push(SqlValue::I64(limit as i64));
    (
        format!(
            "SELECT c.seq, m.seq, {}, \
             CASE WHEN {} THEN 1 ELSE 0 END, CASE WHEN {visible} THEN 1 ELSE 0 END \
             FROM note_feed_clock c JOIN note_feed_marks m ON m.name = '{MARK_FANOUT}' \
             LEFT JOIN notes n ON {cond} {VIEW_JOIN} \
             WHERE c.id = 1 ORDER BY {order} LIMIT ?",
            row_cols(),
            acl_write_clause(ctx.group_ids.len()),
        ),
        params,
    )
}

/// Result of [`reader_stmt`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReaderRows {
    pub clock: i64,
    pub fanout: i64,
    /// (row, can_write, visible).
    pub notes: Vec<(FeedRow, bool, bool)>,
}

pub fn parse_reader_rows(rows: &[SqlRow]) -> Option<ReaderRows> {
    let head = rows.first()?;
    let n = |i: usize| head.get(i).and_then(|v| v.as_i64());
    Some(ReaderRows {
        clock: n(0)?,
        fanout: n(1).unwrap_or(0),
        notes: rows
            .iter()
            .filter_map(|r| {
                let row = FeedRow::parse(r, 2)?;
                let flag =
                    |i: usize| r.get(2 + ROW_COL_COUNT + i).and_then(|v| v.as_i64()) == Some(1);
                Some((row, flag(0), flag(1)))
            })
            .collect(),
    })
}

fn query_reader(
    ctx: &UserCtx,
    filter: ReaderFilter,
    limit: usize,
) -> Result<ReaderRows, NotesError> {
    let (sql, params) = reader_stmt(ctx, filter, limit);
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("feed read", e))?;
    parse_reader_rows(&rows).ok_or(NotesError::internal("feed read", "clock missing"))
}

/// Removal rows in `(from, to]` that may concern the reader, with the
/// prune floor: (floor, note_id) rows, one row with a NULL note when none
/// matched. At most `limit` distinct notes; the lost-membership row `*`
/// sorts before every note id, so a cut never drops it. Pure - tested on
/// SQLite.
pub fn removals_stmt(ctx: &UserCtx, from: i64, to: i64, limit: usize) -> (String, Vec<SqlValue>) {
    let mut params = vec![
        SqlValue::I64(from),
        SqlValue::I64(to),
        SqlValue::String(ctx.user_id.clone()),
    ];
    let groups = if ctx.group_ids.is_empty() {
        String::new()
    } else {
        params.extend(ctx.group_ids.iter().map(|g| SqlValue::String(g.clone())));
        format!(
            " OR (r.subject_type = 'group' AND r.subject_id IN ({}))",
            vec!["?"; ctx.group_ids.len()].join(", ")
        )
    };
    params.push(SqlValue::String(MARK_REMOVALS_FLOOR.into()));
    params.push(SqlValue::I64(limit as i64));
    (
        format!(
            "SELECT DISTINCT f.seq, r.note_id FROM note_feed_marks f \
             LEFT JOIN note_feed_removals r ON r.seq > ? AND r.seq <= ? \
               AND ((r.subject_type IN ('user', 'owner') AND r.subject_id = ?) \
                    OR r.subject_type = 'org'{groups}) \
             WHERE f.name = ? ORDER BY r.note_id LIMIT ?"
        ),
        params,
    )
}

/// What the removal log says about one reader's window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lost {
    /// Rows up to this seq are pruned.
    pub floor: i64,
    /// The reader lost directory membership: any note may be gone.
    pub everything: bool,
    /// Notes the reader may have lost (still visible ones included).
    pub notes: BTreeSet<String>,
}

pub fn parse_lost(rows: &[SqlRow]) -> Lost {
    let mut lost = Lost {
        floor: rows.first().and_then(|r| r.first()?.as_i64()).unwrap_or(0),
        ..Lost::default()
    };
    for id in rows.iter().filter_map(|r| r.get(1)?.as_str()) {
        if id == LOST_ALL {
            lost.everything = true;
        } else {
            lost.notes.insert(id.to_string());
        }
    }
    lost
}

fn query_lost(ctx: &UserCtx, from: i64, to: i64) -> Result<Lost, NotesError> {
    let (sql, params) = removals_stmt(ctx, from, to, COLLECTION_DELTA_MAX_ITEMS + 1);
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("removals read", e))?;
    Ok(parse_lost(&rows))
}

/// Notes of `lost` the reader does not see in `notes`: the removes of a
/// delta. A note still visible came back through a change after the
/// removal (every removal moves its note), so it is among `notes`.
fn removes_of(lost: &Lost, notes: &[(FeedRow, bool, bool)]) -> Vec<String> {
    let shown: BTreeSet<&str> = notes
        .iter()
        .filter(|n| n.2)
        .map(|n| n.0.id.as_str())
        .collect();
    lost.notes
        .iter()
        .filter(|id| !shown.contains(id.as_str()))
        .cloned()
        .collect()
}

/// What catch-up sends to a tab at `cursor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatchUp {
    /// Nothing changed for the tab.
    UpToDate,
    /// A delta from this clock value to the snapshot clock.
    Delta {
        from: i64,
    },
    Reset,
}

/// Catch-up decision. `changed` = visible notes changed after the cursor
/// (`None` when there were more than one delta carries); `lost` = what the
/// removal log says about this reader after the cursor. Only a loss the log
/// cannot name note by note (pruned rows, lost membership, more notes than
/// one delta carries) resets. Pure - unit-tested.
pub fn plan_catch_up(
    cursor: Option<u64>,
    clock: i64,
    lost: &Lost,
    changed: Option<usize>,
) -> CatchUp {
    let Some(from) = cursor.and_then(clock_of) else {
        return CatchUp::Reset;
    };
    if from > clock || lost.floor > from || lost.everything {
        return CatchUp::Reset;
    }
    match changed {
        Some(n) if n + lost.notes.len() > COLLECTION_DELTA_MAX_ITEMS => CatchUp::Reset,
        None => CatchUp::Reset,
        Some(0) if from == clock => CatchUp::UpToDate,
        Some(_) => CatchUp::Delta { from },
    }
}

/// Owner display names of the visible notes.
fn owner_names(ctx: &UserCtx, notes: &[(FeedRow, bool, bool)]) -> HashMap<String, String> {
    crate::db::display_names(
        ctx,
        notes.iter().filter(|n| n.2).map(|n| n.0.owner_id.as_str()),
    )
}

/// Items of the visible notes for the reader. Pure - tested on SQLite.
fn reader_items(
    ctx: &UserCtx,
    notes: &[(FeedRow, bool, bool)],
    names: &HashMap<String, String>,
) -> Vec<CborValue> {
    notes
        .iter()
        .filter(|n| n.2)
        .map(|(row, can_write, _)| {
            let access = ItemAccess {
                is_owner: row.owner_id == ctx.user_id,
                can_write: *can_write,
            };
            let name = names
                .get(&row.owner_id)
                .map(String::as_str)
                .unwrap_or(&row.owner_id);
            item(row, access, name)
        })
        .collect()
}

/// Panel open: brings the opening tab from `cursor` (its
/// `PanelOpenContext.collection_cursors` entry for [`COLLECTION_ID`]) to
/// the present. Sent on the opening call's epoch.
pub fn catch_up(ctx: &UserCtx, cursor: Option<u64>) -> Result<(), NotesError> {
    let epoch = crate::ui::panel_epoch();
    if let Some(from) = cursor.and_then(clock_of) {
        let rows = query_reader(
            ctx,
            ReaderFilter::After(from),
            COLLECTION_DELTA_MAX_ITEMS + 1,
        )?;
        // Read after the notes: every removal at or below their clock is
        // already committed, so none in the window is missed.
        let lost = query_lost(ctx, from, rows.clock)?;
        let changed = (rows.notes.len() <= COLLECTION_DELTA_MAX_ITEMS).then_some(rows.notes.len());
        match plan_catch_up(cursor, rows.clock, &lost, changed) {
            CatchUp::UpToDate => return Ok(()),
            CatchUp::Delta { from } => {
                let items = reader_items(ctx, &rows.notes, &owner_names(ctx, &rows.notes));
                let removes = removes_of(&lost, &rows.notes);
                send_all(change_deltas(epoch, from, rows.clock, items, removes)?);
                return Ok(());
            }
            CatchUp::Reset => {}
        }
    }
    let rows = query_reader(ctx, ReaderFilter::All, COLLECTION_MAX_ITEMS as usize)?;
    let items = reader_items(ctx, &rows.notes, &owner_names(ctx, &rows.notes));
    send_all(reset_deltas(epoch, rows.clock, items)?);
    Ok(())
}

/// What the acting tab gets after an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnSend {
    /// Nothing new since the fan-out, or a backlog the fan-out delivers.
    Skip,
    /// A delta from the fan-out mark to the clock.
    Delta,
    /// The full list: the reader lost directory membership after the
    /// fan-out mark, so the log cannot name what left the tab.
    Reset,
}

/// Decision of [`send_own`]. `rows` = notes the own query returned, `lost`
/// = the removal log of the reader after the fan-out mark (more than one
/// delta carries together = backlog). Pure - unit-tested.
pub fn plan_own(clock: i64, fanout: i64, lost: &Lost, rows: usize) -> OwnSend {
    if clock <= fanout {
        OwnSend::Skip
    } else if lost.everything || lost.floor > fanout {
        OwnSend::Reset
    } else if rows + lost.notes.len() > COLLECTION_DELTA_MAX_ITEMS {
        OwnSend::Skip
    } else {
        OwnSend::Delta
    }
}

/// After an action of `ctx`: sends the acting tab every change it may see
/// since the last fan-out together with the notes in `note_ids`, removing
/// those it no longer sees and those the removal log says it lost. The
/// user's other tabs get the same from the next fan-out. When the backlog
/// exceeds one delta, the fan-out alone delivers it.
pub fn send_own(ctx: &UserCtx, note_ids: &[String]) -> Result<(), NotesError> {
    let rows = query_reader(
        ctx,
        ReaderFilter::Own(note_ids),
        COLLECTION_DELTA_MAX_ITEMS + 1,
    )?;
    let mut lost = query_lost(ctx, rows.fanout, rows.clock)?;
    let epoch = crate::ui::panel_epoch();
    match plan_own(rows.clock, rows.fanout, &lost, rows.notes.len()) {
        OwnSend::Skip => Ok(()),
        OwnSend::Reset => {
            let rows = query_reader(ctx, ReaderFilter::All, COLLECTION_MAX_ITEMS as usize)?;
            let items = reader_items(ctx, &rows.notes, &owner_names(ctx, &rows.notes));
            let deltas = reset_deltas(epoch, rows.clock, items)?;
            if deltas.len() == 1 {
                send_all(deltas);
            }
            Ok(())
        }
        OwnSend::Delta => {
            let upserts = reader_items(ctx, &rows.notes, &owner_names(ctx, &rows.notes));
            lost.notes.extend(note_ids.iter().cloned());
            let removes = removes_of(&lost, &rows.notes);
            let deltas = change_deltas(epoch, rows.fanout, rows.clock, upserts, removes)?;
            if deltas.len() == 1 {
                send_all(deltas);
            }
            Ok(())
        }
    }
}

/// A reset may contain several full frames. During an action the next fan-out
/// delivers that backlog, keeping the response within one frame.
fn send_all(deltas: Vec<CollectionDelta>) {
    for delta in deltas {
        crate::ui::send(UiPayload::CollectionDelta(delta));
    }
}

// =============================================================================
// Deltas
// =============================================================================

/// Splits upserts (then removes) into pieces that each fit one delta by
/// count and by encoded size. Always at least one piece. Pure - unit-tested.
pub fn split_pieces(
    upserts: Vec<CborValue>,
    removes: Vec<String>,
) -> Vec<(Vec<CborValue>, Vec<String>)> {
    let budget = COLLECTION_CHUNK_TARGET_BYTES - CHUNK_ENVELOPE_BYTES;
    let mut pieces: Vec<(Vec<CborValue>, Vec<String>)> = vec![(Vec::new(), Vec::new())];
    let mut bytes = 0usize;
    let mut count = 0usize;
    let mut room = |size: usize, pieces: &mut Vec<(Vec<CborValue>, Vec<String>)>| {
        if count > 0 && (count + 1 > COLLECTION_DELTA_MAX_ITEMS || bytes + size > budget) {
            pieces.push((Vec::new(), Vec::new()));
            bytes = 0;
            count = 0;
        }
        bytes += size;
        count += 1;
    };
    for item in upserts {
        room(minicbor::len(&item), &mut pieces);
        pieces.last_mut().expect("one piece").0.push(item);
    }
    for id in removes {
        room(id.len() + 4, &mut pieces);
        pieces.last_mut().expect("one piece").1.push(id);
    }
    pieces
}

fn delta(
    epoch: u64,
    base_seq: u64,
    seq: u64,
    upserts: Vec<CborValue>,
    removes: Vec<String>,
    reset: bool,
    final_chunk: bool,
) -> CollectionDelta {
    CollectionDelta {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: epoch,
        collection_id: COLLECTION_ID.into(),
        base_seq,
        seq,
        upserts,
        removes,
        reset,
        final_chunk,
    }
}

/// Deltas replacing a tab's copy with `items` at clock `clock`. The chunks
/// take the wire seqs just below the version's own; only the last ends on
/// it. Pure - unit-tested.
pub fn reset_deltas(
    epoch: u64,
    clock: i64,
    items: Vec<CborValue>,
) -> Result<Vec<CollectionDelta>, NotesError> {
    let pieces = split_pieces(items, Vec::new());
    let k = pieces.len() as u64;
    if k > SEQ_STRIDE {
        return Err(NotesError::internal(
            "feed reset",
            format!("{k} chunks, at most {SEQ_STRIDE}"),
        ));
    }
    let target = wire_seq(clock);
    Ok(pieces
        .into_iter()
        .enumerate()
        .map(|(i, (upserts, _))| {
            let seq = target - (k - 1 - i as u64);
            delta(
                epoch,
                seq - 1,
                seq,
                upserts,
                Vec::new(),
                i == 0,
                seq == target,
            )
        })
        .collect())
}

/// Deltas taking a tab from clock `from` to clock `to`; the first piece
/// starts at `from`'s wire seq, the last ends at `to`'s. Empty when `to` is
/// not after `from`. Pure - unit-tested.
pub fn change_deltas(
    epoch: u64,
    from: i64,
    to: i64,
    upserts: Vec<CborValue>,
    removes: Vec<String>,
) -> Result<Vec<CollectionDelta>, NotesError> {
    if to <= from {
        return Ok(Vec::new());
    }
    let pieces = split_pieces(upserts, removes);
    let k = pieces.len() as u64;
    let (start, target) = (wire_seq(from), wire_seq(to));
    if k > target - start {
        return Err(NotesError::internal("feed change", format!("{k} chunks")));
    }
    let mut base = start;
    Ok(pieces
        .into_iter()
        .enumerate()
        .map(|(i, (upserts, removes))| {
            let seq = target - (k - 1 - i as u64);
            let d = delta(epoch, base, seq, upserts, removes, false, seq == target);
            base = seq;
            d
        })
        .collect())
}

// =============================================================================
// Fan-out (service tick)
// =============================================================================

/// One share row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub note_id: String,
    pub subject_type: String,
    pub subject_id: String,
    pub access: String,
}

/// One "reader lost a note" record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removal {
    pub note_id: String,
    pub subject_type: String,
    pub subject_id: String,
}

/// One entry of a user's delta.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Entry {
    /// Index into the batch rows.
    Upsert {
        row: usize,
        access: ItemAccess,
    },
    Remove {
        note_id: String,
    },
}

impl Entry {
    fn note<'a>(&'a self, batch: &'a [FeedRow]) -> &'a str {
        match self {
            Entry::Upsert { row, .. } => &batch[*row].id,
            Entry::Remove { note_id } => note_id,
        }
    }
}

/// Users receiving the same entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub users: Vec<String>,
    pub entries: Vec<Entry>,
}

/// Users who see a note now: none when purged, the owner when trashed,
/// else the readers by the ACL rule.
fn current_viewers(
    row: Option<&FeedRow>,
    shares: &[Share],
    directory: &[Reader],
) -> BTreeSet<String> {
    let Some(row) = row else {
        return BTreeSet::new();
    };
    if row.purged {
        return BTreeSet::new();
    }
    if row.trashed_at.is_some() {
        return BTreeSet::from([row.owner_id.clone()]);
    }
    let pairs: Vec<(String, String)> = shares
        .iter()
        .filter(|s| s.note_id == row.id)
        .map(|s| (s.subject_type.clone(), s.subject_id.clone()))
        .collect();
    readers_of(&row.owner_id, &pairs, directory)
        .into_iter()
        .collect()
}

fn writes(user: &Reader, row: &FeedRow, shares: &[Share]) -> bool {
    user.id == row.owner_id
        || shares.iter().any(|s| {
            s.note_id == row.id
                && s.access == "write"
                && match s.subject_type.as_str() {
                    "user" => s.subject_id == user.id,
                    "group" => user.groups.contains(&s.subject_id),
                    "org" => true,
                    _ => false,
                }
        })
}

/// Who gets what for one batch. `batch` are the notes changed in the batch,
/// `current` the present state of notes named only by `removals`. Users
/// with nothing to receive come back as the idle list (they still get an
/// empty delta, which moves their cursor). Pure - unit-tested.
pub fn plan_fan_out(
    batch: &[FeedRow],
    current: &[FeedRow],
    shares: &[Share],
    removals: &[Removal],
    directory: &[Reader],
) -> (Vec<Group>, Vec<String>) {
    let reader = |id: &str| -> Reader {
        directory
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .unwrap_or(Reader {
                id: id.to_string(),
                groups: Vec::new(),
            })
    };
    let mut per_user: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    let add = |user: &str, entry: Entry, per_user: &mut BTreeMap<String, Vec<Entry>>| {
        let list = per_user.entry(user.to_string()).or_default();
        let note = entry.note(batch).to_string();
        if !list.iter().any(|e| e.note(batch) == note) {
            list.push(entry);
        }
    };
    for (i, row) in batch.iter().enumerate() {
        let viewers = current_viewers(Some(row), shares, directory);
        if row.purged {
            add(
                &row.owner_id,
                Entry::Remove {
                    note_id: row.id.clone(),
                },
                &mut per_user,
            );
            continue;
        }
        if row.trashed_at.is_some() {
            let pairs: Vec<(String, String)> = shares
                .iter()
                .filter(|s| s.note_id == row.id)
                .map(|s| (s.subject_type.clone(), s.subject_id.clone()))
                .collect();
            for user in readers_of(&row.owner_id, &pairs, directory) {
                if user != row.owner_id {
                    add(
                        &user,
                        Entry::Remove {
                            note_id: row.id.clone(),
                        },
                        &mut per_user,
                    );
                }
            }
        }
        for user in &viewers {
            let r = reader(user);
            let access = ItemAccess {
                is_owner: *user == row.owner_id,
                can_write: writes(&r, row, shares),
            };
            add(user, Entry::Upsert { row: i, access }, &mut per_user);
        }
    }
    for removal in removals {
        let row = batch
            .iter()
            .chain(current.iter())
            .find(|r| r.id == removal.note_id);
        let viewers = current_viewers(row, shares, directory);
        let subjects: Vec<String> = match removal.subject_type.as_str() {
            "user" | "owner" => vec![removal.subject_id.clone()],
            "group" => directory
                .iter()
                .filter(|r| r.groups.contains(&removal.subject_id))
                .map(|r| r.id.clone())
                .collect(),
            "org" => directory.iter().map(|r| r.id.clone()).collect(),
            _ => Vec::new(),
        };
        for user in subjects {
            if !viewers.contains(&user) {
                add(
                    &user,
                    Entry::Remove {
                        note_id: removal.note_id.clone(),
                    },
                    &mut per_user,
                );
            }
        }
    }
    let mut groups: BTreeMap<Vec<Entry>, Vec<String>> = BTreeMap::new();
    for (user, mut entries) in per_user {
        entries.sort();
        groups.entry(entries).or_default().push(user);
    }
    let named: BTreeSet<&str> = groups.values().flatten().map(String::as_str).collect();
    let idle: Vec<String> = directory
        .iter()
        .filter(|r| !named.contains(r.id.as_str()))
        .map(|r| r.id.clone())
        .collect();
    (
        groups
            .into_iter()
            .map(|(entries, users)| Group { users, entries })
            .collect(),
        idle,
    )
}

/// Batch of notes whose last change ([`SEQ_SQL`]) is in `(mark, upto]`,
/// with the clock in the same snapshot: (clock, [`row_cols`]). A note whose
/// text changed past `upto` waits for a later batch, so a batch never runs
/// ahead of the index mark. Pure - tested on SQLite.
pub fn fanout_stmt(mark: i64, upto: i64, limit: usize) -> (String, Vec<SqlValue>) {
    (
        format!(
            "SELECT c.seq, {} FROM note_feed_clock c \
             LEFT JOIN notes n ON n.id IN (SELECT id FROM notes WHERE feed_seq > ? AND feed_seq <= ? \
                 UNION SELECT note_id FROM note_view WHERE feed_seq > ? AND feed_seq <= ?) \
               AND MAX(n.feed_seq, COALESCE((SELECT x.feed_seq FROM note_view x WHERE x.note_id = n.id), 0)) <= ? \
             {VIEW_JOIN} \
             WHERE c.id = 1 ORDER BY {SEQ_SQL} LIMIT ?",
            row_cols()
        ),
        vec![
            SqlValue::I64(mark),
            SqlValue::I64(upto),
            SqlValue::I64(mark),
            SqlValue::I64(upto),
            SqlValue::I64(upto),
            SqlValue::I64(limit as i64),
        ],
    )
}

/// The batch rows and the clock value the batch reaches: the last row when
/// the batch is full, else `upto`. Pure - tested on SQLite.
pub fn parse_fanout(rows: &[SqlRow], upto: i64, limit: usize) -> Option<(Vec<FeedRow>, i64)> {
    rows.first()?.first()?.as_i64()?;
    let batch: Vec<FeedRow> = rows.iter().filter_map(|r| FeedRow::parse(r, 1)).collect();
    let reached = if batch.len() >= limit {
        batch.last().map(|r| r.feed_seq).unwrap_or(upto)
    } else {
        upto
    };
    Some((batch, reached))
}

fn ids_in(ids: &[String]) -> (String, Vec<SqlValue>) {
    (
        vec!["?"; ids.len()].join(", "),
        ids.iter().map(|id| SqlValue::String(id.clone())).collect(),
    )
}

fn read_strings(sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>, NotesError> {
    sql_query(sql, params).map_err(|e| NotesError::internal("sql", e))
}

/// Service tick: sends one batch of changes to the readers' open tabs and
/// moves the fan-out mark. Never passes the index mark, so the tags an item
/// carries are already derived. A refused delivery (no open tab, panel
/// without the collection) is not retried: a tab that missed a delta hits a
/// gap on the next one and catches up.
pub fn fan_out() {
    let marks = match read_marks() {
        Ok(m) => m,
        Err(e) => {
            log::warn(&format!(
                "notes: fan-out marks read failed: {}",
                e.log_text()
            ));
            return;
        }
    };
    if marks.indexed <= marks.fanout {
        return;
    }
    if let Err(e) = fan_out_batch(marks) {
        log::warn(&format!("notes: fan-out failed: {}", e.log_text()));
    }
}

fn fan_out_batch(marks: Marks) -> Result<(), NotesError> {
    let (sql, params) = fanout_stmt(marks.fanout, marks.indexed, FANOUT_BATCH);
    let rows = read_strings(&sql, &params)?;
    let Some((batch, reached)) = parse_fanout(&rows, marks.indexed, FANOUT_BATCH) else {
        return Err(NotesError::internal("fan-out read", "clock missing"));
    };
    if reached <= marks.fanout {
        return Ok(());
    }
    let removals: Vec<Removal> = read_strings(
        "SELECT note_id, subject_type, subject_id FROM note_feed_removals \
         WHERE seq > ? AND seq <= ? AND note_id != ? ORDER BY seq",
        &[
            SqlValue::I64(marks.fanout),
            SqlValue::I64(reached),
            SqlValue::String(LOST_ALL.into()),
        ],
    )?
    .iter()
    .filter_map(|r| {
        Some(Removal {
            note_id: r.first()?.as_str()?.to_string(),
            subject_type: r.get(1)?.as_str()?.to_string(),
            subject_id: r.get(2)?.as_str().unwrap_or("").to_string(),
        })
    })
    .collect();
    let in_batch: BTreeSet<&str> = batch.iter().map(|r| r.id.as_str()).collect();
    let others: Vec<String> = removals
        .iter()
        .map(|r| r.note_id.clone())
        .filter(|id| !in_batch.contains(id.as_str()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let current: Vec<FeedRow> = if others.is_empty() {
        Vec::new()
    } else {
        let (ph, params) = ids_in(&others);
        read_strings(
            &format!(
                "SELECT {} FROM notes n {VIEW_JOIN} WHERE n.id IN ({ph})",
                row_cols()
            ),
            &params,
        )?
        .iter()
        .filter_map(|r| FeedRow::parse(r, 0))
        .collect()
    };
    let all_ids: Vec<String> = batch
        .iter()
        .chain(current.iter())
        .map(|r| r.id.clone())
        .collect();
    let shares: Vec<Share> = if all_ids.is_empty() {
        Vec::new()
    } else {
        let (ph, params) = ids_in(&all_ids);
        read_strings(
            &format!(
                "SELECT note_id, subject_type, subject_id, access FROM note_shares \
                 WHERE note_id IN ({ph}) AND revoked = 0 ORDER BY note_id, subject_type, subject_id"
            ),
            &params,
        )?
        .iter()
        .filter_map(|r| {
            Some(Share {
                note_id: r.first()?.as_str()?.to_string(),
                subject_type: r.get(1)?.as_str()?.to_string(),
                subject_id: r.get(2)?.as_str().unwrap_or("").to_string(),
                access: r.get(3)?.as_str().unwrap_or("read").to_string(),
            })
        })
        .collect()
    };
    let users =
        directory_users().map_err(|e| NotesError::internal("directory", format!("{e:?}")))?;
    let names: HashMap<String, String> = users
        .iter()
        .map(|u| (u.id.clone(), crate::db::shown_name(u)))
        .collect();
    let directory: Vec<Reader> = users
        .into_iter()
        .filter(|u| u.is_active)
        .map(|u| Reader {
            id: u.id,
            groups: u.groups,
        })
        .collect();

    let (groups, idle) = plan_fan_out(&batch, &current, &shares, &removals, &directory);
    for group in &groups {
        let mut upserts = Vec::new();
        let mut removes = Vec::new();
        let mut tags: Vec<(&str, &[String])> = Vec::new();
        for entry in &group.entries {
            match entry {
                Entry::Upsert { row, access } => {
                    let row = &batch[*row];
                    let name = names
                        .get(&row.owner_id)
                        .map(String::as_str)
                        .unwrap_or(&row.owner_id);
                    upserts.push(item(row, *access, name));
                    tags.push((&row.id, &row.tags));
                }
                Entry::Remove { note_id } => removes.push(note_id.clone()),
            }
        }
        deliver(
            change_deltas(0, marks.fanout, reached, upserts, removes)?,
            &group.users,
        );
        // The meta row of an open note lists its tags outside the list item;
        // the index re-derived them with this change.
        if !tags.is_empty() {
            let patch = crate::ui_workspace::note_tags_patch(&tags);
            for chunk in group.users.chunks(ui::RENDER_AUDIENCE_MAX) {
                let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
                let _ = ui::render_to(&patch, &ids);
            }
        }
    }
    deliver(
        change_deltas(0, marks.fanout, reached, Vec::new(), Vec::new())?,
        &idle,
    );

    // Folder trees change with folder writes and with the notes they count.
    let mut owners: BTreeSet<String> = batch.iter().map(|r| r.owner_id.clone()).collect();
    for r in read_strings(
        "SELECT DISTINCT owner_user_id FROM folders WHERE feed_seq > ? AND feed_seq <= ?",
        &[SqlValue::I64(marks.fanout), SqlValue::I64(reached)],
    )? {
        if let Some(owner) = r.first().and_then(|v| v.as_str()) {
            owners.insert(owner.to_string());
        }
    }
    for owner in owners {
        crate::folders::send_tree_to(&owner);
    }

    let mut stmts = vec![mark_stmt(MARK_FANOUT, reached)];
    stmts.extend(prune_removals_stmts(reached));
    crate::db::run_transaction(&stmts)
}

/// Keeps the newest [`REMOVALS_KEPT`] removal rows, pruning only rows the
/// fan-out already delivered (seq <= `delivered`), and raises the floor to
/// the highest seq pruned. Node-local. Pure - tested on SQLite.
pub fn prune_removals_stmts(delivered: i64) -> Vec<(String, Vec<SqlValue>)> {
    vec![
        (
            "UPDATE note_feed_marks SET seq = MAX(seq, COALESCE(( \
               SELECT MIN(?, r.seq) FROM note_feed_removals r \
               ORDER BY r.seq DESC LIMIT 1 OFFSET ?), seq)) \
             WHERE name = ?"
                .into(),
            vec![
                SqlValue::I64(delivered),
                SqlValue::I64(REMOVALS_KEPT),
                SqlValue::String(MARK_REMOVALS_FLOOR.into()),
            ],
        ),
        (
            "DELETE FROM note_feed_removals \
             WHERE seq <= (SELECT seq FROM note_feed_marks WHERE name = ?)"
                .into(),
            vec![SqlValue::String(MARK_REMOVALS_FLOOR.into())],
        ),
    ]
}

// =============================================================================
// Directory membership
// =============================================================================

/// One user as the membership check sees them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub user_id: String,
    /// Sorted, unique group ids.
    pub groups: Vec<String>,
    pub active: bool,
}

/// Users of `before` who may see fewer notes now: deactivated, gone, or out
/// of a group they were in. A share they no longer match changed no note
/// row, so nothing else tells their open tabs. Pure - unit-tested.
pub fn lost_access(before: &[Member], now: &[Member]) -> Vec<String> {
    before
        .iter()
        .filter(|old| old.active)
        .filter(|old| match now.iter().find(|m| m.user_id == old.user_id) {
            None => true,
            Some(m) => !m.active || old.groups.iter().any(|g| !m.groups.contains(g)),
        })
        .map(|old| old.user_id.clone())
        .collect()
}

fn parse_members(rows: &[SqlRow]) -> Vec<Member> {
    rows.iter()
        .filter_map(|r| {
            Some(Member {
                user_id: r.first()?.as_str()?.to_string(),
                groups: serde_json::from_str(r.get(1)?.as_str()?).unwrap_or_default(),
                active: r.get(2)?.as_i64()? != 0,
            })
        })
        .collect()
}

/// Node-local statements storing the snapshot `now` (replacing `before`)
/// and, for every user in `lost`, moving the clock with a lost-everything
/// removal row, so a catch-up of that user from an older cursor resets
/// (nobody else's). Pure - tested on SQLite.
pub fn members_stmts(
    before: &[Member],
    now: &[Member],
    lost: &[String],
    at: i64,
) -> Vec<(String, Vec<SqlValue>)> {
    let mut stmts: Vec<(String, Vec<SqlValue>)> = Vec::new();
    for old in before {
        if !now.iter().any(|m| m.user_id == old.user_id) {
            stmts.push((
                "DELETE FROM note_feed_members WHERE user_id = ?".into(),
                vec![SqlValue::String(old.user_id.clone())],
            ));
        }
    }
    for m in now {
        if before.contains(m) {
            continue;
        }
        stmts.push((
            "INSERT OR REPLACE INTO note_feed_members (user_id, groups, active) VALUES (?, ?, ?)"
                .into(),
            vec![
                SqlValue::String(m.user_id.clone()),
                SqlValue::String(serde_json::json!(m.groups).to_string()),
                SqlValue::I64(m.active as i64),
            ],
        ));
    }
    if !lost.is_empty() {
        stmts.push((
            "UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1".into(),
            vec![],
        ));
    }
    for user in lost {
        stmts.push((
            "INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id) \
             SELECT seq, ?, 'user', ? FROM note_feed_clock WHERE id = 1"
                .into(),
            vec![
                SqlValue::String(LOST_ALL.into()),
                SqlValue::String(user.clone()),
            ],
        ));
    }
    stmts.push((
        "INSERT OR REPLACE INTO note_feed_marks (name, seq) VALUES (?, ?)".into(),
        vec![SqlValue::String(MARK_MEMBERS.into()), SqlValue::I64(at)],
    ));
    stmts
}

/// Service tick, every [`MEMBERS_EVERY_SECS`]: finds users whose directory
/// membership shrank and sends their open tabs the full list they see now.
pub fn watch_members() {
    if let Err(e) = watch_members_inner() {
        log::warn(&format!("notes: membership check failed: {}", e.log_text()));
    }
}

fn watch_members_inner() -> Result<(), NotesError> {
    let now_s = crate::db::now_unix();
    let last = read_strings(
        "SELECT seq FROM note_feed_marks WHERE name = ?",
        &[SqlValue::String(MARK_MEMBERS.into())],
    )?
    .first()
    .and_then(|r| r.first().and_then(|v| v.as_i64()));
    if last.is_some_and(|t| now_s - t < MEMBERS_EVERY_SECS && t <= now_s) {
        return Ok(());
    }
    let users =
        directory_users().map_err(|e| NotesError::internal("directory", format!("{e:?}")))?;
    let names: HashMap<String, String> = users
        .iter()
        .map(|u| (u.id.clone(), crate::db::shown_name(u)))
        .collect();
    let now: Vec<Member> = users
        .into_iter()
        .map(|u| {
            let mut groups = u.groups;
            groups.sort();
            groups.dedup();
            Member {
                user_id: u.id,
                groups,
                active: u.is_active,
            }
        })
        .collect();
    let before = parse_members(&read_strings(
        "SELECT user_id, groups, active FROM note_feed_members ORDER BY user_id",
        &[],
    )?);
    let lost = lost_access(&before, &now);
    // Handles first, snapshot last: a pass that could not close a lost
    // user's handles stores nothing, so the next pass sees the change again.
    for user in &lost {
        let left: Vec<String> = before
            .iter()
            .find(|m| &m.user_id == user)
            .map(|m| m.groups.clone())
            .unwrap_or_default();
        let current = now.iter().find(|m| &m.user_id == user && m.active);
        crate::access::revoke_shrunk(user, &left, current.map(|m| m.groups.as_slice()))?;
    }
    crate::db::run_transaction(&members_stmts(&before, &now, &lost, now_s))?;
    for user in &lost {
        let ctx = UserCtx {
            user_id: user.clone(),
            display_name: names.get(user).cloned().unwrap_or_else(|| user.clone()),
            group_ids: now
                .iter()
                .find(|m| &m.user_id == user && m.active)
                .map(|m| m.groups.clone())
                .unwrap_or_default(),
        };
        // The stored removal row resets a list this delivery missed at its
        // next catch-up.
        let rows = match query_reader(&ctx, ReaderFilter::All, COLLECTION_MAX_ITEMS as usize) {
            Ok(rows) => rows,
            Err(e) => {
                log::warn(&format!(
                    "notes: list after a membership change not read: {}",
                    e.log_text()
                ));
                continue;
            }
        };
        let items = reader_items(&ctx, &rows.notes, &names);
        deliver(
            reset_deltas(0, rows.clock, items)?,
            std::slice::from_ref(user),
        );
    }
    Ok(())
}

/// Background delivery to `users`, at most `RENDER_AUDIENCE_MAX` a call.
fn deliver(deltas: Vec<CollectionDelta>, users: &[String]) {
    for chunk in users.chunks(ui::RENDER_AUDIENCE_MAX) {
        let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
        for d in &deltas {
            // A refusal means no tab of these users holds the collection now;
            // they catch up when they open it.
            let _ = ui::render_to(&UiPayload::CollectionDelta(d.clone()), &ids);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;
    use tentaflow_sdk_spec::{DeltaContinuity, DeltaCursor};

    fn ctx(user: &str, groups: &[&str]) -> UserCtx {
        UserCtx {
            user_id: user.into(),
            display_name: user.into(),
            group_ids: groups.iter().map(|g| g.to_string()).collect(),
        }
    }

    fn ids(items: &[CborValue]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i {
                CborValue::Map(m) => match &m[0].1 {
                    CborValue::Text(t) => t.clone(),
                    _ => panic!(),
                },
                _ => panic!(),
            })
            .collect()
    }

    fn field<'a>(item: &'a CborValue, key: &str) -> &'a CborValue {
        match item {
            CborValue::Map(m) => {
                &m.iter()
                    .find(|(k, _)| matches!(k, CborValue::Text(t) if t == key))
                    .unwrap()
                    .1
            }
            _ => panic!(),
        }
    }

    fn reader(conn: &rusqlite::Connection, c: &UserCtx, f: ReaderFilter) -> ReaderRows {
        parse_reader_rows(&testdb::rows(conn, &reader_stmt(c, f, 10_000))).unwrap()
    }

    fn clock(conn: &rusqlite::Connection) -> i64 {
        testdb::scalar_i64(conn, "SELECT seq FROM note_feed_clock")
    }

    fn lost(conn: &rusqlite::Connection, c: &UserCtx, from: i64, to: i64) -> Lost {
        parse_lost(&testdb::rows(
            conn,
            &removals_stmt(c, from, to, COLLECTION_DELTA_MAX_ITEMS + 1),
        ))
    }

    fn lost_notes(ids: &[&str]) -> Lost {
        Lost {
            notes: ids.iter().map(|i| i.to_string()).collect(),
            ..Lost::default()
        }
    }

    /// What a reader's tab at `from` gets on reopen: the plan, then the
    /// upserted and removed ids of the delta.
    fn reopen(
        conn: &rusqlite::Connection,
        c: &UserCtx,
        from: i64,
    ) -> (CatchUp, Vec<String>, Vec<String>) {
        let rows = reader(conn, c, ReaderFilter::After(from));
        let l = lost(conn, c, from, rows.clock);
        let plan = plan_catch_up(Some(wire_seq(from)), rows.clock, &l, Some(rows.notes.len()));
        let ups = ids(&reader_items(c, &rows.notes, &HashMap::new()));
        (plan, ups, removes_of(&l, &rows.notes))
    }

    #[test]
    fn wire_seq_round_trips_and_rejects_partial_cursors() {
        assert_eq!(wire_seq(0), SEQ_STRIDE);
        assert_eq!(clock_of(wire_seq(41)), Some(41));
        assert_eq!(clock_of(wire_seq(41) - 1), None);
        assert_eq!(clock_of(0), None);
        assert_eq!(clock_of(5), None);
    }

    #[test]
    fn catch_up_plan_resets_only_on_unnamed_losses_foreign_cursor_or_overflow() {
        let c = |clock| Some(wire_seq(clock));
        let none = Lost::default();
        assert_eq!(plan_catch_up(None, 10, &none, Some(0)), CatchUp::Reset);
        assert_eq!(
            plan_catch_up(Some(wire_seq(5) - 3), 10, &none, Some(0)),
            CatchUp::Reset
        );
        assert_eq!(plan_catch_up(c(11), 10, &none, Some(0)), CatchUp::Reset);
        assert_eq!(
            plan_catch_up(c(5), 10, &lost_notes(&["a"]), Some(1)),
            CatchUp::Delta { from: 5 }
        );
        let pruned = Lost {
            floor: 6,
            ..Lost::default()
        };
        assert_eq!(plan_catch_up(c(5), 10, &pruned, Some(1)), CatchUp::Reset);
        let floor_at = Lost {
            floor: 5,
            ..Lost::default()
        };
        assert_eq!(
            plan_catch_up(c(5), 10, &floor_at, Some(1)),
            CatchUp::Delta { from: 5 }
        );
        let everything = Lost {
            everything: true,
            ..Lost::default()
        };
        assert_eq!(
            plan_catch_up(c(5), 10, &everything, Some(0)),
            CatchUp::Reset
        );
        assert_eq!(
            plan_catch_up(c(5), 10, &none, Some(0)),
            CatchUp::Delta { from: 5 }
        );
        assert_eq!(plan_catch_up(c(10), 10, &none, Some(0)), CatchUp::UpToDate);
        assert_eq!(plan_catch_up(c(5), 10, &none, None), CatchUp::Reset);
        let many: Vec<String> = (0..COLLECTION_DELTA_MAX_ITEMS)
            .map(|i| format!("n{i}"))
            .collect();
        let many = Lost {
            notes: many.into_iter().collect(),
            ..Lost::default()
        };
        assert_eq!(
            plan_catch_up(c(5), 10, &many, Some(0)),
            CatchUp::Delta { from: 5 }
        );
        assert_eq!(plan_catch_up(c(5), 10, &many, Some(1)), CatchUp::Reset);
    }

    /// Visibility and per-reader fields come from one query: own notes and
    /// own trash, notes shared with the reader (directly, by group, org-wide),
    /// never others' trash or purged notes.
    #[test]
    fn reader_query_applies_acl_trash_and_purge() {
        let conn = testdb::migrated();
        for (id, owner) in [
            ("a", "u1"),
            ("b", "u2"),
            ("c", "u2"),
            ("d", "u2"),
            ("e", "u1"),
            ("f", "u1"),
            ("g", "u2"),
        ] {
            testdb::insert_note(&conn, id, owner, &format!("T {id}"), "treść");
        }
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at) VALUES
               ('b', 'user', 'u1', 'write', 'u2', 1), ('c', 'group', 'g1', 'read', 'u2', 1),
               ('g', 'org', '', 'read', 'u2', 1), ('d', 'user', 'u1', 'read', 'u2', 1);
             UPDATE notes SET deleted_at = 5 WHERE id IN ('d', 'e');
             UPDATE notes SET deleted_at = 5, purged_at = 6 WHERE id = 'f';
             UPDATE notes SET folder_id = 'fold' WHERE id = 'a';",
        )
        .unwrap();
        let rows = reader(&conn, &ctx("u1", &["g1"]), ReaderFilter::All);
        let mut seen: Vec<(String, bool, bool)> = rows
            .notes
            .iter()
            .map(|(r, w, v)| (r.id.clone(), *w, *v))
            .collect();
        seen.sort();
        assert_eq!(
            seen,
            vec![
                ("a".into(), true, true),
                ("b".into(), true, true),
                ("c".into(), false, true),
                ("e".into(), true, true),
                ("g".into(), false, true),
            ]
        );
        let items = reader_items(&ctx("u1", &["g1"]), &rows.notes, &HashMap::new());
        let a = items
            .iter()
            .find(|i| ids(&[(*i).clone()])[0] == "a")
            .unwrap();
        assert_eq!(field(a, "folder_id"), &CborValue::Text("fold".into()));
        let e = items
            .iter()
            .find(|i| ids(&[(*i).clone()])[0] == "e")
            .unwrap();
        assert_eq!(field(e, "trashed"), &CborValue::Bool(true));
        assert_eq!(field(e, "can_write"), &CborValue::Bool(false));
        let b = items
            .iter()
            .find(|i| ids(&[(*i).clone()])[0] == "b")
            .unwrap();
        assert_eq!(field(b, "is_owner"), &CborValue::Bool(false));
        assert_eq!(field(b, "scope"), &CborValue::Text("user".into()));
        // Without the group the group-shared note is gone.
        let rows = reader(&conn, &ctx("u1", &[]), ReaderFilter::All);
        assert!(!rows.notes.iter().any(|n| n.0.id == "c"));
    }

    /// Catch-up from a cursor carries exactly the changes after it.
    #[test]
    fn catch_up_delta_carries_the_changes_after_the_cursor() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "a", "u1", "A", "x");
        testdb::insert_note(&conn, "b", "u1", "B", "x");
        let at = clock(&conn);
        conn.execute("UPDATE notes SET title = 'B2' WHERE id = 'b'", [])
            .unwrap();
        testdb::insert_note(&conn, "z", "u9", "Z", "invisible to u1");
        let me = ctx("u1", &[]);
        let rows = reader(&conn, &me, ReaderFilter::After(at));
        let changed: Vec<&str> = rows.notes.iter().map(|n| n.0.id.as_str()).collect();
        assert_eq!(changed, vec!["b"]);
        assert_eq!(
            reopen(&conn, &me, at),
            (CatchUp::Delta { from: at }, vec!["b".into()], vec![])
        );
        let deltas = change_deltas(
            7,
            at,
            rows.clock,
            reader_items(&me, &rows.notes, &HashMap::new()),
            vec![],
        )
        .unwrap();
        assert_eq!(deltas.len(), 1);
        assert_eq!(
            deltas[0].continuity(DeltaCursor::at(wire_seq(at))),
            DeltaContinuity::Apply
        );
        assert_eq!(deltas[0].seq, wire_seq(rows.clock));
    }

    /// C.2: a trash or unshare resets nobody. Each reader's reopen gets a
    /// delta: the owner keeps the trashed note, whoever it was shared with
    /// (directly, by group, org-wide) gets a remove, and an unrelated reader
    /// only the changes it may see.
    #[test]
    fn reopen_after_trash_or_unshare_gets_only_the_missing_deltas() {
        let conn = testdb::migrated();
        for (id, owner) in [
            ("a", "u1"),
            ("b", "u1"),
            ("c", "u1"),
            ("d", "u1"),
            ("x", "u3"),
        ] {
            testdb::insert_note(&conn, id, owner, id, "x");
        }
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at) VALUES
               ('a', 'user', 'u2', 'read', 'u1', 1), ('b', 'user', 'u2', 'read', 'u1', 1),
               ('c', 'group', 'g1', 'read', 'u1', 1), ('d', 'org', '', 'read', 'u1', 1);",
        )
        .unwrap();
        let at = clock(&conn);
        let (owner, reader2, member, outsider) = (
            ctx("u1", &[]),
            ctx("u2", &[]),
            ctx("u4", &["g1"]),
            ctx("u3", &[]),
        );

        conn.execute("UPDATE notes SET deleted_at = 9 WHERE id = 'a'", [])
            .unwrap();
        conn.execute("UPDATE note_shares SET revoked = 1 WHERE note_id = 'b'", [])
            .unwrap();
        conn.execute("UPDATE note_shares SET revoked = 1 WHERE note_id = 'c'", [])
            .unwrap();
        conn.execute("UPDATE notes SET deleted_at = 9 WHERE id = 'd'", [])
            .unwrap();
        conn.execute("UPDATE notes SET title = 'x2' WHERE id = 'x'", [])
            .unwrap();

        let delta = CatchUp::Delta { from: at };
        let v = |ids: &[&str]| ids.iter().map(|i| i.to_string()).collect::<Vec<_>>();
        // The owner sees both trashed notes in the trash and the unshared ones.
        assert_eq!(
            reopen(&conn, &owner, at),
            (delta, v(&["a", "b", "c", "d"]), v(&[]))
        );
        assert_eq!(
            reopen(&conn, &reader2, at),
            (delta, v(&[]), v(&["a", "b", "d"]))
        );
        assert_eq!(reopen(&conn, &member, at), (delta, v(&[]), v(&["c", "d"])));
        assert_eq!(reopen(&conn, &outsider, at), (delta, v(&["x"]), v(&["d"])));
        // A note shared again after its unshare is an upsert, not a remove.
        conn.execute("UPDATE note_shares SET revoked = 0 WHERE note_id = 'b'", [])
            .unwrap();
        assert_eq!(
            reopen(&conn, &reader2, at),
            (delta, v(&["b"]), v(&["a", "d"]))
        );
        // A share added moves no removal.
        let now = clock(&conn);
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at) \
             VALUES ('x', 'user', 'u2', 'read', 'u3', 1);",
        )
        .unwrap();
        assert_eq!(lost(&conn, &reader2, now, clock(&conn)), Lost::default());
        // A purge reaches the owner; an owner change the previous owner.
        conn.execute("UPDATE notes SET purged_at = 10 WHERE id = 'a'", [])
            .unwrap();
        conn.execute("UPDATE notes SET owner_user_id = 'u3' WHERE id = 'c'", [])
            .unwrap();
        assert_eq!(
            lost(&conn, &owner, now, clock(&conn)),
            lost_notes(&["a", "c"])
        );
        assert_eq!(reopen(&conn, &owner, now).2, v(&["a", "c"]));
    }

    /// Pruning keeps the newest rows, never an undelivered one, and a cursor
    /// below the floor resets.
    #[test]
    fn pruned_removals_raise_the_floor() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "a", "u1", "a", "x");
        for seq in 1..=5 {
            conn.execute(
                "INSERT INTO note_feed_removals (seq, note_id, subject_type, subject_id) VALUES (?1, 'a', 'user', 'u2')",
                [seq],
            )
            .unwrap();
        }
        testdb::exec_all(&conn, &prune_removals_stmts(5));
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_feed_removals"),
            5,
            "within the budget nothing goes"
        );
        for seq in 6..(REMOVALS_KEPT + 3) {
            conn.execute(
                "INSERT INTO note_feed_removals (seq, note_id, subject_type, subject_id) VALUES (?1, 'a', 'user', 'u2')",
                [seq],
            )
            .unwrap();
        }
        // Only delivered rows may go.
        testdb::exec_all(&conn, &prune_removals_stmts(1));
        let floor = || {
            testdb::scalar_i64(
                &conn,
                "SELECT seq FROM note_feed_marks WHERE name = 'removals_floor'",
            )
        };
        assert_eq!(floor(), 1);
        testdb::exec_all(&conn, &prune_removals_stmts(REMOVALS_KEPT + 2));
        assert_eq!(floor(), 2);
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_feed_removals"),
            REMOVALS_KEPT
        );
        let l = lost(&conn, &ctx("u2", &[]), 1, REMOVALS_KEPT + 2);
        assert_eq!(l.floor, 2);
        assert_eq!(
            plan_catch_up(Some(wire_seq(1)), REMOVALS_KEPT + 2, &l, Some(0)),
            CatchUp::Reset
        );
    }

    /// Own changes: everything visible after the fan-out mark plus the named
    /// notes; a purged own note comes back as a remove.
    #[test]
    fn own_query_covers_backlog_and_named_notes() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "old", "u1", "Old", "x");
        let c0 = clock(&conn);
        testdb::exec(&conn, &mark_stmt(MARK_FANOUT, c0));
        testdb::insert_note(&conn, "new", "u1", "New", "x");
        testdb::insert_note(&conn, "other", "u2", "Other", "x");
        conn.execute(
            "UPDATE notes SET deleted_at = 3, purged_at = 4 WHERE id = 'old'",
            [],
        )
        .unwrap();
        let me = ctx("u1", &[]);
        let named = vec!["old".to_string()];
        let rows = reader(&conn, &me, ReaderFilter::Own(&named));
        assert_eq!(rows.fanout, c0);
        let got: Vec<(&str, bool)> = rows.notes.iter().map(|n| (n.0.id.as_str(), n.2)).collect();
        assert_eq!(got, vec![("new", true), ("old", false)]);
        let none: Vec<String> = Vec::new();
        let rows = reader(&conn, &me, ReaderFilter::Own(&none));
        assert_eq!(rows.notes.len(), 1);
    }

    #[test]
    fn reset_chunks_end_on_the_version_and_mid_cursors_are_refused() {
        let big = "ż".repeat(150);
        let items: Vec<CborValue> = (0..10_000)
            .map(|i| {
                let row = FeedRow {
                    id: format!("note_{i:05}"),
                    title: big.clone(),
                    preview: big.clone(),
                    created_at: 1,
                    updated_at: 2,
                    owner_id: "u1".into(),
                    folder_id: None,
                    pinned: false,
                    trashed_at: None,
                    purged: false,
                    feed_seq: i,
                    tags: vec!["praca".into(), "dom".into()],
                    scope: "private".into(),
                };
                item(
                    &row,
                    ItemAccess {
                        is_owner: true,
                        can_write: true,
                    },
                    "Użytkownik",
                )
            })
            .collect();
        let deltas = reset_deltas(3, 100, items).unwrap();
        assert!(deltas.len() > 1 && deltas.len() as u64 <= SEQ_STRIDE);
        assert!(deltas[0].reset && deltas.iter().skip(1).all(|d| !d.reset));
        assert_eq!(deltas.last().unwrap().seq, wire_seq(100));
        assert!(deltas.last().unwrap().final_chunk);
        for w in deltas.windows(2) {
            assert_eq!(w[1].base_seq, w[0].seq);
            assert_eq!(clock_of(w[0].seq), None, "a mid-reset cursor is no version");
        }
        for d in &deltas {
            d.validate().unwrap();
            assert!(
                minicbor::to_vec(UiPayload::CollectionDelta(d.clone()))
                    .unwrap()
                    .len()
                    <= COLLECTION_CHUNK_TARGET_BYTES
            );
        }
        let total: usize = deltas.iter().map(|d| d.upserts.len()).sum();
        assert_eq!(total, 10_000);
    }

    #[test]
    fn change_deltas_chain_from_cursor_and_skip_empty_windows() {
        assert!(change_deltas(0, 5, 5, vec![], vec![]).unwrap().is_empty());
        let d = change_deltas(0, 5, 9, vec![], vec!["x".into()]).unwrap();
        assert_eq!((d[0].base_seq, d[0].seq), (wire_seq(5), wire_seq(9)));
        // A tab that already took a newer own delta skips the late fan-out.
        assert_eq!(
            d[0].continuity(DeltaCursor::at(wire_seq(9))),
            DeltaContinuity::AlreadyHeld
        );
        assert_eq!(
            d[0].continuity(DeltaCursor::at(wire_seq(7))),
            DeltaContinuity::Apply
        );
        assert_eq!(
            d[0].continuity(DeltaCursor::at(wire_seq(4))),
            DeltaContinuity::Gap
        );
    }

    fn row(id: &str, owner: &str) -> FeedRow {
        FeedRow {
            id: id.into(),
            title: id.into(),
            preview: String::new(),
            created_at: 1,
            updated_at: 1,
            owner_id: owner.into(),
            folder_id: None,
            pinned: false,
            trashed_at: None,
            purged: false,
            feed_seq: 1,
            tags: vec![],
            scope: "private".into(),
        }
    }

    fn share(note: &str, kind: &str, subject: &str, access: &str) -> Share {
        Share {
            note_id: note.into(),
            subject_type: kind.into(),
            subject_id: subject.into(),
            access: access.into(),
        }
    }

    fn dir() -> Vec<Reader> {
        ["u1", "u2", "u3", "u4"]
            .iter()
            .map(|id| Reader {
                id: id.to_string(),
                groups: if *id == "u3" {
                    vec!["g".into()]
                } else {
                    vec![]
                },
            })
            .collect()
    }

    fn entries_of<'a>(groups: &'a [Group], user: &str) -> &'a [Entry] {
        groups
            .iter()
            .find(|g| g.users.iter().any(|u| u == user))
            .map(|g| g.entries.as_slice())
            .unwrap_or(&[])
    }

    /// Readers get upserts with their own access, users who see nothing get
    /// only the cursor move, a trashed note leaves non-owners, and a removed
    /// share takes the note from exactly the users who lost it.
    #[test]
    fn fan_out_plan_targets_readers_only() {
        let mut trashed = row("t", "u1");
        trashed.trashed_at = Some(5);
        let batch = vec![row("a", "u1"), trashed];
        let shares = vec![
            share("a", "user", "u2", "write"),
            share("a", "group", "g", "read"),
            share("t", "user", "u2", "read"),
        ];
        let removals = vec![
            Removal {
                note_id: "a".into(),
                subject_type: "user".into(),
                subject_id: "u4".into(),
            },
            Removal {
                note_id: "a".into(),
                subject_type: "user".into(),
                subject_id: "u2".into(),
            },
            Removal {
                note_id: "gone".into(),
                subject_type: "org".into(),
                subject_id: String::new(),
            },
        ];
        let current = vec![{
            let mut g = row("gone", "u3");
            g.purged = true;
            g
        }];
        let (groups, idle) = plan_fan_out(&batch, &current, &shares, &removals, &dir());
        let up = |row: usize, is_owner: bool, can_write: bool| Entry::Upsert {
            row,
            access: ItemAccess {
                is_owner,
                can_write,
            },
        };
        let rm = |id: &str| Entry::Remove { note_id: id.into() };
        assert_eq!(
            entries_of(&groups, "u1"),
            &[up(0, true, true), up(1, true, true), rm("gone")]
        );
        // u2 still reads "a" (write share); "t" left them by the trash.
        assert_eq!(
            entries_of(&groups, "u2"),
            &[up(0, false, true), rm("gone"), rm("t")]
        );
        assert_eq!(
            entries_of(&groups, "u3"),
            &[up(0, false, false), rm("gone")]
        );
        assert_eq!(entries_of(&groups, "u4"), &[rm("a"), rm("gone")]);
        assert!(idle.is_empty());
        let (groups, idle) = plan_fan_out(&[row("p", "u1")], &[], &[], &[], &dir());
        assert_eq!(groups.len(), 1);
        assert_eq!(idle, vec!["u2", "u3", "u4"]);
    }

    /// Fan-out batches walk the clock up to the index mark only.
    #[test]
    fn fan_out_batches_stop_at_the_index_mark() {
        let conn = testdb::migrated();
        for i in 0..4 {
            testdb::insert_note(&conn, &format!("n{i}"), "u1", "", "");
        }
        // A new note moves the clock for its row and for its view.
        let seq = |i: usize| {
            testdb::scalar_i64(
                &conn,
                &format!(
                    "SELECT MAX(n.feed_seq, v.feed_seq) FROM notes n \
                     JOIN note_view v ON v.note_id = n.id WHERE n.id = 'n{i}'"
                ),
            )
        };
        let upto = seq(2);
        let rows = testdb::rows(&conn, &fanout_stmt(0, upto, 2));
        let (batch, reached) = parse_fanout(&rows, upto, 2).unwrap();
        assert_eq!(
            batch.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["n0", "n1"]
        );
        assert_eq!(reached, seq(1));
        let rows = testdb::rows(&conn, &fanout_stmt(seq(1), upto, 2));
        let (batch, reached) = parse_fanout(&rows, upto, 2).unwrap();
        assert_eq!(
            batch.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["n2"]
        );
        assert_eq!(reached, upto);
        let rows = testdb::rows(&conn, &fanout_stmt(upto, upto, 2));
        let (batch, reached) = parse_fanout(&rows, upto, 2).unwrap();
        assert!(batch.is_empty());
        assert_eq!(reached, upto);
        assert_eq!(
            parse_marks(&testdb::rows(
                &conn,
                &("SELECT name, seq FROM note_feed_marks".to_string(), vec![])
            )),
            Marks {
                indexed: 0,
                fanout: 0
            }
        );
    }

    /// The acting tab gets a delta removing a note another user took from
    /// it after the fan-out mark; only a lost membership resets it.
    #[test]
    fn own_send_removes_what_the_reader_lost_past_the_mark() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "a", "u1", "A", "x");
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at)
               VALUES ('a', 'user', 'u2', 'read', 'u1', 1);",
        )
        .unwrap();
        let at = clock(&conn);
        conn.execute(
            "UPDATE note_feed_marks SET seq = ?1 WHERE name = 'fanout'",
            [at],
        )
        .unwrap();
        testdb::insert_note(&conn, "b", "u2", "B", "x");
        let me = ctx("u2", &[]);
        let own = |conn: &rusqlite::Connection| {
            let rows = reader(conn, &me, ReaderFilter::Own(&["b".to_string()]));
            let l = lost(conn, &me, rows.fanout, rows.clock);
            (
                plan_own(rows.clock, rows.fanout, &l, rows.notes.len()),
                removes_of(&l, &rows.notes),
            )
        };
        assert_eq!(own(&conn), (OwnSend::Delta, vec![]));
        conn.execute("DELETE FROM note_shares WHERE note_id = 'a'", [])
            .unwrap();
        assert_eq!(own(&conn), (OwnSend::Delta, vec!["a".to_string()]));
        // The owner's own trash is no loss for the owner.
        let owner = ctx("u1", &[]);
        conn.execute("UPDATE notes SET deleted_at = 9 WHERE id = 'a'", [])
            .unwrap();
        let rows = reader(&conn, &owner, ReaderFilter::Own(&["a".to_string()]));
        let l = lost(&conn, &owner, rows.fanout, rows.clock);
        assert_eq!(
            plan_own(rows.clock, rows.fanout, &l, rows.notes.len()),
            OwnSend::Delta
        );
        assert!(removes_of(&l, &rows.notes).is_empty());

        let none = Lost::default();
        assert_eq!(plan_own(5, 5, &none, 0), OwnSend::Skip);
        assert_eq!(
            plan_own(6, 5, &none, COLLECTION_DELTA_MAX_ITEMS + 1),
            OwnSend::Skip
        );
        let everything = Lost {
            everything: true,
            ..Lost::default()
        };
        assert_eq!(plan_own(6, 5, &everything, 0), OwnSend::Reset);
    }

    fn member(id: &str, groups: &[&str], active: bool) -> Member {
        Member {
            user_id: id.into(),
            groups: groups.iter().map(|g| g.to_string()).collect(),
            active,
        }
    }

    /// Losing a group, the account or activity counts; gaining one does not.
    /// The snapshot is stored by key, and a loss moves the clock with a
    /// lost-everything row of that user, so that user's catch-up from an
    /// older cursor resets and nobody else's does.
    #[test]
    fn membership_losses_reset_only_whoever_lost() {
        let before = vec![
            member("same", &["g1"], true),
            member("gained", &["g1"], true),
            member("left_group", &["g1", "g2"], true),
            member("deactivated", &[], true),
            member("gone", &[], true),
            member("was_inactive", &["g1"], false),
        ];
        let now = vec![
            member("same", &["g1"], true),
            member("gained", &["g1", "g2"], true),
            member("left_group", &["g2"], true),
            member("deactivated", &[], false),
            member("was_inactive", &[], false),
            member("new", &["g1"], true),
        ];
        let losers = lost_access(&before, &now);
        assert_eq!(losers, vec!["left_group", "deactivated", "gone"]);
        assert!(
            lost_access(&[], &now).is_empty(),
            "the first snapshot only seeds"
        );

        let conn = testdb::migrated();
        testdb::exec_all(&conn, &members_stmts(&[], &before, &[], 100));
        let seq0 = clock(&conn);
        let stored = parse_members(&testdb::rows(
            &conn,
            &(
                "SELECT user_id, groups, active FROM note_feed_members ORDER BY user_id"
                    .to_string(),
                vec![],
            ),
        ));
        assert_eq!(stored.len(), before.len());
        testdb::exec_all(&conn, &members_stmts(&stored, &now, &losers, 200));
        let seq1 = clock(&conn);
        assert_eq!(seq1, seq0 + 1);
        assert_eq!(
            testdb::strings(
                &conn,
                "SELECT user_id FROM note_feed_members ORDER BY user_id"
            ),
            vec![
                "deactivated",
                "gained",
                "left_group",
                "new",
                "same",
                "was_inactive"
            ]
        );
        let of = |user: &str| lost(&conn, &ctx(user, &[]), seq0, seq1);
        assert_eq!(
            plan_catch_up(Some(wire_seq(seq0)), seq1, &of("left_group"), Some(0)),
            CatchUp::Reset
        );
        assert_eq!(
            plan_catch_up(Some(wire_seq(seq0)), seq1, &of("same"), Some(0)),
            CatchUp::Delta { from: seq0 }
        );
        // The fan-out never reads a lost-everything row as a note.
        let fanned = testdb::strings(
            &conn,
            "SELECT note_id FROM note_feed_removals WHERE note_id != '*'",
        );
        assert!(fanned.is_empty());
        assert_eq!(
            testdb::scalar_i64(
                &conn,
                "SELECT seq FROM note_feed_marks WHERE name = 'members'"
            ),
            200
        );
    }
}
