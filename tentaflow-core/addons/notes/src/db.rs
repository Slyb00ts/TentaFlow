// =============================================================================
// File: addons/notes/src/db.rs
// Purpose: data access for the Notes addon - note CRUD, tags, shares and the
//          ACL predicate every read/write path goes through. Pure SQL-building
//          helpers are kept side-effect free so they are unit-testable on the
//          native target (host fns exist only under wasm).
// =============================================================================

use crate::errors::NotesError;
use tentaflow_addon_sdk::{
    directory_groups, directory_org, directory_user, directory_users, log, sql_query,
    sql_query_one, sql_transaction, DirectoryUser, SqlRow, SqlValue,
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
}

/// Resolves the acting user's display name and group ids from the directory.
/// One keyed host lookup per action - the whole org catalog never crosses the
/// ABI here. A user absent from the directory (e.g. deactivated mid-session)
/// still gets a valid ctx with no groups - their own notes must stay reachable.
pub fn resolve_user_ctx(user_id: &str) -> Result<UserCtx, NotesError> {
    if user_id.is_empty() || user_id == "system" {
        return Err(NotesError::NoIdentity);
    }
    let me = directory_user(user_id).map_err(|e| NotesError::internal("user directory", e))?;
    Ok(UserCtx {
        user_id: user_id.to_string(),
        display_name: me
            .as_ref()
            .map(shown_name)
            .unwrap_or_else(|| user_id.to_string()),
        group_ids: me.map(|u| u.groups).unwrap_or_default(),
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

/// Read-access predicate over alias `n` (notes): own note OR a share reaching
/// the user directly, via one of their groups, or org-wide. `group_count`
/// controls the IN placeholder list; 0 groups drops the group branch entirely.
pub fn acl_read_clause(group_count: usize) -> String {
    let mut share =
        String::from("(s.subject_type = 'user' AND s.subject_id = ?) OR (s.subject_type = 'org')");
    if group_count > 0 {
        share.push_str(&format!(
            " OR (s.subject_type = 'group' AND s.subject_id IN ({}))",
            placeholders(group_count)
        ));
    }
    format!(
        "(n.owner_user_id = ? OR EXISTS (SELECT 1 FROM note_shares s \
         WHERE s.note_id = n.id AND s.revoked = 0 AND ({share})))"
    )
}

/// Write-access predicate over alias `n`: owner always, otherwise a share with
/// access='write' matching the user / their groups / the org.
pub fn acl_write_clause(group_count: usize) -> String {
    let mut share =
        String::from("(s.subject_type = 'user' AND s.subject_id = ?) OR (s.subject_type = 'org')");
    if group_count > 0 {
        share.push_str(&format!(
            " OR (s.subject_type = 'group' AND s.subject_id IN ({}))",
            placeholders(group_count)
        ));
    }
    format!(
        "(n.owner_user_id = ? OR EXISTS (SELECT 1 FROM note_shares s \
         WHERE s.note_id = n.id AND s.revoked = 0 AND s.access = 'write' AND ({share})))"
    )
}

/// Bind params matching `acl_read_clause`/`acl_write_clause` placeholder order:
/// owner check first, then the share subject checks.
pub fn acl_params(ctx: &UserCtx) -> Vec<SqlValue> {
    let mut params = vec![
        SqlValue::String(ctx.user_id.clone()),
        SqlValue::String(ctx.user_id.clone()),
    ];
    params.extend(ctx.group_ids.iter().map(|g| SqlValue::String(g.clone())));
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
                        " AND EXISTS (SELECT 1 FROM note_shares g WHERE g.note_id = n.id \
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
            " AND EXISTS (SELECT 1 FROM note_shares o WHERE o.note_id = n.id \
             AND o.revoked = 0 AND o.subject_type = 'org')"
                .to_string(),
            vec![],
        ),
        _ => (String::new(), vec![]),
    }
}

/// Escapes LIKE metacharacters for a `LIKE ? ESCAPE '\'` pattern.
pub fn escape_like(term: &str) -> String {
    let mut out = String::with_capacity(term.len() + 4);
    for c in term.chars() {
        if c == '\\' || c == '%' || c == '_' {
            out.push('\\');
        }
        out.push(c);
    }
    out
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
    Ok(rows.into_iter().map(|r| r.into_iter().skip(1).collect()).collect())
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
        lists.iter().flat_map(|l| l.params.iter().cloned()).collect(),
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

/// First `max_chars` characters of the content as a card preview, cut on a
/// char boundary (never mid-UTF-8), whitespace collapsed to single spaces.
pub fn note_preview(content: &str, max_chars: usize) -> String {
    note_preview_of_prefix(content, max_chars, false)
}

/// [`note_preview`] of a body read only up to a prefix; `more` says the body
/// goes on past it, so the preview ends with an ellipsis even when the prefix
/// collapsed to fewer than `max_chars`.
pub fn note_preview_of_prefix(content: &str, max_chars: usize, more: bool) -> String {
    // Word by word and stopping at the limit: the notes list builds a
    // preview for every note on panel open.
    let mut out = String::with_capacity(max_chars.min(content.len()) + 3);
    let mut count = 0usize;
    for word in content.split_whitespace() {
        if count > 0 {
            if count == max_chars {
                out.push('…');
                return out;
            }
            out.push(' ');
            count += 1;
        }
        let room = max_chars - count;
        let chars = if word.is_ascii() { word.len() } else { word.chars().count() };
        if chars > room {
            let end = word.char_indices().nth(room).map_or(word.len(), |(i, _)| i);
            out.push_str(&word[..end]);
            out.push('…');
            return out;
        }
        out.push_str(word);
        count += chars;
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
    /// Share rows of the note (avatar group on the share button; the modal
    /// re-reads them fresh on open).
    pub shares: Vec<ShareEntry>,
    pub can_write: bool,
    pub is_owner: bool,
    /// "typed" | "dictated" - drives the „dyktowana" chip in the editor meta.
    pub origin: String,
    /// Stamps of the stored title / content; a save passes them back as the
    /// version it started from.
    pub title_ms: i64,
    pub content_ms: i64,
    /// Owner's folder (shown to the owner only).
    pub folder_id: Option<String>,
    pub pinned: bool,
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

/// Replaces each `group_name` slot (currently holding the group SUBJECT ID) with
/// the resolved group display name, but only for group-scoped notes. Non-group
/// notes have their slot cleared so a stray group share never labels them. Skips
/// the directory call entirely when no note is group-scoped.
fn resolve_group_names<'a>(
    notes: impl Iterator<Item = (&'a String, &'a mut Option<String>)>,
) {
    let items: Vec<(&String, &mut Option<String>)> = notes.collect();
    if !items.iter().any(|(scope, _)| scope.as_str() == "group") {
        for (_, slot) in items {
            *slot = None;
        }
        return;
    }
    let map = group_name_map();
    for (scope, slot) in items {
        if scope.as_str() == "group" {
            *slot = slot.as_ref().and_then(|id| map.get(id).cloned());
        } else {
            *slot = None;
        }
    }
}

/// SQL of the batched card-entities read: one query for ALL listed notes.
/// Local and canonical names come back separately together with a per-row
/// canonical-visibility flag - the same direct-mention rule as
/// `entity_visibility_sql` (correlated on `c.id` instead of a placeholder), so
/// a merge never leaks a canonical name that originated in a note the reader
/// cannot access. Pure - unit-tested natively.
/// Placeholder ORDER follows the SQL text: the visibility `EXISTS` lives in the
/// SELECT list, so its `acl_params` come FIRST, then the `WHERE ne.note_id IN`
/// ids. Callers MUST bind `acl_params` before the note ids (see
/// `card_entities_params`).
pub fn card_entities_sql(note_count: usize, group_count: usize) -> String {
    let visibility =
        entity_visibility_sql(group_count).replace("ne.entity_id = ?", "ne.entity_id = c.id");
    format!(
        "SELECT ne.note_id, COALESCE(c.id, e.id), e.name, c.name, \
                COALESCE(c.entity_type, e.entity_type), \
                CASE WHEN c.id IS NOT NULL AND EXISTS ({visibility}) \
                     THEN 1 ELSE 0 END \
         FROM note_entities ne \
         JOIN entities e ON e.id = ne.entity_id \
         LEFT JOIN entities c ON c.id = e.canonical_id \
         WHERE ne.note_id IN ({}) \
         ORDER BY ne.note_id, ne.count DESC, ne.entity_id",
        placeholders(note_count)
    )
}

/// Bind params for `card_entities_sql` in SQL-text order: `acl_params` for the
/// SELECT-clause visibility `EXISTS` FIRST, then the note ids of the `IN`
/// clause. Binding the ids first (the intuitive but wrong order) makes SQLite
/// feed note ids into the ACL owner/user slots and shift the `IN` list, so only
/// one note ever matches - that was the empty search right-rail bug.
pub fn card_entities_params(ctx: &UserCtx, note_ids: &[String]) -> Vec<SqlValue> {
    let mut params = acl_params(ctx);
    params.extend(note_ids.iter().map(|id| SqlValue::String(id.clone())));
    params
}

/// Name shown on a card chip: the canonical (merged) name only when the
/// reader can see the canonical entity through some readable note of their
/// own; otherwise the alias name from the listed note. Pure - unit-tested.
pub(crate) fn pick_card_entity_name(
    local: &str,
    canonical: Option<&str>,
    canonical_visible: bool,
) -> String {
    match canonical {
        Some(c) if canonical_visible => c.to_string(),
        _ => local.to_string(),
    }
}

/// Loads one note through the read ACL. Ok(None) = absent or not accessible.
pub fn get_note(ctx: &UserCtx, note_id: &str) -> Result<Option<NoteDetail>, NotesError> {
    let acl = acl_read_clause(ctx.group_ids.len());
    let sql = format!(
        "SELECT n.id, n.title, n.content, n.owner_user_id, n.created_at, n.origin, \
         n.title_ms, n.content_ms, n.folder_id, n.pinned, n.props_json \
         FROM notes n WHERE n.id = ? AND n.deleted_at IS NULL AND n.purged_at IS NULL AND {acl}"
    );
    let mut params = vec![SqlValue::String(note_id.to_string())];
    params.extend(acl_params(ctx));
    load_note(ctx, &sql, &params, false)
}

/// The acting user's own note while it sits in the trash (not purged).
pub fn get_own_trashed_note(ctx: &UserCtx, note_id: &str) -> Result<Option<NoteDetail>, NotesError> {
    let sql = "SELECT n.id, n.title, n.content, n.owner_user_id, n.created_at, n.origin, \
               n.title_ms, n.content_ms, n.folder_id, n.pinned, n.props_json \
               FROM notes n WHERE n.id = ? AND n.owner_user_id = ? \
               AND n.deleted_at IS NOT NULL AND n.purged_at IS NULL";
    let params = [
        SqlValue::String(note_id.to_string()),
        SqlValue::String(ctx.user_id.clone()),
    ];
    load_note(ctx, sql, &params, true)
}

fn load_note(
    ctx: &UserCtx,
    sql: &str,
    params: &[SqlValue],
    trashed: bool,
) -> Result<Option<NoteDetail>, NotesError> {

    let row =
        match sql_query_one(sql, params).map_err(|e| NotesError::internal("note read", e))? {
            Some(r) => r,
            None => return Ok(None),
        };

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
    let tags = crate::index::explicit_tags(row.get(10).and_then(|v| v.as_str()).unwrap_or("{}"));

    let shares = sql_query(
        "SELECT subject_type, subject_id, access FROM note_shares WHERE note_id = ? AND revoked = 0",
        &[SqlValue::String(id.clone())],
    )
    .map_err(|e| NotesError::internal("shares read", e))?;
    let share_rows: Vec<(String, String, String)> = shares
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
                    "org" => true,
                    _ => false,
                }
        }));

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
        origin: row
            .get(5)
            .and_then(|v| v.as_str())
            .unwrap_or("typed")
            .to_string(),
        title_ms: row.get(6).and_then(|v| v.as_i64()).unwrap_or(0),
        content_ms: row.get(7).and_then(|v| v.as_i64()).unwrap_or(0),
        folder_id: if is_owner {
            row.get(8).and_then(|v| v.as_str()).map(str::to_string)
        } else {
            None
        },
        pinned: row.get(9).and_then(|v| v.as_i64()).unwrap_or(0) != 0,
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
    } else if shares.iter().any(|(t, _, _)| t == "user") {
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
    text.chars().filter(|c| !matches!(c, '\u{2}' | '\u{3}')).collect()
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
    /// "typed" | "dictated".
    pub origin: String,
}

