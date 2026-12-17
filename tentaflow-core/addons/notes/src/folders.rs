// =============================================================================
// File: addons/notes/src/folders.rs
// Purpose: per-owner folder tree of the Notes workspace. Only the owner's
//          notes sit in a folder and only the owner changes the tree. Every
//          write names its row by key after the access check (a replica
//          never matches zero rows on a predicate) and is last-writer-wins
//          per name, place (parent with position) and trash state, stamped
//          (ms, node) like note fields; sibling order is a fractional text
//          key, so a move touches one row. Deleting a folder
//          trashes the subtree with its notes (restorable), as a job.
// Example: let id = folders::create(&ctx, None, "Projekty")?;
//          folders::move_note(&ctx, &note_id, Some(&id))?;
// =============================================================================

use crate::errors::NotesError;
use std::collections::{BTreeMap, HashMap};

use tentaflow_addon_sdk::ui_v1::{
    self as ui, state_path, CollectionDelta, PatchOp, PatchOpKind, StatePatch, UiPayload,
    Value as CborValue,
};
use tentaflow_addon_sdk::{log, sql_query, sql_query_one, SqlRow, SqlValue};

use crate::db::{
    lww_stmt, next_stamp, now_unix_ms, run_list, run_transaction, ListRead, LwwPart, Stamp, UserCtx,
};

/// Panel state path of the owner's folder tree.
pub const TREE_PATH: &str = "folders.tree";
/// Collection of the owner's folders the palette searches: `{id, title,
/// count}`, `title` the path from the root. Every send replaces it whole.
pub const COLLECTION_ID: &str = "folders";
/// Folders the collection holds; beyond it the palette lists the first ones
/// in tree order.
pub const COLLECTION_MAX: u32 = 2_000;
/// Longest folder name, in characters.
pub const NAME_MAX_CHARS: usize = 128;
/// Notes trashed per transaction of a folder delete.
const DELETE_BATCH: usize = 100;

/// One live folder with the number of live notes directly in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub position: String,
    pub note_count: i64,
}

/// Trimmed name, one line, 1..=[`NAME_MAX_CHARS`] characters.
pub fn validate_name(name: &str) -> Result<String, NotesError> {
    let name = name.replace(['\r', '\n'], " ");
    let name = name.trim();
    if name.is_empty() {
        return Err(NotesError::FolderNameEmpty);
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(NotesError::FolderNameLong {
            max_chars: NAME_MAX_CHARS,
        });
    }
    Ok(name.to_string())
}

// =============================================================================
// Fractional positions
// =============================================================================

const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
const BASE: u8 = 36;

fn digit_value(b: u8) -> u8 {
    DIGITS.iter().position(|&d| d == b).unwrap_or(0) as u8
}

/// Midpoint of two base-36 fractions given as digit values; `b == None` is
/// 1.0. Keys never end in digit 0, which keeps a key strictly inside.
fn midpoint(a: &[u8], b: Option<&[u8]>) -> Vec<u8> {
    let at = |s: &[u8], i: usize| s.get(i).copied().unwrap_or(0);
    if let Some(b) = b {
        let mut n = 0;
        while n < b.len() && at(a, n) == b[n] {
            n += 1;
        }
        if n > 0 {
            let mut out = b[..n].to_vec();
            out.extend(midpoint(a.get(n..).unwrap_or(&[]), Some(&b[n..])));
            return out;
        }
    }
    let da = at(a, 0);
    let db = b.and_then(|b| b.first().copied()).unwrap_or(BASE);
    if db.saturating_sub(da) > 1 {
        return vec![(da + db) / 2];
    }
    if let Some(b) = b {
        if b.len() > 1 {
            return vec![b[0]];
        }
    }
    let mut out = vec![da];
    out.extend(midpoint(a.get(1..).unwrap_or(&[]), None));
    out
}

/// A position strictly between `a` (`None` = before everything) and `b`
/// (`None` = after everything). Pure - unit-tested.
pub fn position_between(a: Option<&str>, b: Option<&str>) -> String {
    let a: Vec<u8> = a.unwrap_or("").bytes().map(digit_value).collect();
    let b: Option<Vec<u8>> = b.map(|s| s.bytes().map(digit_value).collect());
    midpoint(&a, b.as_deref())
        .into_iter()
        .map(|d| DIGITS[d as usize] as char)
        .collect()
}

// =============================================================================
// Tree shape (pure)
// =============================================================================

/// Folder ids of the subtree under `root` (included), in breadth order.
/// Pure - unit-tested.
pub fn subtree(parents: &[(String, Option<String>)], root: &str) -> Vec<String> {
    let mut out = vec![root.to_string()];
    let mut i = 0;
    while i < out.len() {
        let current = out[i].clone();
        for (id, parent) in parents {
            if parent.as_deref() == Some(current.as_str()) && !out.contains(id) {
                out.push(id.clone());
            }
        }
        i += 1;
    }
    out
}

