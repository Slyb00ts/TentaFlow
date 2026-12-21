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
use std::collections::{HashMap, HashSet};

use tentaflow_addon_sdk::ui_v1::{
    self as ui, state_path, PatchOp, PatchOpKind, PathSegment, StatePatch, UiPayload,
    Value as CborValue, COLLECTION_CHUNK_TARGET_BYTES,
};
use tentaflow_addon_sdk::{sql_query, sql_query_one, SqlRow, SqlValue};
use tentaflow_sdk_spec::protocol::control::CborMap;

use crate::db::{
    lww_stmt, next_stamp, now_unix_ms, run_list, run_transaction, ListRead, LwwPart, Stamp, UserCtx,
};

use crate::widgets::{level_field, FOLDERS, NAME_MAX_CHARS};

/// Panel state path of the owner's folder tree.
pub const TREE_PATH: &str = "folders.tree";
/// Folders the collection ([`FOLDERS`]) holds; beyond it the palette and the
/// move dialog list the first ones in position order.
pub const COLLECTION_MAX: u32 = 2_000;
/// Levels of a lineage that are followed; a cycle of parents ends here.
const MAX_DEPTH: usize = 64;
/// Longest path in the collection, in characters, unless the folder's own
/// name is longer.
const PATH_MAX_CHARS: usize = 160;
const PATH_SEPARATOR: &str = " / ";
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

/// A feed row survives deletion. A rename or move changes descendant paths,
/// while a note entering or leaving a folder touches only its ancestor counts.
struct Window<'a> {
    folders: &'a [Folder],
    lines: Vec<Vec<usize>>,
    counts: Vec<u64>,
    tree: Vec<bool>,
    picker: Vec<bool>,
    removed: Vec<String>,
    displaced: Vec<String>,
}

impl<'a> Window<'a> {
    fn new(folders: &'a [Folder], changes: Option<&[SqlRow]>) -> Self {
        let mut changed = HashMap::new();
        for row in changes.unwrap_or_default() {
            if let Some(id) = row.first().and_then(|v| v.as_str()) {
                let paths = row.get(1).and_then(|v| v.as_i64()) == Some(1);
                let counts = row.get(2).and_then(|v| v.as_i64()) == Some(1);
                changed.insert(id, (paths, counts));
            }
        }
        let cap = COLLECTION_MAX as usize;
        let branches = changed.values().filter(|&&(branch, _)| branch).count();
        let mut tree = vec![changes.is_none(); folders.len()];
        let mut picker = tree.clone();
        let mut counts = Vec::with_capacity(folders.len());
        let mut displaced = Vec::new();
        let (lines, order) = lineages(folders);
        let live: HashSet<_> = folders.iter().map(|f| f.id.as_str()).collect();
        let mut removed: Vec<String> = changed
            .keys()
            .filter(|id| !live.contains(**id))
            .map(|&id| id.to_owned())
            .collect();
        removed.sort_unstable();
        let crosses_limit = folders.len() + removed.len() > cap;
        let mut rollup = Vec::with_capacity(folders.len());
        let mut paths = Vec::with_capacity(folders.len());
        for (i, f) in folders.iter().enumerate() {
            counts.push(f.note_count.max(0) as u64);
            let change = changed.get(f.id.as_str());
            tree[i] |= change.is_some();
            rollup.push(change.is_some_and(|&(_, count)| count));
            paths.push(change.is_some_and(|&(path, _)| path));
            // A changed sort key can shift at most one unaffected id across
            // the picker's limit. The tree itself has no such limit.
            if i >= cap {
                if change.is_some_and(|&(branch, _)| branch) || i < cap + branches {
                    displaced.push(f.id.clone());
                }
            } else if i >= cap.saturating_sub(branches) && crosses_limit {
                picker[i] = true;
            }
        }
        // A capped path must not cap the number of levels that contribute
        // to visible counts. Walk each edge once in each direction.
        let parent = |i: usize| lines[i].iter().rev().nth(1).copied();
        for &i in order.iter().rev() {
            if let Some(p) = parent(i) {
                counts[p] += counts[i];
                rollup[p] |= rollup[i];
            }
            tree[i] |= rollup[i];
        }
        for &i in &order {
            // A parent that disappeared is no longer in the live lineage.
            let inherited = match parent(i) {
                Some(p) => paths[p],
                None => folders[i]
                    .parent_id
                    .as_deref()
                    .is_some_and(|id| changed.get(id).is_some_and(|&(path, _)| path)),
            };
            paths[i] |= inherited;
            picker[i] |= tree[i] || inherited;
        }
        Self {
            folders,
            lines,
            counts,
            tree,
            picker,
            removed,
            displaced,
        }
    }

