// ============ File: knowledge.rs - Host-only reads of scoped materialized Notes documents. ============

use crate::index::{COLLAB_STORE, INDEX_BATCH_BYTES};
use tentaflow_addon_sdk::{
    read_knowledge_fetch, read_knowledge_manifest, sql_query, write_knowledge_check,
    write_knowledge_fetch, write_knowledge_manifest, AbiError, KnowledgeCheck, KnowledgeDocument,
    KnowledgeEvidence, KnowledgeFetchInput, KnowledgeFetchOutput, KnowledgeManifestInput,
    KnowledgeManifestOutput, KnowledgeMetadata, KnowledgeRevision, KnowledgeWithdrawal, SqlRow,
    SqlValue,
};

// A folder count can change without altering any of its other notes.
// Only its membership or display changes affect the document revision.
const VERSION: &str = "max(n.feed_seq,v.feed_seq)+v.knowledge_seq+
    (SELECT seq FROM note_feed_marks WHERE name='knowledge_base')";

// A share, trash or purge can land between the manifest and fetch calls.
// Both queries must check the current scope in the same snapshot as the text.
fn scope(shared: bool, grants: &str, folder: bool) -> String {
    let join = if folder {
        "LEFT JOIN folders f ON n.folder_id=f.id AND f.owner_user_id=n.owner_user_id AND f.deleted_at IS NULL"
    } else {
        ""
    };
    let negate = if shared { "" } else { "NOT" };
    let filter = if shared {
        ""
    } else {
        "n.owner_user_id = ?1 AND"
    };
    format!(
        "FROM notes n JOIN note_view v ON v.note_id = n.id {join}
         WHERE {filter} coalesce(n.deleted_at,n.purged_at) IS NULL
           AND {negate} EXISTS (SELECT 1 FROM {grants} s WHERE s.note_id=n.id AND s.revoked=0)"
    )
}

pub(crate) fn manifest_stmt(
    owner: &str,
    after: &str,
    limit: usize,
    shared: bool,
) -> (String, Vec<SqlValue>) {
    let mut params = vec![SqlValue::String(after.into()), SqlValue::I64(limit as i64)];
    if !shared {
        params.insert(0, SqlValue::String(owner.into()));
    }
    (
        format!(
            "SELECT n.id, {VERSION}, octet_length(v.title) + octet_length(v.content)
             {} AND n.id > ? ORDER BY n.id LIMIT ?",
            scope(shared, "effective_note_shares", false)
        ),
        params,
    )
}

/// Keep the proofs, document text and withdrawals in one SQLite snapshot.
/// Only materialize the grants for the requested ids, even on a large node.
fn requested(input: &KnowledgeFetchInput) -> (String, Vec<SqlValue>) {
    let mut params = Vec::new();
    if !input.shared {
        params.push(SqlValue::String(input.owner.clone()));
    }
    params.push(SqlValue::String(
        serde_json::json!(input.doc_ids).to_string(),
    ));
    (
        format!(
            "WITH requested(id) AS MATERIALIZED (SELECT value FROM json_each(?{})),
              grants AS MATERIALIZED (
                  SELECT * FROM effective_note_shares WHERE note_id IN (SELECT id FROM requested)
              )",
            params.len()
        ),
        params,
    )
}

