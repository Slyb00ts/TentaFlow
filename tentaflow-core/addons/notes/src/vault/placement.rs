// ============ File: placement.rs - Place completed imports only below a private folder chain ============

use std::collections::HashSet;

use sha2::{Digest, Sha256};
use tentaflow_addon_sdk::{sql_query, sql_query_one, SqlRow, SqlValue};

use crate::{
    db::{self, UserCtx},
    errors::NotesError,
    folders,
    widgets::NAME_MAX_CHARS,
};

type Statement = (String, Vec<SqlValue>);

// Do not persist the live file-store capability in the local database.
fn transfer(handle: &str) -> String {
    hex::encode(Sha256::digest(handle.as_bytes()))
}

pub(super) fn release(ctx: &UserCtx, handle: &str) -> Result<(), NotesError> {
    db::run_transaction(&[(
        "DELETE FROM note_import_paths WHERE (transfer=? AND owner=?) OR expires<=?".into(),
        vec![
            SqlValue::String(transfer(handle)),
            SqlValue::String(ctx.user_id.clone()),
            SqlValue::I64(db::now_unix()),
        ],
    )])
}

struct Segment<'a> {
    key: &'a str,
    owner: &'a str,
    parent: Option<&'a str>,
    source: &'a str,
}

impl Segment<'_> {
    fn lookup(&self) -> Statement {
        (
            "SELECT f.id,f.name,t.source,EXISTS(
                SELECT 1 FROM folder_shares s WHERE s.folder_id=f.id
                AND s.created_by=?1 AND s.revoked=0) AS shared
             FROM folders f LEFT JOIN note_import_paths t
               ON t.transfer=?3 AND t.owner=?1 AND t.folder_id=f.id
               AND t.parent=coalesce(?2,'') AND t.name=f.name
             WHERE f.owner_user_id=?1 AND f.parent_id IS ?2 AND f.deleted_at IS NULL
               AND (f.name=?4 OR t.source=?4)
             ORDER BY shared,CASE WHEN t.source=?4 THEN 0 WHEN t.source IS NULL THEN 1 ELSE 2 END,f.id
             LIMIT 1".into(),
            vec![
                SqlValue::String(self.owner.into()),
                self.parent.map_or(SqlValue::Null, |v| SqlValue::String(v.into())),
                SqlValue::String(self.key.into()),
                SqlValue::String(self.source.into()),
            ],
        )
    }

    fn reusable(&self, row: &SqlRow) -> Option<(String, String)> {
        if row.get(3)?.as_i64()? != 0 || row.get(2)?.as_str().is_some_and(|s| s != self.source) {
            return None;
        }
        Some((row.first()?.as_str()?.into(), row.get(1)?.as_str()?.into()))
    }

    fn resolve(
        &self,
        ctx: &UserCtx,
        statements: &mut Vec<Statement>,
    ) -> Result<(String, String), NotesError> {
        let (sql, params) = self.lookup();
        let existing =
            sql_query_one(&sql, &params).map_err(|e| NotesError::internal("import folder", e))?;
        let name = match existing {
            None => self.source.to_owned(),
            Some(row) => {
                if let Some(private) = self.reusable(&row) {
                    return Ok(private);
                }
                // A colliding shared folder, or a suffix already assigned to a
                // different path of this archive, must never receive this note.
                let names = sql_query(
                    "SELECT name FROM folders WHERE owner_user_id=? AND parent_id IS ? AND deleted_at IS NULL",
                    &params[..2],
                ).map_err(|e| NotesError::internal("import siblings", e))?;
                let names: HashSet<_> = names
                    .iter()
                    .filter_map(|row| row.first()?.as_str())
                    .collect();
                unused_name(self.source, &names)?
            }
        };
        Ok((
            folders::plan_create(ctx, self.parent, &name, statements)?,
            name,
        ))
    }

    fn guard(&self, id: &str, name: &str) -> Statement {
        (
            "INSERT OR REPLACE INTO note_import_paths(transfer,owner,parent,source,folder_id,name,expires)
             VALUES(?,?,?,?,?,?,?)".into(),
            vec![
                SqlValue::String(self.key.into()),
                SqlValue::String(self.owner.into()),
                SqlValue::String(self.parent.unwrap_or_default().into()),
                SqlValue::String(self.source.into()),
                SqlValue::String(id.into()),
                SqlValue::String(name.into()),
                SqlValue::I64(db::now_unix() + 3600),
            ],
        )
    }
}

fn unused_name(base: &str, names: &HashSet<&str>) -> Result<String, NotesError> {
    for number in 2..=names.len() + 2 {
        let suffix = format!(" ({number})");
        let mut name = base
            .chars()
            .take(NAME_MAX_CHARS - suffix.len())
            .collect::<String>();
        name.push_str(&suffix);
        if !names.contains(name.as_str()) {
            return Ok(name);
        }
    }
    Err(NotesError::FolderMissing)
}