    /// The tree is keyed by folder id. Neither a move nor a concurrent insert
    /// can redirect a count patch to a different sibling by changing its index.
    fn tree_patches(&self, reset: bool) -> Vec<Vec<PatchOp>> {
        let budget = COLLECTION_CHUNK_TARGET_BYTES - crate::feed::CHUNK_ENVELOPE_BYTES;
        let path = state_path(TREE_PATH);
        let mut patches = Vec::new();
        let mut entries = Vec::new();
        let mut left = budget;
        let flush = |patches: &mut Vec<Vec<PatchOp>>, entries: &mut Vec<(String, CborValue)>| {
            let values = std::mem::take(entries);
            let op = if reset && patches.is_empty() {
                PatchOpKind::Set {
                    value: CborValue::Map(
                        values
                            .into_iter()
                            .map(|(id, v)| (CborValue::Text(id), v))
                            .collect(),
                    ),
                }
            } else {
                PatchOpKind::MergeMap {
                    value: CborMap(values),
                }
            };
            patches.push(vec![PatchOp {
                path: path.clone(),
                op,
            }]);
        };
        let text = |s: &str| CborValue::Text(s.into());
        for (i, f) in self
            .folders
            .iter()
            .enumerate()
            .filter(|(i, _)| reset || self.tree[*i])
        {
            let value = CborValue::Map(vec![
                (
                    text("parent_id"),
                    f.parent_id.as_deref().map(text).unwrap_or(CborValue::Null),
                ),
                (text("position"), text(&f.position)),
                (
                    text("icon"),
                    CborValue::Map(vec![
                        (text("kind"), text("named")),
                        (text("name"), text("folder")),
                    ]),
                ),
                (text("count"), CborValue::U64(self.counts[i])),
                (text("label"), text(&f.name)),
            ]);
            let bytes = crate::ui::encoded_len(&value) + f.id.len() + 9;
            if !entries.is_empty() && left < bytes {
                flush(&mut patches, &mut entries);
                left = budget;
            }
            left = left.saturating_sub(bytes);
            entries.push((f.id.clone(), value));
        }
        if !entries.is_empty() || (reset && patches.is_empty()) {
            flush(&mut patches, &mut entries);
        }
        if reset {
            return patches;
        }
        for id in &self.removed {
            let mut field = path.clone();
            field.segments.push(PathSegment::Key(id.clone()));
            let op = PatchOp {
                path: field,
                op: PatchOpKind::Delete,
            };
            let bytes = crate::ui::encoded_len(&op);
            if patches.is_empty() || left < bytes {
                patches.push(Vec::new());
                left = budget;
            }
            left = left.saturating_sub(bytes);
            patches.last_mut().expect("patch reserved").push(op);
        }
        patches
    }

    /// The picker needs descendants for the scope filter and ancestry marks
    /// for excluding a moved branch. Only build these arrays for emitted rows.
    fn collection_items(&self) -> Vec<CborValue> {
        let mut subtrees = vec![Vec::new(); self.folders.len().min(COLLECTION_MAX as usize)];
        for (i, line) in self.lines.iter().enumerate() {
            for &above in &line[..line.len() - 1] {
                if above < subtrees.len() && self.picker[above] {
                    subtrees[above].push(i);
                }
            }
        }
        let text = |s: &str| CborValue::Text(s.into());
        subtrees
            .into_iter()
            .enumerate()
            .filter(|(i, _)| self.picker[*i])
            .map(|(i, subtree)| {
                let f = &self.folders[i];
                let line = &self.lines[i];
                let ids = std::iter::once(i)
                    .chain(subtree)
                    .map(|j| text(&self.folders[j].id))
                    .collect();
                let mut item = vec![
                    (text("id"), text(&f.id)),
                    (text("title"), text(&path(self.folders, line))),
                    (text("name"), text(&f.name)),
                    (text("count"), CborValue::U64(self.counts[i])),
                    (text("subtree"), CborValue::Array(ids)),
                    (text("level"), CborValue::U64(line.len() as u64 - 1)),
                ];
                item.extend((0..).zip(line).map(|(n, &j)| {
                    (
                        text(&level_field(n)),
                        CborValue::U64(crate::feed::item_mark(&self.folders[j].id)),
                    )
                }));
                CborValue::Map(item)
            })
            .collect()
    }
}