/// Whether making `new_parent` the parent of `id` would put `id` under
/// itself. Pure - unit-tested.
pub fn would_cycle(
    parents: &[(String, Option<String>)],
    id: &str,
    new_parent: Option<&str>,
) -> bool {
    match new_parent {
        None => false,
        Some(p) => subtree(parents, id).iter().any(|s| s == p),
    }
}

/// Ancestors of `id` from its parent up to the root. Stops at a cycle.
pub fn ancestors(parents: &[(String, Option<String>)], id: &str) -> Vec<String> {
    let map: HashMap<&str, Option<&str>> = parents
        .iter()
        .map(|(i, p)| (i.as_str(), p.as_deref()))
        .collect();
    let mut out = Vec::new();
    let mut at = map.get(id).copied().flatten();
    while let Some(p) = at {
        if out.iter().any(|x: &String| x == p) || p == id {
            break;
        }
        out.push(p.to_string());
        at = map.get(p).copied().flatten();
    }
    out
}

/// Nested tree value: `[{id, name, count, icon, children: [...]}]`, siblings
/// by position then id; `count` covers the folder's whole subtree. Pure - unit-tested.
pub fn tree_value(folders: &[Folder]) -> CborValue {
    let mut children: BTreeMap<Option<&str>, Vec<&Folder>> = BTreeMap::new();
    for f in folders {
        children.entry(f.parent_id.as_deref()).or_default().push(f);
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| (&a.position, &a.id).cmp(&(&b.position, &b.id)));
    }
    // A folder whose parent is gone (trashed, or not replicated yet) shows at
    // the root instead of vanishing.
    let known: std::collections::BTreeSet<&str> = folders.iter().map(|f| f.id.as_str()).collect();
    let mut roots: Vec<&Folder> = folders
        .iter()
        .filter(|f| f.parent_id.as_deref().is_none_or(|p| !known.contains(p)))
        .collect();
    roots.sort_by(|a, b| (&a.position, &a.id).cmp(&(&b.position, &b.id)));
    // The count of a folder is its own notes plus its whole subtree's (N01
    // "Praca 1 580"), summed on the way back up: no query per node.
    fn node(
        f: &Folder,
        children: &BTreeMap<Option<&str>, Vec<&Folder>>,
        depth: usize,
    ) -> (CborValue, u64) {
        let text = |s: &str| CborValue::Text(s.into());
        let (kids, below): (Vec<CborValue>, u64) = if depth > 64 {
            (Vec::new(), 0)
        } else {
            children
                .get(&Some(f.id.as_str()))
                .map(|l| {
                    l.iter().map(|c| node(c, children, depth + 1)).fold(
                        (Vec::new(), 0),
                        |(mut v, sum), (n, c)| {
                            v.push(n);
                            (v, sum + c)
                        },
                    )
                })
                .unwrap_or_default()
        };
        let total = f.note_count.max(0) as u64 + below;
        let value = CborValue::Map(vec![
            (text("id"), text(&f.id)),
            (text("label"), text(&f.name)),
            (text("name"), text(&f.name)),
            (text("count"), CborValue::U64(total)),
            // The icon set has no open-folder glyph, so an expanded node
            // keeps the same one.
            (
                text("icon"),
                CborValue::Map(vec![
                    (text("kind"), text("named")),
                    (text("name"), text("folder")),
                ]),
            ),
            (text("children"), CborValue::Array(kids)),
        ]);
        (value, total)
    }
    CborValue::Array(roots.iter().map(|f| node(f, &children, 0).0).collect())
}

/// Items of the folders collection in tree order, at most
/// [`COLLECTION_MAX`]: `{id, title, name, count, subtree}` with `title` =
/// "A / B / C", `name` = "C" and `subtree` = the folder's id and every
/// descendant's, which the note list matches `folder_id` against (a folder
/// lists its whole subtree, N01).
/// Pure - unit-tested.
pub fn collection_items(folders: &[Folder]) -> Vec<CborValue> {
    let paths = paths(folders);
    let subtrees = subtrees(folders);
    let direct: HashMap<&str, u64> = folders
        .iter()
        .map(|f| (f.id.as_str(), f.note_count.max(0) as u64))
        .collect();
    let text = |s: &str| CborValue::Text(s.into());
    folders
        .iter()
        .take(COLLECTION_MAX as usize)
        .map(|f| {
            let subtree_ids = subtrees.get(f.id.as_str());
            let total: u64 = subtree_ids
                .map(|ids| ids.iter().filter_map(|id| direct.get(id)).sum())
                .unwrap_or_else(|| f.note_count.max(0) as u64);
            CborValue::Map(vec![
                (text("id"), text(&f.id)),
                (
                    text("title"),
                    text(paths.get(&f.id).map_or(f.name.as_str(), String::as_str)),
                ),
                (text("name"), text(&f.name)),
                (text("count"), CborValue::U64(total)),
                (
                    text("subtree"),
                    CborValue::Array(
                        subtree_ids
                            .map(|ids| ids.iter().map(|id| text(id)).collect())
                            .unwrap_or_default(),
                    ),
                ),
            ])
        })
        .collect()
}

