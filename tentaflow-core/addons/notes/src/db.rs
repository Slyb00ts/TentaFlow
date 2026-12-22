// =============================================================================
// File: addons/notes/src/db.rs
// Purpose: data access for the Notes addon - note CRUD, tags, shares and the
//          ACL predicate every read/write path goes through. Pure SQL-building
//          helpers are kept side-effect free so they are unit-testable on the
//          native target (host fns exist only under wasm).
// =============================================================================

use crate::errors::NotesError;
use tentaflow_addon_sdk::{
    collab_apply, directory_groups, directory_org, directory_user, directory_users, log, sql_query,
    sql_query_one, sql_transaction, CollabApplyMode, CollabApplyStatus, CollabContent,
    DirectoryUser, Hash32, SqlRow, SqlStatement, SqlValue,
};

// =============================================================================
// Identity
// =============================================================================

/// Acting user for one call: id + display data + group ids for ACL matching.
#[derive(Debug, Clone)]
pub struct UserCtx {
    pub user_id: String,
    pub display_name: String,
    pub group_ids: Vec<String>,
    pub project_ids: Vec<String>,
}

/// Resolves the acting user's display name and group ids from the directory.
/// Project readers are resolved from signed shares even for background exports.
pub fn resolve_user_ctx(user_id: &str) -> Result<UserCtx, NotesError> {
    if user_id.is_empty() || user_id == "system" {
        return Err(NotesError::NoIdentity);
    }
    let me = directory_user(user_id).map_err(|e| NotesError::from_host("user directory", e))?;
    Ok(UserCtx {
        user_id: user_id.to_string(),
        display_name: me
            .as_ref()
            .map(shown_name)
            .unwrap_or_else(|| user_id.to_string()),
        group_ids: me.map(|u| u.groups).unwrap_or_default(),
        project_ids: project_members(ProjectRelation::Share)?
            .remove(user_id)
            .unwrap_or_default(),
    })
}

/// Display name of an arbitrary user (note authors on cards / in the editor).
pub fn user_display_name(user_id: &str) -> String {
    directory_user(user_id)
        .ok()
        .flatten()
        .map(|u| shown_name(&u))
        .unwrap_or_else(|| user_id.to_string())
}

/// Above this many distinct ids one catalog read is cheaper than a keyed
/// lookup per id.
const POINT_LOOKUP_MAX: usize = 8;

/// Display names of the users one render shows (result authors, sharers),
/// resolved ONCE per action: the caller's own name comes from `ctx`, every
/// other distinct id costs one keyed lookup - or, past `POINT_LOOKUP_MAX`
/// ids, the whole list is read once. An id the directory does not know keeps
/// itself as its name, like `user_display_name`.
pub fn display_names<'a>(
    ctx: &UserCtx,
    user_ids: impl IntoIterator<Item = &'a str>,
) -> std::collections::HashMap<String, String> {
    let mut names = std::collections::HashMap::new();
    let mut wanted: Vec<&str> = Vec::new();
    for id in user_ids {
        if id == ctx.user_id {
            names.insert(id.to_string(), ctx.display_name.clone());
        } else if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    if wanted.len() > POINT_LOOKUP_MAX {
        if let Ok(users) = directory_users() {
            for u in users {
                if wanted.contains(&u.id.as_str()) {
                    let name = shown_name(&u);
                    names.insert(u.id, name);
                }
            }
        }
    } else {
        for id in &wanted {
            if let Ok(Some(u)) = directory_user(id) {
                names.insert(id.to_string(), shown_name(&u));
            }
        }
    }
    for id in wanted {
        names
            .entry(id.to_string())
            .or_insert_with(|| id.to_string());
    }
    names
}

pub(crate) fn shown_name(u: &DirectoryUser) -> String {
    if u.display_name.is_empty() {
        u.username.clone()
    } else {
        u.display_name.clone()
    }
}

/// Organization id for new notes (single-org instance directory).
pub fn org_id() -> Result<String, NotesError> {
    directory_org()
        .map(|o| o.org_id)
        .map_err(|e| NotesError::internal("org read", e))
}

// =============================================================================
// Pure ACL / SQL helpers (unit-tested on the native target)
// =============================================================================

pub(crate) fn share_subject_clause(group_count: usize) -> String {
    let groups = if group_count == 0 {
        String::new()
    } else {
        format!(
            " OR (s.subject_type = 'group' AND s.subject_id IN ({}))",
            placeholders(group_count)
        )
    };
    format!(
        "((s.subject_type = 'user' AND s.subject_id = ?) OR s.subject_type = 'org'{groups} \
         OR (s.subject_type = 'project' AND s.subject_id IN (SELECT value FROM json_each(?))))"
    )
}

fn acl_clause(group_count: usize, write: bool) -> String {
    let grant = if write { "AND s.access = 'write'" } else { "" };
    let subject = share_subject_clause(group_count);
    format!(
        "(n.owner_user_id = ? OR EXISTS (SELECT 1 FROM effective_note_shares s \
         WHERE s.note_id = n.id AND s.revoked = 0 {grant} AND {subject}))"
    )
}

pub fn acl_read_clause(group_count: usize) -> String {
    acl_clause(group_count, false)
}

pub fn acl_write_clause(group_count: usize) -> String {
    acl_clause(group_count, true)
}

/// Bind params matching `acl_read_clause`/`acl_write_clause` placeholder order:
/// owner check first, then the share subject checks.
pub fn acl_params(ctx: &UserCtx) -> Vec<SqlValue> {
    let mut params = vec![
        SqlValue::String(ctx.user_id.clone()),
        SqlValue::String(ctx.user_id.clone()),
    ];
    params.extend(ctx.group_ids.iter().map(|g| SqlValue::String(g.clone())));
    params.push(SqlValue::String(
        serde_json::json!(ctx.project_ids).to_string(),
    ));
    params
}

/// Scope filter chips → extra predicate over alias `n` (appended AFTER the ACL
/// clause, so every scope is still bounded by accessibility). Returns the SQL
/// and its bind params.
pub fn scope_clause(scope: &str, ctx: &UserCtx) -> (String, Vec<SqlValue>) {
    match scope {
        "mine" => (
            " AND n.owner_user_id = ?".to_string(),
            vec![SqlValue::String(ctx.user_id.clone())],
        ),
        "shared" => (
            " AND n.owner_user_id != ?".to_string(),
            vec![SqlValue::String(ctx.user_id.clone())],
        ),
        "group" => {
            if ctx.group_ids.is_empty() {
                // No groups - the group scope matches nothing, not everything.
                (" AND 0".to_string(), vec![])
            } else {
                (
                    format!(
                        " AND EXISTS (SELECT 1 FROM effective_note_shares g WHERE g.note_id = n.id \
                         AND g.revoked = 0 AND g.subject_type = 'group' AND g.subject_id IN ({}))",
                        placeholders(ctx.group_ids.len())
                    ),
                    ctx.group_ids
                        .iter()
                        .map(|g| SqlValue::String(g.clone()))
                        .collect(),
                )
            }
        }
        "org" => (
            " AND EXISTS (SELECT 1 FROM effective_note_shares o WHERE o.note_id = n.id \
             AND o.revoked = 0 AND o.subject_type = 'org')"
                .to_string(),
            vec![],
        ),
        _ => (String::new(), vec![]),
    }
}

pub(crate) fn placeholders(count: usize) -> String {
    let mut s = String::with_capacity(count * 3);
    for i in 0..count {
        if i > 0 {
            s.push_str(", ");
        }
        s.push('?');
    }
    s
}

// =============================================================================
// List reads: one list alone, or several in one host call
// =============================================================================

/// One list of rows. Its SQL returns the row's place in the list first
/// (`ROW_NUMBER() OVER (ORDER BY ...)`) and then `columns` values: SQLite
/// keeps no row order through a subquery or a UNION ALL, so the order has
/// to travel as data for the list to read the same alone and inside
/// [`read_lists`]. A cap is a `WHERE rn <= N` around it.
pub struct ListRead {
    pub sql: String,
    pub params: Vec<SqlValue>,
    pub columns: usize,
}

/// Statement of one list alone, ordered. Pure - tested on SQLite.
pub fn list_stmt(list: &ListRead) -> (String, Vec<SqlValue>) {
    (
        format!("SELECT * FROM ({}) ORDER BY 1", list.sql),
        list.params.clone(),
    )
}

/// Rows of one list without their place column.
pub fn run_list(list: &ListRead) -> Result<Vec<SqlRow>, NotesError> {
    let (sql, params) = list_stmt(list);
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("list read", e))?;
    Ok(rows
        .into_iter()
        .map(|r| r.into_iter().skip(1).collect())
        .collect())
}

