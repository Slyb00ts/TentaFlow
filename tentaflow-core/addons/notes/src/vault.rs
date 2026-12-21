// ============ File: vault.rs - Import and export a user's Markdown vault through bounded file-store transfers ============

mod markdown;
mod placement;

use std::collections::{BTreeMap, HashMap, HashSet};

use tentaflow_addon_sdk::ui_v1::Command;
use tentaflow_addon_sdk::{
    file_archive, sql_query, sql_query_one, AbiError, FileArchiveAction as Action,
    FileArchiveArgs as Args, FileArchiveAsset, FileArchiveOutput, SqlValue,
};

use crate::db::{self, UserCtx};
use crate::errors::NotesError;
use crate::index::{self, ATTACHMENTS_STORE};
use crate::{folders, trash, ui, ui_workspace};
use markdown::{asset_url, is_document, safe_name, Document};

fn archive(action: Action, args: Args) -> Result<FileArchiveOutput, NotesError> {
    file_archive(ATTACHMENTS_STORE, action, args).map_err(|error| match (action, error) {
        (_, AbiError::Permission) => NotesError::NoWrite,
        (_, AbiError::NoAvailableTarget | AbiError::Timeout) => NotesError::StorageUnavailable,
        (_, AbiError::QuotaExceeded) => NotesError::JobQuota,
        (Action::Open | Action::Read, _) => NotesError::VaultInvalid,
        (Action::Stage | Action::Append | Action::Copy | Action::Commit, _) => {
            NotesError::VaultFiles
        }
        _ => NotesError::internal("file archive", error),
    })
}

pub fn close(handle: &str) -> Result<(), NotesError> {
    archive(
        Action::Close,
        Args {
            handle: handle.into(),
            ..Args::default()
        },
    )?;
    Ok(())
}

pub fn open_import(
    staged: String,
    filename: String,
) -> Result<(String, Vec<u32>, bool), NotesError> {
    let path = if filename.to_ascii_lowercase().ends_with(".zip") {
        String::new()
    } else if !filename.contains(['/', '\\']) && is_document(&filename) {
        filename
    } else {
        return Err(NotesError::VaultInvalid);
    };
    let opened = archive(
        Action::Open,
        Args {
            handle: staged,
            path,
            ..Args::default()
        },
    )?;
    let indices: Vec<_> = opened
        .paths
        .iter()
        .enumerate()
        .filter_map(|(i, path)| is_document(path).then_some(i as u32))
        .collect();
    if indices.is_empty() {
        let _ = close(&opened.handle);
        return Err(NotesError::VaultEmpty);
    }
    let folders = indices
        .iter()
        .any(|&i| opened.paths[i as usize].contains('/'));
    Ok((opened.handle, indices, folders))
}

pub fn release(
    ctx: &UserCtx,
    handle: &str,
    imported: bool,
    folders: bool,
) -> Result<(), NotesError> {
    let closed = close(handle);
    if imported {
        // Catch up once per batch. Per-document sends would repeatedly
        // encode the same unacknowledged feed window on large imports.
        if let Err(e) = crate::feed::send_own(ctx, &[]) {
            ui::log_error(&e);
        }
        if folders {
            ui_workspace::send_folder_tree(ctx);
            placement::release(ctx, handle)?;
        }
    }
    closed
}