fn plan(ctx: &UserCtx, key: &str, path: &str, id: &str) -> Result<Vec<Statement>, NotesError> {
    let mut statements = Vec::new();
    let mut parent = None;
    for dir in path.split('/') {
        let name = folders::validate_name(dir)?;
        let segment = Segment {
            key,
            owner: &ctx.user_id,
            parent: parent.as_deref(),
            source: &name,
        };
        let (folder, actual) = segment.resolve(ctx, &mut statements)?;
        statements.push(segment.guard(&folder, &actual));
        parent = Some(folder);
    }
    // The parent and its files were committed privately. Do not overwrite
    // a manual move or share made from another tab in the meantime.
    let row = sql_query_one(
        "SELECT n.feed_seq,n.folder_ms FROM notes n WHERE n.id=? AND n.owner_user_id=?
         AND n.deleted_at IS NULL AND n.purged_at IS NULL AND n.folder_id IS NULL
         AND n.folder_ms=n.content_ms AND n.folder_by=n.content_by AND n.project_id IS NULL
         AND NOT EXISTS (SELECT 1 FROM effective_note_shares s WHERE s.note_id=n.id AND s.revoked=0)",
        &[SqlValue::String(id.into()),SqlValue::String(ctx.user_id.clone())],
    ).map_err(|e| NotesError::internal("import destination", e))?.ok_or(NotesError::PropertiesChanged)?;
    let value = |i: usize| {
        row.get(i)
            .and_then(SqlValue::as_i64)
            .ok_or(NotesError::PropertiesChanged)
    };
    let stamp = db::next_stamp(db::now_unix_ms() as i64, &[value(1)?])?;
    statements.push(db::props_guard_stmt(id, value(0)?));
    statements.push(db::lww_update_stmt(
        id,
        &[db::Field::Folder(parent.as_deref())],
        &stamp,
        stamp.ms / 1000,
    ));
    Ok(statements)
}

pub(super) fn place(ctx: &UserCtx, handle: &str, path: &str, id: &str) -> Result<(), NotesError> {
    let Some((path, _)) = path.rsplit_once('/') else {
        return Ok(());
    };
    let key = transfer(handle);
    let statements = plan(ctx, &key, path, id)?;
    // A grant can appear after lookup. A failed transaction leaves the
    // note private, so one fresh plan can select a numbered sibling.
    if db::run_transaction(&statements).is_err() {
        db::run_transaction(&plan(ctx, &key, path, id)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{migration_tests, testdb};

    #[test]
    fn concurrent_ancestor_share_cannot_expose_an_import_or_redirect_the_next_entry() {
        let conn = testdb::migrated();
        testdb::insert_note(&conn, "note_new", "me", "Private", "secret");
        conn.execute_batch(
            "INSERT INTO folders(id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
             VALUES ('top','org','me',NULL,'Work','a',1,1),
                    ('leaf','org','me','top','Records','a',1,1),
                    ('other','org','me',NULL,'Work (2)','b',1,1);"
        ).unwrap();
        let top = Segment {
            owner: "me",
            key: "upload",
            parent: None,
            source: "Work",
        };
        let leaf = Segment {
            parent: Some("top"),
            source: "Records",
            ..top
        };
        let guards = [top.guard("top", "Work"), leaf.guard("leaf", "Records")];
        migration_tests::assert_local(&conn, &guards);
        let selected = |path: &Segment<'_>| {
            testdb::rows(&conn, &path.lookup())
                .first()
                .and_then(|row| path.reusable(row))
        };
        assert_eq!(selected(&top).unwrap().0, "top");
        assert_eq!(selected(&leaf).unwrap().0, "leaf");
        conn.execute_batch(
            "INSERT INTO folder_shares(folder_id,subject_type,subject_id,access,created_by,created_at,revoked,share_ms,share_by,[grant])
             VALUES ('top','project','project','read','me',1,0,1,'origin',X'01');"
        ).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let pending = folders::insert_stmt(
            "imported",
            "org",
            "me",
            Some("top"),
            "Private",
            "b",
            &db::Stamp {
                ms: 10,
                node: "node".into(),
            },
        );
        testdb::exec(&tx, &pending);
        assert!(tx
            .execute(
                &guards[0].0,
                rusqlite::params_from_iter(testdb::bind(&guards[0].1))
            )
            .is_err());
        tx.rollback().unwrap();
        assert!(testdb::strings(&conn, "SELECT id FROM folders WHERE id='imported'").is_empty());
        assert!(selected(&top).is_none());
        let next = unused_name("Work", &HashSet::from(["Work", "Work (2)"])).unwrap();
        assert_eq!(next, "Work (3)");
        conn.execute_batch(
            "INSERT INTO folders(id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
             VALUES ('copy','org','me',NULL,'Work (3)','c',1,1),
                    ('newleaf','org','me','copy','Records','a',1,1);"
        ).unwrap();
        let target = Segment {
            parent: Some("copy"),
            ..leaf
        };
        let move_note = db::lww_update_stmt(
            "note_new",
            &[db::Field::Folder(Some("newleaf"))],
            &db::Stamp {
                ms: 20,
                node: "node".into(),
            },
            1,
        );
        testdb::exec_all(
            &conn,
            &[
                top.guard("copy", &next),
                target.guard("newleaf", "Records"),
                move_note,
            ],
        );
        assert_eq!(selected(&top).unwrap().0, "copy");
        assert_eq!(selected(&target).unwrap().0, "newleaf");
        assert!(selected(&Segment {
            source: &next,
            ..top
        })
        .is_none());
        assert_eq!(
            testdb::scalar_i64(
                &conn,
                "SELECT count(*) FROM effective_note_shares WHERE note_id='note_new'"
            ),
            0
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT folder_id FROM notes WHERE id='note_new'"),
            ["newleaf"]
        );
    }
}