/// Statement of [`read_lists`]: every list tagged with its index, padded to
/// the widest and ordered by (index, place). Pure - tested on SQLite.
pub fn lists_stmt(lists: &[ListRead]) -> (String, Vec<SqlValue>) {
    let width = lists.iter().map(|l| l.columns).max().unwrap_or(0);
    let parts: Vec<String> = lists
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let pad = ", NULL".repeat(width - l.columns);
            format!("SELECT {i}, *{pad} FROM ({})", l.sql)
        })
        .collect();
    (
        format!("{} ORDER BY 1, 2", parts.join(" UNION ALL ")),
        lists
            .iter()
            .flat_map(|l| l.params.iter().cloned())
            .collect(),
    )
}

/// Splits the rows of [`lists_stmt`] back into its lists, each row cut to
/// its own columns. Pure - tested on SQLite.
pub fn split_lists(lists: &[ListRead], rows: Vec<SqlRow>) -> Vec<Vec<SqlRow>> {
    let mut out: Vec<Vec<SqlRow>> = lists.iter().map(|_| Vec::new()).collect();
    for row in rows {
        let Some(i) = row.first().and_then(|v| v.as_i64()).map(|i| i as usize) else {
            continue;
        };
        if let (Some(list), Some(target)) = (lists.get(i), out.get_mut(i)) {
            target.push(row.into_iter().skip(2).take(list.columns).collect());
        }
    }
    out
}

/// Several lists in ONE host call: a host SQL call costs far more than the
/// query itself, and a panel showing seven lists paid it seven times on the
/// lane of every click.
pub fn read_lists(lists: &[ListRead]) -> Result<Vec<Vec<SqlRow>>, NotesError> {
    if lists.is_empty() {
        return Ok(Vec::new());
    }
    let (sql, params) = lists_stmt(lists);
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("list read", e))?;
    Ok(split_lists(lists, rows))
}

/// Bytes of the whitespace character at byte `at` of `text`, 0 for any other.
/// Only the lead bytes a whitespace character can have are decoded.
fn space_len(text: &str, at: usize) -> usize {
    match text.as_bytes()[at] {
        b' ' | 0x09..=0x0D => 1,
        0xC2 | 0xE1..=0xE3 => text[at..]
            .chars()
            .next()
            .filter(|c| c.is_whitespace())
            .map_or(0, char::len_utf8),
        _ => 0,
    }
}

/// First `max_chars` characters of the content as a card preview, cut on a
/// char boundary (never mid-UTF-8), whitespace collapsed to single spaces.
pub fn note_preview(content: &str, max_chars: usize) -> String {
    note_preview_of_prefix(content, max_chars, false)
}

/// [`note_preview`] of a body read only up to a prefix; `more` says the body
/// goes on past it, so the preview ends with an ellipsis even when the prefix
/// collapsed to fewer than `max_chars`.
pub fn note_preview_of_prefix(content: &str, max_chars: usize, more: bool) -> String {
    // The list shows two lines of a note: markdown markers there are noise
    // that takes the room of the text. The notes list builds a preview for
    // every note on panel open, so words are measured by bytes and the work
    // stops at the limit.
    let mut out = String::with_capacity(max_chars.min(content.len()) + 3);
    let mut count = 0usize;
    let mut text = String::new();
    for line in content.lines() {
        text.clear();
        crate::markup::plain_line(line, &mut text);
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let start = at;
            let mut chars = 0;
            let mut space = 0;
            while at < bytes.len() {
                space = space_len(&text, at);
                if space > 0 {
                    break;
                }
                // Every byte but a UTF-8 continuation one starts a character.
                chars += usize::from(bytes[at] & 0xC0 != 0x80);
                at += 1;
            }
            let word = &text[start..at];
            at += space;
            if word.is_empty() {
                continue;
            }
            if count > 0 {
                if count == max_chars {
                    out.push('…');
                    return out;
                }
                out.push(' ');
                count += 1;
            }
            let room = max_chars - count;
            if chars > room {
                let end = word.char_indices().nth(room).map_or(word.len(), |(i, _)| i);
                out.push_str(&word[..end]);
                out.push('…');
                return out;
            }
            out.push_str(word);
            count += chars;
        }
    }
    if more && !out.is_empty() {
        out.push('…');
    }
    out
}

// =============================================================================
// Notes: read side
// =============================================================================

/// Full note for the editor.
#[derive(Debug, Clone)]
pub struct NoteDetail {
    pub id: String,
    pub title: String,
    pub content: String,
    pub owner_user_id: String,
    pub created_at: i64,
    pub tags: Vec<String>,
    pub scope: String,
    /// Group display name when group-scoped and resolvable (scope badge).
    pub group_name: Option<String>,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    /// Share rows of the note (avatar group on the share button; the modal
    /// re-reads them fresh on open).
    pub shares: Vec<ShareEntry>,
    pub can_write: bool,
    pub is_owner: bool,
    /// Owner's folder (shown to the owner only).
    pub folder_id: Option<String>,
    /// In the owner's trash (only [`get_own_trashed_note`] returns one).
    pub trashed: bool,
}

/// Directory group id → display name. One host call; empty on failure (badge
/// degrades to a bare "Grupa"). Used to turn the group subject id carried on a
/// note into the readable name shown on the scope badge.
pub fn group_name_map() -> std::collections::HashMap<String, String> {
    directory_groups()
        .unwrap_or_default()
        .into_iter()
        .map(|g| (g.id, g.name))
        .collect()
}

/// Join of note `n`'s materialized document: its title and text live in
/// the node-local `note_view`, never in the frozen `notes.title/content`.
pub(crate) const VIEW_JOIN: &str = "LEFT JOIN note_view v ON v.note_id = n.id";
/// Title and text of note `n` (with [`VIEW_JOIN`]).
pub(crate) const TITLE_SQL: &str = "COALESCE(v.title, '')";
pub(crate) const CONTENT_SQL: &str = "COALESCE(v.content, '')";
// The log only grows until purge. Timestamps can tie and a replicated
// update can be older than every update already in the view.
pub(crate) const PENDING_SQL: &str =
    "(SELECT COUNT(*) FROM note_updates u WHERE u.note_id=n.id) <> COALESCE(v.update_count, 0)";
/// Last change of note `n` in seconds: its row or (with [`VIEW_JOIN`]) the
/// newest document update the view was built from. Editing in a room never
/// moves `notes.updated_at`.
pub(crate) const UPDATED_SQL: &str = "MAX(n.updated_at, COALESCE(v.edited_ms, 0) / 1000)";

/// Columns [`load_note`] reads.
const NOTE_COLUMNS: &str = "n.id, COALESCE(v.title, ''), COALESCE(v.content, ''), \
     n.owner_user_id, n.created_at, n.folder_id, n.props_json, n.project_id";

/// Loads one note through the read ACL. Ok(None) = absent or not accessible.
pub fn get_note(ctx: &UserCtx, note_id: &str) -> Result<Option<NoteDetail>, NotesError> {
    let acl = acl_read_clause(ctx.group_ids.len());
    let sql = format!(
        "SELECT {NOTE_COLUMNS} FROM notes n {VIEW_JOIN} \
         WHERE n.id = ? AND n.deleted_at IS NULL AND n.purged_at IS NULL AND {acl}"
    );
    let mut params = vec![SqlValue::String(note_id.to_string())];
    params.extend(acl_params(ctx));
    load_note(ctx, &sql, &params, note_id, false)
}