/// Ancestor paths and a parent-first order. Concurrent moves on separate
/// replicas can create a cycle. Tree and picker both use its smallest id as root.
fn lineages(folders: &[Folder]) -> (Vec<Vec<usize>>, Vec<usize>) {
    let index: HashMap<&str, usize> = folders
        .iter()
        .enumerate()
        .map(|(i, f)| (f.id.as_str(), i))
        .collect();
    let mut parents: Vec<_> = folders
        .iter()
        .map(|f| index.get(f.parent_id.as_deref()?).copied())
        .collect();
    let mut seen = vec![usize::MAX; folders.len()];
    for i in 0..folders.len() {
        let mut at = Some(i);
        while let Some(p) = at {
            if seen[p] == i {
                let mut root = p;
                let mut q = parents[p];
                while let Some(k) = q.filter(|&k| k != p) {
                    if folders[k].id < folders[root].id {
                        root = k;
                    }
                    q = parents[k];
                }
                parents[root] = None;
                break;
            }
            if seen[p] != usize::MAX {
                break;
            }
            seen[p] = i;
            at = parents[p];
        }
    }
    let mut lines = vec![Vec::<usize>::new(); folders.len()];
    let mut order = Vec::with_capacity(folders.len());
    let mut pending = Vec::new();
    for i in 0..folders.len() {
        let mut at = Some(i);
        while let Some(k) = at.filter(|&k| lines[k].is_empty()) {
            pending.push(k);
            at = parents[k];
        }
        while let Some(k) = pending.pop() {
            let path = parents[k].map_or(&[][..], |p| &lines[p][..]);
            let start = path.len().saturating_sub(MAX_DEPTH);
            let mut line = Vec::with_capacity(path.len() - start + 1);
            line.extend_from_slice(&path[start..]);
            line.push(k);
            lines[k] = line;
            order.push(k);
        }
    }
    (lines, order)
}

/// Search choices use the same path as the sidebar even for duplicate names.
pub(crate) fn named_paths(folders: &[Folder]) -> impl Iterator<Item = (&Folder, String)> {
    folders
        .iter()
        .zip(lineages(folders).0)
        .map(|(folder, line)| (folder, path(folders, &line)))
}

/// "A / B / C" of a lineage, or "… / B / C" with the ancestors nearest to the
/// folder that fit [`PATH_MAX_CHARS`].
fn path(folders: &[Folder], line: &[usize]) -> String {
    let mut names: Vec<&str> = Vec::with_capacity(line.len());
    let mut chars = 0;
    for &i in line.iter().rev() {
        let name = folders[i].name.as_str();
        chars += name.chars().count() + PATH_SEPARATOR.len();
        if !names.is_empty() && chars > PATH_MAX_CHARS {
            names.push("\u{2026}");
            break;
        }
        names.push(name);
    }
    names.reverse();
    names.join(PATH_SEPARATOR)
}

// =============================================================================
// Reads
// =============================================================================

