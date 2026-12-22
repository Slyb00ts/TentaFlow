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
//            change it may see since its own cursor, plus the touched
//            notes, or a reset when a note left a reader in that window;
//          * fan_out - service tick: one delta per batch of changes to every
//            active user (empty for users who see none of them), so every
//            open tab's cursor moves with the batch and continuity holds
//            (delta accepted when base_seq <= cursor < seq);
//          * watch_members - service tick: when a group or project changes,
//            mark the affected notes for a delta to this reader only.
//          Wire seq = (clock + 1) * SEQ_STRIDE: only a multiple of the stride
//          is a complete version, so a tab cut off inside a chunked send
//          holds a cursor catch_up refuses (reset) instead of trusting it.
// Example: feed::catch_up(&ctx, cursor)?;  feed::send_own(&ctx, &[note_id])?;
// =============================================================================

mod knowledge;

use crate::errors::NotesError;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

use tentaflow_addon_sdk::ui_v1::{
    self as ui, CollectionDelta, UiPayload, Value as CborValue, COLLECTION_CHUNK_TARGET_BYTES,
    COLLECTION_DELTA_MAX_ITEMS, COLLECTION_MAX_ITEMS,
};
use tentaflow_addon_sdk::{directory_users, log, sql_query, AbiError, SqlRow, SqlValue};

use crate::db::{
    acl_params, project_members, share_subject_clause, ProjectRelation, UserCtx, UPDATED_SQL,
};
use crate::links::Reader;
use crate::widgets::COLLECTION_ID;

/// Wire seqs per clock tick (see the file header).
pub const SEQ_STRIDE: u64 = 32;
/// Notes one fan-out batch covers.
pub const FANOUT_BATCH: usize = 256;
/// Mark names in note_feed_marks.
pub const MARK_INDEXED: &str = "indexed";
pub const MARK_FANOUT: &str = "fanout";
/// Clock value up to which the owners' folder trees were sent.
pub const MARK_FOLDERS: &str = "folders";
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
pub(crate) const CHUNK_ENVELOPE_BYTES: usize = 8 * 1024;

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
    pub folders: i64,
    pub knowledge_pending: bool,
    pub share_pending: bool,
}

fn read_marks() -> Result<Marks, AbiError> {
    let rows = sql_query("SELECT name, seq FROM note_feed_marks WHERE name IN ('indexed','fanout','folders') UNION ALL
        SELECT 'knowledge_pending',1 WHERE EXISTS(SELECT 1 FROM note_knowledge_dirty WHERE retry_after<=?)
        UNION ALL SELECT 'share_pending',1 WHERE EXISTS(SELECT 1 FROM note_share_notices WHERE pushed=0)",
        &[SqlValue::I64(crate::db::now_unix())])?;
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
        folders: get(MARK_FOLDERS),
        knowledge_pending: get("knowledge_pending") != 0,
        share_pending: get("share_pending") != 0,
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

/// A change marker for the UI, never an authorization decision. Keep it
/// within the browser's exact integer range. Long folder ids repeat along
/// every lineage.
pub(crate) fn item_mark(value: &(impl Hash + ?Sized)) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish() >> 11
}

pub(crate) const VISIBLE_RECIPIENTS: usize = 3;

/// Only a member sees a project share. Rank the other paths once and
/// fold a matching project into the same badge as a direct share.
const SCOPE_SQL: &str =
    "MAX(CASE s.subject_type WHEN 'org' THEN 3 WHEN 'group' THEN 2 WHEN 'user' THEN 1 ELSE 0 END)";
const GRANTS_SQL: &str = "FROM effective_note_shares s WHERE s.revoked=0
    AND s.note_id IN (SELECT id FROM candidates) GROUP BY s.note_id";

/// Clock value of note `n`'s last visible change: the later of its row's
/// (`notes.feed_seq`) and its index inputs' (`note_view.feed_seq`,
/// the view joined as `v`). The text has its own column because a write to
/// the node-local view may not fire a write to the replicated notes.
const SEQ_SQL: &str = "MAX(n.feed_seq, COALESCE(v.feed_seq, 0))";

/// Join of note `n`'s materialized text, which [`row_cols`] reads.
const VIEW_JOIN: &str = "LEFT JOIN note_view v ON v.note_id = n.id";

/// IN removes duplicate ids. UNION ALL preserves the feed_seq range scans
/// instead of merging two scans of the document-id indexes.
const CHANGED_AFTER: &str = "SELECT id FROM notes WHERE feed_seq > ? \
     UNION ALL SELECT note_id FROM note_view WHERE feed_seq > ? \
     UNION ALL SELECT note_id FROM note_feed_removals WHERE seq > ? \
       AND subject_type = 'member' AND subject_id = ?";

/// Columns of one note as the collection needs them ([`FeedRow::parse`]),
/// title, text and last edit from the view joined by [`VIEW_JOIN`].
fn row_cols(recipients: &str) -> String {
    format!(
        "n.id, v.title, substr(v.content, 1, {PREVIEW_INPUT_CHARS}), n.created_at, \
         {UPDATED_SQL}, \
         n.owner_user_id, n.folder_id, n.pinned, n.deleted_at, n.purged_at, {SEQ_SQL}, \
         (SELECT group_concat(t.tag, char(31) ORDER BY t.tag) FROM note_tags t WHERE t.note_id = n.id), \
         CASE g.scope WHEN 3 THEN 'org' WHEN 2 THEN 'group' WHEN 1 THEN 'user' ELSE 'private' END, \
         length(v.content) > {PREVIEW_INPUT_CHARS}, \
         CASE WHEN json_valid(n.props_json) THEN substr(json_extract(n.props_json, '$.icon'), 1, 8) END, \
         CASE WHEN n.project_grant IS NOT NULL THEN n.project_id END, {recipients}, \
         CASE WHEN json_valid(n.props_json) THEN json_extract(n.props_json, '$.tags') END"
    )
}
const ROW_COL_COUNT: usize = 18;