/// Only the visible chip positions are needed for a linked note outside the list.
pub fn indexed_tags(note_id: &str) -> Result<Vec<String>, NotesError> {
    let rows = sql_query(
        "SELECT tag FROM note_tags WHERE note_id = ? ORDER BY tag LIMIT ?",
        &[
            SqlValue::String(note_id.to_string()),
            SqlValue::I64(crate::widgets::META_TAGS_MAX.into()),
        ],
    )
    .map_err(|e| NotesError::internal("tags read", e))?;
    Ok(rows
        .iter()
        .filter_map(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
        .collect())
}

/// The acting user's own note while it sits in the trash (not purged).
pub fn get_own_trashed_note(
    ctx: &UserCtx,
    note_id: &str,
) -> Result<Option<NoteDetail>, NotesError> {
    let sql = format!(
        "SELECT {NOTE_COLUMNS} FROM notes n {VIEW_JOIN} WHERE n.id = ? AND n.owner_user_id = ? \
         AND n.deleted_at IS NOT NULL AND n.purged_at IS NULL"
    );
    let params = [
        SqlValue::String(note_id.to_string()),
        SqlValue::String(ctx.user_id.clone()),
    ];
    load_note(ctx, &sql, &params, note_id, true)
}

/// The note row of `sql` (one row at most) and its shares, read in one
/// host call: a note is read on every switch, and a call costs more than
/// either query.
fn load_note(
    ctx: &UserCtx,
    sql: &str,
    params: &[SqlValue],
    note_id: &str,
    trashed: bool,
) -> Result<Option<NoteDetail>, NotesError> {
    let mut lists = read_lists(&[
        ListRead {
            sql: format!("SELECT 1 AS rn, * FROM ({sql})"),
            params: params.to_vec(),
            columns: 8,
        },
        ListRead {
            sql: "SELECT ROW_NUMBER() OVER (ORDER BY subject_type, subject_id) AS rn, \
                  subject_type, subject_id, MAX(access) FROM effective_note_shares \
                  WHERE note_id = ? AND revoked = 0 GROUP BY subject_type, subject_id"
                .into(),
            params: vec![SqlValue::String(note_id.to_string())],
            columns: 3,
        },
    ])?
    .into_iter();
    let Some(row) = lists.next().and_then(|rows| rows.into_iter().next()) else {
        return Ok(None);
    };
    let shares = lists.next().unwrap_or_default();

    let id = row
        .first()
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let owner = row
        .get(3)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // The editor edits the explicit tags; `#tag`s live in the text.
    let tags = crate::index::explicit_tags(row.get(6).and_then(|v| v.as_str()).unwrap_or("{}"));

    let mut share_rows: Vec<(String, String, String)> = shares
        .iter()
        .map(|r| {
            (
                r.first().and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get(2)
                    .and_then(|v| v.as_str())
                    .unwrap_or("read")
                    .to_string(),
            )
        })
        .collect();

    let is_owner = owner == ctx.user_id;
    let can_write = !trashed
        && (is_owner
            || share_rows.iter().any(|(t, s, a)| {
                a == "write"
                    && match t.as_str() {
                        "user" => s == &ctx.user_id,
                        "group" => ctx.group_ids.contains(s),
                        "project" => ctx.project_ids.contains(s),
                        "org" => true,
                        _ => false,
                    }
            }));

    let link = row.get(7).and_then(SqlValue::as_str);
    let projects = if link.is_some() || share_rows.iter().any(|(t, _, _)| t == "project") {
        tentaflow_addon_sdk::projects_for_user().unwrap_or_default()
    } else {
        Vec::new()
    };
    let project = projects.iter().find(|p| Some(p.id.as_str()) == link);
    share_rows.retain(|(kind, id, _)| kind != "project" || projects.iter().any(|p| p.id == *id));
    let scope = widest_scope(&share_rows);
    // Resolve the group name only when the badge will actually show a group.
    let group_name = if scope == "group" {
        share_rows
            .iter()
            .find(|(t, _, _)| t == "group")
            .and_then(|(_, gid, _)| group_name_map().get(gid).cloned())
    } else {
        None
    };

    Ok(Some(NoteDetail {
        title: row
            .get(1)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        content: row
            .get(2)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        created_at: row.get(4).and_then(|v| v.as_i64()).unwrap_or(0),
        group_name,
        project_id: project.map(|p| p.id.clone()),
        project_name: project.map(|p| p.name.clone()),
        scope,
        shares: share_rows
            .iter()
            .map(|(t, s, a)| ShareEntry {
                subject_type: t.clone(),
                subject_id: s.clone(),
                access: a.clone(),
            })
            .collect(),
        owner_user_id: owner,
        can_write,
        is_owner,
        tags,
        folder_id: if is_owner {
            row.get(5).and_then(|v| v.as_str()).map(str::to_string)
        } else {
            None
        },
        trashed,
        id,
    }))
}

/// Widest share on a note → scope badge ("org" > "group" > "user" > "private").
pub fn widest_scope(shares: &[(String, String, String)]) -> String {
    if shares.iter().any(|(t, _, _)| t == "org") {
        "org".to_string()
    } else if shares.iter().any(|(t, _, _)| t == "group") {
        "group".to_string()
    } else if shares.iter().any(|(t, _, _)| t == "user" || t == "project") {
        "user".to_string()
    } else {
        "private".to_string()
    }
}

// =============================================================================
// Notes: write side
// =============================================================================

/// Longest note title, in characters, and content, in bytes. Every write path
/// (panel, flow blocks, LLM tools) is held to them.
pub const MAX_TITLE_CHARS: usize = 512;
pub const MAX_CONTENT_BYTES: usize = 256 * 1024;

/// Text as stored: without the control characters word search uses as
/// snippet markers, so a note cannot fake a highlight.
pub fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{2}' | '\u{3}'))
        .collect()
}

/// Checks title and content against the caps.
pub fn check_size(title: Option<&str>, content: Option<&str>) -> Result<(), NotesError> {
    if title.is_some_and(|t| t.chars().count() > MAX_TITLE_CHARS) {
        return Err(NotesError::TitleTooLong {
            max_chars: MAX_TITLE_CHARS,
        });
    }
    if content.is_some_and(|c| c.len() > MAX_CONTENT_BYTES) {
        return Err(NotesError::ContentTooLong {
            max_kb: MAX_CONTENT_BYTES / 1024,
        });
    }
    Ok(())
}

/// What a new note starts with.
#[derive(Debug, Clone, Default)]
pub struct NewNote {
    pub title: String,
    pub content: String,
    /// Owner's folder; `None` = root.
    pub folder_id: Option<String>,
    /// Explicit tags (normalized on write; invalid ones are dropped).
    pub tags: Vec<String>,
    /// Additional properties stored atomically with the first document update.
    pub props_json: String,
}

/// Stamp of one write: the pair a last-writer-wins field compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub ms: i64,
    /// Writer node id; breaks a tie of two nodes in the same millisecond.
    pub node: String,
}

/// Marks a note dictated at its first dictation (A.6.5), new or existing,
/// on the node the transcript was written on; the column is not stamped.
pub fn mark_dictated(note_id: &str) {
    let id = [SqlValue::String(note_id.to_string())];
    // Set once: a later dictation writes nothing. The UPDATE itself matches
    // the row whatever its origin, so a replica that has it already applies
    // it as a no-op instead of waiting for a row it would never match.
    match tentaflow_addon_sdk::sql_query_one("SELECT origin = 'typed' FROM notes WHERE id = ?", &id)
    {
        Ok(Some(row)) if row.first().and_then(|v| v.as_i64()) == Some(1) => {}
        Ok(_) => return,
        Err(e) => {
            log::warn(&format!("notes: origin of '{note_id}' not read: {e}"));
            return;
        }
    }
    if let Err(e) =
        tentaflow_addon_sdk::sql_exec("UPDATE notes SET origin = 'dictated' WHERE id = ?", &id)
    {
        log::warn(&format!("notes: origin of '{note_id}' not set: {e}"));
    }
}

/// INSERT of a new note row, id first. The title and the text live in the
/// note's document, so the frozen legacy columns stay empty: a non-empty
/// one would become a second copy of the text in the document's first
/// update. Pure - tested on SQLite.
pub fn insert_note_stmt(
    id: &str,
    org: &str,
    owner: &str,
    folder_id: Option<&str>,
    props_json: &str,
    stamp: &Stamp,
) -> (String, Vec<SqlValue>) {
    let ms = || SqlValue::I64(stamp.ms);
    let by = || SqlValue::String(stamp.node.clone());
    (
        "INSERT INTO notes (id, org_id, owner_user_id, title, content, content_format, origin, \
         created_at, updated_at, folder_id, props_json, title_ms, title_by, content_ms, \
         content_by, props_ms, props_by, folder_ms, folder_by) \
         VALUES (?, ?, ?, '', '', 'markdown', 'typed', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
            .into(),
        vec![
            SqlValue::String(id.into()),
            SqlValue::String(org.into()),
            SqlValue::String(owner.into()),
            SqlValue::I64(stamp.ms / 1000),
            SqlValue::I64(stamp.ms / 1000),
            opt_text(folder_id),
            SqlValue::String(props_json.into()),
            ms(),
            by(),
            ms(),
            by(),
            ms(),
            by(),
            ms(),
            by(),
        ],
    )
}

fn opt_text(v: Option<&str>) -> SqlValue {
    v.map(|s| SqlValue::String(s.to_string()))
        .unwrap_or(SqlValue::Null)
}

/// Normalized, sorted, unique explicit tags.
pub fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = tags
        .iter()
        .filter_map(|t| crate::markup::normalize_tag(t))
        .collect();
    out.sort();
    out.dedup();
    out.truncate(crate::markup::MAX_TAGS);
    out
}

/// props_json with `tags` replaced, other properties kept. Pure - unit-tested.
pub fn props_with_tags_of(props_json: &str, tags: &[String]) -> String {
    let mut props = serde_json::from_str::<serde_json::Value>(props_json)
        .ok()
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(map) = props.as_object_mut() {
        if tags.is_empty() {
            map.remove("tags");
        } else {
            map.insert("tags".into(), serde_json::json!(tags));
        }
    }
    props.to_string()
}