/// Stamp of one write: the pair a last-writer-wins field compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub ms: i64,
    /// Writer node id; breaks a tie of two nodes in the same millisecond.
    pub node: String,
}

/// INSERT of a new note, id first. Pure - tested on SQLite.
pub fn insert_note_stmt(
    id: &str,
    org: &str,
    owner: &str,
    n: &NewNote,
    tags: &[String],
    stamp: &Stamp,
) -> (String, Vec<SqlValue>) {
    let origin = if n.origin.is_empty() { "typed" } else { n.origin.as_str() };
    let ms = || SqlValue::I64(stamp.ms);
    let by = || SqlValue::String(stamp.node.clone());
    (
        "INSERT INTO notes (id, org_id, owner_user_id, title, content, content_format, origin, \
         created_at, updated_at, folder_id, props_json, title_ms, title_by, content_ms, \
         content_by, props_ms, props_by, folder_ms, folder_by) \
         VALUES (?, ?, ?, ?, ?, 'markdown', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
            .into(),
        vec![
            SqlValue::String(id.into()),
            SqlValue::String(org.into()),
            SqlValue::String(owner.into()),
            SqlValue::String(clean_text(&n.title)),
            SqlValue::String(clean_text(&n.content)),
            SqlValue::String(origin.into()),
            SqlValue::I64(stamp.ms / 1000),
            SqlValue::I64(stamp.ms / 1000),
            opt_text(n.folder_id.as_deref()),
            SqlValue::String(props_with_tags(tags)),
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

fn props_with_tags(tags: &[String]) -> String {
    props_with_tags_of("{}", tags)
}

/// Creates a note owned by the acting user under a fresh random id, with its
/// derived index, in one transaction. Returns the id.
pub fn create_note(ctx: &UserCtx, n: NewNote) -> Result<String, NotesError> {
    let id = new_id("note")?;
    create_stmts_run(ctx, &id, n, Vec::new())?;
    Ok(id)
}

/// [`create_note`] under a draft id issued to this user by
/// [`crate::drafts::issue`]; any other id is refused, so a user can neither
/// pre-claim an id nor probe which ids exist.
pub fn create_note_with_id(ctx: &UserCtx, id: &str, n: NewNote) -> Result<(), NotesError> {
    if !crate::drafts::is_open(ctx, id)? {
        return Err(NotesError::UnknownDraft);
    }
    create_stmts_run(ctx, id, n, vec![crate::drafts::close_stmt(id)])
}

fn create_stmts_run(
    ctx: &UserCtx,
    id: &str,
    n: NewNote,
    extra: Vec<(String, Vec<SqlValue>)>,
) -> Result<(), NotesError> {
    check_size(Some(&n.title), Some(&n.content))?;
    if let Some(f) = n.folder_id.as_deref() {
        crate::folders::check_destination(ctx, Some(f))?;
    }
    let org = org_id()?;
    let tags = normalize_tags(&n.tags);
    let stamp = Stamp {
        ms: now_unix_ms() as i64,
        node: crate::node::node_id()?,
    };
    let mut stmts = vec![insert_note_stmt(id, &org, &ctx.user_id, &n, &tags, &stamp)];
    stmts.extend(crate::index::index_stmts(
        id,
        &crate::index::derive(&clean_text(&n.title), &clean_text(&n.content), &tags),
    ));
    stmts.extend(extra);
    run_transaction(&stmts).map_err(|e| NotesError::internal("note create", e))
}

/// A note as a write path sees it, read in one statement with the acting
/// user's access.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteTarget {
    pub id: String,
    pub title: String,
    pub content: String,
    pub props_json: String,
    pub owner_user_id: String,
    pub folder_id: Option<String>,
    pub deleted_at: Option<i64>,
    pub trashed: bool,
    pub purged: bool,
    pub pinned: bool,
    pub title_ms: i64,
    pub content_ms: i64,
    pub props_ms: i64,
    pub pinned_ms: i64,
    pub folder_ms: i64,
    pub trash_ms: i64,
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
            "SELECT n.id, n.title, n.content, n.props_json, n.owner_user_id, n.folder_id, \
             n.deleted_at, n.purged_at, n.title_ms, n.content_ms, \
             CASE WHEN {} THEN 1 ELSE 0 END, CASE WHEN {} THEN 1 ELSE 0 END, \
             CASE WHEN n.owner_user_id = ? THEN 1 ELSE 0 END, \
             n.pinned, n.props_ms, n.pinned_ms, n.folder_ms, n.trash_ms \
             FROM notes n WHERE n.id = ?",
            acl_read_clause(ctx.group_ids.len()),
            acl_write_clause(ctx.group_ids.len()),
        ),
        params,
    )
}