pub(crate) fn fetch_stmt(input: &KnowledgeFetchInput) -> (String, Vec<SqlValue>) {
    let (prefix, params) = requested(input);
    // In a GLOB, [[] is a literal bracket and [^[] excludes another one.
    // Embedded documents belong to the graph, not the image filter.
    let sql = format!(
        "SELECT n.id,v.title,v.content,n.owner_user_id,
          {VERSION},max(n.updated_at*1000,v.edited_ms),
          f.id,f.name,
          (SELECT json_group_array(tag) FROM note_tags WHERE note_id=n.id),
          (SELECT json_group_array(title_norm) FROM note_title_aliases WHERE note_id=n.id),
          (SELECT json_group_array(DISTINCT target_norm) FROM note_wikilinks WHERE src_note_id=n.id),
          (SELECT json_group_array(dst_note_id) FROM note_links WHERE src_note_id=n.id AND kind='manual'),
          v.content GLOB '*![[][^[]*', n.project_id,n.project_ms,n.project_grant
          {} AND n.id IN (SELECT id FROM requested)",
        scope(input.shared, "grants", true)
    );
    if !input.shared {
        return (format!("{prefix} {sql} ORDER BY n.id"), params);
    }
    // Return the body just once, with its readers in the same SQLite snapshot.
    // The NULL stamp sorts the document ahead of all its signed shares.
    (
        format!(
            r#"{prefix}, docs AS MATERIALIZED ({sql}),
               lineage(note,owner,folder) AS (
                   SELECT n.id,n.owner_user_id,n.folder_id
                     FROM requested r JOIN notes n ON n.id=r.id WHERE n.folder_id IS NOT NULL
                   UNION
                   SELECT l.note,l.owner,f.parent_id FROM lineage l
                     JOIN folders f ON f.id=l.folder AND f.owner_user_id=l.owner
                     WHERE f.parent_id IS NOT NULL
               )
               SELECT *,NULL AS stamp,NULL AS proof,NULL AS collection FROM docs
               UNION ALL
               SELECT d.id, s.subject_type, s.subject_id, d.owner_user_id,
                      NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL, s.share_ms, s."grant",s.folder_id
               FROM docs d JOIN grants s ON s.note_id = d.id
               WHERE s.revoked = 0 AND s.created_by = d.owner_user_id
                 AND s.subject_type IN ('user','group','org','project') AND typeof(s."grant") = 'blob'
               UNION ALL
               SELECT n.id,s.subject_type,s.subject_id,n.owner_user_id,
                        NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,s.share_ms,NULL,NULL
                 FROM grants s JOIN notes n ON n.id=s.note_id
                WHERE s.revoked=1 AND s.created_by=n.owner_user_id
               UNION ALL
               SELECT min(l.note),s.subject_type,s.subject_id,l.owner,
                        NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,s.share_ms,NULL,s.folder_id
                 FROM lineage l JOIN folder_shares s ON s.folder_id=l.folder AND s.created_by=l.owner
                WHERE s.revoked=1
                GROUP BY s.folder_id,s.subject_type,s.subject_id,l.owner,s.share_ms
               ORDER BY 1, 17, 2, 3"#
        ),
        params,
    )
}

fn subject_kind(kind: &str) -> Option<u8> {
    Some(match kind {
        "user" => 1,
        "group" => 2,
        "org" => 3,
        "project" => 4,
        _ => return None,
    })
}

pub(crate) fn fetched_documents(rows: Vec<SqlRow>) -> Option<KnowledgeFetchOutput> {
    let mut withdrawals = Vec::new();
    let mut docs: Vec<KnowledgeDocument> = Vec::new();
    for mut row in rows {
        if row.len() == 16 {
            docs.push(document(row)?);
            continue;
        }
        let collection_id = row.pop()?.as_str().map(str::to_owned);
        let grant = row.pop()?;
        let stamp = row.pop()?;
        match (stamp, grant) {
            (SqlValue::Null, SqlValue::Null) => docs.push(document(row)?),
            (SqlValue::I64(stamp_ms), proof) => {
                row.truncate(4);
                let [SqlValue::String(id), SqlValue::String(kind), SqlValue::String(subject_id), SqlValue::String(owner)] =
                    <[SqlValue; 4]>::try_from(row).ok()?
                else {
                    return None;
                };
                let subject_kind = subject_kind(&kind)?;
                let grant = match proof {
                    SqlValue::Bytes(bytes) => bytes,
                    SqlValue::Null => {
                        withdrawals.push(KnowledgeWithdrawal {
                            doc_id: id,
                            collection_id,
                            owner,
                            subject_kind,
                            subject_id,
                            stamp_ms,
                        });
                        continue;
                    }
                    _ => return None,
                };
                let doc = docs
                    .last_mut()
                    .filter(|d| d.doc_id == id && d.owner == owner)?;
                doc.grants.push(KnowledgeEvidence {
                    collection_id,
                    subject_kind,
                    subject_id,
                    stamp_ms,
                    grant,
                });
            }
            _ => return None,
        }
    }
    Some(KnowledgeFetchOutput {
        documents: docs,
        withdrawals,
    })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.contains('\0')
}