/// The row statement Core runs before the first update of a new document
/// (`create_row`), for a note owned by the acting user.
pub fn create_row(
    ctx: &UserCtx,
    id: &str,
    folder_id: Option<&str>,
    props_json: &str,
) -> Result<SqlStatement, NotesError> {
    let folder_id = crate::folders::draft_destination(ctx, folder_id)?;
    let stamp = Stamp {
        ms: now_unix_ms() as i64,
        node: crate::node::node_id()?,
    };
    let (query, params) =
        insert_note_stmt(id, &org_id()?, &ctx.user_id, folder_id, props_json, &stamp);
    Ok(SqlStatement { query, params })
}

/// Creates a note owned by the acting user under a fresh random id. Returns
/// the id.
pub fn create_note(ctx: &UserCtx, n: NewNote) -> Result<String, NotesError> {
    let id = new_id("note")?;
    create_doc(ctx, &id, &n)?;
    Ok(id)
}

/// [`create_note`] under a draft id issued to this user by
/// [`crate::drafts::reserve`]; any other id is refused, so a user can neither
/// pre-claim an id nor probe which ids exist.
pub fn create_note_with_id(ctx: &UserCtx, id: &str, n: NewNote) -> Result<(), NotesError> {
    if crate::drafts::is_open(ctx, id)?.is_none() {
        return Err(NotesError::UnknownDraft);
    }
    create_doc(ctx, id, &n)
}

/// Writes a new note as its document: Core inserts the row (`create_row`)
/// and the first update, titled, in one transaction. Until Core
/// materializes the document, the node-local view shows the text given
/// here, so the list, word search and the tag index see the note at once.
pub(crate) fn create_doc(ctx: &UserCtx, id: &str, n: &NewNote) -> Result<(), NotesError> {
    check_size(Some(&n.title), Some(&n.content))?;
    let tags = normalize_tags(&n.tags);
    let props = props_with_tags_of(&n.props_json, &tags);
    let row = create_row(ctx, id, n.folder_id.as_deref(), &props)?;
    let title = clean_text(&n.title);
    let content = clean_text(&n.content);
    let out = collab_apply(
        id,
        CollabContent::Markdown {
            text: content.clone(),
        },
        CollabApplyMode::Create,
        None,
        Some(row),
        Some(&title),
    )
    .map_err(|e| NotesError::internal("note create", format!("{e:?}")))?;
    if out.status != CollabApplyStatus::Applied {
        // A document under a fresh id that is not empty: nothing was written.
        return Err(NotesError::internal(
            "note create",
            format!("{:?}", out.status),
        ));
    }
    let mut stmts = vec![crate::index::provisional_view_stmt(id, &title, &content)];
    stmts.extend(crate::index::index_stmts(
        id,
        &crate::index::derive(&title, &content, &tags),
        None,
    ));
    // The note is written; the view and index follow the materialization
    // anyway, so a failure here only delays them.
    if let Err(e) = run_transaction(&stmts) {
        log::warn(&format!(
            "notes: provisional view not written: {}",
            e.log_text()
        ));
    }
    Ok(())
}

/// A note as a write path sees it, read in one statement with the acting
/// user's access. `content` and `content_sha256` are the materialized
/// document (the digest is `None` until Core materialized it once).
#[derive(Debug, Clone, PartialEq)]
pub struct WriteTarget {
    pub id: String,
    pub content: String,
    pub materialization_pending: bool,
    pub content_sha256: Option<Hash32>,
    pub props_json: String,
    pub owner_user_id: String,
    pub folder_id: Option<String>,
    pub deleted_at: Option<i64>,
    pub trashed: bool,
    pub purged: bool,
    pub pinned: bool,
    pub props_ms: i64,
    pub pinned_ms: i64,
    pub folder_ms: i64,
    pub trash_ms: i64,
    pub feed_seq: i64,
    pub is_owner: bool,
    pub can_read: bool,
    pub can_write: bool,
}

/// One-row read of a note with the read and write ACL results. Pure -
/// tested on SQLite.
pub fn write_target_stmt(ctx: &UserCtx, note_id: &str) -> (String, Vec<SqlValue>) {
    let mut params = acl_params(ctx);
    params.extend(acl_params(ctx));
    params.push(SqlValue::String(ctx.user_id.clone()));
    params.push(SqlValue::String(note_id.to_string()));
    (
        format!(
            "SELECT n.id, {CONTENT_SQL}, v.content_sha256, n.props_json, n.owner_user_id, \
             n.folder_id, n.deleted_at, n.purged_at, \
             CASE WHEN {} THEN 1 ELSE 0 END, CASE WHEN {} THEN 1 ELSE 0 END, \
             CASE WHEN n.owner_user_id = ? THEN 1 ELSE 0 END, \
             n.pinned, n.props_ms, n.pinned_ms, n.folder_ms, n.trash_ms, n.feed_seq, {PENDING_SQL} \
             FROM notes n {VIEW_JOIN} WHERE n.id = ?",
            acl_read_clause(ctx.group_ids.len()),
            acl_write_clause(ctx.group_ids.len()),
        ),
        params,
    )
}

/// A stored 32-byte digest; anything else (NULL, a legacy empty value) is
/// none.
pub fn digest_of(v: Option<&SqlValue>) -> Option<Hash32> {
    match v {
        Some(SqlValue::Bytes(b)) => <[u8; 32]>::try_from(b.as_slice())
            .ok()
            .map(Hash32::from_bytes),
        _ => None,
    }
}

pub fn parse_write_target(r: &SqlRow) -> WriteTarget {
    let s = |i: usize| r.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let n = |i: usize| r.get(i).and_then(|v| v.as_i64());
    WriteTarget {
        id: s(0),
        content: s(1),
        content_sha256: digest_of(r.get(2)),
        props_json: s(3),
        owner_user_id: s(4),
        folder_id: r.get(5).and_then(|v| v.as_str()).map(str::to_string),
        deleted_at: n(6),
        trashed: n(6).is_some(),
        purged: n(7).is_some(),
        can_read: n(8) == Some(1),
        can_write: n(9) == Some(1),
        is_owner: n(10) == Some(1),
        pinned: n(11).unwrap_or(0) != 0,
        props_ms: n(12).unwrap_or(0),
        pinned_ms: n(13).unwrap_or(0),
        folder_ms: n(14).unwrap_or(0),
        trash_ms: n(15).unwrap_or(0),
        feed_seq: n(16).unwrap_or(0),
        materialization_pending: n(17) != Some(0),
    }
}

/// The note `note_id` for a write path of `ctx`. A note the user may not
/// read, and a purged note, are reported exactly like a missing one.
pub fn write_target(ctx: &UserCtx, note_id: &str) -> Result<WriteTarget, NotesError> {
    let (sql, params) = write_target_stmt(ctx, note_id);
    let row = sql_query_one(&sql, &params).map_err(|e| NotesError::internal("note read", e))?;
    match row.map(|r| parse_write_target(&r)) {
        Some(t) if (t.can_read || t.is_owner) && !t.purged => Ok(t),
        _ => Err(NotesError::NotFound),
    }
}

/// A write stamp newer than both the clock and the stored stamp, so a save
/// always wins over what its author saw, even under a lagging clock.
pub fn stamp_after(now_ms: i64, current_ms: i64) -> i64 {
    now_ms.max(current_ms.saturating_add(1))
}

/// This node's stamp for a write over fields stored at `current` stamps.
pub fn next_stamp(now_ms: i64, current: &[i64]) -> Result<Stamp, NotesError> {
    Ok(Stamp {
        ms: stamp_after(now_ms, current.iter().copied().max().unwrap_or(0)),
        node: crate::node::node_id()?,
    })
}

/// One field of a last-writer-wins write. Title and text are not among
/// them: they live in the note's document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Field<'a> {
    Props(&'a str),
    Pinned(bool),
    Folder(Option<&'a str>),
    /// deleted_at: `Some` trashes, `None` restores.
    Trash(Option<i64>),
}

impl Field<'_> {
    /// The field as one last-writer-wins part.
    fn part(&self) -> LwwPart {
        let (col, stamp, value, touches) = match *self {
            Field::Props(v) => ("props_json", "props", SqlValue::String(v.into()), true),
            Field::Pinned(v) => ("pinned", "pinned", SqlValue::I64(v as i64), false),
            Field::Folder(v) => ("folder_id", "folder", opt_text(v), false),
            Field::Trash(v) => (
                "deleted_at",
                "trash",
                v.map(SqlValue::I64).unwrap_or(SqlValue::Null),
                false,
            ),
        };
        LwwPart {
            stamp,
            cols: vec![(col, value)],
            touches,
        }
    }
}