/// Each call owns one whole note. A rate-limited import waits before
/// staging its first attachment or creating any folder or document.
pub fn import(ctx: &UserCtx, handle: &str, index: u32) -> Result<bool, NotesError> {
    let entry = archive(
        Action::Read,
        Args {
            handle: handle.into(),
            index,
            ..Args::default()
        },
    )?;
    let path = entry.paths.first().ok_or(NotesError::VaultInvalid)?;
    if let Some((folder, _)) = path.rsplit_once('/') {
        for name in folder.split('/') {
            folders::validate_name(name)?;
        }
    }
    let body = std::str::from_utf8(&entry.content).map_err(|_| NotesError::VaultInvalid)?;
    let doc = Document::parse(path, body, |reference| {
        let found = archive(
            Action::Resolve,
            Args {
                handle: handle.into(),
                index,
                path: reference.into(),
                ..Args::default()
            },
        )?;
        Ok(found.index.zip(found.paths.into_iter().next()))
    })?;
    if doc.files.len() > entry.max_commits as usize {
        return Err(NotesError::VaultFiles);
    }
    if doc.files.len() > entry.available_commits as usize {
        return Ok(false);
    }
    // Only the server chooses the fresh scope. Stage computes the same
    // digest-bound file id as commit, so the first Yjs update already has
    // the final links and there is no second edit racing a collaborator.
    let id = db::new_id("note")?;
    let mut ids = HashMap::new();
    for (&index, name) in &doc.files {
        let file = archive(
            Action::Stage,
            Args {
                handle: handle.into(),
                index,
                scope_id: id.clone(),
                mime: markdown::mime(name).into(),
                ..Args::default()
            },
        )?;
        ids.insert(index, file.file_id);
    }
    let content = doc.content(&ids)?;
    // Keep every byte private until all files and aliases are ready.
    let new = db::NewNote {
        title: doc.title,
        content,
        folder_id: None,
        tags: doc.tags,
        props_json: doc.props_json,
    };
    let aliases: Vec<_> = doc
        .aliases
        .into_iter()
        .map(|alias| index::alias_stmt(&id, alias, db::now_unix()))
        .collect();
    create_with_files(
        ctx,
        &id,
        &new,
        (!ids.is_empty()).then_some(handle),
        &aliases,
    )?;
    placement::place(ctx, handle, path, &id)?;
    Ok(true)
}

fn create_with_files(
    ctx: &UserCtx,
    id: &str,
    note: &db::NewNote,
    grant: Option<&str>,
    aliases: &[(String, Vec<SqlValue>)],
) -> Result<(), NotesError> {
    db::create_doc(ctx, id, note)?;
    let finish = || -> Result<(), NotesError> {
        if let Some(handle) = grant {
            archive(
                Action::Commit,
                Args {
                    handle: handle.into(),
                    scope_id: id.into(),
                    ..Default::default()
                },
            )?;
        }
        if !aliases.is_empty() {
            db::run_transaction(aliases)?;
        }
        Ok(())
    };
    if let Err(e) = finish() {
        // The parent must exist before its files. If committing one fails,
        // hide the incomplete note through the normal, recoverable trash path.
        trash::move_to_trash(ctx, &[id.to_owned()])?;
        ui_workspace::after_trash_change(ctx, id, false);
        return Err(e);
    }
    Ok(())
}

pub(crate) fn from_template(
    ctx: &UserCtx,
    source: &db::WriteTarget,
    mut note: db::NewNote,
) -> Result<Option<String>, NotesError> {
    if !source.is_owner || source.trashed || source.purged || !source.can_read {
        return Err(NotesError::TemplateMissing);
    }
    let id = db::new_id("note")?;
    let files = attachments(&source.id)?;
    let assets = files
        .into_iter()
        .map(|(file_id, name)| FileArchiveAsset {
            file_id,
            path: safe_name(&name),
        })
        .collect::<Vec<_>>();
    let mut links = BTreeMap::new();
    let grant = if assets.is_empty() {
        None
    } else {
        let copy = archive(
            Action::Copy,
            Args {
                source_scope_id: source.id.clone(),
                scope_id: id.clone(),
                assets: assets.clone(),
                ..Default::default()
            },
        )?;
        // No target or transfer is retained while a peer supplies the file.
        // Another attempt resolves the source and its live access again.
        if copy.pending {
            return Ok(None);
        }
        for (original, target) in assets.into_iter().zip(copy.target_ids) {
            links.insert(original.file_id, format!("att:{target}"));
        }
        Some(copy.handle)
    };
    let mut create = || {
        note.content = markdown::rewrite_links(&note.content, &links, &BTreeMap::new()).0;
        let current = db::write_target(ctx, &source.id)?;
        if !current.is_owner
            || current.trashed
            || current.purged
            || current.materialization_pending
            || current.feed_seq != source.feed_seq
            || current.content_sha256 != source.content_sha256
        {
            return Err(NotesError::PropertiesChanged);
        }
        create_with_files(ctx, &id, &note, grant.as_deref(), &[])
    };
    let result = create();
    if let Some(handle) = grant {
        let _ = close(&handle);
    }
    result?;
    ui_workspace::publish_change(ctx, &id);
    Ok(Some(id))
}