pub fn parse_write_target(r: &SqlRow) -> WriteTarget {
    let s = |i: usize| r.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let n = |i: usize| r.get(i).and_then(|v| v.as_i64());
    WriteTarget {
        id: s(0),
        title: s(1),
        content: s(2),
        props_json: s(3),
        owner_user_id: s(4),
        folder_id: r.get(5).and_then(|v| v.as_str()).map(str::to_string),
        deleted_at: n(6),
        trashed: n(6).is_some(),
        purged: n(7).is_some(),
        title_ms: n(8).unwrap_or(0),
        content_ms: n(9).unwrap_or(0),
        can_read: n(10) == Some(1),
        can_write: n(11) == Some(1),
        is_owner: n(12) == Some(1),
        pinned: n(13).unwrap_or(0) != 0,
        props_ms: n(14).unwrap_or(0),
        pinned_ms: n(15).unwrap_or(0),
        folder_ms: n(16).unwrap_or(0),
        trash_ms: n(17).unwrap_or(0),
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

/// One field of a last-writer-wins write.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Field<'a> {
    Title(&'a str),
    Content(&'a str),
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
            Field::Title(v) => ("title", "title", SqlValue::String(v.into()), true),
            Field::Content(v) => ("content", "content", SqlValue::String(v.into()), true),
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
pub fn lww_stmt(table: &str, id: &str, parts: &[LwwPart], stamp: &Stamp, now: i64) -> (String, Vec<SqlValue>) {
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

/// [`lww_stmt`] over a note. `updated_at` follows a winning edit, `origin`
/// a winning content. Pure - tested on SQLite.
pub fn lww_update_stmt(
    note_id: &str,
    fields: &[Field<'_>],
    origin: Option<&str>,
    stamp: &Stamp,
    now: i64,
) -> (String, Vec<SqlValue>) {
    let parts: Vec<LwwPart> = fields
        .iter()
        .map(|f| {
            let mut part = f.part();
            if let (Field::Content(_), Some(o)) = (f, origin) {
                part.cols.push(("origin", SqlValue::String(o.to_string())));
            }
            part
        })
        .collect();
    lww_stmt("notes", note_id, &parts, stamp, now)
}

/// One save of the editor.
#[derive(Debug, Clone, Default)]
pub struct NoteEdit {
    pub title: Option<String>,
    pub content: Option<String>,
    /// Stamps of the versions the editor started from; a field stored newer
    /// since then is a conflict unless `force`.
    pub seen_title_ms: Option<i64>,
    pub seen_content_ms: Option<i64>,
    pub force: bool,
    /// Set together with a content write ("dictated").
    pub origin: Option<String>,
}

/// A field somebody else saved after the editor read it.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveConflict {
    /// "title" | "content".
    pub field: &'static str,
    pub current_ms: i64,
    pub current_value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SaveOutcome {
    Saved,
    Conflict(SaveConflict),
}

/// Stale-write check of one save. Pure - unit-tested.
pub fn find_conflict(t: &WriteTarget, edit: &NoteEdit) -> Option<SaveConflict> {
    if edit.force {
        return None;
    }
    let check = |field: &'static str, new: &Option<String>, seen: Option<i64>, ms: i64, cur: &str| {
        match (new, seen) {
            (Some(v), Some(seen)) if ms > seen && v != cur => Some(SaveConflict {
                field,
                current_ms: ms,
                current_value: cur.to_string(),
            }),
            _ => None,
        }
    };
    check("title", &edit.title, edit.seen_title_ms, t.title_ms, &t.title)
        .or_else(|| check("content", &edit.content, edit.seen_content_ms, t.content_ms, &t.content))
}

/// Replicated statements of one save: the LWW update and an alias for the
/// old title while other notes still link to it. `linked_old_title` says
/// whether they do. Empty when nothing changed. Pure - tested on SQLite.
pub fn save_stmts(
    t: &WriteTarget,
    edit: &NoteEdit,
    stamp: &Stamp,
    linked_old_title: bool,
) -> Vec<(String, Vec<SqlValue>)> {
    let title = edit.title.as_deref().filter(|v| *v != t.title);
    let content = edit.content.as_deref().filter(|v| *v != t.content);
    let origin = edit.origin.as_deref().filter(|_| content.is_some());
    let mut fields = Vec::new();
    if let Some(v) = title {
        fields.push(Field::Title(v));
    }
    if let Some(v) = content {
        fields.push(Field::Content(v));
    }
    if fields.is_empty() {
        return Vec::new();
    }
    let mut stmts = vec![lww_update_stmt(&t.id, &fields, origin, stamp, stamp.ms / 1000)];
    let old_norm = crate::markup::norm_title(&t.title);
    if title.is_some() && linked_old_title && !old_norm.is_empty() {
        stmts.push((
            "INSERT OR IGNORE INTO note_title_aliases (note_id, title_norm, created_at) \
             VALUES (?, ?, ?)"
                .into(),
            vec![
                SqlValue::String(t.id.clone()),
                SqlValue::String(old_norm),
                SqlValue::I64(stamp.ms / 1000),
            ],
        ));
    }
    stmts
}

/// A note's text and stamps as stored, read back after a write.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    pub title: String,
    pub content: String,
    pub props_json: String,
    pub title_stamp: Stamp,
    pub content_stamp: Stamp,
}

/// Read-back of a note after a write. Pure - tested on SQLite.
pub fn stored_stmt(note_id: &str) -> (&'static str, Vec<SqlValue>) {
    (
        "SELECT title, content, props_json, title_ms, title_by, content_ms, content_by \
         FROM notes WHERE id = ?",
        vec![SqlValue::String(note_id.to_string())],
    )
}

pub fn parse_stored(r: &SqlRow) -> Stored {
    let s = |i: usize| r.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let n = |i: usize| r.get(i).and_then(|v| v.as_i64()).unwrap_or(0);
    Stored {
        title: s(0),
        content: s(1),
        props_json: s(2),
        title_stamp: Stamp { ms: n(3), node: s(4) },
        content_stamp: Stamp { ms: n(5), node: s(6) },
    }
}

/// The written field another write beat between the read and the commit,
/// if any. Pure - unit-tested.
pub fn lost_write(
    title_written: bool,
    content_written: bool,
    stored: &Stored,
    stamp: &Stamp,
) -> Option<SaveConflict> {
    if title_written && stored.title_stamp != *stamp {
        return Some(SaveConflict {
            field: "title",
            current_ms: stored.title_stamp.ms,
            current_value: stored.title.clone(),
        });
    }
    if content_written && stored.content_stamp != *stamp {
        return Some(SaveConflict {
            field: "content",
            current_ms: stored.content_stamp.ms,
            current_value: stored.content.clone(),
        });
    }
    None
}

/// Reads the note back and rewrites its derived index from what is stored,
/// which is what the index must describe whoever won.
pub fn reindex_stored(note_id: &str) -> Result<(), NotesError> {
    let (sql, params) = stored_stmt(note_id);
    let row = sql_query_one(sql, &params)
        .map_err(|e| NotesError::internal("note read", e))?
        .ok_or(NotesError::NotFound)?;
    write_index(note_id, &parse_stored(&row))
}

/// Rewrites the derived index of `note_id` from a row read back after its
/// write. A write landing after that read moves the change clock, and the
/// tick derives the index again from it.
fn write_index(note_id: &str, stored: &Stored) -> Result<(), NotesError> {
    let index = crate::index::index_stmts(
        note_id,
        &crate::index::derive(
            &stored.title,
            &stored.content,
            &crate::index::explicit_tags(&stored.props_json),
        ),
    );
    run_transaction(&index).map_err(|e| NotesError::internal("index write", e))
}

/// Whether wiki-links of notes other than `note_id` name `title`.
fn title_linked_elsewhere(note_id: &str, title: &str) -> Result<bool, NotesError> {
    let norm = crate::markup::norm_title(title);
    if norm.is_empty() {
        return Ok(false);
    }
    sql_query_one(
        "SELECT 1 FROM note_wikilinks WHERE target_norm = ? AND src_note_id != ? LIMIT 1",
        &[SqlValue::String(norm), SqlValue::String(note_id.to_string())],
    )
    .map(|r| r.is_some())
    .map_err(|e| NotesError::internal("links read", e))
}

/// Saves title and/or content of a note the user may write (rule R3). The
/// derived index follows only a write that won: when another write beat
/// this one between the read and the commit, the save reports a conflict
/// and the tick derives the index from the winner.
///
/// `saved(title_ms, content_ms)` runs once the save is known to have won
/// (or changed nothing), before the index is written: what the user waits
/// for is that answer, and the index write is not part of it.
pub fn save_note(
    ctx: &UserCtx,
    note_id: &str,
    mut edit: NoteEdit,
    saved: impl FnOnce(i64, i64),
) -> Result<SaveOutcome, NotesError> {
    check_size(edit.title.as_deref(), edit.content.as_deref())?;
    edit.title = edit.title.as_deref().map(clean_text);
    edit.content = edit.content.as_deref().map(clean_text);
    let t = write_target(ctx, note_id)?;
    if !t.can_write || t.trashed {
        return Err(NotesError::NoWrite);
    }
    if let Some(c) = find_conflict(&t, &edit) {
        return Ok(SaveOutcome::Conflict(c));
    }
    let title_written = edit.title.as_deref().is_some_and(|v| v != t.title);
    let content_written = edit.content.as_deref().is_some_and(|v| v != t.content);
    let linked = if title_written {
        title_linked_elsewhere(note_id, &t.title)?
    } else {
        false
    };
    let stamp = next_stamp(now_unix_ms() as i64, &[t.title_ms, t.content_ms])?;
    let stmts = save_stmts(&t, &edit, &stamp, linked);
    if stmts.is_empty() {
        saved(t.title_ms, t.content_ms);
        return Ok(SaveOutcome::Saved);
    }
    run_transaction(&stmts).map_err(|e| NotesError::internal("note write", e))?;
    let (sql, params) = stored_stmt(note_id);
    let stored = sql_query_one(sql, &params)
        .map_err(|e| NotesError::internal("note read", e))?
        .map(|r| parse_stored(&r))
        .ok_or(NotesError::NotFound)?;
    if let Some(c) = lost_write(title_written, content_written, &stored, &stamp) {
        return Ok(SaveOutcome::Conflict(c));
    }
    saved(stored.title_stamp.ms, stored.content_stamp.ms);
    // The note is written and the user already saw "saved": a failed index
    // write is no failed save. The write moved the change clock, so the tick
    // derives the index again.
    if let Err(e) = write_index(note_id, &stored) {
        tentaflow_addon_sdk::log::warn(&format!("notes: index write failed: {}", e.log_text()));
    }
    Ok(SaveOutcome::Saved)
}

/// Commits one dictation write: the content and the "dictated" origin in
/// the same last-writer-wins update.
pub fn commit_dictated_content(ctx: &UserCtx, note_id: &str, content: &str) -> Result<(), NotesError> {
    save_note(
        ctx,
        note_id,
        NoteEdit {
            content: Some(content.to_string()),
            origin: Some("dictated".into()),
            ..NoteEdit::default()
        },
        |_, _| {},
    )
    .map(|_| ())
    .map_err(|e| NotesError::internal("dictation write", e))
}

/// Replaces the explicit tags of a note the user may write (props stamped
/// last-writer-wins), then rewrites the index from what is stored.
pub fn set_explicit_tags(ctx: &UserCtx, note_id: &str, tags: &[String]) -> Result<(), NotesError> {
    let t = write_target(ctx, note_id)?;
    if !t.can_write || t.trashed {
        return Err(NotesError::NoWrite);
    }
    let props = props_with_tags_of(&t.props_json, &normalize_tags(tags));
    if props == t.props_json {
        return Ok(());
    }
    let stamp = next_stamp(now_unix_ms() as i64, &[t.props_ms])?;
    run_transaction(&[lww_update_stmt(
        note_id,
        &[Field::Props(&props)],
        None,
        &stamp,
        stamp.ms / 1000,
    )])
    .map_err(|e| NotesError::internal("tags write", e))?;
    reindex_stored(note_id)
}

/// Pins or unpins the acting user's own note (stamped last-writer-wins).
pub fn set_pinned(ctx: &UserCtx, note_id: &str, pinned: bool) -> Result<(), NotesError> {
    let t = write_target(ctx, note_id)?;
    if !t.is_owner || t.trashed {
        return Err(NotesError::OwnerPin);
    }
    if t.pinned == pinned {
        return Ok(());
    }
    let stamp = next_stamp(now_unix_ms() as i64, &[t.pinned_ms])?;
    run_transaction(&[lww_update_stmt(
        note_id,
        &[Field::Pinned(pinned)],
        None,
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

// =============================================================================
// Links / entities read side (populated by the analysis pipeline). Every
// query joins notes + acl_read_clause on the TARGET note, so a reader never
// sees a link into a note they cannot open.
// =============================================================================

/// One related-note card in the links panel. `reason` is the DISPLAY string,
/// resolved at read time from the persisted machine token - entity names are
/// never stored in note_links (a canonical name from a private note must not
/// leak to readers of the linked pair).
#[derive(Debug, Clone)]
pub struct RelatedNote {
    pub id: String,
    pub title: String,
    /// Ranking weight in [0,1]; cosine similarity for kind='similar'.
    pub weight: f64,
    /// Polish label of the reason (tool output).
    pub reason: String,
    /// The parsed reason and the reader-visible entity name behind it, for
    /// the panel's translated label.
    pub kind: Option<LinkReason>,
    pub entity_name: Option<String>,
    pub created_at: i64,
}

fn value_f64(v: &SqlValue) -> Option<f64> {
    match v {
        SqlValue::F64(f) => Some(*f),
        SqlValue::I64(i) => Some(*i as f64),
        _ => None,
    }
}

// =============================================================================
// Link reason tokens - note_links.reason persists ONLY machine identifiers;
// the human label (and any entity name) is resolved per reader at read time.
// =============================================================================

/// Parsed machine token from note_links.reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkReason {
    /// "similar" - semantic similarity, no name involved.
    Similar,
    /// "manual" - user-created link.
    Manual,
    /// "entity:{canonical_id}:{shared_count}" - shared-entity link.
    Entity { entity_id: String, shared: usize },
}

/// Builds the persisted token of a shared-entity link.
pub fn entity_reason_token(entity_id: &str, shared: usize) -> String {
    format!("entity:{entity_id}:{shared}")
}

/// Parses a persisted reason token. None = unrecognized (never produced by
/// current write paths; surfaces as a label-less card instead of leaking raw
/// stored text).
pub fn parse_link_reason(raw: &str) -> Option<LinkReason> {
    match raw {
        "similar" => Some(LinkReason::Similar),
        "manual" => Some(LinkReason::Manual),
        _ => {
            let rest = raw.strip_prefix("entity:")?;
            let (entity_id, shared) = rest.rsplit_once(':')?;
            if entity_id.is_empty() {
                return None;
            }
            Some(LinkReason::Entity {
                entity_id: entity_id.to_string(),
                shared: shared.parse().ok()?,
            })
        }
    }
}

/// Display label of a link reason. For entity links `name` is the reader-
/// visible entity name (None = the reader may not see any name - the label
/// stays generic).
pub fn link_reason_label(reason: &LinkReason, name: Option<&str>) -> String {
    match reason {
        LinkReason::Similar => "podobieństwo semantyczne".to_string(),
        LinkReason::Manual => "powiązanie ręczne".to_string(),
        LinkReason::Entity { shared, .. } => match (name, *shared) {
            (Some(n), s) if s > 1 => format!("wspólne encje: {n} +{}", s - 1),
            (Some(n), _) => format!("wspólna encja: {n}"),
            (None, s) if s > 1 => "wspólne encje".to_string(),
            (None, _) => "wspólna encja".to_string(),
        },
    }
}

/// SQL resolving the entity name a READER is allowed to see for the
/// canonical entity `id` (a `?`, or a column of an outer row): the canonical
/// row itself when visible, otherwise the first visible alias - visible
/// meaning directly mentioned by a live note the reader can open. Two
/// lookups instead of one ordered by "is the canonical row": SQLite 3.51
/// cannot resolve an outer column in a correlated subquery's ORDER BY.
/// Placeholders in text order: those of `id`, `acl_params`, those of `id`,
/// `acl_params`. Pure - unit-tested.
pub fn visible_entity_name_sql(group_count: usize, id: &str) -> String {
    let acl = acl_read_clause(group_count);
    let first = |row: &str| {
        format!(
            "(SELECT e.name FROM entities e \
              JOIN note_entities ne ON ne.entity_id = e.id \
              JOIN notes n ON n.id = ne.note_id \
              WHERE {row} AND n.deleted_at IS NULL AND {acl} \
              ORDER BY e.id LIMIT 1)"
        )
    };
    format!(
        "SELECT COALESCE({}, {})",
        first(&format!("e.id = {id}")),
        first(&format!("e.canonical_id = {id}"))
    )
}

/// Reader-visible name of a canonical entity (canonical row first, then a
/// visible alias). None = the reader cannot see this entity under any name.
pub fn visible_entity_name(ctx: &UserCtx, entity_id: &str) -> Option<String> {
    let sql = visible_entity_name_sql(ctx.group_ids.len(), "?");
    let mut params = vec![SqlValue::String(entity_id.to_string())];
    params.extend(acl_params(ctx));
    params.push(SqlValue::String(entity_id.to_string()));
    params.extend(acl_params(ctx));
    sql_query_one(&sql, &params)
        .ok()
        .flatten()
        .and_then(|r| r.first().and_then(|v| v.as_str()).map(str::to_string))
}

/// Reader-visible names of several entities as one list, by the rule of
/// [`visible_entity_name`]. Columns: entity id, name (NULL = none visible).
/// `entity_ids` must not be empty. Pure - tested on SQLite.
pub fn visible_names_list(ctx: &UserCtx, entity_ids: &[String]) -> ListRead {
    let name = visible_entity_name_sql(ctx.group_ids.len(), "x.id");
    // The name subquery stands in the SELECT list, before the id list.
    let mut params = acl_params(ctx);
    params.extend(acl_params(ctx));
    params.extend(entity_ids.iter().map(|id| SqlValue::String(id.clone())));
    let ids: Vec<String> = (1..=entity_ids.len())
        .map(|i| format!("SELECT {i} AS rn, ? AS id"))
        .collect();
    ListRead {
        sql: format!(
            "SELECT x.rn, x.id, ({name}) FROM ({}) x",
            ids.join(" UNION ALL ")
        ),
        params,
        columns: 2,
    }
}

/// Related notes of `note_id` the reader can read, best first: links joined
/// to the TARGET note with the reader's ACL and liveness re-checked there.
/// Columns: id, title, weight, reason, created_at. Pure - unit-tested.
pub fn related_list(ctx: &UserCtx, note_id: &str) -> ListRead {
    let acl = acl_read_clause(ctx.group_ids.len());
    let mut params = vec![SqlValue::String(note_id.to_string())];
    params.extend(acl_params(ctx));
    ListRead {
        sql: format!(
            "SELECT * FROM (SELECT ROW_NUMBER() OVER (ORDER BY l.weight DESC, n.id, l.kind) AS rn, \
                    n.id, n.title, l.weight, l.reason, l.created_at \
             FROM note_links l JOIN notes n ON n.id = l.dst_note_id \
             WHERE l.src_note_id = ? AND n.deleted_at IS NULL AND {acl}) WHERE rn <= 24"
        ),
        params,
        columns: 5,
    }
}

/// Related notes from the rows of [`related_list`]. A pair linked both by
/// similarity and by shared entities collapses to its strongest row. Entity
/// reasons carry no name until [`name_related`].
pub fn related_from_rows(rows: &[SqlRow]) -> Vec<RelatedNote> {
    let mut out: Vec<RelatedNote> = Vec::new();
    for r in rows {
        let id = r
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        // Rows arrive weight-desc, so the first row per target is its best.
        if id.is_empty() || out.iter().any(|x| x.id == id) {
            continue;
        }
        let kind = parse_link_reason(r.get(3).and_then(|v| v.as_str()).unwrap_or(""));
        out.push(RelatedNote {
            id,
            title: r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
            weight: r.get(2).and_then(value_f64).unwrap_or(0.0),
            reason: kind
                .as_ref()
                .map(|k| link_reason_label(k, None))
                .unwrap_or_default(),
            kind,
            entity_name: None,
            created_at: r.get(4).and_then(|v| v.as_i64()).unwrap_or(0),
        });
        if out.len() >= 12 {
            break;
        }
    }
    out
}

/// Entities the reasons of `related` name, for [`visible_names_list`].
pub fn related_entity_ids(related: &[RelatedNote]) -> Vec<String> {
    let mut ids: Vec<String> = related
        .iter()
        .filter_map(|r| match &r.kind {
            Some(LinkReason::Entity { entity_id, .. }) => Some(entity_id.clone()),
            _ => None,
        })
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Puts the reader-visible entity names (rows of [`visible_names_list`])
/// into the reasons of `related`. Resolved per reader: the names go through
/// the same visibility rule as the entity chips.
pub fn name_related(related: &mut [RelatedNote], names: &[SqlRow]) {
    for r in related.iter_mut() {
        let Some(kind @ LinkReason::Entity { entity_id, .. }) = &r.kind else {
            continue;
        };
        r.entity_name = names
            .iter()
            .find(|n| n.first().and_then(|v| v.as_str()) == Some(entity_id.as_str()))
            .and_then(|n| n.get(1).and_then(|v| v.as_str()).map(str::to_string));
        r.reason = link_reason_label(kind, r.entity_name.as_deref());
    }
}

/// Related notes of `note_id` the user can read, best first, with the
/// reasons named for this reader.
pub fn related_notes(ctx: &UserCtx, note_id: &str) -> Result<Vec<RelatedNote>, NotesError> {
    let mut related = related_from_rows(&run_list(&related_list(ctx, note_id))?);
    let ids = related_entity_ids(&related);
    if !ids.is_empty() {
        name_related(&mut related, &run_list(&visible_names_list(ctx, &ids))?);
    }
    Ok(related)
}

/// One detected entity of a note (canonical after merges).
#[derive(Debug, Clone)]
pub struct NoteEntity {
    /// Canonical entity id (merge survivor when the mention was merged).
    pub id: String,
    pub name: String,
    pub entity_type: String,
}

/// SQL of the entity visibility test: does the reader have read access to at
/// least one live note DIRECTLY mentioning the entity row? Direct semantics
/// (ne.entity_id = ?) on purpose: resolution through an alias must not make a
/// canonical name/entity visible to someone who only reads the alias' note.
/// Pure - unit-tested natively. Placeholders: entity id, then `acl_params`.
pub fn entity_visibility_sql(group_count: usize) -> String {
    let acl = acl_read_clause(group_count);
    format!(
        "SELECT 1 FROM note_entities ne JOIN notes n ON n.id = ne.note_id \
         WHERE ne.entity_id = ? AND n.deleted_at IS NULL AND {acl} LIMIT 1"
    )
}

/// True when the reader can see the entity through some readable live note.
pub fn entity_visible(ctx: &UserCtx, entity_id: &str) -> bool {
    let sql = entity_visibility_sql(ctx.group_ids.len());
    let mut params = vec![SqlValue::String(entity_id.to_string())];
    params.extend(acl_params(ctx));
    matches!(sql_query_one(&sql, &params), Ok(Some(_)))
}

/// Detected entities of a note through the note's read ACL and liveness.
/// Local and canonical names come back separately with a canonical
/// visibility flag: the direct-mention rule of `entity_visibility_sql`,
/// correlated on the canonical row, so a merge never discloses a name that
/// originated in a note the reader cannot open. Columns: canonical id, local
/// name, canonical name, canonical visible (0/1), type. Pure - unit-tested.
pub fn note_entities_list(ctx: &UserCtx, note_id: &str) -> ListRead {
    let acl = acl_read_clause(ctx.group_ids.len());
    let visibility = entity_visibility_sql(ctx.group_ids.len())
        .replace("ne.entity_id = ?", "ne.entity_id = c.id");
    // Text order: the visibility EXISTS in the SELECT list, then the WHERE.
    let mut params = acl_params(ctx);
    params.push(SqlValue::String(note_id.to_string()));
    params.extend(acl_params(ctx));
    ListRead {
        sql: format!(
            "SELECT * FROM (SELECT ROW_NUMBER() OVER (ORDER BY ne.count DESC, ne.entity_id) AS rn, \
                    COALESCE(e.canonical_id, e.id), e.name, c.name, \
                    CASE WHEN c.id IS NOT NULL AND EXISTS ({visibility}) THEN 1 ELSE 0 END, \
                    COALESCE(c.entity_type, e.entity_type) \
             FROM note_entities ne \
             JOIN notes n ON n.id = ne.note_id \
             JOIN entities e ON e.id = ne.entity_id \
             LEFT JOIN entities c ON c.id = e.canonical_id \
             WHERE ne.note_id = ? AND n.deleted_at IS NULL AND {acl}) WHERE rn <= 24"
        ),
        params,
        columns: 5,
    }
}

/// Entities from the rows of [`note_entities_list`]; merged mentions that
/// resolve to the same canonical entity make one chip.
pub fn note_entities_from_rows(rows: &[SqlRow]) -> Vec<NoteEntity> {
    let mut out: Vec<NoteEntity> = Vec::new();
    for r in rows {
        let id = r
            .first()
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() || out.iter().any(|e| e.id == id) {
            continue;
        }
        out.push(NoteEntity {
            id,
            name: pick_card_entity_name(
                r.get(1).and_then(|v| v.as_str()).unwrap_or(""),
                r.get(2).and_then(|v| v.as_str()),
                r.get(3).and_then(|v| v.as_i64()) == Some(1),
            ),
            entity_type: r.get(4).and_then(|v| v.as_str()).unwrap_or("").to_string(),
        });
    }
    out
}

/// Detected entities of a note, canonical entity preferred, the canonical
/// name shown only when the reader can see it (see [`note_entities_list`]).
pub fn note_entities(ctx: &UserCtx, note_id: &str) -> Result<Vec<NoteEntity>, NotesError> {
    Ok(note_entities_from_rows(&run_list(&note_entities_list(ctx, note_id))?))
}

/// Creates a manual note-to-note link (both directions, weight 1.0). Requires
/// WRITE access to the source note (the user annotates it) and READ access to
/// the target; both notes must be alive.
pub fn manual_link(ctx: &UserCtx, src_note_id: &str, dst_note_id: &str) -> Result<(), NotesError> {
    if src_note_id == dst_note_id {
        return Err(NotesError::LinkSelf);
    }
    let src = write_target(ctx, src_note_id)?;
    if !src.can_write || src.trashed {
        return Err(NotesError::NoWrite);
    }
    if get_note(ctx, dst_note_id)?.is_none() {
        return Err(NotesError::LinkTargetMissing);
    }
    let now = now_unix();
    let insert = "INSERT OR REPLACE INTO note_links \
                  (src_note_id, dst_note_id, kind, weight, reason, created_at) \
                  VALUES (?, ?, 'manual', 1.0, 'manual', ?)";
    let stmts: Vec<(String, Vec<SqlValue>)> = vec![
        (
            insert.to_string(),
            vec![
                SqlValue::String(src_note_id.to_string()),
                SqlValue::String(dst_note_id.to_string()),
                SqlValue::I64(now),
            ],
        ),
        (
            insert.to_string(),
            vec![
                SqlValue::String(dst_note_id.to_string()),
                SqlValue::String(src_note_id.to_string()),
                SqlValue::I64(now),
            ],
        ),
    ];
    run_transaction(&stmts).map_err(|e| NotesError::internal("relation write", e))?;
    crate::links::bump(&[src_note_id.to_string(), dst_note_id.to_string()]);
    Ok(())
}

// =============================================================================
// Graph view read side (mockup n02). All rows returned here already passed
// the reader's ACL: notes through acl_read_clause, entities through the
// direct-mention visibility rule of card_entities_sql. The pure graph build
// (scope/type filters, BFS depth, node cap) lives in ui_graph.rs.
// =============================================================================

/// Upper bound of notes considered for the graph BEFORE the 500-node cap.
pub const GRAPH_NOTE_LIMIT: usize = 800;

/// One accessible note for the graph, with its filter bucket.
#[derive(Debug, Clone)]
pub struct GraphNoteRow {
    pub id: String,
    pub title: String,
    pub updated_at: i64,
    /// "mine" | "shared" (direct user share) | "group" | "org" - the grant
    /// through which THIS reader reaches the note (most specific wins).
    pub bucket: String,
}

/// SQL of the graph notes read: accessible live notes, newest first, with the
/// reader-specific bucket. Pure - unit-tested natively. Placeholders: user id
/// (mine), user id (shared), group ids (group branch, when any), then
/// `acl_params`.
pub fn graph_notes_sql(group_count: usize) -> String {
    let acl = acl_read_clause(group_count);
    let group_branch = if group_count > 0 {
        format!(
            "WHEN EXISTS (SELECT 1 FROM note_shares s WHERE s.note_id = n.id \
             AND s.revoked = 0 AND s.subject_type = 'group' AND s.subject_id IN ({})) THEN 'group' ",
            placeholders(group_count)
        )
    } else {
        String::new()
    };
    format!(
        "SELECT n.id, n.title, n.updated_at, \
         CASE WHEN n.owner_user_id = ? THEN 'mine' \
              WHEN EXISTS (SELECT 1 FROM note_shares s WHERE s.note_id = n.id \
                   AND s.revoked = 0 AND s.subject_type = 'user' AND s.subject_id = ?) THEN 'shared' \
              {group_branch}ELSE 'org' END \
         FROM notes n WHERE n.deleted_at IS NULL AND {acl} \
         ORDER BY n.updated_at DESC, n.id LIMIT {GRAPH_NOTE_LIMIT}"
    )
}

/// Accessible notes for the graph view, newest first.
pub fn graph_notes(ctx: &UserCtx) -> Result<Vec<GraphNoteRow>, NotesError> {
    let sql = graph_notes_sql(ctx.group_ids.len());
    let mut params = vec![
        SqlValue::String(ctx.user_id.clone()),
        SqlValue::String(ctx.user_id.clone()),
    ];
    params.extend(ctx.group_ids.iter().map(|g| SqlValue::String(g.clone())));
    params.extend(acl_params(ctx));
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("graph read", e))?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            let id = r.first().and_then(|v| v.as_str())?.to_string();
            Some(GraphNoteRow {
                id,
                title: r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                updated_at: r.get(2).and_then(|v| v.as_i64()).unwrap_or(0),
                bucket: r
                    .get(3)
                    .and_then(|v| v.as_str())
                    .unwrap_or("org")
                    .to_string(),
            })
        })
        .collect())
}

/// One entity mention on a note the reader can open. The entity id is the
/// canonical id (merge survivor) and the name is the reader-visible one.
#[derive(Debug, Clone)]
pub struct GraphMentionRow {
    pub note_id: String,
    pub entity_id: String,
    pub name: String,
    pub entity_type: String,
}

/// Entity mentions of the given (already ACL-passed) notes for the graph -
/// the same batched query + canonical-name disclosure rule as the list cards.
pub fn graph_mentions(ctx: &UserCtx, note_ids: &[String]) -> Vec<GraphMentionRow> {
    if note_ids.is_empty() {
        return Vec::new();
    }
    let sql = card_entities_sql(note_ids.len(), ctx.group_ids.len());
    let params = card_entities_params(ctx, note_ids);
    let rows = match sql_query(&sql, &params) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    rows.iter()
        .filter_map(|r| {
            let note_id = r.first().and_then(|v| v.as_str())?.to_string();
            let entity_id = r.get(1).and_then(|v| v.as_str())?.to_string();
            let local = r.get(2).and_then(|v| v.as_str()).unwrap_or("");
            let canonical = r.get(3).and_then(|v| v.as_str());
            let visible = r.get(4 + 1).and_then(|v| v.as_i64()).unwrap_or(0) == 1;
            let name = pick_card_entity_name(local, canonical, visible);
            if entity_id.is_empty() || name.is_empty() {
                return None;
            }
            Some(GraphMentionRow {
                note_id,
                entity_id,
                name,
                entity_type: r
                    .get(4)
                    .and_then(|v| v.as_str())
                    .unwrap_or("other")
                    .to_string(),
            })
        })
        .collect()
}

/// One note-to-note link where BOTH endpoints are in the reader's note set.
#[derive(Debug, Clone)]
pub struct GraphLinkRow {
    pub src: String,
    pub dst: String,
    pub kind: String,
    pub weight: f64,
    /// Persisted machine token (see `parse_link_reason`).
    pub reason: String,
}

/// Links among the given (already ACL-passed) notes. Constraining BOTH
/// endpoints to the accessible set is the ACL guarantee: a link touching an
/// inaccessible note never reaches the view.
pub fn graph_links(ctx: &UserCtx, note_ids: &[String]) -> Vec<GraphLinkRow> {
    let _ = ctx;
    if note_ids.is_empty() {
        return Vec::new();
    }
    let ph = placeholders(note_ids.len());
    let sql = format!(
        "SELECT src_note_id, dst_note_id, kind, weight, reason FROM note_links \
         WHERE src_note_id IN ({ph}) AND dst_note_id IN ({ph}) \
         ORDER BY src_note_id, dst_note_id, kind"
    );
    let mut params: Vec<SqlValue> = note_ids
        .iter()
        .map(|id| SqlValue::String(id.clone()))
        .collect();
    params.extend(note_ids.iter().map(|id| SqlValue::String(id.clone())));
    let rows = match sql_query(&sql, &params) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    rows.iter()
        .filter_map(|r| {
            Some(GraphLinkRow {
                src: r.first().and_then(|v| v.as_str())?.to_string(),
                dst: r.get(1).and_then(|v| v.as_str())?.to_string(),
                kind: r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                weight: r.get(3).and_then(value_f64).unwrap_or(0.0),
                reason: r.get(4).and_then(|v| v.as_str()).unwrap_or("").to_string(),
            })
        })
        .collect()
}

// =============================================================================
// Hybrid search read side (mockup n05). Every helper here applies
// acl_read_clause (and liveness) BEFORE any row leaves the database - the
// engine in search.rs ranks only ids returned by these functions.
// =============================================================================

/// Metadata + content prefix of an accessible note (search result card and
/// the answer-prompt source).
#[derive(Debug, Clone)]
pub struct SearchNoteMeta {
    pub id: String,
    pub title: String,
    pub content: String,
    pub updated_at: i64,
    pub owner_user_id: String,
    /// Widest share on the note ("private" | "user" | "group" | "org").
    pub scope: String,
    /// Group display name when group-scoped and resolvable (scope badge). Holds
    /// the raw group subject id until `search_notes_meta` resolves the names.
    pub group_name: Option<String>,
}

fn search_meta_from_row(row: &[SqlValue]) -> Option<SearchNoteMeta> {
    Some(SearchNoteMeta {
        id: row.first().and_then(|v| v.as_str())?.to_string(),
        title: row.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
        content: row.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
        updated_at: row.get(3).and_then(|v| v.as_i64()).unwrap_or(0),
        owner_user_id: row.get(4).and_then(|v| v.as_str()).unwrap_or("").to_string(),
        scope: row
            .get(5)
            .and_then(|v| v.as_str())
            .unwrap_or("private")
            .to_string(),
        group_name: row.get(6).and_then(|v| v.as_str()).map(str::to_string),
    })
}

const SEARCH_META_COLUMNS: &str = "n.id, n.title, substr(n.content, 1, 4000), n.updated_at, \
     n.owner_user_id, \
     (SELECT CASE \
        WHEN EXISTS (SELECT 1 FROM note_shares x WHERE x.note_id = n.id AND x.revoked = 0 AND x.subject_type = 'org') THEN 'org' \
        WHEN EXISTS (SELECT 1 FROM note_shares x WHERE x.note_id = n.id AND x.revoked = 0 AND x.subject_type = 'group') THEN 'group' \
        WHEN EXISTS (SELECT 1 FROM note_shares x WHERE x.note_id = n.id AND x.revoked = 0 AND x.subject_type = 'user') THEN 'user' \
        ELSE 'private' END), \
     (SELECT g.subject_id FROM note_shares g WHERE g.note_id = n.id AND g.revoked = 0 AND g.subject_type = 'group' \
      ORDER BY g.subject_id LIMIT 1)";

/// Accessible-set filter of the search candidates: the returned map contains
/// ONLY live notes passing acl_read + the scope chip. Candidates absent here
/// never reach ranking. Placeholder order: candidate ids, acl, scope.
pub fn search_notes_meta(
    ctx: &UserCtx,
    candidate_ids: &[String],
    scope: &str,
    recent_cutoff: Option<i64>,
) -> Result<std::collections::HashMap<String, SearchNoteMeta>, NotesError> {
    let mut out = std::collections::HashMap::new();
    if candidate_ids.is_empty() {
        return Ok(out);
    }
    let acl = acl_read_clause(ctx.group_ids.len());
    let (scope_sql, scope_params) = scope_clause(scope, ctx);
    let recent_sql = if recent_cutoff.is_some() {
        " AND n.created_at >= ?"
    } else {
        ""
    };
    let sql = format!(
        "SELECT {SEARCH_META_COLUMNS} FROM notes n \
         WHERE n.id IN ({}) AND n.deleted_at IS NULL AND {acl}{scope_sql}{recent_sql}",
        placeholders(candidate_ids.len())
    );
    let mut params: Vec<SqlValue> = candidate_ids
        .iter()
        .map(|id| SqlValue::String(id.clone()))
        .collect();
    params.extend(acl_params(ctx));
    params.extend(scope_params);
    if let Some(cutoff) = recent_cutoff {
        params.push(SqlValue::I64(cutoff));
    }
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("results read", e))?;
    for r in &rows {
        if let Some(meta) = search_meta_from_row(r) {
            out.insert(meta.id.clone(), meta);
        }
    }
    resolve_group_names(out.values_mut().map(|m| (&m.scope, &mut m.group_name)));
    Ok(out)
}

/// LIKE fallback search (aliases unbound): accessible live notes matching the
/// phrase in title or content, newest first.
pub fn text_search_notes(
    ctx: &UserCtx,
    scope: &str,
    query: &str,
    recent_cutoff: Option<i64>,
) -> Result<Vec<SearchNoteMeta>, NotesError> {
    let acl = acl_read_clause(ctx.group_ids.len());
    let (scope_sql, scope_params) = scope_clause(scope, ctx);
    let recent_sql = if recent_cutoff.is_some() {
        " AND n.created_at >= ?"
    } else {
        ""
    };
    let sql = format!(
        "SELECT {SEARCH_META_COLUMNS} FROM notes n \
         WHERE n.deleted_at IS NULL AND {acl}{scope_sql}{recent_sql} \
         AND (n.title LIKE ? ESCAPE '\\' OR n.content LIKE ? ESCAPE '\\') \
         ORDER BY n.updated_at DESC, n.id LIMIT 30"
    );
    let mut params = acl_params(ctx);
    params.extend(scope_params);
    if let Some(cutoff) = recent_cutoff {
        params.push(SqlValue::I64(cutoff));
    }
    let pattern = format!("%{}%", escape_like(query.trim()));
    params.push(SqlValue::String(pattern.clone()));
    params.push(SqlValue::String(pattern));
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("word search", e))?;
    let mut metas: Vec<SearchNoteMeta> = rows.iter().filter_map(|r| search_meta_from_row(r)).collect();
    resolve_group_names(metas.iter_mut().map(|m| (&m.scope, &mut m.group_name)));
    Ok(metas)
}

/// Canonical entities whose name matches any query token, restricted to
/// entities the reader can SEE (direct mention through a readable live note -
/// the same rule as chips). Returns (id, name, entity_type).
pub fn match_query_entities(
    ctx: &UserCtx,
    tokens: &[String],
) -> Result<Vec<(String, String, String)>, NotesError> {
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let acl = acl_read_clause(ctx.group_ids.len());
    let name_like = tokens
        .iter()
        .map(|_| "e.name LIKE ? ESCAPE '\\'")
        .collect::<Vec<_>>()
        .join(" OR ");
    // Visibility: some live readable note mentions a row resolving to this
    // canonical entity - the reader already knows the entity exists.
    let sql = format!(
        "SELECT DISTINCT e.id, e.name, e.entity_type FROM entities e \
         WHERE e.canonical_id IS NULL AND ({name_like}) \
         AND EXISTS (SELECT 1 FROM note_entities ne \
                     JOIN entities a ON a.id = ne.entity_id \
                     JOIN notes n ON n.id = ne.note_id \
                     WHERE COALESCE(a.canonical_id, a.id) = e.id \
                       AND n.deleted_at IS NULL AND {acl}) \
         ORDER BY e.name, e.id LIMIT 8"
    );
    let mut params: Vec<SqlValue> = tokens
        .iter()
        .map(|t| SqlValue::String(format!("%{}%", escape_like(t))))
        .collect();
    params.extend(acl_params(ctx));
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("entity match", e))?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            Some((
                r.first().and_then(|v| v.as_str())?.to_string(),
                r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get(2).and_then(|v| v.as_str()).unwrap_or("other").to_string(),
            ))
        })
        .collect())
}