/// One stamped unit of a last-writer-wins write: the value columns that
/// share the stamp columns `<stamp>_ms` / `<stamp>_by`.
#[derive(Debug, Clone, PartialEq)]
pub struct LwwPart {
    pub stamp: &'static str,
    pub cols: Vec<(&'static str, SqlValue)>,
    /// Whether a winning write moves `updated_at`.
    pub touches: bool,
}

/// Last-writer-wins UPDATE of row `id` in `table` (rule R3): each part is
/// replaced only when the write's stamp (ms, node) is greater than the
/// part's stored one, so replicas applying the same writes in any order
/// converge - also when two nodes picked the same millisecond - and a write
/// that lost still matches its row (no ordering gap: the condition sits in
/// SET, never in WHERE). Every right-hand side reads the old row. Pure -
/// tested on SQLite.
pub fn lww_stmt(
    table: &str,
    id: &str,
    parts: &[LwwPart],
    stamp: &Stamp,
    now: i64,
) -> (String, Vec<SqlValue>) {
    let cond = |p: &str| format!("({p}_ms < ? OR ({p}_ms = ? AND {p}_by < ?))");
    let cond_params = || {
        vec![
            SqlValue::I64(stamp.ms),
            SqlValue::I64(stamp.ms),
            SqlValue::String(stamp.node.clone()),
        ]
    };
    let mut sets: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    let mut touched: Vec<String> = Vec::new();
    let mut touched_params: Vec<SqlValue> = Vec::new();
    for part in parts {
        let p = part.stamp;
        let c = cond(p);
        for (col, value) in &part.cols {
            sets.push(format!("{col} = CASE WHEN {c} THEN ? ELSE {col} END"));
            params.extend(cond_params());
            params.push(value.clone());
        }
        sets.push(format!(
            "{p}_by = CASE WHEN {c} THEN ? ELSE {p}_by END, \
             {p}_ms = CASE WHEN {c} THEN ? ELSE {p}_ms END"
        ));
        params.extend(cond_params());
        params.push(SqlValue::String(stamp.node.clone()));
        params.extend(cond_params());
        params.push(SqlValue::I64(stamp.ms));
        if part.touches {
            touched.push(c);
            touched_params.extend(cond_params());
        }
    }
    if !touched.is_empty() {
        sets.push(format!(
            "updated_at = CASE WHEN {} THEN MAX(updated_at, ?) ELSE updated_at END",
            touched.join(" OR ")
        ));
        params.extend(touched_params);
        params.push(SqlValue::I64(now));
    }
    if sets.is_empty() {
        sets.push("updated_at = updated_at".into());
    }
    params.push(SqlValue::String(id.to_string()));
    (
        format!("UPDATE {table} SET {} WHERE id = ?", sets.join(", ")),
        params,
    )
}

/// [`lww_stmt`] over a note; `updated_at` follows a winning props edit.
/// Pure - tested on SQLite.
pub fn lww_update_stmt(
    note_id: &str,
    fields: &[Field<'_>],
    stamp: &Stamp,
    now: i64,
) -> (String, Vec<SqlValue>) {
    let parts: Vec<LwwPart> = fields.iter().map(Field::part).collect();
    lww_stmt("notes", note_id, &parts, stamp, now)
}

/// Rewrites the derived index of `note_id` from its stored props and its
/// materialized text. A write landing after this read moves the change
/// clock, and the tick derives the index again from it.
pub(crate) fn reindex(note_id: &str) -> Result<(), NotesError> {
    let row = sql_query_one(
        &format!(
            "SELECT {TITLE_SQL}, {CONTENT_SQL}, n.props_json, v.feed_seq FROM notes n {VIEW_JOIN} WHERE n.id = ? AND n.purged_at IS NULL"
        ),
        &[SqlValue::String(note_id.to_string())],
    )
    .map_err(|e| NotesError::internal("note read", e))?
    .ok_or(NotesError::NotFound)?;
    let s = |i: usize| row.get(i).and_then(|v| v.as_str()).unwrap_or("");
    let index = crate::index::index_stmts(
        note_id,
        &crate::index::derive(s(0), s(1), &crate::index::explicit_tags(s(2))),
        Some(
            row.get(3)
                .and_then(SqlValue::as_i64)
                .ok_or(NotesError::NotFound)?,
        ),
    );
    run_transaction(&index).map_err(|e| NotesError::internal("index write", e))
}

/// The precondition runs inside the same transaction as the replicated
/// statement. It protects both the authorized ACL and concurrent tag edits.
pub(crate) fn props_guard_stmt(note_id: &str, feed_seq: i64) -> (String, Vec<SqlValue>) {
    (
        "INSERT OR REPLACE INTO note_props_guard(id, note_id, feed_seq) VALUES (1, ?, ?)".into(),
        vec![SqlValue::String(note_id.into()), SqlValue::I64(feed_seq)],
    )
}

pub(crate) fn save_props(target: &WriteTarget, props: &str) -> Result<(), NotesError> {
    if !target.can_write || target.trashed || target.purged {
        return Err(NotesError::NoWrite);
    }
    if props == target.props_json {
        return Ok(());
    }
    let stamp = next_stamp(now_unix_ms() as i64, &[target.props_ms])?;
    run_transaction(&[
        props_guard_stmt(&target.id, target.feed_seq),
        lww_update_stmt(&target.id, &[Field::Props(props)], &stamp, stamp.ms / 1000),
    ])
    .map_err(|error| {
        let changed = sql_query_one(
            "SELECT feed_seq FROM notes WHERE id = ?",
            &[SqlValue::String(target.id.clone())],
        )
        .ok()
        .flatten()
        .and_then(|row| row.first().and_then(SqlValue::as_i64));
        if changed != Some(target.feed_seq) {
            NotesError::PropertiesChanged
        } else {
            error
        }
    })
}

/// Apply one chip to current properties. A second writer can change another
/// tag or a property between the read and the guarded write. Retry only a
/// rejected guard, rechecking access and rebuilding the edit each time.
pub fn set_explicit_tag(
    ctx: &UserCtx,
    note_id: &str,
    tag: &str,
    present: bool,
) -> Result<(), NotesError> {
    for _ in 0..3 {
        let t = write_target(ctx, note_id)?;
        if !t.can_write || t.trashed || t.purged {
            return Err(NotesError::NoWrite);
        }
        let mut tags = crate::index::explicit_tags(&t.props_json);
        if tags.iter().any(|label| label == tag) == present {
            return Ok(());
        }
        if present {
            if tags.len() >= 32 {
                return Err(NotesError::TagsLimit);
            }
            tags.push(tag.to_owned());
            tags.sort();
        } else {
            tags.retain(|label| label != tag);
        }
        let props = props_with_tags_of(&t.props_json, &tags);
        match save_props(&t, &props) {
            Err(NotesError::PropertiesChanged) => continue,
            Err(error) => return Err(error),
            Ok(()) => return reindex(note_id),
        }
    }
    Err(NotesError::PropertiesChanged)
}

/// Pins or unpins the acting user's own note (stamped last-writer-wins).
pub fn toggle_pinned(ctx: &UserCtx, note_id: &str, expected: bool) -> Result<(), NotesError> {
    let t = write_target(ctx, note_id)?;
    if !t.is_owner || t.trashed {
        return Err(NotesError::OwnerPin);
    }
    if t.pinned != expected {
        return Ok(());
    }
    let stamp = next_stamp(now_unix_ms() as i64, &[t.pinned_ms])?;
    run_transaction(&[lww_update_stmt(
        note_id,
        &[Field::Pinned(!t.pinned)],
        &stamp,
        stamp.ms / 1000,
    )])
    .map_err(|e| NotesError::internal("note write", e))
}

/// Runs owned statements atomically via the sql_transaction host fn.
pub(crate) fn run_transaction(stmts: &[(String, Vec<SqlValue>)]) -> Result<(), NotesError> {
    let refs: Vec<(&str, &[SqlValue])> = stmts
        .iter()
        .map(|(sql, params)| (sql.as_str(), params.as_slice()))
        .collect();
    sql_transaction(&refs)
        .map(|_| ())
        .map_err(|e| NotesError::internal("sql", e))
}

pub(crate) fn manual_links(ctx: &UserCtx, note: &str) -> ListRead {
    let mut params = vec![SqlValue::String(note.into())];
    params.extend(acl_params(ctx));
    ListRead {
        sql: format!(
            "SELECT ROW_NUMBER() OVER(ORDER BY n.id),n.id,{TITLE_SQL} FROM note_links l
             JOIN notes n ON n.id=l.dst_note_id {VIEW_JOIN}
             WHERE l.kind='manual' AND l.src_note_id=? AND n.deleted_at IS NULL
             AND n.purged_at IS NULL AND {} LIMIT 48",
            acl_read_clause(ctx.group_ids.len())
        ),
        columns: 2,
        params,
    }
}

// =============================================================================
// Direct grants and inherited readers
// =============================================================================

/// One share row of a note.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareEntry {
    /// "user" | "group" | "project" | "org".
    pub subject_type: String,
    pub subject_id: String,
    /// "read" | "write".
    pub access: String,
}

pub(crate) mod sharing;
pub use sharing::{project_members, save_shares, set_note_project, share_snapshot, ProjectRelation};

/// Current directory id sets: ACTIVE users only + all visible groups. The
/// host already filters inactive accounts out of `directory_users`, but the
/// SDK exposes `is_active`, so this filters again rather than trusting that
/// behavior to never change.
fn directory_id_sets() -> Result<(Vec<String>, Vec<String>), NotesError> {
    let users: Vec<String> = directory_users()
        .map_err(|e| NotesError::from_host("user directory", e))?
        .into_iter()
        .filter(|u| u.is_active)
        .map(|u| u.id)
        .collect();
    let groups: Vec<String> = tentaflow_addon_sdk::directory_groups()
        .map_err(|e| NotesError::from_host("group directory", e))?
        .into_iter()
        .map(|g| g.id)
        .collect();
    Ok((users, groups))
}

/// Splits share rows into (still resolvable in the directory, skipped subject
/// ids). Org rows carry no subject and always stay. Pure w.r.t. the injected
/// id sets - unit-tested natively.
pub fn partition_stale_shares(
    entries: Vec<ShareEntry>,
    user_ids: &[String],
    group_ids: &[String],
) -> (Vec<ShareEntry>, Vec<String>) {
    let mut kept = Vec::with_capacity(entries.len());
    let mut skipped = Vec::new();
    for e in entries {
        let resolvable = match e.subject_type.as_str() {
            "user" => user_ids.iter().any(|u| u == &e.subject_id),
            "group" => group_ids.iter().any(|g| g == &e.subject_id),
            _ => true,
        };
        if resolvable {
            kept.push(e);
        } else {
            skipped.push(format!("{}:{}", e.subject_type, e.subject_id));
        }
    }
    (kept, skipped)
}

/// Validates a share draft against the directory: every user id must resolve
/// to an ACTIVE account, every group id must exist, org rows are read-only,
/// access values constrained. Pure w.r.t. the injected id sets - unit-tested
/// natively (callers pass the active-only sets from `directory_id_sets`).
pub fn validate_share_entries(
    entries: &[ShareEntry],
    user_ids: &[String],
    group_ids: &[String],
    project_ids: &[String],
    owner_id: &str,
) -> Result<(), NotesError> {
    for e in entries {
        if !matches!(e.access.as_str(), "read" | "write") {
            return Err(NotesError::ShareAccessUnknown);
        }
        match e.subject_type.as_str() {
            "user" => {
                if e.subject_id == owner_id {
                    return Err(NotesError::ShareOwner);
                }
                if !user_ids.iter().any(|u| u == &e.subject_id) {
                    return Err(NotesError::ShareUser);
                }
            }
            "group" => {
                if !group_ids.iter().any(|g| g == &e.subject_id) {
                    return Err(NotesError::ShareGroup);
                }
            }
            "project" => {
                if !project_ids.contains(&e.subject_id) {
                    return Err(NotesError::ShareProject);
                }
            }
            "org" => {
                if e.access != "read" {
                    return Err(NotesError::ShareOrgRead);
                }
                if !e.subject_id.is_empty() {
                    return Err(NotesError::ShareOrgSubject);
                }
            }
            _ => return Err(NotesError::ShareSubjectUnknown),
        }
    }
    // Duplicates would silently collapse on the PK - reject up front.
    for (i, a) in entries.iter().enumerate() {
        if entries[i + 1..]
            .iter()
            .any(|b| b.subject_type == a.subject_type && b.subject_id == a.subject_id)
        {
            return Err(NotesError::ShareDuplicate);
        }
    }
    Ok(())
}

/// The one share write: an upsert on the full key whose state (access,
/// revoked, created_by/created_at) follows the greater stamp (ms, node), so
/// a grant, a change and a revoke made on different nodes converge in any
/// order. Being an INSERT it never matches zero rows on a replica, also
/// when the row was dropped with a purged note (the purge trigger drops it
/// again). Pure - tested on SQLite.
fn share_upsert_stmt(
    folder: bool,
    target_id: &str,
    entry: &ShareEntry,
    grant: Option<Vec<u8>>,
    revoked: bool,
    actor: &str,
    stamp: &Stamp,
) -> (String, Vec<SqlValue>) {
    let text = |s: &str| SqlValue::String(s.to_string());
    let (table, key) = if folder {
        ("folder_shares", "folder_id")
    } else {
        ("note_shares", "note_id")
    };
    let wins = "(share_ms < excluded.share_ms OR \
                (share_ms = excluded.share_ms AND share_by < excluded.share_by))";
    let set = |col: &str| format!("{col} = CASE WHEN {wins} THEN excluded.{col} ELSE {col} END");
    (
        format!(
            "INSERT INTO {table} ({key}, subject_type, subject_id, access, created_by, \
             created_at, revoked, share_ms, share_by, \"grant\") VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT ({key}, subject_type, subject_id) DO UPDATE SET {}",
            [
                "access",
                "revoked",
                "created_by",
                "created_at",
                "\"grant\"",
                "share_by",
                "share_ms"
            ]
            .map(set)
            .join(", ")
        ),
        vec![
            text(target_id),
            text(&entry.subject_type),
            text(&entry.subject_id),
            text(if revoked { "read" } else { &entry.access }),
            text(actor),
            SqlValue::I64(stamp.ms / 1000),
            SqlValue::I64(revoked as i64),
            SqlValue::I64(stamp.ms),
            text(&stamp.node),
            grant.map_or(SqlValue::Null, SqlValue::Bytes),
        ],
    )
}

/// Statements taking the shares in force of `note_id` from `current` to
/// `wanted`: a removed row is revoked (stamped tombstone), a new or changed
/// row upserted; unchanged rows are not touched. Pure - tested on SQLite.
pub fn share_diff_stmts(
    folder: bool,
    target_id: &str,
    current: &[ShareEntry],
    wanted: &[ShareEntry],
    actor: &str,
    stamp: &Stamp,
    sign: impl Fn(&ShareEntry) -> Result<Vec<u8>, NotesError>,
) -> Result<Vec<(String, Vec<SqlValue>)>, NotesError> {
    let key = |e: &ShareEntry| (e.subject_type.clone(), e.subject_id.clone());
    let mut stmts = Vec::new();
    for c in current {
        if !wanted.iter().any(|w| key(w) == key(c)) {
            stmts.push(share_upsert_stmt(
                folder, target_id, c, None, true, actor, stamp,
            ));
        }
    }
    for w in wanted {
        if !current
            .iter()
            .any(|c| key(c) == key(w) && c.access == w.access)
        {
            let grant = Some(sign(w)?);
            stmts.push(share_upsert_stmt(
                folder, target_id, w, grant, false, actor, stamp,
            ));
        }
    }
    Ok(stmts)
}

// =============================================================================
// Misc helpers
// =============================================================================

pub fn now_unix() -> i64 {
    (now_unix_ms() / 1000) as i64
}

pub fn now_unix_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// A fresh id: `prefix` and 128 random bits in hex from the host's random
/// source. Never derived from the clock or a counter, so ids cannot be
/// predicted or collide across nodes; without the random source no id is
/// made at all.
pub fn new_id(prefix: &str) -> Result<String, NotesError> {
    crate::node::random_hex(16)
        .map(|hex| format!("{prefix}_{hex}"))
        .map_err(|e| NotesError::internal("id randomness", e))
}

// =============================================================================
// Tests - pure helpers only (no host fns on the native target)
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(groups: &[&str]) -> UserCtx {
        UserCtx {
            user_id: "u1".into(),
            display_name: "User One".into(),
            group_ids: groups.iter().map(|s| s.to_string()).collect(),
            project_ids: Vec::new(),
        }
    }