/// Every folder's id with the ids of its whole subtree (itself first),
/// from the parent links alone: each folder is added to itself and to every
/// ancestor on its way up. A cycle cannot loop: the walk stops at depth 64,
/// like the tree.
fn subtrees(folders: &[Folder]) -> HashMap<&str, Vec<&str>> {
    let parent: HashMap<&str, Option<&str>> = folders
        .iter()
        .map(|f| (f.id.as_str(), f.parent_id.as_deref()))
        .collect();
    let mut out: HashMap<&str, Vec<&str>> = folders
        .iter()
        .map(|f| (f.id.as_str(), vec![f.id.as_str()]))
        .collect();
    for f in folders {
        let mut at = f.parent_id.as_deref();
        let mut depth = 0;
        while let Some(p) = at.filter(|p| *p != f.id && depth < 64) {
            let Some(ids) = out.get_mut(p) else { break };
            ids.push(&f.id);
            at = parent.get(p).copied().flatten();
            depth += 1;
        }
    }
    out
}

/// Every folder's path from the root, "A / B / C", by id.
pub fn paths(folders: &[Folder]) -> HashMap<String, String> {
    let parents: Vec<(String, Option<String>)> = folders
        .iter()
        .map(|f| (f.id.clone(), f.parent_id.clone()))
        .collect();
    let names: HashMap<&str, &str> = folders
        .iter()
        .map(|f| (f.id.as_str(), f.name.as_str()))
        .collect();
    folders
        .iter()
        .map(|f| {
            let mut path: Vec<&str> = ancestors(&parents, &f.id)
                .iter()
                .filter_map(|id| names.get(id.as_str()).copied())
                .collect();
            path.reverse();
            path.push(&f.name);
            (f.id.clone(), path.join(" / "))
        })
        .collect()
}

/// The delta replacing a tab's folders collection with `folders`, read at
/// change clock `clock` (read before the folders, so a later change always
/// comes with a higher seq). A reset applies at any cursor.
pub fn collection_reset(epoch: u64, clock: i64, folders: &[Folder]) -> CollectionDelta {
    let seq = crate::feed::wire_seq(clock);
    CollectionDelta {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: epoch,
        collection_id: COLLECTION_ID.into(),
        base_seq: seq - 1,
        seq,
        upserts: collection_items(folders),
        removes: Vec::new(),
        reset: true,
        final_chunk: true,
    }
}

/// The state op setting the tree.
pub fn tree_patch_op(folders: &[Folder]) -> PatchOp {
    PatchOp {
        path: state_path(TREE_PATH),
        op: PatchOpKind::Set {
            value: tree_value(folders),
        },
    }
}

// =============================================================================
// Reads
// =============================================================================

/// Live folders of `owner` with direct live-note counts. Pure - tested on
/// SQLite.
pub fn tree_list(owner: &str) -> ListRead {
    ListRead {
        sql: "SELECT ROW_NUMBER() OVER (ORDER BY f.position, f.id) AS rn, \
                     f.id, f.parent_id, f.name, f.position, \
                     (SELECT COUNT(*) FROM notes n WHERE n.owner_user_id = f.owner_user_id \
                        AND n.folder_id = f.id AND n.deleted_at IS NULL) \
              FROM folders f WHERE f.owner_user_id = ? AND f.deleted_at IS NULL"
            .into(),
        params: vec![SqlValue::String(owner.to_string())],
        columns: 5,
    }
}

pub fn parse_tree(rows: &[SqlRow]) -> Vec<Folder> {
    rows.iter()
        .filter_map(|r| {
            Some(Folder {
                id: r.first()?.as_str()?.to_string(),
                parent_id: r.get(1).and_then(|v| v.as_str()).map(str::to_string),
                name: r.get(2).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                position: r.get(3).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                note_count: r.get(4).and_then(|v| v.as_i64()).unwrap_or(0),
            })
        })
        .collect()
}

pub fn tree_of(owner: &str) -> Result<Vec<Folder>, NotesError> {
    run_list(&tree_list(owner)).map(|rows| parse_tree(&rows))
}

/// Change clock, then the tree of `owner`: the order [`collection_reset`]
/// relies on.
pub fn clock_and_tree(owner: &str) -> Result<(i64, Vec<Folder>), NotesError> {
    let clock = sql_query_one("SELECT seq FROM note_feed_clock WHERE id = 1", &[])
        .map_err(|e| NotesError::internal("sql", e))?
        .and_then(|r| r.first().and_then(|v| v.as_i64()))
        .ok_or(NotesError::internal("folder tree", "clock missing"))?;
    Ok((clock, tree_of(owner)?))
}