/// Accessible live notes directly mentioning any of the given canonical
/// entities: (note_id, entity_id, mention_count), strongest mention first.
pub fn notes_mentioning_entities(
    ctx: &UserCtx,
    entity_ids: &[String],
) -> Result<Vec<(String, String, i64)>, NotesError> {
    if entity_ids.is_empty() {
        return Ok(Vec::new());
    }
    let acl = acl_read_clause(ctx.group_ids.len());
    let sql = format!(
        "SELECT ne.note_id, COALESCE(e.canonical_id, e.id), MAX(ne.count) \
         FROM note_entities ne \
         JOIN entities e ON e.id = ne.entity_id \
         JOIN notes n ON n.id = ne.note_id \
         WHERE COALESCE(e.canonical_id, e.id) IN ({}) \
           AND n.deleted_at IS NULL AND {acl} \
         GROUP BY ne.note_id, COALESCE(e.canonical_id, e.id) \
         ORDER BY MAX(ne.count) DESC, ne.note_id, COALESCE(e.canonical_id, e.id) LIMIT 40",
        placeholders(entity_ids.len())
    );
    let mut params: Vec<SqlValue> = entity_ids
        .iter()
        .map(|id| SqlValue::String(id.clone()))
        .collect();
    params.extend(acl_params(ctx));
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("mentions read", e))?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            Some((
                r.first().and_then(|v| v.as_str())?.to_string(),
                r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                r.get(2).and_then(|v| v.as_i64()).unwrap_or(1),
            ))
        })
        .collect())
}