    #[test]
    fn acl_read_clause_without_groups_has_no_group_branch() {
        let sql = acl_read_clause(0);
        assert!(sql.contains("n.owner_user_id = ?"));
        assert!(sql.contains("s.subject_type = 'org'"));
        assert!(!sql.contains("'group'"));
    }

    #[test]
    fn acl_read_clause_group_placeholders_match_param_count() {
        let c = ctx(&["g1", "g2"]);
        let sql = acl_read_clause(c.group_ids.len());
        let params = acl_params(&c);
        assert_eq!(sql.matches('?').count(), params.len());
        assert!(sql.contains("s.subject_id IN (?, ?)"));
    }

    #[test]
    fn acl_write_clause_requires_write_access_on_shares() {
        let sql = acl_write_clause(1);
        assert!(sql.contains("s.access = 'write'"));
        // Owner branch stays unconditional.
        assert!(sql.starts_with("(n.owner_user_id = ?"));
    }

    #[test]
    fn scope_group_without_groups_matches_nothing() {
        let (sql, params) = scope_clause("group", &ctx(&[]));
        assert_eq!(sql, " AND 0");
        assert!(params.is_empty());
    }

    #[test]
    fn scope_clauses_bind_expected_params() {
        let c = ctx(&["g1"]);
        let (mine, p1) = scope_clause("mine", &c);
        assert!(mine.contains("owner_user_id = ?"));
        assert_eq!(p1.len(), 1);

        let (group, p2) = scope_clause("group", &c);
        assert_eq!(group.matches('?').count(), p2.len());

        let (org, p3) = scope_clause("org", &c);
        assert!(org.contains("subject_type = 'org'"));
        assert!(p3.is_empty());

        let (all, p4) = scope_clause("all", &c);
        assert!(all.is_empty());
        assert!(p4.is_empty());
    }