/// Background only (the feed fan-out): the owner's open tabs get the fresh
/// tree and folders collection. Core refuses this audience send inside a
/// stamped UI call; actions use `ui_workspace::send_folder_tree`.
pub fn send_tree_to(owner: &str) {
    if owner.is_empty() {
        return;
    }
    let (clock, folders) = match clock_and_tree(owner) {
        Ok(f) => f,
        Err(e) => {
            log::warn(&format!(
                "notes: folder tree of '{owner}' not read: {}",
                e.log_text()
            ));
            return;
        }
    };
    let payload = UiPayload::StatePatch(StatePatch {
        addon_id: crate::ui::ADDON_ID.into(),
        panel_id: crate::ui::PANEL_ID.into(),
        panel_epoch: 0,
        base_revision: 0,
        new_revision: 0,
        ops: vec![tree_patch_op(&folders)],
    });
    // No open tab of the owner is no error.
    let _ = ui::render_to(&payload, &[owner]);
    let _ = ui::render_to(
        &UiPayload::CollectionDelta(collection_reset(0, clock, &folders)),
        &[owner],
    );
}

/// Every folder of `owner`, trashed included: (id, parent).
fn all_parents(owner: &str) -> Result<Vec<(String, Option<String>, bool)>, NotesError> {
    let rows = sql_query(
        "SELECT id, parent_id, deleted_at FROM folders WHERE owner_user_id = ?",
        &[SqlValue::String(owner.to_string())],
    )
    .map_err(|e| NotesError::internal("folders read", e))?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            Some((
                r.first()?.as_str()?.to_string(),
                r.get(1).and_then(|v| v.as_str()).map(str::to_string),
                r.get(2).and_then(|v| v.as_i64()).is_some(),
            ))
        })
        .collect())
}

/// The acting user's live folder `id`.
fn owned_live(ctx: &UserCtx, id: &str) -> Result<(), NotesError> {
    let row = sql_query_one(
        "SELECT owner_user_id, deleted_at FROM folders WHERE id = ?",
        &[SqlValue::String(id.to_string())],
    )
    .map_err(|e| NotesError::internal("folder read", e))?;
    match row {
        Some(r)
            if r.first().and_then(|v| v.as_str()) == Some(ctx.user_id.as_str())
                && r.get(1).and_then(|v| v.as_i64()).is_none() =>
        {
            Ok(())
        }
        _ => Err(NotesError::FolderMissing),
    }
}

/// Validates a destination folder for the acting user's note (`None` = root).
pub fn check_destination(ctx: &UserCtx, folder: Option<&str>) -> Result<(), NotesError> {
    match folder {
        None => Ok(()),
        Some(id) => owned_live(ctx, id),
    }
}

/// A draft can outlive its destination. A storage error must not silently
/// move it to the root.
pub fn draft_destination<'a>(
    ctx: &UserCtx,
    folder: Option<&'a str>,
) -> Result<Option<&'a str>, NotesError> {
    match check_destination(ctx, folder) {
        Ok(()) => Ok(folder),
        Err(NotesError::FolderMissing) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Position after the last live sibling under `parent`.
fn append_position(ctx: &UserCtx, parent: Option<&str>) -> Result<String, NotesError> {
    let row = sql_query_one(
        "SELECT MAX(position) FROM folders WHERE owner_user_id = ? AND parent_id IS ? \
         AND deleted_at IS NULL",
        &[
            SqlValue::String(ctx.user_id.clone()),
            parent
                .map(|p| SqlValue::String(p.to_string()))
                .unwrap_or(SqlValue::Null),
        ],
    )
    .map_err(|e| NotesError::internal("folders read", e))?;
    let last = row.and_then(|r| r.first().and_then(|v| v.as_str()).map(str::to_string));
    Ok(position_between(last.as_deref(), None))
}

// =============================================================================
// Writes
// =============================================================================

/// Statement creating a folder (id first, like every INSERT of the addon),
/// every part stamped with the creation stamp. Pure - tested on SQLite.
pub fn insert_stmt(
    id: &str,
    org: &str,
    owner: &str,
    parent: Option<&str>,
    name: &str,
    position: &str,
    stamp: &Stamp,
) -> (&'static str, Vec<SqlValue>) {
    let now = stamp.ms / 1000;
    let ms = || SqlValue::I64(stamp.ms);
    let by = || SqlValue::String(stamp.node.clone());
    (
        "INSERT INTO folders (id, org_id, owner_user_id, parent_id, name, position, \
         created_at, updated_at, name_ms, name_by, place_ms, place_by, trash_ms, trash_by) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        vec![
            SqlValue::String(id.into()),
            SqlValue::String(org.into()),
            SqlValue::String(owner.into()),
            parent
                .map(|p| SqlValue::String(p.into()))
                .unwrap_or(SqlValue::Null),
            SqlValue::String(name.into()),
            SqlValue::String(position.into()),
            SqlValue::I64(now),
            SqlValue::I64(now),
            ms(),
            by(),
            ms(),
            by(),
            ms(),
            by(),
        ],
    )
}

