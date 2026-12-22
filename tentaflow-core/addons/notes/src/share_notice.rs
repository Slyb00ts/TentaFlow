// ============ File: share_notice.rs - Coalesce newly granted access and deliver it through the recipient's panel ============

use crate::{
    access::Access,
    db::{self, UserCtx},
    errors::NotesError,
    ui,
    widgets::{set_op, text},
};
use tentaflow_addon_sdk::{
    sql_exec, sql_query, sql_query_one,
    ui_v1::{render_to, Command, StatePatch, Tone, UiPayload, RENDER_AUDIENCE_MAX},
    SqlValue,
};

type Statement = (String, Vec<SqlValue>);

/// A new direct grant to an existing group reader, or a stronger role on
/// an inherited grant, does not create another notification.
fn changes<'a>(owner: &str, before: &'a Access, after: &'a Access) -> Vec<(&'a str, &'a str)> {
    let mut pairs = Vec::new();
    for (doc, current) in after {
        let Some(prior) = before.get(doc) else {
            continue;
        };
        for (user, access) in current {
            if user != owner && access.is_some() && prior.get(user).copied().flatten().is_none() {
                pairs.push((user.as_str(), doc.as_str()));
            }
        }
    }
    pairs
}

fn enqueue(org: &str, pairs: &[(&str, &str)]) -> Statement {
    let values = vec!["(?1,?,?)"; pairs.len()].join(",");
    let mut args = vec![SqlValue::String(org.to_owned())];
    for (user, doc) in pairs {
        args.push(SqlValue::String((*user).to_owned()));
        args.push(SqlValue::String((*doc).to_owned()));
    }
    (
        format!(
            "INSERT OR REPLACE INTO note_share_notices(org_id,user_id,note_id) VALUES {values}"
        ),
        args,
    )
}

pub(crate) fn publish(ctx: &UserCtx, before: &Access, after: &Access) {
    let pairs = changes(&ctx.user_id, before, after);
    if pairs.is_empty() {
        return;
    }
    // A folder may cover thousands of documents. Make the whole grant
    // visible together while bounding the size of each SQL parameter.
    let result = db::org_id().and_then(|org| {
        let statements: Vec<_> = pairs.chunks(256).map(|part| enqueue(&org, part)).collect();
        db::run_transaction(&statements)
    });
    if let Err(e) = result {
        ui::log_error(&e);
    }
}

fn pending(org: &str) -> Statement {
    (
        format!(
            "SELECT user_id,MAX(id) FROM note_share_notices WHERE org_id=? AND pushed=0
             GROUP BY user_id ORDER BY user_id LIMIT {RENDER_AUDIENCE_MAX}"
        ),
        vec![SqlValue::String(org.to_owned())],
    )
}

fn mark(org: &str, users: &[&str], through: i64) -> Statement {
    let mut args = vec![SqlValue::String(org.to_owned()), SqlValue::I64(through)];
    args.extend(
        users
            .iter()
            .map(|user| SqlValue::String((*user).to_owned())),
    );
    (
        format!(
            "UPDATE note_share_notices SET pushed=1 WHERE pushed=0 AND org_id=? AND id<=?
                AND user_id IN ({})",
            db::placeholders(users.len())
        ),
        args,
    )
}

// A background call can wake open panels but cannot know which recipients
// were online. Keep the queue until an authenticated tab actually claims it.
pub(crate) fn announce() {
    if let Err(e) = wake_panels() {
        ui::log_error(&e);
    }
}

fn wake_panels() -> Result<(), NotesError> {
    let org = db::org_id()?;
    let (sql, args) = pending(&org);
    let rows = sql_query(&sql, &args).map_err(|e| NotesError::internal("share wake", e))?;
    let mut users = Vec::new();
    let mut through = 0;
    for row in &rows {
        if let [SqlValue::String(user), SqlValue::I64(id)] = row.as_slice() {
            users.push(user.as_str());
            through = through.max(*id);
        }
    }
    if users.is_empty() {
        return Ok(());
    }
    // A wake-up carries only a changing value. Neither a document identifier
    // nor its title belongs in UI state, logs or the event bus.
    let wake = UiPayload::StatePatch(StatePatch {
        addon_id: ui::ADDON_ID.into(),
        panel_id: ui::PANEL_ID.into(),
        panel_epoch: 0,
        base_revision: 0,
        new_revision: 0,
        ops: vec![set_op(
            tentaflow_addon_sdk::COLLAB_NOTICE_REVISION,
            text(&db::now_unix_ms().to_string()),
        )],
    });
    render_to(&wake, &users).map_err(|e| NotesError::internal("share wake", e))?;
    let (sql, args) = mark(&org, &users, through);
    sql_exec(&sql, &args).map_err(|e| NotesError::internal("share wake mark", e))?;
    Ok(())
}

// A statement writing a node-local table may not read replicated tables.
// The ACL read yields both the queue watermark and a still-visible row.
// The local claim compares that row too, so another tab or a trash operation
// that consumed it cannot turn an unrelated stale row into a notification.
fn readable(ctx: &UserCtx, org: &str) -> Statement {
    let mut args = db::acl_params(ctx);
    args.extend([
        SqlValue::String(org.into()),
        SqlValue::String(ctx.user_id.clone()),
    ]);
    (
        format!(
            "SELECT MAX(q.id), MAX(CASE WHEN n.id IS NOT NULL AND n.deleted_at IS NULL
                AND n.purged_at IS NULL AND n.owner_user_id<>q.user_id AND {} THEN q.id END)
             FROM note_share_notices q LEFT JOIN notes n ON n.id=q.note_id AND n.org_id=q.org_id
             WHERE q.org_id=? AND q.user_id=?",
            db::acl_read_clause(ctx.group_ids.len())
        ),
        args,
    )
}