/// Accessible live notes linked to any of the given notes (second graph hop):
/// (via_note_id, note_id, link_weight), strongest link first. The TARGET note
/// carries the ACL - a link into an unreadable note never returns.
pub fn notes_linked_to(
    ctx: &UserCtx,
    note_ids: &[String],
) -> Result<Vec<(String, String, f64)>, NotesError> {
    if note_ids.is_empty() {
        return Ok(Vec::new());
    }
    let acl = acl_read_clause(ctx.group_ids.len());
    let sql = format!(
        "SELECT l.src_note_id, l.dst_note_id, MAX(l.weight) FROM note_links l \
         JOIN notes n ON n.id = l.dst_note_id \
         WHERE l.src_note_id IN ({}) AND n.deleted_at IS NULL AND {acl} \
         GROUP BY l.src_note_id, l.dst_note_id \
         ORDER BY MAX(l.weight) DESC, l.src_note_id, l.dst_note_id LIMIT 40",
        placeholders(note_ids.len())
    );
    let mut params: Vec<SqlValue> = note_ids
        .iter()
        .map(|id| SqlValue::String(id.clone()))
        .collect();
    params.extend(acl_params(ctx));
    let rows = sql_query(&sql, &params).map_err(|e| NotesError::internal("relations read", e))?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            Some((
                r.first().and_then(|v| v.as_str())?.to_string(),
                r.get(1).and_then(|v| v.as_str())?.to_string(),
                r.get(2).and_then(value_f64).unwrap_or(0.0),
            ))
        })
        .collect())
}

/// Accessible notes connected to an entity within one hop: direct mentions
/// plus notes linked to a mentioning note (right-rail narrowing).
pub fn notes_connected_to_entity(ctx: &UserCtx, entity_id: &str) -> Result<Vec<String>, NotesError> {
    let direct = notes_mentioning_entities(ctx, &[entity_id.to_string()])?;
    let mut out: Vec<String> = direct.iter().map(|(id, _, _)| id.clone()).collect();
    let linked = notes_linked_to(ctx, &out)?;
    for (_, id, _) in linked {
        if !out.iter().any(|x| x == &id) {
            out.push(id);
        }
    }
    Ok(out)
}