    #[test]
    fn note_preview_cuts_on_char_boundary_and_collapses_whitespace() {
        assert_eq!(note_preview("a  b\n\nc", 100), "a b c");
        let cut = note_preview("żółćżółćżółć", 5);
        assert_eq!(cut, "żółćż…");
        assert_eq!(note_preview(" ab ", 2), "ab");
        // Pasted text brings other spaces than ASCII ones; "…" shares a lead
        // byte with some of them.
        let pasted = "a\u{a0}\u{a0}b\u{2003}…\u{3000}ć\u{202f}\u{85}d\u{b}e";
        assert_eq!(note_preview(pasted, 100), "a b … ć d e");
        assert_eq!(note_preview("ab cd", 2), "ab…");
        assert_eq!(note_preview("ab cd", 4), "ab c…");
        assert_eq!(note_preview_of_prefix("ab \n\n ", 10, true), "ab…");
        assert_eq!(note_preview("# Plan\n\n- **a** = b_c", 100), "Plan a = b_c");
    }

    #[test]
    fn share_entries_validate_directory_and_reject_junk() {
        let users = vec!["u2".to_string(), "u3".to_string()];
        let groups = vec!["g1".to_string()];
        let entry = |t: &str, s: &str, a: &str| ShareEntry {
            subject_type: t.into(),
            subject_id: s.into(),
            access: a.into(),
        };
        // Valid draft: two users, one group, org read.
        assert!(validate_share_entries(
            &[
                entry("user", "u2", "write"),
                entry("user", "u3", "read"),
                entry("group", "g1", "read"),
                entry("org", "", "read"),
            ],
            &users,
            &groups,
            &[],
            "u1",
        )
        .is_ok());
        // Unknown user / group is rejected up front.
        assert!(validate_share_entries(
            &[entry("user", "ghost", "read")],
            &users,
            &groups,
            &[],
            "u1"
        )
        .is_err());
        assert!(validate_share_entries(
            &[entry("group", "g9", "read")],
            &users,
            &groups,
            &[],
            "u1"
        )
        .is_err());
        // Owner never appears on their own list.
        assert!(
            validate_share_entries(&[entry("user", "u1", "read")], &users, &groups, &[], "u1")
                .is_err()
        );
        // Org must be read-only and subject-less.
        assert!(
            validate_share_entries(&[entry("org", "", "write")], &users, &groups, &[], "u1")
                .is_err()
        );
        assert!(
            validate_share_entries(&[entry("org", "x", "read")], &users, &groups, &[], "u1")
                .is_err()
        );
        // Unknown access / subject type.
        assert!(validate_share_entries(
            &[entry("user", "u2", "admin")],
            &users,
            &groups,
            &[],
            "u1"
        )
        .is_err());
        assert!(validate_share_entries(
            &[entry("robot", "r1", "read")],
            &users,
            &groups,
            &[],
            "u1"
        )
        .is_err());
        // Duplicate subject collapses on the PK - rejected explicitly.
        assert!(validate_share_entries(
            &[entry("user", "u2", "read"), entry("user", "u2", "write")],
            &users,
            &groups,
            &[],
            "u1",
        )
        .is_err());
    }

    #[test]
    fn stale_shares_are_partitioned_out_with_their_subject_ids() {
        let users = vec!["u2".to_string()];
        let groups = vec!["g1".to_string()];
        let entry = |t: &str, s: &str, a: &str| ShareEntry {
            subject_type: t.into(),
            subject_id: s.into(),
            access: a.into(),
        };
        let (kept, skipped) = partition_stale_shares(
            vec![
                entry("user", "u2", "write"),
                // Deactivated/removed user - absent from the active id set.
                entry("user", "u_gone", "read"),
                entry("group", "g1", "read"),
                entry("group", "g_deleted", "write"),
                // Org rows carry no subject and always stay.
                entry("org", "", "read"),
            ],
            &users,
            &groups,
        );
        assert_eq!(
            kept,
            vec![
                entry("user", "u2", "write"),
                entry("group", "g1", "read"),
                entry("org", "", "read"),
            ]
        );
        assert_eq!(
            skipped,
            vec!["user:u_gone".to_string(), "group:g_deleted".to_string()]
        );
        // Nothing stale → nothing skipped.
        let (kept, skipped) =
            partition_stale_shares(vec![entry("user", "u2", "read")], &users, &groups);
        assert_eq!(kept.len(), 1);
        assert!(skipped.is_empty());
    }

    #[test]
    fn widest_scope_prefers_org_over_group_over_user() {
        let shares = vec![
            ("user".to_string(), "u2".to_string(), "read".to_string()),
            ("group".to_string(), "g1".to_string(), "read".to_string()),
            ("org".to_string(), "".to_string(), "read".to_string()),
        ];
        assert_eq!(widest_scope(&shares), "org");
        assert_eq!(widest_scope(&shares[..2]), "group");
        assert_eq!(widest_scope(&shares[..1]), "user");
        assert_eq!(widest_scope(&[]), "private");
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;
    use crate::testdb;

    fn ctx(user: &str) -> UserCtx {
        UserCtx {
            user_id: user.into(),
            display_name: user.into(),
            group_ids: vec![],
            project_ids: Vec::new(),
        }
    }

    fn target(conn: &rusqlite::Connection, user: &str, id: &str) -> WriteTarget {
        parse_write_target(&testdb::rows(conn, &write_target_stmt(&ctx(user), id))[0])
    }

    fn st(ms: i64, node: &str) -> Stamp {
        Stamp {
            ms,
            node: node.into(),
        }
    }

    fn lww_fields(conn: &rusqlite::Connection) -> (String, i64, i64, i64, i64) {
        conn.query_row(
            "SELECT props_json, pinned, props_ms, pinned_ms, updated_at FROM notes WHERE id = 'n'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap()
    }

    /// Rule R3: two writes of different nodes reach every replica in either
    /// order and every replica ends with the newer value per field; the
    /// losing write still matches its row.
    #[test]
    fn lww_writes_converge_in_any_order() {
        // Props of A are newer, the pin of B is newer: each wins its field.
        let a = vec![
            lww_update_stmt("n", &[Field::Props("{\"a\":1}")], &st(3_000, "a"), 3),
            lww_update_stmt("n", &[Field::Pinned(true)], &st(2_000, "a"), 3),
        ];
        let b = vec![
            lww_update_stmt("n", &[Field::Props("{\"b\":1}")], &st(2_500, "b"), 2),
            lww_update_stmt("n", &[Field::Pinned(false)], &st(2_500, "b"), 2),
        ];
        let mut results = Vec::new();
        for order in [[&a, &b], [&b, &a]] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n", "u1", "Start", "start");
            conn.execute("UPDATE notes SET props_ms = 1000, pinned_ms = 1000", [])
                .unwrap();
            for stmts in order {
                for stmt in stmts {
                    assert_eq!(
                        testdb::exec(&conn, stmt),
                        1,
                        "a losing write still matches its row"
                    );
                }
            }
            results.push(lww_fields(&conn));
        }
        assert_eq!(results[0], results[1]);
        assert_eq!(results[0], ("{\"a\":1}".into(), 0, 3_000, 2_500, 3));
        // A write older than every field changes nothing, updated_at included.
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "Start", "start");
        conn.execute(
            "UPDATE notes SET props_ms = 9000, pinned_ms = 9000, updated_at = 9",
            [],
        )
        .unwrap();
        testdb::exec(
            &conn,
            &lww_update_stmt(
                "n",
                &[Field::Props("{}"), Field::Pinned(true)],
                &st(10, "z"),
                99,
            ),
        );
        assert_eq!(lww_fields(&conn), ("{}".into(), 0, 9000, 9000, 9));
    }