fn project_evidence(
    project: &SqlValue,
    stamp: &SqlValue,
    grant: &SqlValue,
) -> Option<KnowledgeEvidence> {
    let SqlValue::Bytes(grant) = grant else {
        return None;
    };
    Some(KnowledgeEvidence {
        subject_kind: 5,
        subject_id: project.as_str()?.to_owned(),
        stamp_ms: stamp.as_i64()?,
        grant: grant.clone(),
        collection_id: None,
    })
}

fn document(mut row: SqlRow) -> Option<KnowledgeDocument> {
    let list = |index: usize| serde_json::from_str::<Vec<String>>(row.get(index)?.as_str()?).ok();
    let mut metadata = KnowledgeMetadata {
        version: row.get(4)?.as_i64()?,
        ..Default::default()
    };
    if row.len() != 16 {
        return None;
    }
    metadata.updated_ms = row[5].as_i64()?;
    metadata.folder_id = row[6].as_str().map(str::to_owned);
    metadata.folder = row[7].as_str().map(str::to_owned);
    metadata.tags = list(8)?;
    metadata.aliases = list(9)?;
    metadata.targets = list(10)?;
    metadata.links = list(11)?;
    metadata.has_image = row[12].as_i64()? != 0;
    metadata.project = project_evidence(&row[13], &row[14], &row[15]);
    row.truncate(4);
    let [SqlValue::String(doc_id), SqlValue::String(title), SqlValue::String(body), SqlValue::String(owner)] =
        <[SqlValue; 4]>::try_from(row).ok()?
    else {
        return None;
    };
    metadata.title_norm = crate::markup::norm_title(&title);
    (valid_id(&doc_id) && valid_id(&owner)).then_some(KnowledgeDocument {
        owner,
        doc_id,
        title,
        body,
        grants: Vec::new(),
        metadata,
    })
}

fn manifest(input: KnowledgeManifestInput) -> Option<KnowledgeManifestOutput> {
    if input.source != COLLAB_STORE
        || !valid_id(&input.owner)
        || input.owner == "system"
        || !(1..=128).contains(&input.limit)
        || input.after.as_deref().is_some_and(|id| !valid_id(id))
    {
        return None;
    }
    let limit = input.limit as usize;
    let mut documents: Vec<KnowledgeRevision> = Vec::with_capacity(limit);
    let after = input.after.as_deref().unwrap_or_default();
    let (sql, params) = manifest_stmt(&input.owner, after, limit, input.shared);
    let rows = sql_query(&sql, &params).ok()?;
    // Bound the text Core can accumulate before publishing a page. SQLite
    // reads column sizes from the record header even for unchanged notes.
    let mut remaining = INDEX_BATCH_BYTES;
    for row in rows {
        let [SqlValue::String(doc_id), SqlValue::I64(version), SqlValue::I64(size)] =
            <[SqlValue; 3]>::try_from(row).ok()?
        else {
            return None;
        };
        if !valid_id(&doc_id) {
            return None;
        }
        if !documents.is_empty() && size > remaining {
            break;
        }
        remaining -= size;
        documents.push(KnowledgeRevision { doc_id, version });
    }
    Some(KnowledgeManifestOutput { documents })
}

fn valid_keys(input: &KnowledgeFetchInput, limit: usize) -> bool {
    input.source == COLLAB_STORE
        && valid_id(&input.owner)
        && input.owner != "system"
        && (1..=limit).contains(&input.doc_ids.len())
        && input
            .doc_ids
            .iter()
            .enumerate()
            .all(|(i, id)| valid_id(id) && !input.doc_ids[..i].contains(id))
}

pub(crate) fn check_stmt(input: &KnowledgeFetchInput) -> (String, Vec<SqlValue>) {
    let (prefix, keys) = requested(input);
    (
        format!(
            r#"{prefix}, docs AS MATERIALIZED (
            SELECT n.id, n.owner_user_id AS owner, {VERSION} AS version,
                n.project_id,n.project_ms,n.project_grant
            {} AND n.id IN (SELECT id FROM requested)
          )
          SELECT d.id,d.owner,d.version,s.subject_type,s.subject_id,s.share_ms,s."grant",s.folder_id,
                 d.project_id,d.project_ms,d.project_grant
            FROM docs d LEFT JOIN grants s ON s.note_id=d.id AND s.revoked=0
             AND s.created_by=d.owner AND typeof(s."grant")='blob'
            ORDER BY d.id,s.subject_type,s.subject_id"#,
            scope(input.shared, "grants", false)
        ),
        keys,
    )
}