// =============================================================================
// Granular shares (mockup n03). The modal owns ALL note_shares rows of a note;
// reads are owner-gated in the UI layer, writes re-check ownership in SQL.
// =============================================================================

/// One share row of a note.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareEntry {
    /// "user" | "group" | "org".
    pub subject_type: String,
    pub subject_id: String,
    /// "read" | "write".
    pub access: String,
}

/// All share rows of a note (readable by anyone who can read the note; the
/// modal itself opens only for the owner). Rows whose subject no longer
/// resolves in the directory (deactivated/removed user, deleted group) are
/// skipped: seeding the modal draft with them would make the whole save fail
/// validation later.
pub fn note_shares_list(ctx: &UserCtx, note_id: &str) -> Result<Vec<ShareEntry>, NotesError> {
    if get_note(ctx, note_id)?.is_none() {
        return Err(NotesError::NotFound);
    }
    let rows = sql_query(
        "SELECT subject_type, subject_id, access FROM note_shares \
         WHERE note_id = ? AND revoked = 0 ORDER BY subject_type, subject_id",
        &[SqlValue::String(note_id.to_string())],
    )
    .map_err(|e| NotesError::internal("shares read", e))?;
    let entries: Vec<ShareEntry> = rows
        .iter()
        .filter_map(|r| {
            Some(ShareEntry {
                subject_type: r.first().and_then(|v| v.as_str())?.to_string(),
                subject_id: r.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                access: r.get(2).and_then(|v| v.as_str()).unwrap_or("read").to_string(),
            })
        })
        .collect();
    let (users, groups) = directory_id_sets()?;
    let (kept, skipped) = partition_stale_shares(entries, &users, &groups);
    for subject in &skipped {
        log::info(&format!(
            "notes: pomijam nieaktualne udostępnienie notatki {note_id} - podmiot {subject} nie istnieje w katalogu"
        ));
    }
    Ok(kept)
}