/// One last-writer-wins part of a folder.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FolderField<'a> {
    Name(&'a str),
    /// Parent (`None` = root) and sibling position, one unit.
    Place(Option<&'a str>, &'a str),
    /// deleted_at: `Some` trashes, `None` restores.
    Trash(Option<i64>),
}

/// Stamped UPDATE of folder `id`. Pure - tested on SQLite.
pub fn update_stmt(id: &str, fields: &[FolderField<'_>], stamp: &Stamp) -> (String, Vec<SqlValue>) {
    let text = |v: &str| SqlValue::String(v.to_string());
    let parts: Vec<LwwPart> = fields
        .iter()
        .map(|f| match *f {
            FolderField::Name(v) => LwwPart {
                stamp: "name",
                cols: vec![("name", text(v))],
                touches: true,
            },
            FolderField::Place(parent, position) => LwwPart {
                stamp: "place",
                cols: vec![
                    ("parent_id", parent.map(text).unwrap_or(SqlValue::Null)),
                    ("position", text(position)),
                ],
                touches: true,
            },
            FolderField::Trash(v) => LwwPart {
                stamp: "trash",
                cols: vec![("deleted_at", v.map(SqlValue::I64).unwrap_or(SqlValue::Null))],
                touches: true,
            },
        })
        .collect();
    lww_stmt("folders", id, &parts, stamp, stamp.ms / 1000)
}

/// A stamp newer than every stamp on the folders of `owner`, so a write of
/// the owner wins over what they saw even under a lagging clock.
pub fn owner_stamp(owner: &str) -> Result<Stamp, NotesError> {
    let max = sql_query_one(
        "SELECT MAX(MAX(name_ms, place_ms, trash_ms)) FROM folders WHERE owner_user_id = ?",
        &[SqlValue::String(owner.to_string())],
    )
    .map_err(|e| NotesError::internal("folders read", e))?
    .and_then(|r| r.first().and_then(|v| v.as_i64()))
    .unwrap_or(0);
    next_stamp(now_unix_ms() as i64, &[max])
}

pub fn create(ctx: &UserCtx, parent: Option<&str>, name: &str) -> Result<String, NotesError> {
    let name = validate_name(name)?;
    check_destination(ctx, parent)?;
    let id = crate::db::new_id("folder")?;
    let position = append_position(ctx, parent)?;
    let org = crate::db::org_id()?;
    let stamp = owner_stamp(&ctx.user_id)?;
    let (sql, params) = insert_stmt(&id, &org, &ctx.user_id, parent, &name, &position, &stamp);
    run_transaction(&[(sql.to_string(), params)])
        .map_err(|e| NotesError::internal("folder write", e))?;
    Ok(id)
}

pub fn rename(ctx: &UserCtx, id: &str, name: &str) -> Result<(), NotesError> {
    let name = validate_name(name)?;
    owned_live(ctx, id)?;
    let stamp = owner_stamp(&ctx.user_id)?;
    run_transaction(&[update_stmt(id, &[FolderField::Name(&name)], &stamp)])
        .map_err(|e| NotesError::internal("folder write", e))
}

/// Moves a folder under `new_parent` (`None` = root), after its last child.
/// A folder cannot go under itself or its own subtree.
pub fn move_folder(ctx: &UserCtx, id: &str, new_parent: Option<&str>) -> Result<(), NotesError> {
    owned_live(ctx, id)?;
    check_destination(ctx, new_parent)?;
    let parents: Vec<(String, Option<String>)> = all_parents(&ctx.user_id)?
        .into_iter()
        .map(|(i, p, _)| (i, p))
        .collect();
    if would_cycle(&parents, id, new_parent) {
        return Err(NotesError::FolderCycle);
    }
    let position = append_position(ctx, new_parent)?;
    let stamp = owner_stamp(&ctx.user_id)?;
    run_transaction(&[update_stmt(
        id,
        &[FolderField::Place(new_parent, &position)],
        &stamp,
    )])
    .map_err(|e| NotesError::internal("folder write", e))
}

/// Moves the acting user's note into `folder` (`None` = root).
pub fn move_note(ctx: &UserCtx, note_id: &str, folder: Option<&str>) -> Result<(), NotesError> {
    let note = crate::db::write_target(ctx, note_id)?;
    if !note.is_owner || note.trashed {
        return Err(NotesError::OwnerMove);
    }
    check_destination(ctx, folder)?;
    if note.folder_id.as_deref() == folder {
        return Ok(());
    }
    let stamp = crate::db::next_stamp(crate::db::now_unix_ms() as i64, &[note.folder_ms])?;
    run_transaction(&[crate::db::lww_update_stmt(
        note_id,
        &[crate::db::Field::Folder(folder)],
        &stamp,
        stamp.ms / 1000,
    )])
    .map_err(|e| NotesError::internal("note write", e))
}

/// A second panel may win the first edit before the creating panel supplies
/// its folder. Guard the write itself against a concurrent manual move.
fn initial_folder_stmt(
    ctx: &UserCtx,
    id: &str,
    folder: &str,
    stamp: &Stamp,
) -> (String, Vec<SqlValue>) {
    let (mut sql, mut params) = crate::db::lww_update_stmt(
        id,
        &[crate::db::Field::Folder(Some(folder))],
        stamp,
        stamp.ms / 1000,
    );
    sql.push_str(" AND owner_user_id = ? AND deleted_at IS NULL AND purged_at IS NULL \
                  AND folder_id IS NULL AND folder_ms = content_ms AND folder_by = content_by \
                  AND EXISTS (SELECT 1 FROM folders WHERE id = ? AND owner_user_id = ? AND deleted_at IS NULL)");
    params.extend([
        SqlValue::String(ctx.user_id.clone()),
        SqlValue::String(folder.into()),
        SqlValue::String(ctx.user_id.clone()),
    ]);
    (sql, params)
}

pub fn place_draft(ctx: &UserCtx, id: &str, folder: &str) -> Result<(), NotesError> {
    let Some(row) = sql_query_one(
        "SELECT folder_ms FROM notes WHERE id = ? AND owner_user_id = ? AND folder_id IS NULL \
         AND deleted_at IS NULL AND purged_at IS NULL \
         AND folder_ms = content_ms AND folder_by = content_by",
        &[
            SqlValue::String(id.into()),
            SqlValue::String(ctx.user_id.clone()),
        ],
    )
    .map_err(|e| NotesError::internal("draft folder read", e))?
    else {
        return Ok(());
    };
    let stamp = crate::db::next_stamp(
        crate::db::now_unix_ms() as i64,
        &[row[0].as_i64().unwrap_or_default()],
    )?;
    run_transaction(&[initial_folder_stmt(ctx, id, folder, &stamp)])
}

/// What a folder delete trashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteSummary {
    pub folders: usize,
    pub notes: usize,
}