fn claim(ctx: &UserCtx, org: &str, through: i64, valid: Option<i64>) -> Statement {
    (
        "DELETE FROM note_share_notices WHERE org_id=?1 AND user_id=?2 AND id<=?3
         AND EXISTS (SELECT 1 FROM note_share_notices WHERE org_id=?1 AND user_id=?2 AND id=?4)"
            .into(),
        vec![
            SqlValue::String(org.into()),
            SqlValue::String(ctx.user_id.clone()),
            SqlValue::I64(through),
            SqlValue::I64(valid.unwrap_or(through)),
        ],
    )
}

pub(crate) fn receive(ctx: &UserCtx) -> Result<(), NotesError> {
    let org = db::org_id()?;
    let (sql, args) = readable(ctx, &org);
    let row = sql_query_one(&sql, &args).map_err(|e| NotesError::internal("share notices", e))?;
    let Some([SqlValue::I64(through), valid]) = row.as_deref() else {
        return Ok(());
    };
    let (sql, args) = claim(ctx, &org, *through, valid.as_i64());
    let taken = sql_exec(&sql, &args).map_err(|e| NotesError::internal("share claim", e))?;
    if valid.as_i64().is_some() && taken.rows_affected > 0 {
        ui::send_command(Command::Toast {
            tone: Tone::Info,
            title: ui::tr("notes.share.received"),
            body: None,
            duration_ms: Some(7000),
            action_label: None,
            action_id: None,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;
    use std::collections::BTreeMap;
    use tentaflow_addon_sdk::CollabAccess;

    #[test]
    fn new_access_only_is_coalesced_scoped_and_checked_again_on_delivery() {
        let conn = testdb::migrated();
        for doc in ["one", "two"] {
            testdb::insert_note(&conn, doc, "owner", "Private title", "Private body");
        }
        let before: Access = ["one", "two"]
            .map(|doc| (doc.to_string(), BTreeMap::new()))
            .into_iter()
            .collect();
        let mut after = before.clone();
        for users in after.values_mut() {
            users.insert("reader".to_owned(), Some(CollabAccess::Read));
            users.insert("owner".to_owned(), Some(CollabAccess::Write));
        }
        let pairs = changes("owner", &before, &after);
        assert_eq!(pairs, [("reader", "one"), ("reader", "two")]);
        assert!(changes("owner", &after, &after).is_empty());
        let mut upgraded = after.clone();
        upgraded
            .get_mut("one")
            .unwrap()
            .insert("reader".into(), Some(CollabAccess::Write));
        assert!(changes("owner", &after, &upgraded).is_empty());
        assert!(changes("owner", &upgraded, &after).is_empty());

        assert_eq!(testdb::exec(&conn, &enqueue("org", &pairs)), 2);
        let batch = testdb::rows(&conn, &pending("org"));
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0][0].as_str(), Some("reader"));
        assert!(testdb::rows(&conn, &pending("other")).is_empty());
        let through = batch[0][1].as_i64().unwrap();
        // Another grant committed after this wake-up began.
        testdb::exec(&conn, &enqueue("org", &[("reader", "one")]));
        assert_eq!(testdb::exec(&conn, &mark("org", &["reader"], through)), 1);
        assert_eq!(testdb::rows(&conn, &pending("org")).len(), 1);
        let reader = UserCtx {
            user_id: "reader".into(),
            display_name: "Reader".into(),
            group_ids: vec!["research".into()],
            project_ids: vec![],
        };
        conn.execute_batch(
            "INSERT INTO note_shares(note_id,subject_type,subject_id,access,revoked,created_by,created_at)
             VALUES ('one','group','research','read',0,'owner',1),
                    ('two','user','reader','read',1,'owner',1);"
        ).unwrap();
        let outsider = UserCtx {
            user_id: "other".into(),
            ..reader.clone()
        };
        let check = |ctx, org| {
            let result = testdb::rows(&conn, &readable(ctx, org));
            (result[0][0].as_i64(), result[0][1].as_i64())
        };
        assert_eq!(check(&reader, "other"), (None, None));
        assert_eq!(check(&outsider, "org"), (None, None));
        let (last, visible) = check(&reader, "org");
        assert!(visible.is_some_and(|id| id > through));
        let request = claim(&reader, "org", last.unwrap(), visible);
        assert_eq!(testdb::exec(&conn, &request), 2);
        assert_eq!(testdb::exec(&conn, &request), 0);
        // Membership or a grant may be lost before the next panel opens.
        testdb::exec(&conn, &enqueue("org", &[("reader", "two")]));
        let (last, visible) = check(&reader, "org");
        assert!(last.is_some());
        assert_eq!(visible, None);
        conn.execute("UPDATE notes SET deleted_at=2 WHERE id='two'", [])
            .unwrap();
        assert_eq!(
            testdb::scalar_i64(&conn, "SELECT COUNT(*) FROM note_share_notices"),
            0
        );
    }
}