/// Current directory id sets: ACTIVE users only + all visible groups. The
/// host already filters inactive accounts out of `directory_users`, but the
/// SDK exposes `is_active`, so this filters again rather than trusting that
/// behavior to never change.
fn directory_id_sets() -> Result<(Vec<String>, Vec<String>), NotesError> {
    let users: Vec<String> = directory_users()
        .map_err(|e| NotesError::internal("user directory", e))?
        .into_iter()
        .filter(|u| u.is_active)
        .map(|u| u.id)
        .collect();
    let groups: Vec<String> = tentaflow_addon_sdk::directory_groups()
        .map_err(|e| NotesError::internal("group directory", e))?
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
                    return Err(
                        NotesError::ShareUser,
                    );
                }
            }
            "group" => {
                if !group_ids.iter().any(|g| g == &e.subject_id) {
                    return Err(NotesError::ShareGroup);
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
pub fn share_upsert_stmt(
    note_id: &str,
    subject_type: &str,
    subject_id: &str,
    access: &str,
    revoked: bool,
    actor: &str,
    stamp: &Stamp,
) -> (String, Vec<SqlValue>) {
    let text = |s: &str| SqlValue::String(s.to_string());
    let wins = "(share_ms < excluded.share_ms OR \
                (share_ms = excluded.share_ms AND share_by < excluded.share_by))";
    let set = |col: &str| format!("{col} = CASE WHEN {wins} THEN excluded.{col} ELSE {col} END");
    (
        format!(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, \
             created_at, revoked, share_ms, share_by) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT (note_id, subject_type, subject_id) DO UPDATE SET {}",
            ["access", "revoked", "created_by", "created_at", "share_by", "share_ms"]
                .map(set)
                .join(", ")
        ),
        vec![
            text(note_id),
            text(subject_type),
            text(subject_id),
            text(access),
            text(actor),
            SqlValue::I64(stamp.ms / 1000),
            SqlValue::I64(revoked as i64),
            SqlValue::I64(stamp.ms),
            text(&stamp.node),
        ],
    )
}

/// Statements taking the shares in force of `note_id` from `current` to
/// `wanted`: a removed row is revoked (stamped tombstone), a new or changed
/// row upserted; unchanged rows are not touched. Pure - tested on SQLite.
pub fn share_diff_stmts(
    note_id: &str,
    current: &[ShareEntry],
    wanted: &[ShareEntry],
    actor: &str,
    stamp: &Stamp,
) -> Vec<(String, Vec<SqlValue>)> {
    let key = |e: &ShareEntry| (e.subject_type.clone(), e.subject_id.clone());
    let mut stmts = Vec::new();
    for c in current {
        if !wanted.iter().any(|w| key(w) == key(c)) {
            stmts.push(share_upsert_stmt(
                note_id,
                &c.subject_type,
                &c.subject_id,
                &c.access,
                true,
                actor,
                stamp,
            ));
        }
    }
    for w in wanted {
        if !current.iter().any(|c| key(c) == key(w) && c.access == w.access) {
            stmts.push(share_upsert_stmt(
                note_id,
                &w.subject_type,
                &w.subject_id,
                &w.access,
                false,
                actor,
                stamp,
            ));
        }
    }
    stmts
}

/// Replaces ALL shares of a note with the validated draft - owner only,
/// checked before the write, which then names every row by key.
pub fn replace_all_shares(
    ctx: &UserCtx,
    note_id: &str,
    entries: &[ShareEntry],
) -> Result<(), NotesError> {
    let t = write_target(ctx, note_id)?;
    if t.trashed {
        return Err(NotesError::NotFound);
    }
    if !t.is_owner {
        return Err(NotesError::OwnerShare);
    }

    // The directory is fetched HERE, right before the transaction - never
    // from the draft: a modal left open across a user deactivation or group
    // deletion must fail validation wholesale, not persist stale subjects.
    let (users, groups) = directory_id_sets()?;
    validate_share_entries(entries, &users, &groups, &t.owner_user_id)?;

    // Revoked rows count for the stamp: a new write must pass them too.
    let rows = sql_query(
        "SELECT subject_type, subject_id, access, revoked, share_ms FROM note_shares \
         WHERE note_id = ?",
        &[SqlValue::String(note_id.to_string())],
    )
    .map_err(|e| NotesError::internal("shares read", e))?;
    let latest = rows
        .iter()
        .filter_map(|r| r.get(4).and_then(|v| v.as_i64()))
        .max()
        .unwrap_or(0);
    let current: Vec<ShareEntry> = rows
        .iter()
        .filter(|r| r.get(3).and_then(|v| v.as_i64()) == Some(0))
        .filter_map(|r| {
            Some(ShareEntry {
                subject_type: r.first()?.as_str()?.to_string(),
                subject_id: r.get(1)?.as_str().unwrap_or("").to_string(),
                access: r.get(2)?.as_str().unwrap_or("read").to_string(),
            })
        })
        .collect();
    let stamp = next_stamp(now_unix_ms() as i64, &[latest])?;
    let stmts = share_diff_stmts(note_id, &current, entries, &ctx.user_id, &stamp);
    if stmts.is_empty() {
        return Ok(());
    }
    run_transaction(&stmts).map_err(|e| NotesError::internal("shares write", e))?;
    // Who may read this note decides who sees it in the related lists of its
    // neighbours, and who sees the note's own links panel at all.
    let mut touched = crate::links::neighbours(note_id);
    touched.push(note_id.to_string());
    crate::links::bump(&touched);
    Ok(())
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
    fn escape_like_escapes_metacharacters() {
        assert_eq!(escape_like("100%_a\\b"), "100\\%\\_a\\\\b");
        assert_eq!(escape_like("zwykły tekst"), "zwykły tekst");
    }

    #[test]
    fn note_preview_cuts_on_char_boundary_and_collapses_whitespace() {
        assert_eq!(note_preview("a  b\n\nc", 100), "a b c");
        let cut = note_preview("żółćżółćżółć", 5);
        assert_eq!(cut, "żółćż…");
        assert_eq!(note_preview(" ab ", 2), "ab");
        assert_eq!(note_preview("ab cd", 2), "ab…");
        assert_eq!(note_preview("ab cd", 4), "ab c…");
        assert_eq!(note_preview_of_prefix("ab \n\n ", 10, true), "ab…");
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
            "u1",
        )
        .is_ok());
        // Unknown user / group is rejected up front.
        assert!(validate_share_entries(&[entry("user", "ghost", "read")], &users, &groups, "u1").is_err());
        assert!(validate_share_entries(&[entry("group", "g9", "read")], &users, &groups, "u1").is_err());
        // Owner never appears on their own list.
        assert!(validate_share_entries(&[entry("user", "u1", "read")], &users, &groups, "u1").is_err());
        // Org must be read-only and subject-less.
        assert!(validate_share_entries(&[entry("org", "", "write")], &users, &groups, "u1").is_err());
        assert!(validate_share_entries(&[entry("org", "x", "read")], &users, &groups, "u1").is_err());
        // Unknown access / subject type.
        assert!(validate_share_entries(&[entry("user", "u2", "admin")], &users, &groups, "u1").is_err());
        assert!(validate_share_entries(&[entry("robot", "r1", "read")], &users, &groups, "u1").is_err());
        // Duplicate subject collapses on the PK - rejected explicitly.
        assert!(validate_share_entries(
            &[entry("user", "u2", "read"), entry("user", "u2", "write")],
            &users,
            &groups,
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
    fn search_meta_sql_paths_apply_read_acl_and_scope() {
        let c = ctx(&["g1"]);
        // The shared column set already carries the widest-scope CASE; the
        // accessible-set query gates on acl_read + liveness.
        assert!(SEARCH_META_COLUMNS.contains("ELSE 'private' END"));
        let (scope_sql, _) = scope_clause("mine", &c);
        assert!(scope_sql.contains("owner_user_id"));
    }

    #[test]
    fn related_list_guards_target_note_with_read_acl() {
        let c = ctx(&["g1", "g2"]);
        let list = related_list(&c, "n");
        // The ACL predicate applies to the TARGET note of the link.
        assert!(list.sql.contains("JOIN notes n ON n.id = l.dst_note_id"));
        assert!(list.sql.contains("n.deleted_at IS NULL"));
        assert!(list.sql.contains("n.owner_user_id = ?"));
        assert_eq!(list.sql.matches('?').count(), list.params.len());
    }

    #[test]
    fn note_entities_list_guards_note_with_read_acl_and_keeps_names_separate() {
        let c = ctx(&["g1"]);
        let list = note_entities_list(&c, "n");
        assert!(list.sql.contains("COALESCE(e.canonical_id, e.id)"));
        // Local and canonical names come back separately - the canonical name
        // is disclosed only behind its visibility flag (no COALESCE leak).
        assert!(list.sql.contains("e.name, c.name"));
        assert!(!list.sql.contains("COALESCE(c.name"));
        assert!(list.sql.contains("ne.entity_id = c.id"));
        assert!(list.sql.contains("n.deleted_at IS NULL"));
        assert_eq!(list.sql.matches('?').count(), list.params.len());
    }

    #[test]
    fn link_reason_tokens_roundtrip_and_reject_garbage() {
        let token = entity_reason_token("ent_00ff", 3);
        assert_eq!(token, "entity:ent_00ff:3");
        assert_eq!(
            parse_link_reason(&token),
            Some(LinkReason::Entity {
                entity_id: "ent_00ff".into(),
                shared: 3
            })
        );
        assert_eq!(parse_link_reason("similar"), Some(LinkReason::Similar));
        assert_eq!(parse_link_reason("manual"), Some(LinkReason::Manual));
        // Legacy / malformed values never resolve to a label with a name.
        assert_eq!(parse_link_reason("wspólna encja: Tajna Sp. z o.o."), None);
        assert_eq!(parse_link_reason("entity:"), None);
        assert_eq!(parse_link_reason("entity::1"), None);
        assert_eq!(parse_link_reason("entity:ent_x:abc"), None);
        assert_eq!(parse_link_reason(""), None);
    }

    #[test]
    fn entity_link_label_never_uses_invisible_canonical_name() {
        // Codex scenario: the reader can open notes A and B, linked by an
        // entity whose CANONICAL name comes from a private note C. The row
        // persists only the id; at read time the name resolver returns:
        //   * None (nothing visible)          -> generic label, no name,
        //   * the reader-visible ALIAS name   -> alias label,
        //   * the canonical name ONLY when the canonical row itself is
        //     reachable through the reader's notes.
        let reason = parse_link_reason(&entity_reason_token("ent_c", 1)).unwrap();
        assert_eq!(link_reason_label(&reason, None), "wspólna encja");
        assert_eq!(
            link_reason_label(&reason, Some("Nexadata (alias)")),
            "wspólna encja: Nexadata (alias)"
        );
        let many = parse_link_reason(&entity_reason_token("ent_c", 3)).unwrap();
        assert_eq!(link_reason_label(&many, None), "wspólne encje");
        assert_eq!(
            link_reason_label(&many, Some("Nexadata")),
            "wspólne encje: Nexadata +2"
        );
        assert_eq!(
            link_reason_label(&LinkReason::Similar, None),
            "podobieństwo semantyczne"
        );
        assert_eq!(
            link_reason_label(&LinkReason::Manual, None),
            "powiązanie ręczne"
        );
    }

    #[test]
    fn visible_entity_name_sql_prefers_canonical_and_is_acl_guarded() {
        let c = ctx(&["g1"]);
        let sql = visible_entity_name_sql(c.group_ids.len(), "?");
        // Canonical row first, then its aliases, only through readable live
        // notes.
        assert!(sql.starts_with("SELECT COALESCE((SELECT e.name"));
        assert!(sql.find("e.id = ?").unwrap() < sql.find("e.canonical_id = ?").unwrap());
        assert_eq!(sql.matches("n.deleted_at IS NULL").count(), 2);
        // Placeholders: id, acl params, id, acl params (textual order).
        assert_eq!(sql.matches('?').count(), 2 * (1 + acl_params(&c).len()));
    }

    #[test]
    fn card_entities_sql_guards_canonical_disclosure_per_reader() {
        let c = ctx(&["g1"]);
        let sql = card_entities_sql(3, c.group_ids.len());
        // Local and canonical names are selected SEPARATELY - no blind
        // COALESCE(c.name, e.name) that would leak a private canonical name.
        assert!(sql.contains("e.name, c.name"));
        assert!(!sql.contains("COALESCE(c.name"));
        // The visibility flag reuses the direct-mention rule, correlated on
        // the canonical row (not resolved through the alias).
        assert!(sql.contains("ne.entity_id = c.id"));
        assert!(sql.contains("CASE WHEN c.id IS NOT NULL AND EXISTS"));
        assert!(sql.contains("n.deleted_at IS NULL"));
        // Placeholders: 3 note ids + the ACL params of the EXISTS clause.
        assert_eq!(sql.matches('?').count(), 3 + acl_params(&c).len());
    }

    #[test]
    fn card_entity_name_hides_invisible_canonical() {
        // Alias merged into a canonical that lives only in a private note of
        // another user: the chip must show the alias name, never canonical.
        assert_eq!(
            pick_card_entity_name("Nexadata sp. z o.o.", Some("Nexadata"), false),
            "Nexadata sp. z o.o."
        );
        // Reader can see the canonical through a readable note → canonical.
        assert_eq!(
            pick_card_entity_name("Nexadata sp. z o.o.", Some("Nexadata"), true),
            "Nexadata"
        );
        // Unmerged entity → local name regardless of the flag.
        assert_eq!(pick_card_entity_name("RODO", None, true), "RODO");
    }

    #[test]
    fn entity_visibility_sql_requires_direct_mention_through_readable_note() {
        let c = ctx(&["g1"]);
        let sql = entity_visibility_sql(c.group_ids.len());
        // Direct semantics: the entity row itself must be attached, resolution
        // through an alias must not open visibility.
        assert!(sql.contains("ne.entity_id = ?"));
        assert!(!sql.contains("canonical_id"));
        assert!(sql.contains("n.deleted_at IS NULL"));
        assert!(sql.contains("n.owner_user_id = ?"));
        assert_eq!(sql.matches('?').count(), 1 + acl_params(&c).len());
    }

    #[test]
    fn graph_notes_sql_buckets_and_placeholders_match_params() {
        let c = ctx(&["g1", "g2"]);
        let sql = graph_notes_sql(c.group_ids.len());
        // mine (owner) wins over any share; direct user share over group; org last.
        assert!(sql.contains("THEN 'mine'"));
        assert!(sql.contains("THEN 'shared'"));
        assert!(sql.contains("THEN 'group'"));
        assert!(sql.contains("ELSE 'org'"));
        assert!(sql.contains("n.deleted_at IS NULL"));
        // Placeholders: mine, shared, 2 group ids, then the ACL params.
        assert_eq!(sql.matches('?').count(), 2 + 2 + acl_params(&c).len());

        let no_groups = graph_notes_sql(0);
        assert!(!no_groups.contains("THEN 'group'"));
        assert_eq!(no_groups.matches('?').count(), 2 + acl_params(&ctx(&[])).len());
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

    // Binds a SqlValue param onto a rusqlite statement (only the variants the
    // card-entities query uses: text ids and integer counts).
    fn bind(v: &SqlValue) -> rusqlite::types::Value {
        match v {
            SqlValue::String(s) => rusqlite::types::Value::Text(s.clone()),
            SqlValue::I64(i) => rusqlite::types::Value::Integer(*i),
            SqlValue::Null => rusqlite::types::Value::Null,
            other => panic!("unexpected SqlValue in card-entities params: {other:?}"),
        }
    }

    // Minimal seed reproducing the live notes-427b306a data: three notes owned
    // by the reader, each with several entity mentions (none merged).
    fn seed_card_entities_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (id TEXT PRIMARY KEY, owner_user_id TEXT, deleted_at INTEGER);
             CREATE TABLE note_shares (note_id TEXT, subject_type TEXT, subject_id TEXT, access TEXT, revoked INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE entities (id TEXT PRIMARY KEY, name TEXT, entity_type TEXT, canonical_id TEXT);
             CREATE TABLE note_entities (note_id TEXT, entity_id TEXT, count INTEGER);
             INSERT INTO notes VALUES ('n2','u1',NULL),('n6','u1',NULL),('n7','u1',NULL);
             INSERT INTO entities VALUES
               ('e_firma','Firma Sp. z o.o.','company',NULL),
               ('e_marta','Marta Wiśniewska','person',NULL),
               ('e_euvic','Euvic','company',NULL),
               ('e_rnd','zespół R&D','project',NULL);
             INSERT INTO note_entities VALUES
               ('n2','e_firma',1),('n2','e_marta',1),
               ('n6','e_euvic',1),('n6','e_rnd',1),('n6','e_marta',1),
               ('n7','e_firma',1),('n7','e_euvic',1);",
        )
        .unwrap();
        conn
    }

    // Executes card_entities_sql with the given bound params and returns the set
    // of note ids that came back with at least one entity row.
    fn notes_with_entities(
        conn: &rusqlite::Connection,
        sql: &str,
        params: &[SqlValue],
    ) -> std::collections::BTreeSet<String> {
        let bound: Vec<rusqlite::types::Value> = params.iter().map(bind).collect();
        let mut stmt = conn.prepare(sql).unwrap();
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bound.iter()), |r| {
                r.get::<_, String>(0)
            })
            .unwrap();
        rows.map(|r| r.unwrap()).collect()
    }

    // Regression for the empty search right-rail: card_entities_sql puts the
    // visibility EXISTS (with its ACL placeholders) in the SELECT list, so those
    // '?' come BEFORE the WHERE `IN (...)` ids. Binding the note ids first shifts
    // them into the ACL owner/user slots and only ONE note survives the IN list
    // - leaving `graph_mentions`/`attach_card_entities` (hence the rail) empty.
    #[test]
    fn card_entities_returns_all_notes_only_with_correct_bind_order() {
        let c = ctx(&[]);
        let conn = seed_card_entities_db();
        let ids = vec!["n2".to_string(), "n6".to_string(), "n7".to_string()];
        let sql = card_entities_sql(ids.len(), c.group_ids.len());

        // Correct order (the fix): acl_params first, then the note ids.
        let good = card_entities_params(&c, &ids);
        let seen = notes_with_entities(&conn, &sql, &good);
        assert_eq!(
            seen,
            ["n2", "n6", "n7"].iter().map(|s| s.to_string()).collect(),
            "every result note must contribute its entities to the rail"
        );

        // The old (buggy) order - note ids first, then acl_params - collapses to
        // a single matching note, which is exactly the empty-rail symptom.
        let mut bad: Vec<SqlValue> = ids.iter().map(|i| SqlValue::String(i.clone())).collect();
        bad.extend(acl_params(&c));
        let seen_bad = notes_with_entities(&conn, &sql, &bad);
        assert!(
            seen_bad.len() < 3,
            "the pre-fix bind order must NOT return all notes (proves the regression)"
        );
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;
    use crate::testdb;

    /// The context panel reads its lists in one statement: each list reads
    /// the same there as alone (order and bind parameters stay aligned), and
    /// the disclosure checks moved into SQL still hide what the reader
    /// cannot open: a canonical name from a private note, a suggestion or a
    /// merge naming an entity seen only there, a related note behind the ACL.
    #[test]
    fn panel_lists_read_alike_together_and_hide_the_unreadable() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "Plan", "");
        testdb::insert_note(&conn, "g", "u2", "Grupowa", "");
        testdb::insert_note(&conn, "p", "u3", "Prywatna", "");
        let now = now_unix();
        conn.execute_batch(&format!(
            "INSERT INTO note_shares (note_id, subject_type, subject_id, access, created_by, created_at)
               VALUES ('g', 'group', 'g1', 'read', 'u2', 1);
             INSERT INTO entities (id, org_scope, name, entity_type, canonical_id) VALUES
               ('e_vis', 'o', 'Vis', 'org', NULL), ('e_g', 'o', 'Gr', 'org', NULL),
               ('e_can', 'o', 'Tajna', 'org', NULL), ('e_alias', 'o', 'Alias', 'org', 'e_can'),
               ('e_priv', 'o', 'Ukryta', 'org', NULL);
             INSERT INTO note_entities (note_id, entity_id, count) VALUES
               ('n', 'e_vis', 5), ('n', 'e_alias', 3), ('g', 'e_g', 1),
               ('p', 'e_can', 1), ('p', 'e_priv', 1);
             INSERT INTO note_links (src_note_id, dst_note_id, kind, weight, reason, created_at) VALUES
               ('n', 'g', 'entity', 0.9, 'entity:e_vis:2', 1),
               ('n', 'p', 'similar', 0.95, 'similar', 1);
             INSERT INTO merge_suggestions (id, entity_a, entity_b, similarity, created_at) VALUES
               ('s_hidden', 'e_priv', 'e_vis', 0.9, 1), ('s_seen', 'e_g', 'e_vis', 0.85, 1);
             INSERT INTO entity_merge_log (id, from_entity_id, into_entity_id, merged_at) VALUES
               ('m_hidden', 'e_priv', 'e_vis', {now}), ('m_seen', 'e_g', 'e_vis', {now});
             INSERT INTO note_link_versions (note_id, version) VALUES ('n', 3);
             INSERT INTO analysis_queue (note_id, enqueued_at, attempts) VALUES ('n', 1, 2);"
        ))
        .unwrap();
        let me = UserCtx {
            user_id: "u1".into(),
            display_name: "u1".into(),
            group_ids: vec!["g1".into(), "g2".into()],
        };
        let ids = vec!["e_can".to_string(), "e_vis".to_string()];
        let lists = vec![
            crate::links::version_list("n"),
            crate::analysis::queue_list("n"),
            related_list(&me, "n"),
            note_entities_list(&me, "n"),
            crate::folders::tree_list("u1"),
            visible_names_list(&me, &ids),
            crate::analysis::suggestions_list(&me, &ids),
            crate::analysis::recent_merges_list(&me, &ids),
        ];
        let together = split_lists(&lists, testdb::rows(&conn, &lists_stmt(&lists)));
        let alone: Vec<Vec<SqlRow>> = lists.iter().map(|l| testdb::list_rows(&conn, l)).collect();
        assert_eq!(together, alone);

        let text = |rows: &[SqlRow], col: usize| -> Vec<String> {
            rows.iter()
                .map(|r| r[col].as_str().unwrap_or("-").to_string())
                .collect()
        };
        assert_eq!(together[0][0][0].as_i64(), Some(3));
        assert_eq!(together[1][0][0].as_i64(), Some(2));
        assert_eq!(text(&together[2], 0), vec!["g"]);
        let entities = note_entities_from_rows(&together[3]);
        let names: Vec<(&str, &str)> =
            entities.iter().map(|e| (e.id.as_str(), e.name.as_str())).collect();
        assert_eq!(names, vec![("e_vis", "Vis"), ("e_can", "Alias")]);
        assert!(together[4].is_empty());
        assert_eq!(text(&together[5], 1), vec!["Alias", "Vis"]);
        assert_eq!(text(&together[6], 0), vec!["s_seen"]);
        assert_eq!(text(&together[7], 0), vec!["m_seen"]);
    }

    fn ctx(user: &str) -> UserCtx {
        UserCtx {
            user_id: user.into(),
            display_name: user.into(),
            group_ids: vec![],
        }
    }

    fn target(conn: &rusqlite::Connection, user: &str, id: &str) -> WriteTarget {
        parse_write_target(&testdb::rows(conn, &write_target_stmt(&ctx(user), id))[0])
    }

    fn fields(conn: &rusqlite::Connection, id: &str) -> (String, String, i64, i64, String, i64) {
        conn.query_row(
            "SELECT title, content, title_ms, content_ms, origin, updated_at FROM notes WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .unwrap()
    }

    fn st(ms: i64, node: &str) -> Stamp {
        Stamp {
            ms,
            node: node.into(),
        }
    }

    /// Rule R3: two saves of different nodes reach every replica in either
    /// order and every replica ends with the newer value per field; the
    /// losing write still matches its row.
    #[test]
    fn lww_writes_converge_in_any_order() {
        // Title of B is newer, content of A is newer: each wins its field.
        let a = vec![
            lww_update_stmt("n", &[Field::Title("Tytuł A")], None, &st(2_000, "a"), 3),
            lww_update_stmt("n", &[Field::Content("Treść A")], Some("dictated"), &st(3_000, "a"), 3),
        ];
        let b = vec![
            lww_update_stmt("n", &[Field::Title("Tytuł B")], None, &st(2_500, "b"), 2),
            lww_update_stmt("n", &[Field::Content("Treść B")], None, &st(1_500, "b"), 2),
        ];
        let mut results = Vec::new();
        for order in [[&a, &b], [&b, &a]] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n", "u1", "Start", "start");
            conn.execute("UPDATE notes SET title_ms = 1000, content_ms = 1000", []).unwrap();
            for stmts in order {
                for stmt in stmts {
                    assert_eq!(testdb::exec(&conn, stmt), 1, "a losing write still matches its row");
                }
            }
            results.push(fields(&conn, "n"));
        }
        assert_eq!(results[0], results[1]);
        assert_eq!(
            results[0],
            ("Tytuł B".into(), "Treść A".into(), 2_500, 3_000, "dictated".into(), 3)
        );
        // A write older than every field changes nothing, updated_at included.
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "Start", "start");
        conn.execute("UPDATE notes SET title_ms = 9000, content_ms = 9000, updated_at = 9", []).unwrap();
        testdb::exec(
            &conn,
            &lww_update_stmt("n", &[Field::Title("x"), Field::Content("y")], Some("dictated"), &st(10, "z"), 99),
        );
        assert_eq!(fields(&conn, "n"), ("Start".into(), "start".into(), 9000, 9000, "typed".into(), 9));
    }

    /// Two nodes writing the same field in the same millisecond (both picked
    /// "stored + 1") converge on the higher node id, in either order, for
    /// every kind of field.
    #[test]
    fn same_millisecond_writes_break_the_tie_by_node() {
        let writes = |node: &str, v: &'static str, on: bool, folder: &'static str| {
            vec![
                lww_update_stmt(
                    "n",
                    &[Field::Content(v), Field::Props(v), Field::Pinned(on), Field::Folder(Some(folder))],
                    None,
                    &st(1_001, node),
                    1,
                ),
            ]
        };
        let a = writes("node-a", "A", true, "fa");
        let b = writes("node-b", "B", false, "fb");
        let mut ends = Vec::new();
        for order in [[&a, &b], [&b, &a]] {
            let conn = testdb::migrated();
            testdb::insert_note(&conn, "n", "u1", "T", "start");
            conn.execute("UPDATE notes SET content_ms = 1000, props_ms = 1000, pinned_ms = 1000, folder_ms = 1000", []).unwrap();
            for stmts in order {
                testdb::exec_all(&conn, stmts);
            }
            ends.push(testdb::strings(
                &conn,
                "SELECT content || '|' || props_json || '|' || pinned || '|' || folder_id || '|' || content_by FROM notes",
            ));
        }
        assert_eq!(ends[0], ends[1]);
        assert_eq!(ends[0], vec!["B|B|0|fb|node-b"]);
    }

    /// A save that lost to a write committed between its read and its own
    /// commit is reported as a conflict; one that won is not.
    #[test]
    fn lost_writes_are_detected_on_read_back() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "T", "x");
        let ours = st(5_000, "a");
        testdb::exec(&conn, &lww_update_stmt("n", &[Field::Content("nasza")], None, &ours, 5));
        let (sql, params) = stored_stmt("n");
        let stored = parse_stored(&testdb::rows(&conn, &(sql.to_string(), params.clone()))[0]);
        assert_eq!(lost_write(false, true, &stored, &ours), None);
        testdb::exec(&conn, &lww_update_stmt("n", &[Field::Content("ich")], None, &st(5_000, "b"), 5));
        let stored = parse_stored(&testdb::rows(&conn, &(sql.to_string(), params))[0]);
        assert_eq!(
            lost_write(false, true, &stored, &ours),
            Some(SaveConflict {
                field: "content",
                current_ms: 5_000,
                current_value: "ich".into()
            })
        );
    }

    #[test]
    fn stored_text_drops_snippet_markers_and_sizes_are_capped() {
        assert_eq!(clean_text("a\u{2}b\u{3}c"), "abc");
        assert!(check_size(Some(&"x".repeat(MAX_TITLE_CHARS)), Some(&"y".repeat(MAX_CONTENT_BYTES))).is_ok());
        assert!(check_size(Some(&"x".repeat(MAX_TITLE_CHARS + 1)), None).is_err());
        assert!(check_size(None, Some(&"y".repeat(MAX_CONTENT_BYTES + 1))).is_err());
    }

    #[test]
    fn stamps_pass_the_stored_one_under_a_lagging_clock() {
        assert_eq!(stamp_after(5_000, 1_000), 5_000);
        assert_eq!(stamp_after(5_000, 7_000), 7_001);
        assert_eq!(stamp_after(0, i64::MAX), i64::MAX);
    }

    /// A save started from an older version of a field another user saved
    /// since then is a conflict; forced or unchanged it is not.
    #[test]
    fn stale_saves_are_conflicts() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "Tytuł", "nowa treść");
        conn.execute("UPDATE notes SET title_ms = 1000, content_ms = 5000", []).unwrap();
        let t = target(&conn, "u1", "n");
        let edit = NoteEdit {
            content: Some("moja wersja".into()),
            seen_content_ms: Some(4000),
            ..NoteEdit::default()
        };
        assert_eq!(
            find_conflict(&t, &edit),
            Some(SaveConflict {
                field: "content",
                current_ms: 5000,
                current_value: "nowa treść".into()
            })
        );
        assert_eq!(find_conflict(&t, &NoteEdit { force: true, ..edit.clone() }), None);
        assert_eq!(
            find_conflict(&t, &NoteEdit { seen_content_ms: Some(5000), ..edit.clone() }),
            None
        );
        assert_eq!(
            find_conflict(&t, &NoteEdit { content: Some("nowa treść".into()), ..edit }),
            None
        );
    }

    /// A save writes the stamped fields and - while other notes still link
    /// to the old title - an alias, in one transaction.
    #[test]
    fn save_writes_fields_and_keeps_linked_old_titles() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "Plan", "stare #a");
        let t = target(&conn, "u1", "n");
        assert!(t.is_owner && t.can_write && t.can_read && !t.trashed && !t.purged);
        let edit = NoteEdit {
            title: Some("Plan 2027".into()),
            content: Some("nowe #b [[Cel]]".into()),
            ..NoteEdit::default()
        };
        testdb::exec_all(&conn, &save_stmts(&t, &edit, &st(50_000, "a"), true));
        let (title, content, title_ms, content_ms, ..) = fields(&conn, "n");
        assert_eq!((title.as_str(), content.as_str()), ("Plan 2027", "nowe #b [[Cel]]"));
        assert_eq!((title_ms, content_ms), (50_000, 50_000));
        assert_eq!(testdb::strings(&conn, "SELECT title_norm FROM note_title_aliases"), vec!["plan"]);
        // Nothing changed: no statement at all.
        let t = target(&conn, "u1", "n");
        assert!(save_stmts(&t, &NoteEdit { title: Some("Plan 2027".into()), ..NoteEdit::default() }, &st(60_000, "a"), true).is_empty());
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
        let current = vec![e("user", "u2", "read"), e("user", "u3", "read"), e("org", "", "read")];
        let wanted = vec![e("user", "u2", "read"), e("user", "u3", "write"), e("group", "g1", "read")];
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "n", "u1", "T", "x");
        testdb::exec_all(&conn, &share_diff_stmts("n", &[], &current, "u1", &st(1_000, "a")));
        let stmts = share_diff_stmts("n", &current, &wanted, "u1", &st(2_000, "a"));
        assert_eq!(stmts.len(), 3, "revoke org, change u3, grant g1");
        for s in &stmts {
            assert!(s.0.starts_with("INSERT INTO note_shares"), "never an UPDATE: {}", s.0);
            assert_eq!(testdb::exec(&conn, s), 1);
        }
        assert_eq!(
            testdb::strings(
                &conn,
                "SELECT subject_type || ':' || subject_id || ':' || access || ':' || revoked FROM note_shares ORDER BY 1"
            ),
            vec!["group:g1:read:0", "org::read:1", "user:u2:read:0", "user:u3:write:0"]
        );
        // The revoke tells the fan-out who lost the note.
        assert_eq!(
            testdb::strings(&conn, "SELECT subject_type || ':' || subject_id FROM note_feed_removals"),
            vec!["org:"]
        );
        // The org tombstone grants nothing: u9 cannot read the note.
        let t = target(&conn, "u9", "n");
        assert!(!t.can_read);
        assert!(share_diff_stmts("n", &wanted, &wanted, "u1", &st(3_000, "a")).is_empty());
    }

    fn share_rows(conn: &rusqlite::Connection) -> Vec<String> {
        testdb::strings(
            conn,
            "SELECT note_id || ':' || subject_type || ':' || subject_id || ':' || access || ':' || revoked \
             || ':' || created_by || ':' || created_at || ':' || share_ms || ':' || share_by FROM note_shares ORDER BY 1",
        )
    }

    /// A share change made on one node and a revoke (or a purge of the note)
    /// on another: every statement matches its row in both orders and both
    /// nodes end with identical share rows.
    #[test]
    fn share_change_converges_with_revoke_and_purge() {
        let grant = share_upsert_stmt("n", "user", "u2", "read", false, "u1", &st(1_000, "a"));
        let change = share_upsert_stmt("n", "user", "u2", "write", false, "u1", &st(2_000, "a"));
        let revoke = share_upsert_stmt("n", "user", "u2", "read", true, "u1", &st(2_000, "b"));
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
        assert_eq!(ends[0], vec!["n:user:u2:read:1:u1:2:2000:b"], "node b wins the tie");

        let trash = crate::trash::trash_stmts("n", 5, &st(5_000, "a"));
        let purge = crate::trash::purge_stmts("n", 5, 9);
        let late = share_upsert_stmt("n", "user", "u2", "write", false, "u1", &st(6_000, "b"));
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
                assert_eq!(testdb::exec(&conn, &late), 1, "no ordering gap after the purge");
            }
            ends.push(share_rows(&conn));
        }
        assert_eq!(ends[0], ends[1]);
        assert!(ends[0].is_empty(), "a purged note keeps no share");
    }

    #[test]
    fn new_notes_carry_explicit_tags_and_stamps() {
        let conn = testdb::migrated();
        let n = NewNote {
            title: "T".into(),
            content: "x".into(),
            folder_id: Some("f".into()),
            tags: normalize_tags(&["Praca".into(), "praca".into(), "  ".into(), "dom".into()]),
            origin: String::new(),
        };
        testdb::exec(&conn, &insert_note_stmt("n", "o", "u1", &n, &n.tags, &st(7_500, "a")));
        let (props, ms, by, origin, folder): (String, i64, String, String, String) = conn
            .query_row("SELECT props_json, props_ms, folder_by, origin, folder_id FROM notes", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap();
        assert_eq!(props, r#"{"tags":["dom","praca"]}"#);
        assert_eq!((ms, by.as_str(), origin.as_str(), folder.as_str()), (7_500, "a", "typed", "f"));
        assert_eq!(props_with_tags_of(r#"{"tags":["a"],"x":1}"#, &[]), r#"{"x":1}"#);
    }
}