/// Job body: trashes folder `id`, its subfolders and the notes in them, in
/// batches by key. `progress(done, total)` follows the notes.
pub fn delete_tree(
    ctx: &UserCtx,
    id: &str,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<DeleteSummary, NotesError> {
    owned_live(ctx, id)?;
    let all = all_parents(&ctx.user_id)?;
    let live: Vec<(String, Option<String>)> = all
        .iter()
        .filter(|(_, _, deleted)| !deleted)
        .map(|(i, p, _)| (i.clone(), p.clone()))
        .collect();
    let folders = subtree(&live, id);
    // (id, trash stamp ms) of the live notes in the subtree.
    let notes: Vec<(String, i64)> = {
        let ph = vec!["?"; folders.len()].join(", ");
        let mut params = vec![SqlValue::String(ctx.user_id.clone())];
        params.extend(folders.iter().map(|f| SqlValue::String(f.clone())));
        sql_query(
            &format!(
                "SELECT id, trash_ms FROM notes WHERE owner_user_id = ? AND deleted_at IS NULL \
                 AND folder_id IN ({ph}) ORDER BY id"
            ),
            &params,
        )
        .map_err(|e| NotesError::internal("folder notes read", e))?
        .iter()
        .filter_map(|r| {
            Some((
                r.first()?.as_str()?.to_string(),
                r.get(1).and_then(|v| v.as_i64()).unwrap_or(0),
            ))
        })
        .collect()
    };
    let total = notes.len();
    progress(0, total);
    for (done, batch) in notes.chunks(DELETE_BATCH).enumerate() {
        if crate::jobs::stopped() {
            return Err(NotesError::JobStopped);
        }
        let current: Vec<i64> = batch.iter().map(|(_, ms)| *ms).collect();
        let stamp = crate::db::next_stamp(crate::db::now_unix_ms() as i64, &current)?;
        let mut stmts = Vec::new();
        for (note_id, _) in batch {
            stmts.extend(crate::trash::trash_stmts(note_id, stamp.ms / 1000, &stamp));
        }
        run_transaction(&stmts).map_err(|e| NotesError::internal("trash", e))?;
        progress((done * DELETE_BATCH + batch.len()).min(total), total);
    }
    let stamp = owner_stamp(&ctx.user_id)?;
    let stmts: Vec<(String, Vec<SqlValue>)> = folders
        .iter()
        .map(|f| update_stmt(f, &[FolderField::Trash(Some(stamp.ms / 1000))], &stamp))
        .collect();
    run_transaction(&stmts).map_err(|e| NotesError::internal("folder delete", e))?;
    Ok(DeleteSummary {
        folders: folders.len(),
        notes: total,
    })
}

/// Statements restoring the trashed folders on the way from the root to
/// `folder` of `owner`, so a restored note reappears where it was. One
/// `stamp` for the whole restore keeps a folder shared by two notes to one
/// identical statement.
pub fn restore_chain_stmts(
    owner: &str,
    folder: &str,
    stamp: &Stamp,
) -> Result<Vec<(String, Vec<SqlValue>)>, NotesError> {
    let all = all_parents(owner)?;
    let parents: Vec<(String, Option<String>)> =
        all.iter().map(|(i, p, _)| (i.clone(), p.clone())).collect();
    let deleted: std::collections::BTreeSet<&str> = all
        .iter()
        .filter(|(_, _, d)| *d)
        .map(|(i, _, _)| i.as_str())
        .collect();
    let mut chain = vec![folder.to_string()];
    chain.extend(ancestors(&parents, folder));
    Ok(chain
        .into_iter()
        .filter(|f| deleted.contains(f.as_str()))
        .map(|f| update_stmt(&f, &[FolderField::Trash(None)], stamp))
        .collect())
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    #[test]
    fn positions_sort_between_their_bounds_and_never_end_in_zero() {
        let first = position_between(None, None);
        assert_eq!(first, "i");
        let mut keys = vec![first];
        // Appending, prepending and bisecting many times stays ordered.
        for i in 0..200 {
            let k = match i % 3 {
                0 => position_between(keys.last().map(String::as_str), None),
                1 => position_between(None, keys.first().map(String::as_str)),
                _ => {
                    let mid = keys.len() / 2;
                    position_between(Some(&keys[mid - 1]), Some(&keys[mid]))
                }
            };
            assert!(!k.ends_with('0'), "{k}");
            keys.push(k);
            keys.sort();
        }
        let mut dedup = keys.clone();
        dedup.dedup();
        assert_eq!(dedup.len(), keys.len());
        let mid = position_between(Some("a"), Some("b"));
        assert!(mid.as_str() > "a" && mid.as_str() < "b", "{mid}");
        assert!(position_between(Some("az"), Some("b")).as_str() > "az");
        let tight = position_between(Some("a"), Some("a1"));
        assert!(tight.as_str() > "a" && tight.as_str() < "a1", "{tight}");
    }

    fn parents() -> Vec<(String, Option<String>)> {
        vec![
            ("a".into(), None),
            ("b".into(), Some("a".into())),
            ("c".into(), Some("b".into())),
            ("d".into(), None),
        ]
    }

    #[test]
    fn cycles_are_refused_and_subtrees_found() {
        let p = parents();
        assert!(would_cycle(&p, "a", Some("c")));
        assert!(would_cycle(&p, "a", Some("a")));
        assert!(!would_cycle(&p, "c", Some("d")));
        assert!(!would_cycle(&p, "b", None));
        assert_eq!(subtree(&p, "a"), vec!["a", "b", "c"]);
        assert_eq!(ancestors(&p, "c"), vec!["b", "a"]);
        assert!(ancestors(&p, "d").is_empty());
    }

    #[test]
    fn tree_counts_live_notes_and_nests_children() {
        let conn = testdb::migrated();
        for (id, parent, pos) in [
            ("a", None, "i"),
            ("b", Some("a"), "i"),
            ("z", None, "r"),
            ("t", None, "a"),
        ] {
            testdb::exec(
                &conn,
                &insert_stmt(
                    id,
                    "o",
                    "u1",
                    parent,
                    &id.to_uppercase(),
                    pos,
                    &st(1_000, "a"),
                ),
            );
        }
        testdb::exec(
            &conn,
            &insert_stmt("x", "o", "u2", None, "Cudzy", "i", &st(1_000, "a")),
        );
        conn.execute_batch(
            "UPDATE folders SET deleted_at = 1 WHERE id = 't';
             INSERT INTO notes (id, org_id, owner_user_id, created_at, updated_at, folder_id) VALUES
               ('n1', 'o', 'u1', 1, 1, 'a'), ('n2', 'o', 'u1', 1, 1, 'a'), ('n3', 'o', 'u1', 1, 1, 'b');
             UPDATE notes SET deleted_at = 2 WHERE id = 'n2';",
        )
        .unwrap();
        let tree = parse_tree(&testdb::list_rows(&conn, &tree_list("u1")));
        assert_eq!(
            tree.iter()
                .map(|f| (f.id.as_str(), f.note_count))
                .collect::<Vec<_>>(),
            vec![("a", 1), ("b", 1), ("z", 0)]
        );
        let value = tree_value(&tree);
        let CborValue::Array(roots) = value else {
            panic!()
        };
        assert_eq!(roots.len(), 2);
        let CborValue::Map(a) = &roots[0] else {
            panic!()
        };
        let field = |m: &[(CborValue, CborValue)], k: &str| {
            m.iter()
                .find(|(key, _)| *key == CborValue::Text(k.into()))
                .map(|(_, v)| v.clone())
                .unwrap()
        };
        let CborValue::Array(kids) = field(a, "children") else {
            panic!()
        };
        assert_eq!(kids.len(), 1);
        assert_eq!(field(a, "label"), CborValue::Text("A".into()));
        // Its own note plus the one in its subfolder `b`.
        assert_eq!(field(a, "count"), CborValue::U64(2));
        // The list of `a` matches the notes of `a` and `b` (one condition).
        let items = collection_items(&tree);
        let CborValue::Map(item) = &items[0] else {
            panic!()
        };
        assert_eq!(field(item, "id"), CborValue::Text("a".into()));
        assert_eq!(field(item, "count"), CborValue::U64(2));
        assert_eq!(
            field(item, "subtree"),
            CborValue::Array(vec![
                CborValue::Text("a".into()),
                CborValue::Text("b".into())
            ])
        );
    }

    /// Folder writes move the change clock, so the tick sends the owner the
    /// fresh tree after a replicated folder change too.
    #[test]
    fn folder_writes_move_the_clock() {
        let conn = testdb::migrated();
        let before = testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock");
        testdb::exec(
            &conn,
            &insert_stmt("a", "o", "u1", None, "A", "i", &st(1_000, "a")),
        );
        conn.execute("UPDATE folders SET name = 'A' WHERE id = 'a'", [])
            .unwrap();
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock"),
            before + 1
        );
        conn.execute("UPDATE folders SET name = 'B' WHERE id = 'a'", [])
            .unwrap();
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT feed_seq FROM folders"),
            before + 2
        );
    }

    #[test]
    fn names_are_validated() {
        assert_eq!(validate_name("  Projekty\n2027 ").unwrap(), "Projekty 2027");
        assert!(validate_name("   ").is_err());
        assert!(validate_name(&"x".repeat(NAME_MAX_CHARS + 1)).is_err());
    }

    fn st(ms: i64, node: &str) -> Stamp {
        Stamp {
            ms,
            node: node.into(),
        }
    }

    #[test]
    fn late_creation_places_only_an_untouched_root_note() {
        let conn = testdb::migrated();
        let ctx = UserCtx {
            user_id: "u1".into(),
            display_name: String::new(),
            group_ids: vec![],
        };
        testdb::exec(
            &conn,
            &insert_stmt("f", "o", "u1", None, "F", "i", &st(100, "a")),
        );
        testdb::exec(
            &conn,
            &crate::db::insert_note_stmt("n", "o", "u1", None, &[], &st(100, "a")),
        );
        let delayed = initial_folder_stmt(&ctx, "n", "f", &st(500, "b"));
        assert_eq!(testdb::exec(&conn, &delayed), 1);
        assert_eq!(
            testdb::strings(&conn, "SELECT folder_id FROM notes"),
            vec!["f"]
        );
        testdb::exec(
            &conn,
            &crate::db::lww_update_stmt("n", &[crate::db::Field::Folder(None)], &st(600, "a"), 1),
        );
        assert_eq!(
            testdb::exec(&conn, &initial_folder_stmt(&ctx, "n", "f", &st(700, "b"))),
            0
        );
    }

    /// Rename, move and trash of one folder made on two nodes - also in the
    /// same millisecond - end the same in either order, per part, and a
    /// losing write still matches its row.
    #[test]
    fn folder_writes_converge_in_any_order() {
        let a = vec![
            update_stmt("f", &[FolderField::Name("Z węzła A")], &st(5_000, "node-a")),
            update_stmt(
                "f",
                &[FolderField::Place(Some("p1"), "k")],
                &st(6_000, "node-a"),
            ),
            update_stmt("f", &[FolderField::Trash(Some(5))], &st(5_000, "node-a")),
        ];
        let b = vec![
            update_stmt("f", &[FolderField::Name("Z węzła B")], &st(5_000, "node-b")),
            update_stmt("f", &[FolderField::Place(None, "m")], &st(4_000, "node-b")),
            update_stmt("f", &[FolderField::Trash(None)], &st(7_000, "node-b")),
        ];
        let mut ends = Vec::new();
        for order in [[&a, &b], [&b, &a]] {
            let conn = testdb::migrated();
            testdb::exec(
                &conn,
                &insert_stmt("f", "o", "u1", None, "F", "i", &st(1_000, "c")),
            );
            for stmts in order {
                for stmt in stmts.iter() {
                    assert_eq!(testdb::exec(&conn, stmt), 1, "no ordering gap");
                }
            }
            ends.push(testdb::strings(
                &conn,
                "SELECT name || '|' || quote(parent_id) || '|' || position || '|' || quote(deleted_at) \
                 || '|' || name_by || '|' || place_ms || '|' || trash_ms FROM folders",
            ));
        }
        assert_eq!(ends[0], ends[1]);
        assert_eq!(ends[0], vec!["Z węzła B|'p1'|k|NULL|node-b|6000|7000"]);
    }
}