/// Live folders of `owner` with direct live-note counts. Pure - tested on
/// SQLite.
fn tree_list(owner: &str, from: Option<i64>) -> ListRead {
    let mut list = ListRead {
        sql: "SELECT ROW_NUMBER() OVER (ORDER BY f.position, f.id) AS rn, \
                     f.id, f.parent_id, f.name, f.position, \
                     (SELECT COUNT(*) FROM notes n WHERE n.owner_user_id = f.owner_user_id \
                        AND n.folder_id = f.id AND n.deleted_at IS NULL) \
              FROM folders f WHERE f.owner_user_id = ? AND f.deleted_at IS NULL"
            .into(),
        params: vec![SqlValue::String(owner.to_string())],
        columns: 5,
    };
    if let Some(start) = from {
        // A rename needs the ancestor names and this branch. Counts and scope
        // filters also need the other descendants of each affected ancestor.
        // Only a window crossing the picker limit needs the global positions.
        list.sql.push_str(&format!("
            AND (
              (SELECT COUNT(*) FROM folders WHERE owner_user_id=? AND deleted_at IS NULL)
                + (SELECT COUNT(*) FROM note_folder_changes d WHERE d.owner_user_id=? AND d.seq>?
                    AND NOT EXISTS (SELECT 1 FROM folders live WHERE live.id=d.folder_id
                                    AND live.owner_user_id=d.owner_user_id AND live.deleted_at IS NULL)) > {COLLECTION_MAX}
              OR f.id IN (
                WITH RECURSIVE
                  changed(id,owner,rollup) AS (
                    SELECT folder_id,owner_user_id,count_seq>? FROM note_folder_changes WHERE owner_user_id=? AND seq>?
                  ),
                  path(id,owner,rollup) AS (
                    SELECT * FROM changed UNION
                    SELECT p.parent_id,a.owner,a.rollup FROM path a
                      JOIN folders p ON p.id=a.id AND p.owner_user_id=a.owner
                      WHERE p.deleted_at IS NULL AND p.parent_id IS NOT NULL
                  ),
                  branch(id,owner) AS (
                    SELECT id,owner FROM changed UNION
                    SELECT id,owner FROM path WHERE rollup UNION
                    SELECT child.id,b.owner FROM branch b JOIN folders child
                      ON child.parent_id=b.id AND child.owner_user_id=b.owner
                      WHERE child.deleted_at IS NULL
                  )
                SELECT id FROM path UNION ALL SELECT id FROM branch
              )
            )"));
        list.params.extend([
            SqlValue::String(owner.into()),
            SqlValue::String(owner.into()),
            SqlValue::I64(start),
            SqlValue::I64(start),
            SqlValue::String(owner.into()),
            SqlValue::I64(start),
        ]);
    }
    list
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
    run_list(&tree_list(owner, None)).map(|rows| parse_tree(&rows))
}

fn change_list(owner: &str, from: i64) -> ListRead {
    ListRead {
        sql: "SELECT folder_id,folder_id,branch_seq>?,count_seq>? FROM note_folder_changes \
              WHERE owner_user_id=? AND seq>?"
            .into(),
        params: vec![
            SqlValue::I64(from),
            SqlValue::I64(from),
            SqlValue::String(owner.into()),
            SqlValue::I64(from),
        ],
        columns: 3,
    }
}

enum Audience {
    /// A reported collection cursor alone cannot restore the tree of a fresh shell.
    Panel {
        epoch: u64,
        cursor: Option<u64>,
        new_shell: bool,
    },
    Actor,
    Owner,
}

pub(crate) fn catch_up(
    owner: &str,
    epoch: u64,
    cursor: Option<u64>,
    new_shell: bool,
) -> Result<(), NotesError> {
    send_window(
        owner,
        Audience::Panel {
            epoch,
            cursor,
            new_shell,
        },
    )
}

pub(crate) fn publish(owner: &str) -> Result<(), NotesError> {
    send_window(owner, Audience::Actor)
}

/// The service may render to an audience. Stamped calls can address only their panel.
pub(crate) fn send_tree_to(owner: &str) -> Result<(), NotesError> {
    send_window(owner, Audience::Owner)
}

fn send_window(owner: &str, audience: Audience) -> Result<(), NotesError> {
    // Read the clock before the snapshot. A concurrent change can be present in
    // both this and the next window, but can never fall between them.
    let row = sql_query_one(
        "SELECT seq,COALESCE((SELECT seq FROM note_feed_marks WHERE name='folder:'||?1),0), \
         COALESCE((SELECT MAX(seq) FROM note_folder_changes WHERE owner_user_id=?1),0) \
         FROM note_feed_clock WHERE id=1",
        &[SqlValue::String(owner.into())],
    )
    .map_err(|e| NotesError::internal("folder clock", e))?
    .unwrap_or_default();
    let [SqlValue::I64(clock), SqlValue::I64(delivered), SqlValue::I64(last)] = row.as_slice()
    else {
        return Err(NotesError::internal("folder tree", "clock missing"));
    };
    let (epoch, from) = match audience {
        Audience::Panel { epoch, cursor, .. } => (
            epoch,
            cursor
                .and_then(crate::feed::clock_of)
                .filter(|c| c <= clock),
        ),
        Audience::Actor => (
            crate::ui::panel_epoch(),
            crate::feed::panel_cursor(FOLDERS)?
                .and_then(crate::feed::clock_of)
                .filter(|c| c <= clock),
        ),
        Audience::Owner => (0, Some(*delivered)),
    };
    let new_tree = from.is_none()
        || matches!(
            audience,
            Audience::Panel {
                new_shell: true,
                ..
            }
        );
    let current = from.is_some_and(|start| start >= *last);
    if current && !new_tree {
        return Ok(());
    }
    let (folders, changes) = match from {
        Some(start) if !current => {
            let rows =
                crate::db::read_lists(&[tree_list(owner, Some(start)), change_list(owner, start)])?;
            (parse_tree(&rows[0]), rows.into_iter().nth(1))
        }
        _ => (tree_of(owner)?, None),
    };
    let mut window = Window::new(&folders, changes.as_deref());
    let patches = window.tree_patches(new_tree);
    let deltas = match from {
        Some(_) if current => Vec::new(),
        Some(start) => {
            let items = window.collection_items();
            window.removed.append(&mut window.displaced);
            crate::feed::change_deltas(FOLDERS, epoch, start, *clock, items, window.removed)?
        }
        None => crate::feed::reset_deltas(FOLDERS, epoch, *clock, window.collection_items())?,
    };
    for ops in patches {
        if matches!(audience, Audience::Owner) {
            let patch = UiPayload::StatePatch(StatePatch {
                addon_id: crate::ui::ADDON_ID.into(),
                panel_id: crate::ui::PANEL_ID.into(),
                panel_epoch: epoch,
                base_revision: 0,
                new_revision: 0,
                ops,
            });
            let _ = ui::render_to(&patch, &[owner]);
        } else {
            crate::ui::send_state_patch(ops);
        }
    }
    for delta in deltas {
        let payload = UiPayload::CollectionDelta(delta);
        if matches!(audience, Audience::Owner) {
            let _ = ui::render_to(&payload, &[owner]);
        } else {
            crate::ui::send(payload);
        }
    }
    Ok(())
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
    let mut statements = Vec::new();
    let id = plan_create(ctx, parent, &name, &mut statements)?;
    run_transaction(&statements).map_err(|e| NotesError::internal("folder write", e))?;
    Ok(id)
}

/// An import's parent can be another insert in the same transaction.
/// Its per-segment guards validate the whole path before publication.
pub(crate) fn plan_create(
    ctx: &UserCtx,
    parent: Option<&str>,
    name: &str,
    statements: &mut Vec<(String, Vec<SqlValue>)>,
) -> Result<String, NotesError> {
    let id = crate::db::new_id("folder")?;
    let position = append_position(ctx, parent)?;
    let org = crate::db::org_id()?;
    let stamp = owner_stamp(&ctx.user_id)?;
    let (sql, params) = insert_stmt(&id, &org, &ctx.user_id, parent, name, &position, &stamp);
    statements.push((sql.into(), params));
    Ok(id)
}

pub fn rename(ctx: &UserCtx, id: &str, name: &str) -> Result<(), NotesError> {
    let name = validate_name(name)?;
    owned_live(ctx, id)?;
    let stamp = owner_stamp(&ctx.user_id)?;
    run_transaction(&[update_stmt(id, &[FolderField::Name(&name)], &stamp)])
        .map_err(|e| NotesError::internal("folder write", e))
}

// A move within the same shared branch changes neither the audience nor
// the signed proofs. UNION bounds traversal during a replicated cycle.
const CHANGES_ACCESS: &str = "WITH RECURSIVE path(side,id) AS (
    SELECT 0,?2 UNION SELECT 1,?3
    UNION SELECT p.side,f.parent_id FROM path p JOIN folders f ON f.id=p.id
     WHERE f.owner_user_id=?1 AND f.deleted_at IS NULL AND f.parent_id IS NOT NULL
) SELECT 1 FROM path p JOIN folders f ON f.id=p.id
   WHERE f.owner_user_id=?1 AND f.deleted_at IS NULL AND EXISTS (
       SELECT 1 FROM folder_shares s WHERE s.folder_id=p.id AND s.created_by=?1 AND s.revoked=0
   ) GROUP BY p.id HAVING count(*)=1 LIMIT 1";

fn apply_move(
    ctx: &UserCtx,
    folder: bool,
    id: &str,
    from: Option<&str>,
    to: Option<&str>,
    statements: &[(String, Vec<SqlValue>)],
) -> Result<(), NotesError> {
    let value = |s: Option<&str>| s.map_or(SqlValue::Null, |v| SqlValue::String(v.into()));
    let changes = from != to
        && sql_query_one(
            CHANGES_ACCESS,
            &[
                SqlValue::String(ctx.user_id.clone()),
                value(from),
                value(to),
            ],
        )
        .map_err(|e| NotesError::internal("move access", e))?
        .is_some();
    let write = || run_transaction(statements);
    if changes {
        use tentaflow_addon_sdk::KnowledgeAuditKind;
        let action = if folder {
            KnowledgeAuditKind::FolderMove
        } else {
            KnowledgeAuditKind::DocumentMove
        };
        crate::db::sharing::apply_access_change(ctx, folder, id, action, write, None)
    } else {
        write()
    }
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
    let old_parent = parents
        .iter()
        .find(|(key, _)| key == id)
        .and_then(|(_, parent)| parent.as_deref());
    apply_move(
        ctx,
        true,
        id,
        old_parent,
        new_parent,
        &[update_stmt(
            id,
            &[FolderField::Place(new_parent, &position)],
            &stamp,
        )],
    )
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
    apply_move(
        ctx,
        false,
        note_id,
        note.folder_id.as_deref(),
        folder,
        &[
            crate::db::props_guard_stmt(note_id, note.feed_seq),
            crate::db::lww_update_stmt(
                note_id,
                &[crate::db::Field::Folder(folder)],
                &stamp,
                stamp.ms / 1000,
            ),
        ],
    )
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
    apply_move(
        ctx,
        false,
        id,
        None,
        Some(folder),
        &[initial_folder_stmt(ctx, id, folder, &stamp)],
    )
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
        let ids = batch.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        crate::trash::after_trash(&ids);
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
    fn only_a_change_of_live_grant_paths_needs_a_move_revocation() {
        let db = testdb::migrated();
        db.execute_batch(
            "INSERT INTO folders(id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
             VALUES ('team','org','a',NULL,'Team','a',1,1),
                    ('one','org','a','team','One','b',1,1),
                    ('two','org','a','team','Two','c',1,1),
                    ('mine','org','a',NULL,'Private','d',1,1);
             INSERT INTO folder_shares(folder_id,subject_type,subject_id,access,created_by,created_at,revoked,share_ms,share_by,[grant])
             VALUES ('team','project','p','write','a',1,0,1,'origin',X'01'),
                    ('mine','user','b','read','a',1,1,1,'origin',NULL);"
        ).unwrap();
        let changes = |from: Option<&str>, to: Option<&str>| {
            db.prepare(CHANGES_ACCESS)
                .unwrap()
                .exists(rusqlite::params!["a", from, to])
                .unwrap()
        };
        assert!(!changes(Some("one"), Some("two")));
        assert!(!changes(Some("mine"), None));
        assert!(changes(Some("one"), Some("mine")));
        assert!(changes(None, Some("two")));
        db.execute_batch(
            "UPDATE folder_shares SET revoked=0,[grant]=X'02' WHERE folder_id='mine';",
        )
        .unwrap();
        assert!(changes(Some("mine"), None));
        db.execute_batch("UPDATE folders SET deleted_at=2 WHERE id='team'")
            .unwrap();
        assert!(!changes(Some("one"), None));
    }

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
        let tree = parse_tree(&testdb::list_rows(&conn, &tree_list("u1", None)));
        assert_eq!(
            tree.iter()
                .map(|f| (f.id.as_str(), f.note_count))
                .collect::<Vec<_>>(),
            vec![("a", 1), ("b", 1), ("z", 0)]
        );
        let window = Window::new(&tree, None);
        let nodes = applied(&window.tree_patches(true));
        assert_eq!(nodes.len(), 3);
        let CborValue::Map(a) = &nodes["a"] else {
            panic!()
        };
        let CborValue::Map(b) = &nodes["b"] else {
            panic!()
        };
        assert_eq!(field(b, "parent_id"), CborValue::Text("a".into()));
        assert_eq!(field(a, "label"), CborValue::Text("A".into()));
        // Its own note plus the one in its subfolder `b`.
        assert_eq!(field(a, "count"), CborValue::U64(2));
        // The list of `a` matches the notes of `a` and `b` (one condition).
        let items = window.collection_items();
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
        // The move dialog of `a` leaves out what carries its mark, also
        // after another tab made the list start with a new folder.
        let mark = field(item, &level_field(0));
        let mut later = tree.clone();
        later.insert(0, folder("new", None, "Nowy"));
        for (folders, expected) in [(tree, vec!["z"]), (later, vec!["new", "z"])] {
            let offered: Vec<CborValue> = Window::new(&folders, None)
                .collection_items()
                .iter()
                .filter_map(|i| {
                    let CborValue::Map(i) = i else { panic!() };
                    (field(i, &level_field(0)) != mark).then(|| field(i, "id"))
                })
                .collect();
            let expected: Vec<CborValue> = expected
                .into_iter()
                .map(|id| CborValue::Text(id.into()))
                .collect();
            assert_eq!(offered, expected);
        }
    }

    fn folder(id: &str, parent: Option<&str>, name: &str) -> Folder {
        Folder {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            name: name.into(),
            position: "i".into(),
            note_count: 1,
        }
    }

    fn field(m: &[(CborValue, CborValue)], k: &str) -> CborValue {
        m.iter()
            .find(|(key, _)| *key == CborValue::Text(k.into()))
            .map(|(_, v)| v.clone())
            .unwrap()
    }

    fn applied(patches: &[Vec<PatchOp>]) -> HashMap<String, CborValue> {
        let mut nodes = HashMap::new();
        apply(&mut nodes, patches);
        nodes
    }

    fn apply(nodes: &mut HashMap<String, CborValue>, patches: &[Vec<PatchOp>]) {
        for op in patches.iter().flatten() {
            match &op.op {
                PatchOpKind::Set {
                    value: CborValue::Map(map),
                } => {
                    assert_eq!(op.path, state_path(TREE_PATH));
                    nodes.clear();
                    for (id, value) in map {
                        let CborValue::Text(id) = id else { panic!() };
                        nodes.insert(id.clone(), value.clone());
                    }
                }
                PatchOpKind::MergeMap { value } => {
                    assert_eq!(op.path, state_path(TREE_PATH));
                    nodes.extend(value.0.iter().cloned());
                }
                PatchOpKind::Delete => {
                    let Some(PathSegment::Key(id)) = op.path.segments.last() else {
                        panic!()
                    };
                    nodes.remove(id);
                }
                other => panic!("{other:?}"),
            }
        }
    }

    /// Core refuses a message over its size or nesting limit whole, and the
    /// browser a path over 32 segments: no shape of the folders a user may
    /// make loses them their folder list.
    #[test]
    fn the_largest_folder_lists_fit_their_messages() {
        let name = "\u{1f5c2}".repeat(NAME_MAX_CHARS);
        validate_name(&name).unwrap();
        let chains = |depth: usize| -> Vec<Folder> {
            (0..COLLECTION_MAX as usize)
                .map(|i| {
                    let id = |i: usize| format!("folder_{i:032x}");
                    let parent = (i % depth > 0).then(|| id(i - 1));
                    folder(&id(i), parent.as_deref(), &name)
                })
                .collect()
        };
        for folders in [chains(1), chains(10), chains(MAX_DEPTH)] {
            let window = Window::new(&folders, None);
            let patches = window.tree_patches(true);
            for ops in &patches {
                let message = minicbor::to_vec(UiPayload::StatePatch(StatePatch {
                    addon_id: crate::ui::ADDON_ID.into(),
                    panel_id: crate::ui::PANEL_ID.into(),
                    panel_epoch: u64::MAX,
                    base_revision: 0,
                    new_revision: u64::MAX,
                    ops: ops.clone(),
                }))
                .unwrap();
                assert!(message.len() <= COLLECTION_CHUNK_TARGET_BYTES);
                tentaflow_sdk_spec::protocol::canonical::validate_canonical(&message).unwrap();
                assert!(ops.iter().all(|op| op.path.segments.len() <= 32));
            }
            assert_eq!(applied(&patches).len(), folders.len());
            let deltas =
                crate::feed::reset_deltas(FOLDERS, 1, 7, window.collection_items()).unwrap();
            let mut at = None;
            let mut listed = 0;
            for delta in &deltas {
                delta.validate().unwrap();
                assert!(crate::ui::encoded_len(delta) <= COLLECTION_CHUNK_TARGET_BYTES);
                assert!(at.is_none_or(|at| delta.base_seq == at));
                // Never below the previous version, whose window ends there.
                assert!(delta.base_seq >= crate::feed::wire_seq(6));
                at = Some(delta.seq);
                listed += delta.upserts.len();
            }
            assert_eq!(at, Some(crate::feed::wire_seq(7)));
            assert_eq!(listed, folders.len());
        }
    }

    /// A delayed tab must end up with the exact projection of a fresh open,
    /// even when the last write hid the kind of a preceding structural change.
    #[test]
    fn folder_windows_cover_both_sides_of_moves_without_replacing_other_roots() {
        let conn = testdb::migrated();
        conn.execute_batch(
            "INSERT INTO folders (id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
             VALUES ('a','o','me',NULL,'A','i',1,1),('b','o','me','a','B','i',1,1),
                    ('c','o','me','b','C','i',1,1),('d','o','me',NULL,'D','i',1,1),
                    ('idle','o','me',NULL,'E','i',1,1);
             INSERT INTO notes(id,org_id,owner_user_id,folder_id,title,created_at,updated_at)
                VALUES ('n','o','me','c','N',1,1);"
        ).unwrap();
        let read = || parse_tree(&testdb::list_rows(&conn, &tree_list("me", None)));
        let clock = || testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock");
        let by_id = |items: Vec<CborValue>| {
            items
                .into_iter()
                .map(|item| {
                    let CborValue::Map(fields) = &item else {
                        panic!()
                    };
                    let CborValue::Text(id) = field(fields, "id") else {
                        panic!()
                    };
                    (id, item)
                })
                .collect::<HashMap<_, _>>()
        };
        let initial = read();
        let base = Window::new(&initial, None);
        let mut tree = applied(&base.tree_patches(true));
        let mut picker = by_id(base.collection_items());
        for sql in [
            "UPDATE folders SET name='Leaf' WHERE id='c';",
            "UPDATE folders SET name='Project' WHERE id='a';",
            "UPDATE folders SET parent_id='d', name='Nested' WHERE id='b';
             UPDATE notes SET folder_id='b' WHERE id='n';",
            "UPDATE folders SET parent_id='a' WHERE id='b';
             UPDATE folders SET parent_id='d' WHERE id='b';",
            "UPDATE folders SET deleted_at=3 WHERE id='b';",
            "UPDATE folders SET deleted_at=NULL WHERE id='b';",
            "DELETE FROM folders WHERE id='b';",
        ] {
            let at = clock();
            conn.execute_batch(sql).unwrap();
            let lists = [tree_list("me", Some(at)), change_list("me", at)];
            let rows = testdb::rows(&conn, &crate::db::lists_stmt(&lists));
            let pages = crate::db::split_lists(&lists, rows);
            let page = parse_tree(&pages[0]);
            assert!(!page.iter().any(|f| f.id == "idle"));
            let window = Window::new(&page, Some(&pages[1]));
            let patches = window.tree_patches(false);
            assert!(patches.iter().flatten().all(|op| match &op.op {
                PatchOpKind::MergeMap { value } => value.0.iter().all(|(id, _)| id != "idle"),
                PatchOpKind::Delete => true,
                _ => false,
            }));
            apply(&mut tree, &patches);
            let upserts = by_id(window.collection_items());
            assert!(!upserts.contains_key("idle"));
            picker.extend(upserts);
            for id in window.removed {
                picker.remove(&id);
            }
            let folders = read();
            let full = Window::new(&folders, None);
            assert_eq!(tree, applied(&full.tree_patches(true)), "{sql}");
            assert_eq!(picker, by_id(full.collection_items()), "{sql}");
        }
    }

    /// Two nodes can each move one of two folders under the other.
    #[test]
    fn a_cycle_of_parents_still_lists_both_folders() {
        let folders = [folder("a", Some("b"), "A"), folder("b", Some("a"), "B")];
        let window = Window::new(&folders, None);
        assert_eq!(window.collection_items().len(), 2);
        assert_eq!(window.lines, vec![vec![0], vec![0, 1]]);
        assert_eq!(window.counts, [2, 1]);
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
            project_ids: Vec::new(),
        };
        testdb::exec(
            &conn,
            &insert_stmt("f", "o", "u1", None, "F", "i", &st(100, "a")),
        );
        testdb::exec(
            &conn,
            &crate::db::insert_note_stmt("n", "o", "u1", None, "{}", &st(100, "a")),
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