fn attachments(id: &str) -> Result<Vec<(String, String)>, NotesError> {
    sql_query(
        "SELECT id, name FROM attachments WHERE note_id=? AND deleted_at IS NULL ORDER BY id",
        &[SqlValue::String(id.into())],
    )
    .map_err(|e| NotesError::internal("vault files", e))?
    .into_iter()
    .map(|row| {
        let value = |i: usize| {
            row.get(i)
                .and_then(SqlValue::as_str)
                .map(str::to_owned)
                .ok_or(NotesError::VaultFiles)
        };
        Ok((value(0)?, value(1)?))
    })
    .collect()
}

pub fn open_export(ctx: &UserCtx) -> Result<(String, u32), NotesError> {
    let count = sql_query_one(
        "SELECT COUNT(*) FROM notes WHERE owner_user_id=? AND deleted_at IS NULL AND purged_at IS NULL",
        &[SqlValue::String(ctx.user_id.clone())],
    ).map_err(|e| NotesError::internal("vault size", e))?
        .and_then(|row| row.first().and_then(SqlValue::as_i64)).unwrap_or_default();
    if count == 0 {
        return Err(NotesError::VaultEmpty);
    }
    let created = archive(Action::Create, Args::default())?;
    Ok((created.handle, count as u32))
}

// Resolve the document and its unambiguous link targets against the same
// folder snapshot. A concurrent delete can leave a live note or subtree
// without its parent. As in the picker, its highest live ancestor is a root.
fn export_paths_stmt(owner: &str, id: &str, folder: Option<&str>) -> (String, Vec<SqlValue>) {
    let candidates = crate::wikilinks::candidates_sql(
        "n.owner_user_id=?2 AND n.purged_at IS NULL",
        "SELECT DISTINCT target_norm AS norm FROM note_wikilinks WHERE src_note_id=?1",
    );
    let sql = format!(
        "WITH RECURSIVE targets AS MATERIALIZED (
           SELECT norm,min(id) AS id FROM ({candidates})
           GROUP BY norm HAVING count(DISTINCT id)=1
         ), paths(norm,basename,folder,components,depth) AS (
           SELECT NULL,NULL,?3,json_array(),0
           UNION ALL
           SELECT t.norm,coalesce(json_extract(n.props_json,'$.vault_name'),v.title),n.folder_id,json_array(),0
             FROM targets t CROSS JOIN notes n ON n.id=t.id JOIN note_view v ON v.note_id=t.id
           UNION ALL
           SELECT p.norm,p.basename,f.parent_id,json_insert(p.components,'$[#]',json_array(f.id,f.name)),p.depth+1
             FROM paths p JOIN folders f ON f.id=p.folder AND f.owner_user_id=?2
             WHERE f.deleted_at IS NULL AND p.depth<64
         ) SELECT norm,basename,components FROM paths p
           WHERE folder IS NULL OR depth=64 OR NOT EXISTS (
             SELECT 1 FROM folders f WHERE f.id=p.folder AND f.owner_user_id=?2 AND f.deleted_at IS NULL
           )"
    );
    (
        sql,
        vec![
            SqlValue::String(id.into()),
            SqlValue::String(owner.into()),
            folder.map_or(SqlValue::Null, |v| SqlValue::String(v.into())),
        ],
    )
}

fn export_paths(
    rows: &[tentaflow_addon_sdk::SqlRow],
    title: &str,
) -> Result<(Vec<String>, BTreeMap<String, String>), NotesError> {
    let mut source = None;
    let mut targets = BTreeMap::new();
    for row in rows {
        let norm = row.first().and_then(SqlValue::as_str);
        let basename = row.get(1).and_then(SqlValue::as_str).unwrap_or(title);
        let components = row
            .get(2)
            .and_then(SqlValue::as_str)
            .ok_or(NotesError::FolderMissing)?;
        let folders: Vec<(String, String)> =
            serde_json::from_str(components).map_err(|_| NotesError::FolderMissing)?;
        let mut path = vec![safe_name(basename)];
        // Leave space for ".md" and a duplicate-name suffix within the
        // archive's 1024-byte, 64-component limit. Retain the nearest folders.
        let mut bytes = path[0].len() + 16;
        let mut seen = HashMap::new();
        for (i, (id, name)) in folders.iter().enumerate() {
            if let Some(first) = seen.insert(id, i) {
                // A replicated cycle has the same root as folders::lineages.
                let root = (first..i).min_by_key(|&j| &folders[j].0).unwrap_or(first);
                path.truncate(root + 2);
                break;
            }
            let name = safe_name(name);
            bytes += name.len() + 1;
            if bytes > 1024 || path.len() == 64 {
                break;
            }
            path.push(name);
        }
        path.reverse();
        if let Some(norm) = norm {
            let path = path.join("/");
            if crate::markup::norm_title(&path) != norm
                && !path.contains(['[', ']', '#', '|'])
                && path.chars().count() <= crate::markup::MAX_TARGET_CHARS
            {
                targets.insert(norm.to_owned(), path);
            }
        } else {
            path.pop();
            source = Some(path);
        }
    }
    Ok((source.ok_or(NotesError::FolderMissing)?, targets))
}