/// One note as read for the collection.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedRow {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub preview: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub owner_id: String,
    pub folder_id: Option<String>,
    pub project_id: Option<String>,
    pub pinned: bool,
    pub trashed_at: Option<i64>,
    pub purged: bool,
    pub feed_seq: i64,
    recipient_mark: u64,
    pub explicit: Vec<String>,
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
            icon: s(14).unwrap_or_default().to_owned(),
            preview: crate::db::note_preview_of_prefix(
                s(2).unwrap_or(""),
                PREVIEW_CHARS,
                n(13) == Some(1),
            ),
            created_at: n(3).unwrap_or(0),
            updated_at: n(4).unwrap_or(0),
            owner_id: s(5).unwrap_or("").to_string(),
            folder_id: s(6).map(str::to_string),
            project_id: s(15).map(str::to_owned),
            pinned: n(7).unwrap_or(0) != 0,
            trashed_at: n(8),
            purged: n(9).is_some(),
            feed_seq: n(10).unwrap_or(0),
            recipient_mark: s(16)
                .and_then(|json| serde_json::from_str::<Vec<(usize, String, String)>>(json).ok())
                .map(|visible| item_mark(&visible))
                .unwrap_or(0),
            explicit: s(17)
                .filter(|tags| *tags != "[]")
                .and_then(|tags| serde_json::from_str::<Vec<String>>(tags).ok())
                .map(|tags| crate::db::normalize_tags(&tags))
                .unwrap_or_default(),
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
    recipient_mark: u64,
    pub show_project: bool,
    pub project_recipient: bool,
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
    let scope = if access.project_recipient && row.scope == "private" {
        "user"
    } else {
        &row.scope
    };
    // The filter needs the union. Send explicit labels first and just their
    // count so the editor can update one field from the same authorized row.
    // The materialized index can still predate the change to properties.
    let labels = row.explicit.iter().chain(
        row.tags
            .iter()
            .filter(|tag| row.explicit.binary_search(tag).is_err()),
    );
    // Keys in canonical CBOR order (length, then bytes), so the encoder
    // takes them as they are instead of sorting every item of the list.
    let mut fields = vec![
        (text("id"), text(&row.id)),
        (text("icon"), text(&row.icon)),
        (
            text("tags"),
            CborValue::Array(labels.map(|t| text(t)).collect()),
        ),
        (text("scope"), text(scope)),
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
    ];
    // Keep an unrelated project indistinguishable from an unlinked note.
    if let Some(id) = row.project_id.as_deref().filter(|_| access.show_project) {
        fields.push((text("project_id"), text(id)));
    }
    fields.extend([
        (
            text("trashed_at"),
            row.trashed_at.map(time).unwrap_or(CborValue::Null),
        ),
        (text("updated_at"), time(row.updated_at)),
    ]);
    // Only the owner sees avatars. Pin and tag changes advance the note
    // clock but do not change who is displayed in the header.
    if access.is_owner && scope != "private" && row.trashed_at.is_none() {
        fields.push((text("recipients"), CborValue::U64(access.recipient_mark)));
    }
    if !row.explicit.is_empty() {
        fields.push((
            text("explicit_tags"),
            CborValue::U64(row.explicit.len() as u64),
        ));
    }
    CborValue::Map(fields)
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
    /// Changes since this panel's clock, plus the touched ids even if lost.
    Own(i64, &'a [String]),
}