    /// Two nodes writing the same field in the same millisecond (both picked
    /// "stored + 1") converge on the higher node id, in either order, for
    /// every kind of field.
    #[test]
    fn same_millisecond_writes_break_the_tie_by_node() {
        let writes = |node: &str, v: &'static str, on: bool, folder: &'static str| {
            vec![lww_update_stmt(
                "n",
                &[
                    Field::Props(v),
                    Field::Pinned(on),
                    Field::Folder(Some(folder)),
                ],
                &st(1_001, node),
                1,
            )]
        };
        let a = writes("node-a", "A", true, "fa");
        let b = writes("node-b", "B", false, "fb");
        let mut ends = Vec::new();
        for order in [[&a, &b], [&b, &a]] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n", "u1", "T", "start");
            conn.execute(
                "UPDATE notes SET props_ms = 1000, pinned_ms = 1000, folder_ms = 1000",
                [],
            )
            .unwrap();
            for stmts in order {
                testdb::exec_all(&conn, stmts);
            }
            ends.push(testdb::strings(
                &conn,
                "SELECT props_json || '|' || pinned || '|' || folder_id || '|' || props_by FROM notes",
            ));
        }
        assert_eq!(ends[0], ends[1]);
        assert_eq!(ends[0], vec!["B|0|fb|node-b"]);
    }

    #[test]
    fn stored_text_drops_snippet_markers_and_sizes_are_capped() {
        assert_eq!(clean_text("a\u{2}b\u{3}c"), "abc");
        assert!(check_size(
            Some(&"x".repeat(MAX_TITLE_CHARS)),
            Some(&"y".repeat(MAX_CONTENT_BYTES))
        )
        .is_ok());
        assert!(check_size(Some(&"x".repeat(MAX_TITLE_CHARS + 1)), None).is_err());
        assert!(check_size(None, Some(&"y".repeat(MAX_CONTENT_BYTES + 1))).is_err());
    }

    #[test]
    fn stamps_pass_the_stored_one_under_a_lagging_clock() {
        assert_eq!(stamp_after(5_000, 1_000), 5_000);
        assert_eq!(stamp_after(5_000, 7_000), 7_001);
        assert_eq!(stamp_after(0, i64::MAX), i64::MAX);
    }

    #[test]
    fn write_target_reports_access_per_reader() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "T", "x");
        conn.execute_batch(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at)
               VALUES ('n', 'user', 'u2', 'read', 'u1', 1);",
        )
        .unwrap();
        let t = target(&conn, "u2", "n");
        assert!(t.can_read && !t.can_write && !t.is_owner);
        let t = target(&conn, "u3", "n");
        assert!(!t.can_read && !t.can_write);
    }

    /// Shares change by key: unchanged rows are not written, a removed row
    /// becomes a revoked tombstone that ACL reads skip.
    #[test]
    fn share_diff_touches_changed_rows_only() {
        let e = |t: &str, s: &str, a: &str| ShareEntry {
            subject_type: t.into(),
            subject_id: s.into(),
            access: a.into(),
        };
        let current = vec![
            e("user", "u2", "read"),
            e("user", "u3", "read"),
            e("org", "", "read"),
        ];
        let wanted = vec![
            e("user", "u2", "read"),
            e("user", "u3", "write"),
            e("group", "g1", "read"),
        ];
        let sign = |e: &ShareEntry| Ok(e.subject_id.as_bytes().to_vec());
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "T", "x");
        testdb::exec_all(
            &conn,
            &share_diff_stmts(false, "n", &[], &current, "u1", &st(1_000, "a"), sign).unwrap(),
        );
        let stmts =
            share_diff_stmts(false, "n", &current, &wanted, "u1", &st(2_000, "a"), sign).unwrap();
        assert_eq!(stmts.len(), 3, "revoke org, change u3, grant g1");
        for s in &stmts {
            assert!(
                s.0.starts_with("INSERT INTO note_shares"),
                "never an UPDATE: {}",
                s.0
            );
            assert_eq!(testdb::exec(&conn, s), 1);
        }
        assert_eq!(
            testdb::strings(
                &conn,
                "SELECT subject_type || ':' || subject_id || ':' || access || ':' || revoked FROM note_shares ORDER BY 1"
            ),
            vec!["group:g1:read:0", "org::read:1", "user:u2:read:0", "user:u3:write:0"]
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT CAST([grant] AS TEXT) FROM note_shares WHERE [grant] IS NOT NULL ORDER BY 1"),
            vec!["g1", "u2", "u3"]
        );
        // The revoke tells the fan-out who lost the note.
        assert_eq!(
            testdb::strings(
                &conn,
                "SELECT subject_type || ':' || subject_id FROM note_feed_removals"
            ),
            vec!["org:"]
        );
        // The org tombstone grants nothing: u9 cannot read the note.
        let t = target(&conn, "u9", "n");
        assert!(!t.can_read);
        assert!(
            share_diff_stmts(false, "n", &wanted, &wanted, "u1", &st(3_000, "a"), sign)
                .unwrap()
                .is_empty()
        );
    }

    fn share_rows(conn: &rusqlite::Connection) -> Vec<String> {
        testdb::strings(
            conn,
            "SELECT note_id || ':' || subject_type || ':' || subject_id || ':' || access || ':' || revoked \
             || ':' || created_by || ':' || created_at || ':' || share_ms || ':' || share_by || ':' || quote([grant]) FROM note_shares ORDER BY 1",
        )
    }

    /// A share change made on one node and a revoke (or a purge of the note)
    /// on another: every statement matches its row in both orders and both
    /// nodes end with identical share rows.
    #[test]
    fn share_change_converges_with_revoke_and_purge() {
        let entry = |access: &str| ShareEntry {
            subject_type: "user".into(),
            subject_id: "u2".into(),
            access: access.into(),
        };
        let grant = share_upsert_stmt(
            false,
            "n",
            &entry("read"),
            Some(vec![1]),
            false,
            "u1",
            &st(1_000, "a"),
        );
        let change = share_upsert_stmt(
            false,
            "n",
            &entry("write"),
            Some(vec![2]),
            false,
            "u1",
            &st(2_000, "a"),
        );
        let revoke = share_upsert_stmt(
            false,
            "n",
            &entry("read"),
            None,
            true,
            "u1",
            &st(2_000, "b"),
        );
        let mut ends = Vec::new();
        for order in [[&change, &revoke], [&revoke, &change]] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n", "u1", "T", "x");
            testdb::exec(&conn, &grant);
            for stmt in order {
                assert_eq!(testdb::exec(&conn, stmt), 1, "no ordering gap");
            }
            ends.push(share_rows(&conn));
        }
        assert_eq!(ends[0], ends[1]);
        assert_eq!(
            ends[0],
            vec!["n:user:u2:read:1:u1:2:2000:b:NULL"],
            "node b wins the tie"
        );

        let trash = crate::trash::trash_stmts("n", 5, &st(5_000, "a"));
        let purge = crate::trash::purge_stmts("n", 5, 9);
        let late = share_upsert_stmt(
            false,
            "n",
            &entry("write"),
            Some(vec![3]),
            false,
            "u1",
            &st(6_000, "b"),
        );
        let mut ends = Vec::new();
        for late_first in [true, false] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n", "u1", "T", "x");
            testdb::exec(&conn, &grant);
            testdb::exec_all(&conn, &trash);
            if late_first {
                assert_eq!(testdb::exec(&conn, &late), 1);
            }
            testdb::exec_all(&conn, &purge);
            if !late_first {
                assert_eq!(
                    testdb::exec(&conn, &late),
                    1,
                    "no ordering gap after the purge"
                );
            }
            ends.push(share_rows(&conn));
        }
        assert_eq!(ends[0], ends[1]);
        assert!(ends[0].is_empty(), "a purged note keeps no share");
    }

    #[test]
    fn new_notes_carry_explicit_tags_and_stamps() {
        let conn = testdb::migrated();
        let tags = normalize_tags(&["Praca".into(), "praca".into(), "  ".into(), "dom".into()]);
        testdb::exec(
            &conn,
            &insert_note_stmt(
                "n",
                "o",
                "u1",
                Some("f"),
                &props_with_tags_of("{}", &tags),
                &st(7_500, "a"),
            ),
        );
        let (props, ms, by, origin, folder): (String, i64, String, String, String) = conn
            .query_row(
                "SELECT props_json, props_ms, folder_by, origin, folder_id FROM notes",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(props, r#"{"tags":["dom","praca"]}"#);
        assert_eq!(
            (ms, by.as_str(), origin.as_str(), folder.as_str()),
            (7_500, "a", "typed", "f")
        );
        assert_eq!(
            props_with_tags_of(r#"{"tags":["a"],"x":1}"#, &[]),
            r#"{"x":1}"#
        );
    }
}