// The next page is selected by owner on every call. Neither a shared note
// nor a trashed document enters the export even if the caller changes the
// cursor. Do not copy a stale materialization just after an editor save.
fn next_sql() -> String {
    format!(
        "SELECT n.id, n.folder_id, v.title, v.content, n.props_json, \
       {}, \
       (SELECT COUNT(*) FROM attachments a WHERE a.note_id=n.id AND a.deleted_at IS NULL), \
       json_extract(n.props_json,'$.vault_name') \
     FROM notes n LEFT JOIN note_view v ON v.note_id=n.id \
     WHERE n.owner_user_id=? AND n.id>? AND n.deleted_at IS NULL AND n.purged_at IS NULL \
     ORDER BY n.id LIMIT 1",
        db::PENDING_SQL
    )
}

pub enum Export {
    Pending,
    Appended(String),
    Done,
}

pub fn export(ctx: &UserCtx, handle: &str, after: &str) -> Result<Export, NotesError> {
    let item = sql_query_one(
        &next_sql(),
        &[
            SqlValue::String(ctx.user_id.clone()),
            SqlValue::String(after.into()),
        ],
    )
    .map_err(|e| NotesError::internal("export read", e))?;
    let Some(row) = item else {
        let grant = archive(
            Action::Finish,
            Args {
                handle: handle.into(),
                ..Args::default()
            },
        )?;
        ui::send_command(Command::Download {
            signed_url_ref: grant.handle,
            filename: "notes.zip".into(),
        });
        return Ok(Export::Done);
    };
    let text = |i| row.get(i).and_then(SqlValue::as_str);
    let id = text(0).ok_or(NotesError::NotFound)?;
    let (Some(title), Some(content)) = (text(2), text(3)) else {
        return Ok(Export::Pending);
    };
    if row.get(5).and_then(SqlValue::as_i64) != Some(0) {
        return Ok(Export::Pending);
    }
    let basename = text(7).unwrap_or(title);
    let (mut path, targets) = if text(1).is_some() || content.contains("[[") {
        let (sql, params) = export_paths_stmt(&ctx.user_id, id, text(1));
        export_paths(
            &sql_query(&sql, &params).map_err(|e| NotesError::internal("export links", e))?,
            basename,
        )?
    } else {
        (Vec::new(), BTreeMap::new())
    };
    let attachments = attachments(id)?;
    if row.get(6).and_then(SqlValue::as_i64) != Some(attachments.len() as i64) {
        return Err(NotesError::VaultFiles);
    }
    let mut assets = Vec::new();
    let mut names = HashSet::new();
    let mut urls = BTreeMap::new();
    for (file_id, name) in attachments {
        let mut name = safe_name(&name);
        while !names.insert(name.to_lowercase()) {
            name = format!("{}-{name}", assets.len());
        }
        let entry = format!("_attachments/{}/{name}", safe_name(id));
        urls.insert(file_id.clone(), asset_url(path.len(), &entry));
        assets.push(FileArchiveAsset {
            file_id,
            path: entry,
        });
    }
    path.push(format!("{}.md", safe_name(basename)));
    let content = markdown::export(title, content, text(4).unwrap_or("{}"), &urls, &targets)?;
    let result = archive(
        Action::Append,
        Args {
            handle: handle.into(),
            path: path.join("/"),
            scope_id: id.into(),
            content,
            assets,
            ..Args::default()
        },
    )?;
    Ok(if result.pending {
        Export::Pending
    } else {
        Export::Appended(id.into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{knowledge, testdb};
    use tentaflow_addon_sdk::KnowledgeFetchInput;

    #[test]
    fn imported_wiki_paths_identify_the_same_target_in_the_graph_and_the_export() {
        let conn = testdb::migrated();
        let source = Document::parse(
            "Work/Start.md",
            "[[Plan#Budget]] and ![[Plan#Details|Details]] and ![[chart.pdf]]",
            |path| {
                Ok(match path {
                    "Plan.md" => Some((1, "Work/Plan.md".into())),
                    "chart.pdf" => Some((2, "Work/chart.pdf".into())),
                    _ => None,
                })
            },
        )
        .unwrap();
        let target = Document::parse(
            "Work/Plan.md",
            "---\ntitle: Quarterly plan\naliases: [Roadmap]\n---\n# Budget",
            |_| Ok(None),
        )
        .unwrap();
        for (id, note) in [("a", source), ("b", target)] {
            let body = note
                .content(&HashMap::from([(2, "file-id".into())]))
                .unwrap();
            let stamp = db::Stamp {
                ms: 1000,
                node: "node".into(),
            };
            testdb::exec(
                &conn,
                &db::insert_note_stmt(id, "org", "alice", None, &note.props_json, &stamp),
            );
            testdb::exec(&conn, &index::provisional_view_stmt(id, &note.title, &body));
            let mut rows =
                index::index_stmts(id, &index::derive(&note.title, &body, &note.tags), None);
            rows.extend(
                note.aliases
                    .into_iter()
                    .map(|name| index::alias_stmt(id, name, 1)),
            );
            testdb::exec_all(&conn, &rows);
        }
        let row = &testdb::rows(
            &conn,
            &(
                next_sql(),
                vec![
                    SqlValue::String("alice".into()),
                    SqlValue::String("a".into()),
                ],
            ),
        )[0];
        assert_eq!(row[2].as_str(), Some("Quarterly plan"));
        assert_eq!(row[7].as_str(), Some("Plan"));

        let fetch = knowledge::fetch_stmt(&KnowledgeFetchInput {
            shared: false,
            source: index::COLLAB_STORE.into(),
            owner: "alice".into(),
            doc_ids: vec!["a".into(), "b".into()],
        });
        let docs = knowledge::fetched_documents(testdb::rows(&conn, &fetch))
            .unwrap()
            .documents;
        let source = docs.iter().find(|doc| doc.doc_id == "a").unwrap();
        let target = docs.iter().find(|doc| doc.doc_id == "b").unwrap();
        assert_eq!(source.metadata.targets, ["work/plan"]);
        assert!(target
            .metadata
            .aliases
            .contains(&source.metadata.targets[0]));
        assert!(target.metadata.aliases.iter().any(|a| a == "roadmap"));
        assert!(source.body.contains("[[Work/Plan#Budget|Plan]]"));
        assert!(source.body.contains("![[Work/Plan#Details|Details]]"));
        assert!(source.body.contains("[chart.pdf](att:file-id)"));
        assert!(!source.metadata.has_image);
        conn.execute_batch(
            "INSERT INTO folders(id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
             VALUES ('private','org','alice',NULL,'Work (2)','a',1,1);
             UPDATE notes SET folder_id='private' WHERE id='b';"
        ).unwrap();
        let paths_for = |owner| {
            export_paths(
                &testdb::rows(&conn, &export_paths_stmt(owner, "a", Some("private"))),
                "Start",
            )
            .unwrap()
        };
        let (dir, paths) = paths_for("alice");
        assert_eq!(dir, ["Work (2)"]);
        let exported = markdown::export(
            "Start",
            &source.body,
            "{}",
            &BTreeMap::from([("file-id".into(), "chart.pdf".into())]),
            &paths,
        )
        .unwrap();
        let body = String::from_utf8(exported).unwrap();
        assert!(body.contains("[[Work (2)/Plan#Budget|Plan]]"));
        assert!(body.contains("![[Work (2)/Plan#Details|Details]]"));
        assert!(body.contains("[chart.pdf](chart.pdf)"));
        assert_eq!(paths_for("bob"), (vec![], BTreeMap::new()));
        conn.execute_batch("UPDATE folders SET deleted_at=3 WHERE id='private'")
            .unwrap();
        let (dir, paths) = paths_for("alice");
        assert!(dir.is_empty());
        assert_eq!(paths["work/plan"], "Plan");
    }
}