/// Restrict share lookups to candidate ids before loading any bodies. The
/// materialized access set keeps SQLite from pushing the owner/trash OR
/// into a scan of all live notes during a one-note update.
pub fn reader_stmt(ctx: &UserCtx, filter: ReaderFilter, limit: usize) -> (String, Vec<SqlValue>) {
    let subject = share_subject_clause(ctx.group_ids.len());
    let mut params = Vec::new();
    let mut touched = "";
    let mut include_touched = "";
    let (candidates, order) = match filter {
        ReaderFilter::All => {
            params.extend(acl_params(ctx));
            (format!("SELECT id FROM notes WHERE owner_user_id=?
              UNION ALL SELECT s.note_id FROM effective_note_shares s WHERE s.revoked=0 AND {subject}"), "n.updated_at DESC, n.id")
        }
        ReaderFilter::After(clock) | ReaderFilter::Own(clock, _) => {
            let candidates = if let ReaderFilter::Own(_, ids) = filter {
                touched = "touched(id) AS MATERIALIZED (SELECT value FROM json_each(?)),";
                include_touched = " OR g.id IN (SELECT id FROM touched)";
                params.push(SqlValue::String(serde_json::json!(ids).to_string()));
                format!("{CHANGED_AFTER} UNION ALL SELECT id FROM touched")
            } else {
                CHANGED_AFTER.to_string()
            };
            params.extend([
                SqlValue::I64(clock),
                SqlValue::I64(clock),
                SqlValue::I64(clock),
                SqlValue::String(ctx.user_id.clone()),
            ]);
            (candidates, SEQ_SQL)
        }
    };
    params.extend(acl_params(ctx).into_iter().skip(1));
    params.extend([
        SqlValue::String(ctx.user_id.clone()),
        SqlValue::String(ctx.user_id.clone()),
        SqlValue::String(ctx.user_id.clone()),
        SqlValue::String(serde_json::json!(ctx.project_ids).to_string()),
        SqlValue::I64(limit as i64),
    ]);
    // Match get_note's distinct, ordered recipients. Only the first avatars
    // and the total count cross the SQL boundary, even for large folders.
    let recipients = format!(
        "CASE WHEN g.scope>0 AND n.owner_user_id=? AND n.deleted_at IS NULL THEN
          (SELECT json_group_array(json_array(total,kind,subject)) FROM (
            SELECT COUNT(*) OVER () AS total, s.subject_type AS kind, s.subject_id AS subject
            FROM effective_note_shares s WHERE s.note_id=n.id AND s.revoked=0
              AND (s.subject_type!='project' OR s.subject_id IN (SELECT value FROM json_each(?)))
            GROUP BY s.subject_type,s.subject_id ORDER BY s.subject_type,s.subject_id LIMIT {VISIBLE_RECIPIENTS}
          )) END"
    );
    (
        format!(
            "WITH {touched} candidates(id) AS MATERIALIZED ({candidates}),
             grants AS MATERIALIZED (
               SELECT s.note_id,{SCOPE_SQL} AS scope,
                 MAX(CASE WHEN {subject} THEN CASE WHEN s.access='write' THEN 2 ELSE 1 END ELSE 0 END) AS role
               {GRANTS_SQL}
             ), allowed(id,scope,writable,visible) AS MATERIALIZED (
               SELECT n.id,MAX(s.scope,s.role>0),
                 n.purged_at IS NULL AND n.deleted_at IS NULL AND (n.owner_user_id=? OR COALESCE(s.role,0)=2),
                 n.purged_at IS NULL AND (n.owner_user_id=? OR (n.deleted_at IS NULL AND COALESCE(s.role,0)>0))
               FROM notes n LEFT JOIN grants s ON s.note_id=n.id
               WHERE n.id IN (SELECT id FROM candidates)
             )
             SELECT c.seq, {}, g.writable, g.visible
             FROM note_feed_clock c
             LEFT JOIN allowed g ON (g.visible{include_touched})
             LEFT JOIN notes n ON n.id=g.id {VIEW_JOIN}
             WHERE c.id = 1 ORDER BY {order} LIMIT ?",
            row_cols(&recipients),
        ),
        params,
    )
}

/// Result of [`reader_stmt`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReaderRows {
    pub clock: i64,
    /// (row, can_write, visible).
    pub notes: Vec<(FeedRow, bool, bool)>,
}

pub fn parse_reader_rows(rows: &[SqlRow]) -> Option<ReaderRows> {
    Some(ReaderRows {
        clock: rows.first()?.first()?.as_i64()?,
        notes: rows
            .iter()
            .filter_map(|r| {
                let row = FeedRow::parse(r, 1)?;
                let flag =
                    |i: usize| r.get(1 + ROW_COL_COUNT + i).and_then(|v| v.as_i64()) == Some(1);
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
    params.push(SqlValue::String(
        serde_json::json!(ctx.project_ids).to_string(),
    ));
    params.push(SqlValue::String(MARK_REMOVALS_FLOOR.into()));
    params.push(SqlValue::I64(limit as i64));
    (
        format!(
            "SELECT DISTINCT f.seq, r.note_id FROM note_feed_marks f \
             LEFT JOIN note_feed_removals r ON r.seq > ? AND r.seq <= ? \
               AND ((r.subject_type IN ('user', 'owner', 'member') AND r.subject_id = ?) \
                    OR r.subject_type = 'org'{groups} \
                    OR (r.subject_type = 'project' AND r.subject_id IN (SELECT value FROM json_each(?)))) \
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

fn panel_items(ctx: &UserCtx, notes: &[(FeedRow, bool, bool)]) -> Vec<CborValue> {
    let visible = if notes
        .iter()
        .any(|(row, _, shown)| *shown && row.project_id.is_some())
    {
        tentaflow_addon_sdk::projects_for_user()
            .unwrap_or_default()
            .into_iter()
            .map(|project| project.id)
            .collect()
    } else {
        Vec::new()
    };
    reader_items(ctx, notes, &owner_names(ctx, notes), &visible)
}

fn reader_items(
    ctx: &UserCtx,
    notes: &[(FeedRow, bool, bool)],
    names: &HashMap<String, String>,
    linked: &[String],
) -> Vec<CborValue> {
    notes
        .iter()
        .filter(|n| n.2)
        .map(|(row, can_write, _)| {
            let access = ItemAccess {
                recipient_mark: row.recipient_mark,
                show_project: row
                    .project_id
                    .as_ref()
                    .is_some_and(|id| linked.contains(id)),
                project_recipient: false,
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

/// Brings the calling panel to the present. The same ACL-filtered rows
/// can update an open editor's metadata without a second full note read.
pub fn catch_up(
    ctx: &UserCtx,
    cursor: Option<u64>,
) -> Result<Option<(ReaderRows, bool)>, NotesError> {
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
            CatchUp::UpToDate => return Ok(None),
            CatchUp::Delta { from } => {
                let items = panel_items(ctx, &rows.notes);
                let removes = removes_of(&lost, &rows.notes);
                let lost = !removes.is_empty()
                    || rows
                        .notes
                        .iter()
                        .any(|(row, _, _)| row.trashed_at.is_some());
                send_all(change_deltas(
                    COLLECTION_ID,
                    epoch,
                    from,
                    rows.clock,
                    items,
                    removes,
                )?);
                return Ok(Some((rows, lost)));
            }
            CatchUp::Reset => {}
        }
    }
    let rows = query_reader(ctx, ReaderFilter::All, COLLECTION_MAX_ITEMS as usize)?;
    let items = panel_items(ctx, &rows.notes);
    send_all(reset_deltas(COLLECTION_ID, epoch, rows.clock, items)?);
    Ok(Some((rows, true)))
}

pub(crate) fn panel_cursor(id: &str) -> Result<Option<u64>, NotesError> {
    ui::collection_cursor(id).map_err(|e| NotesError::internal("panel cursor", e))
}

/// What the acting tab gets after an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnSend {
    /// Nothing new since the panel cursor, or a backlog the fan-out delivers.
    Skip,
    /// A delta from the panel cursor to the clock.
    Delta,
    /// The full list: the reader lost directory membership after the
    /// panel cursor, so the log cannot name what left the tab.
    Reset,
}

/// Decision of [`send_own`]. `rows` = notes the own query returned, `lost`
/// = the removal log of the reader after the panel cursor (more than one
/// delta carries together = backlog). Pure - unit-tested.
pub fn plan_own(clock: i64, from: i64, lost: &Lost, rows: usize) -> OwnSend {
    if clock <= from {
        OwnSend::Skip
    } else if lost.everything || lost.floor > from {
        OwnSend::Reset
    } else if rows + lost.notes.len() > COLLECTION_DELTA_MAX_ITEMS {
        OwnSend::Skip
    } else {
        OwnSend::Delta
    }
}

/// After an action of `ctx`: sends the acting tab every change it may see
/// since its cursor together with the notes in `note_ids`, removing
/// those it no longer sees and those the removal log says it lost. The
/// user's other tabs get the same from the next fan-out. When the backlog
/// exceeds one delta, the fan-out alone delivers it.
pub fn send_own(ctx: &UserCtx, note_ids: &[String]) -> Result<(), NotesError> {
    // A remote panel does not receive empty fan-out windows. Using the
    // service mark here would skip those windows and force a panel reset.
    let Some(from) = panel_cursor(COLLECTION_ID)?.and_then(clock_of) else {
        return Ok(());
    };
    let rows = query_reader(
        ctx,
        ReaderFilter::Own(from, note_ids),
        COLLECTION_DELTA_MAX_ITEMS + 1,
    )?;
    let mut lost = query_lost(ctx, from, rows.clock)?;
    let epoch = crate::ui::panel_epoch();
    match plan_own(rows.clock, from, &lost, rows.notes.len()) {
        OwnSend::Skip => Ok(()),
        OwnSend::Reset => {
            let rows = query_reader(ctx, ReaderFilter::All, COLLECTION_MAX_ITEMS as usize)?;
            let items = panel_items(ctx, &rows.notes);
            let deltas = reset_deltas(COLLECTION_ID, epoch, rows.clock, items)?;
            if deltas.len() == 1 {
                send_all(deltas);
            }
            Ok(())
        }
        OwnSend::Delta => {
            let upserts = panel_items(ctx, &rows.notes);
            lost.notes.extend(note_ids.iter().cloned());
            let removes = removes_of(&lost, &rows.notes);
            let deltas = change_deltas(COLLECTION_ID, epoch, from, rows.clock, upserts, removes)?;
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

/// Splits removes (then upserts) into pieces that each fit one delta by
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
    // A collection at capacity must shed obsolete ids before the first
    // chunk adds new ones. The receiver checks the limit after each chunk.
    for id in removes {
        room(id.len() + 4, &mut pieces);
        pieces.last_mut().expect("one piece").1.push(id);
    }
    for item in upserts {
        room(minicbor::len(&item), &mut pieces);
        pieces.last_mut().expect("one piece").0.push(item);
    }
    pieces
}

#[allow(clippy::too_many_arguments)]
fn delta(
    collection: &str,
    epoch: u64,
    base_seq: u64,
    seq: u64,
    upserts: Vec<CborValue>,
    removes: Vec<String>,
    reset: bool,
    final_chunk: bool,
) -> CollectionDelta {
    CollectionDelta {
        origin: None,
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: epoch,
        collection_id: collection.into(),
        base_seq,
        seq,
        upserts,
        removes,
        reset,
        final_chunk,
    }
}

/// Deltas replacing a tab's copy of `collection` with `items` at clock
/// `clock`. The chunks
/// take the wire seqs just below the version's own; only the last ends on
/// it. Pure - unit-tested.
pub fn reset_deltas(
    collection: &str,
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
                collection,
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
    collection: &str,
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
            let d = delta(
                collection,
                epoch,
                base,
                seq,
                upserts,
                removes,
                false,
                seq == target,
            );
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

/// Users receiving the same entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub users: Vec<String>,
    pub entries: Vec<Entry>,
}

/// A removed share can leave another read or write grant in effect.
// Fan-out has already read the grants ordered by subject. Collapse direct
// and inherited grants for the same recipient just as the reader query does.
fn recipient_mark(reader: &Reader, grants: &[&Share]) -> u64 {
    let mut visible = Vec::new();
    let mut total = 0usize;
    for group in
        grants.chunk_by(|a, b| a.subject_type == b.subject_type && a.subject_id == b.subject_id)
    {
        let grant = group[0];
        let kind = grant.subject_type.as_str();
        let id = grant.subject_id.as_str();
        if kind == "project" && !reader.matches(kind, id) {
            continue;
        }
        total += 1;
        if visible.len() < VISIBLE_RECIPIENTS {
            visible.push((0, kind, id));
        }
    }
    for entry in &mut visible {
        entry.0 = total;
    }
    item_mark(&visible)
}

/// Evaluate all grants for one note without scanning unrelated shares.
fn item_access(
    reader: &Reader,
    row: &FeedRow,
    grants: &[&Share],
    links: &HashMap<String, Vec<String>>,
) -> Option<ItemAccess> {
    let owner = row.owner_id == reader.id;
    if row.purged || (!owner && row.trashed_at.is_some()) {
        return None;
    }
    let show_project = row.project_id.as_ref().is_some_and(|id| {
        links
            .get(&reader.id)
            .is_some_and(|visible| visible.contains(id))
    });
    if owner {
        let project_recipient = row.scope == "private"
            && grants
                .iter()
                .any(|g| g.subject_type == "project" && reader.matches("project", &g.subject_id));
        return Some(ItemAccess {
            recipient_mark: if row.trashed_at.is_none()
                && (row.scope != "private" || project_recipient)
            {
                recipient_mark(reader, grants)
            } else {
                0
            },
            show_project,
            project_recipient,
            is_owner: true,
            can_write: row.trashed_at.is_none(),
        });
    }
    let mut access = None;
    for grant in grants {
        if reader.matches(&grant.subject_type, &grant.subject_id) {
            let can_write = grant.access == "write";
            access = Some(ItemAccess {
                recipient_mark: 0,
                show_project,
                project_recipient: grant.subject_type == "project" && row.scope == "private",
                is_owner: false,
                can_write,
            });
            if can_write {
                break;
            }
        }
    }
    access
}

/// The first `changed` rows go to all their readers. Additional rows are
/// the current state of notes named by a removal or a membership change.
/// Only the affected subjects receive updates for these rows.
pub fn plan_fan_out(
    batch: &[FeedRow],
    changed: usize,
    shares: &[Share],
    removals: &[Removal],
    directory: &[Reader],
    links: &HashMap<String, Vec<String>>,
) -> (Vec<Group>, Vec<String>) {
    let readers: HashMap<_, _> = directory.iter().map(|r| (r.id.as_str(), r)).collect();
    let rows: HashMap<_, _> = batch
        .iter()
        .enumerate()
        .map(|(i, r)| (r.id.as_str(), i))
        .collect();
    let mut grants: HashMap<&str, Vec<&Share>> = HashMap::new();
    for share in shares {
        grants.entry(&share.note_id).or_default().push(share);
    }
    // A folder may reach the same reader through several ancestors. A set
    // deduplicates entries without repeatedly scanning the growing delta.
    let mut per_user: BTreeMap<String, BTreeSet<Entry>> = BTreeMap::new();
    let mut add = |user: &str, entry: Entry| {
        per_user.entry(user.to_string()).or_default().insert(entry);
    };
    for (i, row) in batch.iter().take(changed).enumerate() {
        let grants = grants
            .get(row.id.as_str())
            .map(Vec::as_slice)
            .unwrap_or_default();
        if let Some(owner) = readers.get(row.owner_id.as_str()) {
            let entry = match item_access(owner, row, grants, links) {
                Some(access) => Entry::Upsert { row: i, access },
                None => Entry::Remove {
                    note_id: row.id.clone(),
                },
            };
            add(&owner.id, entry);
        }
        if grants.is_empty() {
            continue;
        }
        for reader in directory.iter().filter(|r| r.id != row.owner_id) {
            if let Some(access) = item_access(reader, row, grants, links) {
                add(&reader.id, Entry::Upsert { row: i, access });
            } else if (row.trashed_at.is_some() || row.purged)
                && grants
                    .iter()
                    .any(|g| reader.matches(&g.subject_type, &g.subject_id))
            {
                add(
                    &reader.id,
                    Entry::Remove {
                        note_id: row.id.clone(),
                    },
                );
            }
        }
    }
    for removal in removals {
        let row = rows.get(removal.note_id.as_str()).copied();
        let grants = grants
            .get(removal.note_id.as_str())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut refresh = |user: &str| {
            let access = row.and_then(|i| {
                let reader = readers.get(user)?;
                item_access(reader, &batch[i], grants, links).map(|access| (i, access))
            });
            match access {
                Some((i, access)) if removal.subject_type == "member" && i >= changed => {
                    add(user, Entry::Upsert { row: i, access });
                }
                Some(_) => (),
                None => add(
                    user,
                    Entry::Remove {
                        note_id: removal.note_id.clone(),
                    },
                ),
            }
        };
        match removal.subject_type.as_str() {
            "user" | "owner" | "member" => refresh(&removal.subject_id),
            "group" | "project" | "org" => {
                for reader in directory
                    .iter()
                    .filter(|r| r.matches(&removal.subject_type, &removal.subject_id))
                {
                    refresh(&reader.id);
                }
            }
            _ => (),
        }
    }
    let mut groups: BTreeMap<Vec<Entry>, Vec<String>> = BTreeMap::new();
    for (user, entries) in per_user {
        groups
            .entry(entries.into_iter().collect())
            .or_default()
            .push(user);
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
            "WITH candidates(id) AS MATERIALIZED (
                SELECT id FROM notes WHERE feed_seq > ? AND feed_seq <= ?
                UNION ALL SELECT note_id FROM note_view WHERE feed_seq > ? AND feed_seq <= ?
             ), scopes AS MATERIALIZED (SELECT s.note_id, {SCOPE_SQL} AS scope {GRANTS_SQL})
             SELECT c.seq, {} FROM note_feed_clock c
             LEFT JOIN notes n ON n.id IN (SELECT id FROM candidates)
               AND MAX(n.feed_seq, COALESCE((SELECT x.feed_seq FROM note_view x WHERE x.note_id = n.id), 0)) <= ?
             LEFT JOIN scopes g ON g.note_id=n.id {VIEW_JOIN}
             WHERE c.id = 1 ORDER BY {SEQ_SQL} LIMIT ?",
            row_cols("NULL")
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
        "SELECT value FROM json_each(?)".to_owned(),
        vec![SqlValue::String(serde_json::json!(ids).to_string())],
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
pub fn fan_out() -> Result<(), AbiError> {
    let mut marks = read_marks()?;
    if crate::index::run_batch(marks.indexed)? {
        marks = read_marks()?;
    }
    let changes = if marks.indexed > marks.fanout {
        fan_out_batch(marks).unwrap_or_else(|e| {
            log::warn(&format!("notes: fan-out failed: {}", e.log_text()));
            None
        })
    } else {
        None
    };
    if marks.share_pending {
        crate::share_notice::announce();
    }
    if marks.indexed <= marks.fanout && !marks.knowledge_pending {
        return Ok(());
    }
    if let Err(e) = knowledge::deliver() {
        log::warn(&format!(
            "notes: knowledge delivery failed: {}",
            e.log_text()
        ));
    }
    if let Some(changes) = changes {
        changes.render();
    }
    Ok(())
}

// Publish the search revision only after the durable queue has notified
// Core. Otherwise a phrase lookup can beat the invalidation of its index.
struct PanelChanges {
    text: Vec<String>,
    access: Vec<String>,
    reached: i64,
}

impl PanelChanges {
    fn render(self) {
        for (users, lost) in [(self.text, false), (self.access, true)] {
            let change = crate::ui_workspace::search_change(self.reached, lost);
            let patch = crate::ui_workspace::audience_patch(change);
            for chunk in users.chunks(ui::RENDER_AUDIENCE_MAX) {
                let ids: Vec<&str> = chunk.iter().map(String::as_str).collect();
                let _ = ui::render_to(&patch, &ids);
            }
        }
    }
}

fn fan_out_batch(marks: Marks) -> Result<Option<PanelChanges>, NotesError> {
    let (sql, params) = fanout_stmt(marks.fanout, marks.indexed, FANOUT_BATCH);
    let rows = read_strings(&sql, &params)?;
    let Some((mut batch, reached)) = parse_fanout(&rows, marks.indexed, FANOUT_BATCH) else {
        return Err(NotesError::internal("fan-out read", "clock missing"));
    };
    if reached <= marks.fanout {
        return Ok(None);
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
                "WITH candidates(id) AS MATERIALIZED ({ph}),
                 scopes AS MATERIALIZED (SELECT s.note_id, {SCOPE_SQL} AS scope {GRANTS_SQL})
                 SELECT {} FROM notes n LEFT JOIN scopes g ON g.note_id=n.id {VIEW_JOIN}
                 WHERE n.id IN (SELECT id FROM candidates)",
                row_cols("NULL")
            ),
            &params,
        )?
        .iter()
        .filter_map(|r| FeedRow::parse(r, 0))
        .collect()
    };
    let changed = batch.len();
    batch.extend(current);
    let all_ids: Vec<String> = batch.iter().map(|r| r.id.clone()).collect();
    let shares: Vec<Share> = if all_ids.is_empty() {
        Vec::new()
    } else {
        let (ph, params) = ids_in(&all_ids);
        read_strings(
            &format!(
                "SELECT note_id, subject_type, subject_id, access FROM effective_note_shares \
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
    let directory = crate::links::active_readers(users)?;
    let links = if batch.iter().any(|r| r.project_id.is_some()) {
        project_members(ProjectRelation::Link)?
    } else {
        HashMap::new()
    };
    let (groups, idle) = plan_fan_out(&batch, changed, &shares, &removals, &directory, &links);
    // The row already carries the labels. Only the revision differs for
    // readers who lost access, so release the rows before notifying Core.
    let mut changes = PanelChanges {
        text: Vec::new(),
        access: Vec::new(),
        reached,
    };
    for group in groups {
        let mut lost = false;
        let mut upserts = Vec::new();
        let mut removes = Vec::new();
        for entry in group.entries {
            match entry {
                Entry::Upsert { row, access } => {
                    let row = &batch[row];
                    lost |= row.trashed_at.is_some();
                    let name = names
                        .get(&row.owner_id)
                        .map(String::as_str)
                        .unwrap_or(&row.owner_id);
                    upserts.push(item(row, access, name));
                }
                Entry::Remove { note_id } => removes.push(note_id),
            }
        }
        let changed = !upserts.is_empty() || !removes.is_empty();
        lost |= !removes.is_empty();
        deliver(
            change_deltas(COLLECTION_ID, 0, marks.fanout, reached, upserts, removes)?,
            &group.users,
        );
        if lost {
            changes.access.extend(group.users);
        } else if changed {
            changes.text.extend(group.users);
        }
    }
    deliver(
        change_deltas(
            COLLECTION_ID,
            0,
            marks.fanout,
            reached,
            Vec::new(),
            Vec::new(),
        )?,
        &idle,
    );

    let mut stmts = vec![mark_stmt(MARK_FANOUT, reached)];
    // A removal can be the only event in this window. Its current owner
    // must also update the index when the last share disappears.
    knowledge::enqueue(&mut stmts, &batch, &removals, reached);
    // Coalesce a backlog before walking affected folder paths. Each owner
    // has a separate cursor because idle owners receive no empty windows.
    if reached >= marks.indexed {
        let (sql, params) = folder_owners_stmt(marks.folders, reached);
        for row in read_strings(&sql, &params)? {
            if let Some(owner) = row.first().and_then(|v| v.as_str()) {
                crate::folders::send_tree_to(owner)?;
                stmts.push((
                    "INSERT INTO note_feed_marks(name,seq) VALUES (?,?) ON CONFLICT(name) DO UPDATE SET seq=MAX(seq,excluded.seq)".into(),
                    vec![SqlValue::String(format!("folder:{owner}")), SqlValue::I64(reached)],
                ));
            }
        }
        stmts.push(mark_stmt(MARK_FOLDERS, reached));
    }
    stmts.extend(prune_removals_stmts(reached));
    crate::db::run_transaction(&stmts)?;
    Ok(Some(changes))
}

/// Folder writes and changes to their live counts both advance the local window.
/// Note edits unrelated to counts must not reset the folder picker.
pub fn folder_owners_stmt(from: i64, to: i64) -> (String, Vec<SqlValue>) {
    (
        "SELECT DISTINCT owner_user_id FROM note_folder_changes WHERE seq > ? AND seq <= ?".into(),
        [from, to].map(SqlValue::I64).to_vec(),
    )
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
    pub projects: Vec<String>,
    pub linked_projects: Vec<String>,
    pub active: bool,
}

/// Membership changes have no note revision. Active-to-active changes
/// refresh the matching notes, while account transitions clear or reseed
/// the tab. The first directory snapshot only seeds the watcher.
fn membership_changes(before: &[Member], now: &[Member]) -> Vec<String> {
    let members: HashMap<_, _> = now.iter().map(|m| (&m.user_id, m)).collect();
    before
        .iter()
        .filter(|old| match members.get(&old.user_id) {
            None => old.active,
            Some(new) => {
                new.active != old.active
                    || (old.active
                        && (new.groups != old.groups
                            || new.projects != old.projects
                            || new.linked_projects != old.linked_projects))
            }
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
                projects: serde_json::from_str(r.get(3)?.as_str()?).unwrap_or_default(),
                linked_projects: serde_json::from_str(r.get(4)?.as_str()?).unwrap_or_default(),
            })
        })
        .collect()
}

/// Persist the new directory snapshot and address the affected notes to
/// their reader at the same clock tick. Catch-up uses the same rows as
/// live delivery even when a client was offline during a membership change.
pub fn members_stmts(
    before: &[Member],
    now: &[Member],
    changed: &[String],
    at: i64,
    mut read: impl FnMut(&str, &[SqlValue]) -> Result<Vec<SqlRow>, NotesError>,
) -> Result<Vec<(String, Vec<SqlValue>)>, NotesError> {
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
            "INSERT OR REPLACE INTO note_feed_members (user_id, groups, active, projects, linked_projects) VALUES (?, ?, ?, ?, ?)"
                .into(),
            vec![
                SqlValue::String(m.user_id.clone()),
                SqlValue::String(serde_json::json!(m.groups).to_string()),
                SqlValue::I64(m.active as i64),
                SqlValue::String(serde_json::json!(m.projects).to_string()),
                SqlValue::String(serde_json::json!(m.linked_projects).to_string()),
            ],
        ));
    }
    if !changed.is_empty() {
        stmts.push((
            "UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1".into(),
            vec![],
        ));
    }
    for user in changed {
        let old = before.iter().find(|m| &m.user_id == user && m.active);
        let current = now.iter().find(|m| &m.user_id == user && m.active);
        if let (Some(old), Some(current)) = (old, current) {
            let diff = |a: &[String], b: &[String]| {
                let left: BTreeSet<_> = a.iter().cloned().collect();
                let right: BTreeSet<_> = b.iter().cloned().collect();
                left.symmetric_difference(&right)
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let groups = diff(&old.groups, &current.groups);
            let projects = diff(&old.projects, &current.projects);
            let (select, mut params) =
                crate::access::shared_with_stmt(user, &groups, &projects, false);
            // Once the last project grant disappears its membership cannot
            // be read anymore. Retain the former readers of those removals
            // before overwriting their directory snapshot.
            params.push(SqlValue::String(serde_json::json!(old.groups).to_string()));
            params.push(SqlValue::String(
                serde_json::json!(old.projects).to_string(),
            ));
            let links = diff(&old.linked_projects, &current.linked_projects);
            for ids in [&links, &current.groups, &current.projects] {
                params.push(SqlValue::String(serde_json::json!(ids).to_string()));
            }
            // The local delivery log cannot read replicated ACL tables
            // inside a write. Bind the ids returned by this one snapshot.
            let rows = read(
                &format!("{select}
                      UNION SELECT n.id FROM notes n
                        WHERE n.project_id IN (SELECT value FROM json_each(?7)) AND n.project_grant IS NOT NULL
                        AND n.purged_at IS NULL AND (n.owner_user_id=?1 OR
                          (n.deleted_at IS NULL AND EXISTS (
                            SELECT 1 FROM effective_note_shares s WHERE s.note_id=n.id AND s.revoked=0
                            AND (s.subject_type='org' OR (s.subject_type='user' AND s.subject_id=?1)
                              OR (s.subject_type='group' AND s.subject_id IN (SELECT value FROM json_each(?8)))
                              OR (s.subject_type='project' AND s.subject_id IN (SELECT value FROM json_each(?9))))
                          )))
                      UNION SELECT r.note_id FROM note_feed_removals r
                        WHERE r.seq > COALESCE((SELECT seq FROM note_feed_marks WHERE name='members_clock'), 0)
                          AND ((r.subject_type='group' AND r.subject_id IN (SELECT value FROM json_each(?2))
                               AND r.subject_id IN (SELECT value FROM json_each(?5)))
                            OR (r.subject_type='project' AND r.subject_id IN (SELECT value FROM json_each(?3))
                               AND r.subject_id IN (SELECT value FROM json_each(?6))))"),
                &params,
            )?;
            for chunk in rows.chunks(512) {
                let values = vec!["(?)"; chunk.len()].join(",");
                let mut params = vec![SqlValue::String(user.clone())];
                params.extend(chunk.iter().map(|r| r[0].clone()));
                stmts.push((
                    format!("INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id)
                    SELECT c.seq, column1, 'member', ? FROM note_feed_clock c CROSS JOIN (VALUES {values}) WHERE c.id=1"),
                    params,
                ));
            }
            continue;
        }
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
        "INSERT OR REPLACE INTO note_feed_marks (name, seq) SELECT 'members_clock',seq FROM note_feed_clock WHERE id=1".into(),
        vec![],
    ));
    stmts.push((
        "INSERT OR REPLACE INTO note_feed_marks (name, seq) VALUES (?, ?)".into(),
        vec![SqlValue::String(MARK_MEMBERS.into()), SqlValue::I64(at)],
    ));
    Ok(stmts)
}

/// The service tick checks group and project membership independently
/// from edits to the notes themselves.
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
    let mut projects = project_members(ProjectRelation::Share)?;
    let mut links = project_members(ProjectRelation::Link)?;
    let now: Vec<Member> = users
        .into_iter()
        .map(|u| {
            let mut groups = u.groups;
            groups.sort();
            groups.dedup();
            Member {
                projects: projects.remove(&u.id).unwrap_or_default(),
                linked_projects: links.remove(&u.id).unwrap_or_default(),
                user_id: u.id,
                groups,
                active: u.is_active,
            }
        })
        .collect();
    let before = parse_members(&read_strings(
        "SELECT user_id, groups, active,projects,linked_projects FROM note_feed_members ORDER BY user_id",
        &[],
    )?);
    let changed = membership_changes(&before, &now);
    // Persist only after the host closed every handle that lost access.
    for user in &changed {
        if let Some(old) = before.iter().find(|m| &m.user_id == user && m.active) {
            let current = now.iter().find(|m| &m.user_id == user && m.active);
            if current.is_none_or(|m| {
                old.groups.iter().any(|g| !m.groups.contains(g))
                    || old.projects.iter().any(|p| !m.projects.contains(p))
            }) {
                crate::access::revoke_shrunk(old, current)?;
            }
        }
    }
    crate::db::run_transaction(&members_stmts(
        &before,
        &now,
        &changed,
        now_s,
        read_strings,
    )?)?;
    for user in &changed {
        let current = now.iter().find(|m| &m.user_id == user && m.active);
        let previous = before.iter().find(|m| &m.user_id == user && m.active);
        let notify = |kind: &str| {
            let change = crate::widgets::set_op(
                crate::widgets::SP_SEARCH_ACCESS,
                crate::widgets::text(&format!("{kind}{now_s}")),
            );
            let patch = crate::ui_workspace::audience_patch(change);
            let _ = ui::render_to(&patch, &[user.as_str()]);
        };
        let (clock, items) = if let Some(m) = current {
            if let Some(old) = previous {
                // Invalidate only hits relying on a membership that could
                // have been lost before the collection delta reaches the tab.
                let kind = if old.groups.iter().any(|g| !m.groups.contains(g)) {
                    crate::widgets::SEARCH_GROUP_LOSS
                } else if old.projects.iter().any(|p| !m.projects.contains(p)) {
                    crate::widgets::SEARCH_PROJECT_LOSS
                } else {
                    "directory:"
                };
                notify(kind);
                continue;
            }
            let ctx = UserCtx {
                user_id: user.clone(),
                display_name: names.get(user).cloned().unwrap_or_else(|| user.clone()),
                group_ids: m.groups.clone(),
                project_ids: m.projects.clone(),
            };
            let rows = query_reader(&ctx, ReaderFilter::All, COLLECTION_MAX_ITEMS as usize)?;
            (
                rows.clock,
                reader_items(&ctx, &rows.notes, &names, &m.linked_projects),
            )
        } else {
            // Deactivation must not expose direct, owner or org grants.
            let clock = read_strings("SELECT seq FROM note_feed_clock WHERE id=1", &[])?
                .first()
                .and_then(|r| r.first()?.as_i64())
                .ok_or_else(|| NotesError::internal("membership", "clock missing"))?;
            (clock, vec![])
        };
        deliver(
            reset_deltas(COLLECTION_ID, 0, clock, items)?,
            std::slice::from_ref(user),
        );
        notify("directory:");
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
    use crate::widgets::text;
    use tentaflow_sdk_spec::{DeltaContinuity, DeltaCursor};

    fn ctx(user: &str, groups: &[&str]) -> UserCtx {
        UserCtx {
            user_id: user.into(),
            display_name: user.into(),
            group_ids: groups.iter().map(|g| g.to_string()).collect(),
            project_ids: Vec::new(),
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
        let ups = ids(&reader_items(c, &rows.notes, &HashMap::new(), &[]));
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

    #[test]
    fn only_a_visible_recipient_change_invalidates_the_owner_header() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "a", "u1", "Plan", "");
        let grant = |kind, subject| {
            conn.execute(
                "INSERT INTO note_shares (note_id,subject_type,subject_id,access,created_by,created_at)
                 VALUES ('a',?1,?2,'read','u1',1)",
                [kind,subject],
            ).unwrap();
        };
        grant("user", "u2");
        let preview = || {
            let owner = ctx("u1", &[]);
            let rows = reader(&conn, &owner, ReaderFilter::All);
            let items = reader_items(&owner, &rows.notes, &HashMap::new(), &[]);
            field(&items[0], "recipients").clone()
        };
        let before = preview();
        conn.execute("UPDATE notes SET pinned=1 WHERE id='a'", [])
            .unwrap();
        assert_eq!(before, preview());
        grant("project", "hidden");
        assert_eq!(before, preview());
        grant("user", "u3");
        assert_ne!(before, preview());
        // Different senders must agree or a catch-up would refresh the header.
        let grants = [
            share("a", "project", "hidden", "read"),
            share("a", "user", "u2", "read"),
            share("a", "user", "u2", "write"),
            share("a", "user", "u3", "read"),
        ];
        let mark = recipient_mark(&dir()[0], &grants.iter().collect::<Vec<_>>());
        assert_eq!(preview(), CborValue::U64(mark));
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
               ('b', 'project', 'hidden', 'read', 'u2', 1), ('a','project','hidden','read','u1',1),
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
                ("e".into(), false, true),
                ("g".into(), false, true),
            ]
        );
        let items = reader_items(&ctx("u1", &["g1"]), &rows.notes, &HashMap::new(), &[]);
        let a = items
            .iter()
            .find(|i| ids(&[(*i).clone()])[0] == "a")
            .unwrap();
        assert_eq!(field(a, "folder_id"), &CborValue::Text("fold".into()));
        assert_eq!(field(a, "scope"), &CborValue::Text("private".into()));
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
            COLLECTION_ID,
            7,
            at,
            rows.clock,
            reader_items(&me, &rows.notes, &HashMap::new(), &[]),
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

    /// Remote gateways miss empty windows. Even when the service already
    /// advanced, the actor still needs all visible changes since its cursor.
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
        testdb::exec(&conn, &mark_stmt(MARK_FANOUT, clock(&conn)));
        let rows = reader(&conn, &me, ReaderFilter::Own(c0, &named));
        let got: Vec<(&str, bool)> = rows.notes.iter().map(|n| (n.0.id.as_str(), n.2)).collect();
        assert_eq!(got, vec![("new", true), ("old", false)]);
        let none: Vec<String> = Vec::new();
        let rows = reader(&conn, &me, ReaderFilter::Own(c0, &none));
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
                    icon: "📚".into(),
                    preview: big.clone(),
                    created_at: 1,
                    updated_at: 2,
                    owner_id: "u1".into(),
                    folder_id: None,
                    project_id: None,
                    pinned: false,
                    trashed_at: None,
                    purged: false,
                    feed_seq: i,
                    recipient_mark: 0,
                    explicit: vec!["praca".into()],
                    tags: vec!["praca".into(), "dom".into()],
                    scope: "private".into(),
                };
                item(
                    &row,
                    ItemAccess {
                        recipient_mark: 0,
                        show_project: false,
                        project_recipient: false,
                        is_owner: true,
                        can_write: true,
                    },
                    "Użytkownik",
                )
            })
            .collect();
        let deltas = reset_deltas(COLLECTION_ID, 3, 100, items).unwrap();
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
        assert!(change_deltas(COLLECTION_ID, 0, 5, 5, vec![], vec![])
            .unwrap()
            .is_empty());
        let d = change_deltas(COLLECTION_ID, 0, 5, 9, vec![], vec!["x".into()]).unwrap();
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
            icon: String::new(),
            preview: String::new(),
            created_at: 1,
            updated_at: 1,
            owner_id: owner.into(),
            folder_id: None,
            project_id: None,
            pinned: false,
            trashed_at: None,
            purged: false,
            feed_seq: 1,
            recipient_mark: 0,
            explicit: Vec::new(),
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
                projects: if *id == "u2" {
                    vec!["g".into()]
                } else {
                    vec![]
                },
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
        let (groups, idle) = plan_fan_out(
            &[batch.as_slice(), current.as_slice()].concat(),
            batch.len(),
            &shares,
            &removals,
            &dir(),
            &HashMap::new(),
        );
        let up = |row: usize, is_owner: bool, can_write: bool| Entry::Upsert {
            row,
            access: ItemAccess {
                recipient_mark: 0,
                show_project: false,
                project_recipient: false,
                is_owner,
                can_write,
            },
        };
        let rm = |id: &str| Entry::Remove { note_id: id.into() };
        assert_eq!(
            entries_of(&groups, "u1"),
            &[up(0, true, true), up(1, true, false), rm("gone")]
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
        let (groups, idle) = plan_fan_out(&[row("p", "u1")], 1, &[], &[], &dir(), &HashMap::new());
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
                fanout: 0,
                folders: 0,
                knowledge_pending: false,
                share_pending: false,
            }
        );
    }

    /// A tree is sent to the owners whose folders or counts changed, not to
    /// everyone who typed.
    #[test]
    fn only_owners_of_changed_folders_get_a_tree() {
        let conn = testdb::migrated();
        for (id, owner) in [("a", "u1"), ("b", "u2"), ("c", "u3")] {
            testdb::insert_note(&conn, id, owner, "T", "x");
        }
        let clock = |conn: &_| testdb::scalar_i64(conn, "SELECT seq FROM note_feed_clock");
        conn.execute_batch(
            "INSERT INTO folders (id, org_id, owner_user_id, name, position, created_at, updated_at)
             VALUES ('f', 'org', 'u1', 'A', 'a', 1, 1), ('g', 'org', 'u2', 'B', 'a', 1, 1);
             UPDATE notes SET folder_id = 'g' WHERE id = 'b';",
        )
        .unwrap();
        let from = clock(&conn);
        conn.execute_batch(
            "UPDATE notes SET folder_id = 'f' WHERE id = 'a';
             UPDATE notes SET pinned = 1, props_json = '{}' WHERE id = 'b';
             UPDATE note_view SET content = 'y' WHERE note_id = 'b';",
        )
        .unwrap();
        let to = clock(&conn);
        let rows = testdb::rows(&conn, &folder_owners_stmt(from, to));
        assert_eq!(rows, vec![vec![SqlValue::String("u1".into())]]);
        for change in ["deleted_at = 2", "deleted_at = NULL", "folder_id = NULL"] {
            let from = clock(&conn);
            conn.execute_batch(&format!("UPDATE notes SET {change} WHERE id = 'b'"))
                .unwrap();
            let rows = testdb::rows(&conn, &folder_owners_stmt(from, clock(&conn)));
            assert_eq!(rows, vec![vec![SqlValue::String("u2".into())]]);
        }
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
            let rows = reader(conn, &me, ReaderFilter::Own(at, &["b".to_string()]));
            let l = lost(conn, &me, at, rows.clock);
            (
                plan_own(rows.clock, at, &l, rows.notes.len()),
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
        let rows = reader(&conn, &owner, ReaderFilter::Own(at, &["a".to_string()]));
        let l = lost(&conn, &owner, at, rows.clock);
        assert_eq!(
            plan_own(rows.clock, at, &l, rows.notes.len()),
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

    fn member_statements(
        conn: &rusqlite::Connection,
        before: &[Member],
        now: &[Member],
        changed: &[String],
        at: i64,
    ) -> Vec<(String, Vec<SqlValue>)> {
        let stmts = members_stmts(before, now, changed, at, |sql, params| {
            Ok(testdb::rows(conn, &(sql, params.to_vec())))
        })
        .unwrap();
        crate::migration_tests::assert_local(conn, &stmts);
        stmts
    }

    fn member(id: &str, groups: &[&str], active: bool) -> Member {
        Member {
            user_id: id.into(),
            groups: groups.iter().map(|g| g.to_string()).collect(),
            projects: Vec::new(),
            linked_projects: Vec::new(),
            active,
        }
    }

    #[test]
    fn losing_a_project_redacts_only_the_label_on_independently_readable_rows() {
        let conn = testdb::migrated();
        for (id, owner) in [
            ("own", "u2"),
            ("shared", "u1"),
            ("private", "u1"),
            ("unsigned", "u2"),
        ] {
            testdb::insert_note(&conn, id, owner, id, "body");
        }
        conn.execute_batch(
            "UPDATE notes SET project_id='linked',project_grant=CASE WHEN id!='unsigned' THEN X'01' END;
             INSERT INTO note_shares (note_id,subject_type,subject_id,access,created_by,created_at)
               VALUES ('shared','user','u2','read','u1',1);",
        )
        .unwrap();
        let after = [member("u2", &[], true)];
        let mut before = after.clone();
        before[0].linked_projects.push("linked".into());
        testdb::exec_all(&conn, &member_statements(&conn, &[], &before, &[], 100));
        let from = clock(&conn);
        let changed = membership_changes(&before, &after);
        testdb::exec_all(
            &conn,
            &member_statements(&conn, &before, &after, &changed, 130),
        );
        let user = ctx("u2", &[]);
        let rows = reader(&conn, &user, ReaderFilter::After(from));
        let affected = lost(&conn, &user, from, rows.clock);
        assert_eq!(
            affected.notes,
            BTreeSet::from(["own".into(), "shared".into()])
        );
        let items = |member: &Member| {
            reader_items(&user, &rows.notes, &HashMap::new(), &member.linked_projects)
        };
        let prior = items(&before[0]);
        let redacted = items(&after[0]);
        assert_eq!(prior.len(), 2);
        assert_eq!(ids(&prior), ids(&redacted));
        for (old, new) in prior.iter().zip(redacted) {
            assert_eq!(field(old, "project_id"), &text("linked"));
            let CborValue::Map(fields) = new else {
                panic!()
            };
            assert!(!fields.iter().any(|(key, _)| key == &text("project_id")));
        }
    }

    #[test]
    fn project_membership_targets_live_and_offline_readers_even_after_the_last_share_is_gone() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "project", "u1", "shared", "body");
        testdb::insert_note(&conn, "unrelated", "u2", "private", "body");
        conn.execute(
            "INSERT INTO note_shares (note_id,subject_type,subject_id,access,created_by,created_at)
                      VALUES ('project','project','g','write','u1',1)",
            [],
        )
        .unwrap();
        let before = vec![member("u2", &[], true), member("u3", &["g"], true)];
        let mut joined = before.clone();
        joined[0].projects.push("g".into());
        testdb::exec_all(&conn, &member_statements(&conn, &[], &before, &[], 100));
        let from = clock(&conn);
        let changes = membership_changes(&before, &joined);
        assert_eq!(changes, vec!["u2"]);
        testdb::exec_all(
            &conn,
            &member_statements(&conn, &before, &joined, &changes, 130),
        );
        let mut project_reader = ctx("u2", &[]);
        project_reader.project_ids.push("g".into());
        assert_eq!(
            reopen(&conn, &project_reader, from),
            (CatchUp::Delta { from }, vec!["project".into()], vec![])
        );
        assert_eq!(
            reopen(&conn, &ctx("u3", &["g"]), from),
            (CatchUp::Delta { from }, vec![], vec![])
        );
        let persisted = parse_members(&testdb::rows(
            &conn,
            &(
                "SELECT user_id,groups,active,projects,linked_projects FROM note_feed_members ORDER BY user_id",
                vec![],
            ),
        ));
        assert_eq!(persisted, joined);
        let addressed = Removal {
            note_id: "project".into(),
            subject_type: "member".into(),
            subject_id: "u2".into(),
        };
        let row = row("project", "u1");
        let (groups, idle) = plan_fan_out(
            std::slice::from_ref(&row),
            0,
            &[share("project", "project", "g", "write")],
            std::slice::from_ref(&addressed),
            &dir(),
            &HashMap::new(),
        );
        assert_eq!(idle, vec!["u1", "u3", "u4"]);
        assert_eq!(
            entries_of(&groups, "u2"),
            &[Entry::Upsert {
                row: 0,
                access: ItemAccess {
                    recipient_mark: 0,
                    show_project: false,
                    project_recipient: true,
                    is_owner: false,
                    can_write: true
                }
            }]
        );
        let revoked_at = clock(&conn);
        conn.execute(
            "UPDATE note_shares SET revoked=1 WHERE note_id='project'",
            [],
        )
        .unwrap();
        assert_eq!(
            lost(&conn, &project_reader, revoked_at, clock(&conn)).notes,
            BTreeSet::from(["project".to_owned()])
        );
        // A tab may have consumed the original removal's clock without
        // receiving a remove, because the project no longer had a grant.
        let from = clock(&conn);
        testdb::exec_all(
            &conn,
            &member_statements(
                &conn,
                &persisted,
                &before,
                &membership_changes(&persisted, &before),
                160,
            ),
        );
        assert_eq!(
            reopen(&conn, &ctx("u2", &[]), from),
            (CatchUp::Delta { from }, vec![], vec!["project".into()])
        );
        let (groups, _) = plan_fan_out(&[row], 0, &[], &[addressed], &dir(), &HashMap::new());
        assert_eq!(
            entries_of(&groups, "u2"),
            &[Entry::Remove {
                note_id: "project".into()
            }]
        );
    }

    #[test]
    fn membership_changes_are_addressed_to_the_affected_users() {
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
        let changed = membership_changes(&before, &now);
        assert_eq!(changed, vec!["gained", "left_group", "deactivated", "gone"]);
        assert!(
            membership_changes(&[], &now).is_empty(),
            "the first snapshot only seeds"
        );

        let conn = testdb::migrated();
        testdb::exec_all(&conn, &member_statements(&conn, &[], &before, &[], 100));
        let seq0 = clock(&conn);
        let stored = parse_members(&testdb::rows(
            &conn,
            &(
                "SELECT user_id, groups, active,projects,linked_projects FROM note_feed_members ORDER BY user_id"
                    .to_string(),
                vec![],
            ),
        ));
        assert_eq!(stored.len(), before.len());
        testdb::exec_all(
            &conn,
            &member_statements(&conn, &stored, &now, &changed, 200),
        );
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
            plan_catch_up(Some(wire_seq(seq0)), seq1, &of("deactivated"), Some(0)),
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