fn checked_documents(rows: Vec<SqlRow>) -> Option<Vec<KnowledgeCheck>> {
    let mut docs: Vec<KnowledgeCheck> = Vec::new();
    for row in rows {
        let [SqlValue::String(doc_id), SqlValue::String(owner), SqlValue::I64(version), kind, subject, stamp, grant, collection, project, project_ms, project_grant] =
            <[SqlValue; 11]>::try_from(row).ok()?
        else {
            return None;
        };
        if docs.last().is_none_or(|d| d.doc_id != doc_id) {
            docs.push(KnowledgeCheck {
                doc_id,
                owner,
                version,
                project: project_evidence(&project, &project_ms, &project_grant),
                grants: Vec::new(),
            });
        }
        if let SqlValue::Bytes(grant) = grant {
            docs.last_mut()?.grants.push(KnowledgeEvidence {
                collection_id: collection.as_str().map(str::to_owned),
                subject_kind: subject_kind(kind.as_str()?)?,
                subject_id: subject.as_str()?.to_owned(),
                stamp_ms: stamp.as_i64()?,
                grant,
            });
        }
    }
    Some(docs)
}

#[no_mangle]
pub extern "C" fn on_knowledge_check(
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    crate::ui::begin_call();
    let Some(input) = read_knowledge_fetch(in_ptr, in_len)
        .ok()
        .filter(|input| valid_keys(input, 256))
    else {
        return 2;
    };
    let (sql, params) = check_stmt(&input);
    let Some(reply) = sql_query(&sql, &params).ok().and_then(checked_documents) else {
        return 2;
    };
    write_knowledge_check(out_ptr, out_cap, out_len_ptr, &reply)
}

fn fetch(input: KnowledgeFetchInput) -> Result<KnowledgeFetchOutput, AbiError> {
    if !valid_keys(&input, 8) {
        return Err(AbiError::Operation);
    }
    // A delta has no manifest page. Ask for smaller batches before moving
    // large bodies through the guest heap. The fetch still verifies scope,
    // revision and grant proofs in its own snapshot.
    if input.doc_ids.len() > 1 {
        let ids = SqlValue::String(serde_json::json!(input.doc_ids).to_string());
        let size = tentaflow_addon_sdk::sql_query_one(
            "SELECT COALESCE(SUM(octet_length(title) + octet_length(content)), 0)
             FROM note_view WHERE note_id IN (SELECT value FROM json_each(?1))",
            &[ids],
        )?;
        let bytes = size
            .as_ref()
            .and_then(|row| row.first()?.as_i64())
            .ok_or(AbiError::Operation)?;
        if bytes > INDEX_BATCH_BYTES {
            return Err(AbiError::PayloadTooLarge);
        }
    }
    let (sql, params) = fetch_stmt(&input);
    fetched_documents(sql_query(&sql, &params)?).ok_or(AbiError::Operation)
}

#[no_mangle]
pub extern "C" fn on_knowledge_manifest(
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    crate::ui::begin_call();
    let Some(reply) = read_knowledge_manifest(in_ptr, in_len)
        .ok()
        .and_then(manifest)
    else {
        return 2;
    };
    write_knowledge_manifest(out_ptr, out_cap, out_len_ptr, &reply)
}

#[no_mangle]
pub extern "C" fn on_knowledge_fetch(
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    crate::ui::begin_call();
    let Ok(input) = read_knowledge_fetch(in_ptr, in_len) else {
        return 2;
    };
    match fetch(input) {
        Ok(reply) => write_knowledge_fetch(out_ptr, out_cap, out_len_ptr, &reply),
        Err(AbiError::PayloadTooLarge) => AbiError::PayloadTooLarge.as_i32(),
        Err(_) => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    #[test]
    fn manifest_tracks_metadata_and_folder_scope_without_invalidating_neighbours() {
        let conn = testdb::migrated();
        for id in ["moved", "neighbour"] {
            testdb::insert_note(&conn, id, "alice", "title", "body");
        }
        conn.execute_batch(
            "INSERT INTO folders (id,org_id,owner_user_id,parent_id,name,position,created_at,updated_at)
             VALUES ('root','org','alice',NULL,'root','a',1,1),('sub','org','alice','root','sub','a',1,1);
             UPDATE notes SET folder_id='sub' WHERE id='neighbour';
             INSERT INTO folder_shares(folder_id,subject_type,subject_id,access,created_by,created_at,revoked,share_ms,share_by,[grant])
             VALUES ('root','project','p','write','alice',1,0,1,'node',X'01');",
        )
        .unwrap();
        let version = |id: &str, shared: bool| {
            let rows = testdb::rows(&conn, &manifest_stmt("alice", "", 8, shared));
            rows.iter()
                .find(|row| row[0].as_str() == Some(id))
                .map(|row| {
                    assert_eq!(row.len(), 3);
                    row[1].as_i64().unwrap()
                })
        };
        let request = KnowledgeFetchInput {
            shared: true,
            source: COLLAB_STORE.into(),
            owner: "alice".into(),
            doc_ids: vec!["moved".into()],
        };
        let personal = version("moved", false).unwrap();
        let neighbour = version("neighbour", true).unwrap();
        conn.execute("UPDATE notes SET folder_id='sub' WHERE id='moved'", [])
            .unwrap();
        assert_eq!(version("neighbour", true), Some(neighbour));
        assert_eq!(version("moved", false), None);
        let mut current = version("moved", true).unwrap();
        assert!(current > personal);
        let old_clock = testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock WHERE id=1");
        let mut advance = || {
            let next = version("moved", true).unwrap();
            assert!(
                next > current,
                "expected revision after {current}, found {next}"
            );
            let docs = fetched_documents(testdb::rows(&conn, &fetch_stmt(&request))).unwrap();
            let checked = checked_documents(testdb::rows(&conn, &check_stmt(&request))).unwrap();
            assert_eq!(docs.documents[0].metadata.version, next);
            assert_eq!(checked[0].version, next);
            assert_eq!(checked[0].grants[0].collection_id.as_deref(), Some("root"));
            current = next;
        };
        for change in [
            "INSERT INTO note_title_aliases VALUES ('moved','before',1)",
            "INSERT INTO note_links(src_note_id,dst_note_id,kind,created_at) VALUES ('moved','neighbour','manual',1)",
            "UPDATE note_view SET edited_ms=2567 WHERE note_id='moved'",
            "DELETE FROM note_links WHERE src_note_id='moved'",
        ] {
            conn.execute(change,[]).unwrap();
            advance();
        }
        let derived = crate::index::index_stmts(
            "moved",
            &crate::index::derive("title", "#tag [[target]]", &[]),
            None,
        );
        testdb::exec_all(&conn, &derived);
        advance();
        testdb::exec_all(&conn, &derived);
        assert_eq!(version("moved", true), Some(current));
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT seq FROM note_feed_clock WHERE id=1"),
            old_clock
        );
        assert_eq!(
            testdb::strings(&conn, "SELECT note_id FROM note_knowledge_dirty"),
            vec!["moved"]
        );
        conn.execute("UPDATE folders SET name='renamed' WHERE id='sub'", [])
            .unwrap();
        let renamed = version("neighbour", true).unwrap();
        assert!(renamed > neighbour);
        let before_return = version("moved", true).unwrap();
        assert!(before_return > current);
        conn.execute("UPDATE notes SET folder_id=NULL WHERE id='moved'", [])
            .unwrap();
        assert_eq!(version("neighbour", true), Some(renamed));
        assert_eq!(version("moved", true), None);
        assert!(version("moved", false).unwrap() > before_return);
        conn.execute(
            "UPDATE folder_shares SET revoked=1, share_ms=2, [grant]=NULL WHERE folder_id='root'",
            [],
        )
        .unwrap();
        let revoked = KnowledgeFetchInput {
            doc_ids: vec!["neighbour".into()],
            ..request.clone()
        };
        let reply = fetched_documents(testdb::rows(&conn, &fetch_stmt(&revoked))).unwrap();
        assert!(reply.documents.is_empty());
        assert_eq!(
            reply.withdrawals,
            [KnowledgeWithdrawal {
                doc_id: "neighbour".into(),
                collection_id: Some("root".into()),
                owner: "alice".into(),
                subject_kind: 4,
                subject_id: "p".into(),
                stamp_ms: 2,
            }]
        );
        assert!(
            fetched_documents(testdb::rows(&conn, &fetch_stmt(&request)))
                .unwrap()
                .documents
                .is_empty()
        );
    }

    #[test]
    fn private_pages_and_fetch_recheck_current_scope() {
        let conn = testdb::migrated();
        for id in ["a", "b", "c", "d"] {
            testdb::insert_note(&conn, id, "alice", "title", "body");
        }
        testdb::insert_note(&conn, "e", "bob", "other", "private");
        conn.execute_batch(
            "UPDATE note_view SET content = 'materialized' WHERE note_id = 'd';
             UPDATE notes SET deleted_at = 9 WHERE id = 'c';
             INSERT INTO note_shares(note_id,subject_type,subject_id,access,created_by,created_at)
             VALUES ('b','group','team','read','alice',1);",
        )
        .unwrap();
        let page = |after| testdb::rows(&conn, &manifest_stmt("alice", after, 1, false));
        assert_eq!(page("")[0][0].as_str(), Some("a"));
        assert_eq!(page("a")[0][0].as_str(), Some("d"));
        assert!(page("d").is_empty());
        conn.execute_batch(
            "INSERT INTO note_shares(note_id,subject_type,subject_id,access,created_by,created_at)
             VALUES ('a','user','bob','read','alice',2);",
        )
        .unwrap();
        let mut request = KnowledgeFetchInput {
            shared: false,
            source: COLLAB_STORE.into(),
            owner: "alice".into(),
            doc_ids: ["a", "b", "c", "d", "e"]
                .into_iter()
                .map(String::from)
                .collect(),
        };
        let mut rows = testdb::rows(&conn, &fetch_stmt(&request));
        assert_eq!(rows.len(), 1);
        let doc = document(rows.pop().unwrap()).unwrap();
        assert_eq!(doc.doc_id, "d");
        assert_eq!(doc.body, "materialized");
        assert!(doc.grants.is_empty());
        conn.execute_batch(
            r#"UPDATE note_shares SET "grant" = X'1234', share_ms = 42 WHERE note_id = 'a';
               INSERT INTO note_shares(note_id,subject_type,subject_id,access,created_by,created_at,"grant")
               VALUES ('a','group','team','read','bob',2,X'4567');"#,
        ).unwrap();
        request.shared = true;
        let shared = || fetched_documents(testdb::rows(&conn, &fetch_stmt(&request))).unwrap();
        assert_eq!(
            testdb::rows(&conn, &manifest_stmt("alice", "", 8, true)).len(),
            2
        );
        let docs = shared().documents;
        assert_eq!(docs.len(), 2);
        let checked = checked_documents(testdb::rows(&conn, &check_stmt(&request))).unwrap();
        assert_eq!(checked[0].version, docs[0].metadata.version);
        assert_eq!(checked[0].grants, docs[0].grants);
        assert_eq!(
            docs[0].grants,
            vec![KnowledgeEvidence {
                collection_id: None,
                subject_kind: 1,
                subject_id: "bob".into(),
                stamp_ms: 42,
                grant: vec![0x12, 0x34],
            }]
        );
        assert!(docs[1].grants.is_empty());
        conn.execute(
            "UPDATE note_shares SET revoked = 1, \"grant\" = NULL WHERE note_id = 'a' AND subject_type = 'user'",
            [],
        )
        .unwrap();
        assert!(shared().documents[0].grants.is_empty());
        assert_eq!(shared().withdrawals[0].subject_id, "bob");
        conn.execute(
            "UPDATE note_shares SET revoked = 1, \"grant\" = NULL WHERE note_id = 'a'",
            [],
        )
        .unwrap();
        assert_eq!(page("")[0][0].as_str(), Some("a"));
        assert_eq!(shared().documents[0].doc_id, "b");
        assert_eq!(shared().withdrawals[0].doc_id, "a");
    }
}
