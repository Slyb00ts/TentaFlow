// ============ File: knowledge.rs - Retry index invalidations without advancing or replaying collection deltas ============

use super::{read_strings, FeedRow, Removal};
use crate::errors::NotesError;
use std::collections::{BTreeMap, BTreeSet};
use tentaflow_addon_sdk::{log, SqlRow, SqlValue};

type Statement = (String, Vec<SqlValue>);

/// The queue and the UI cursor commit together. Once the removal log is
/// pruned, the queue alone still identifies the former owner on transfer.
pub(super) fn enqueue(
    stmts: &mut Vec<Statement>,
    batch: &[FeedRow],
    removals: &[Removal],
    reached: i64,
) {
    let changes = batch
        .iter()
        .map(|r| (&r.owner_id, &r.id))
        .chain(
            removals
                .iter()
                .filter(|r| r.subject_type == "owner")
                .map(|r| (&r.subject_id, &r.note_id)),
        )
        .collect::<BTreeSet<_>>();
    let changes = changes.into_iter().collect::<Vec<_>>();
    for part in changes.chunks(256) {
        let values = vec!["(?,?,?)"; part.len()].join(",");
        let mut params = Vec::with_capacity(part.len() * 3);
        for &(owner, id) in part {
            params.extend([
                SqlValue::String(owner.clone()),
                SqlValue::String(id.clone()),
                SqlValue::I64(reached),
            ]);
        }
        stmts.push((
            format!(
                "INSERT INTO note_knowledge_dirty(owner_id,note_id,feed_seq) VALUES {values}
             ON CONFLICT(owner_id,note_id) DO UPDATE SET
               feed_seq=max(note_knowledge_dirty.feed_seq+1,excluded.feed_seq),retry_after=0"
            ),
            params,
        ));
    }
}

fn pending(at: i64) -> Statement {
    (
        "SELECT owner_id,note_id,feed_seq FROM note_knowledge_dirty WHERE retry_after<=?
         ORDER BY retry_after,feed_seq,owner_id,note_id LIMIT 256"
            .into(),
        vec![SqlValue::I64(at)],
    )
}

/// Each owner's results are independent. Compare the exact revision on
/// acknowledgement to preserve changes committed while the host was busy.
fn notify(
    rows: &[SqlRow],
    at: i64,
    mut send: impl FnMut(&str, Vec<String>) -> bool,
) -> Vec<Statement> {
    let mut owners: BTreeMap<&str, Vec<(&str, i64)>> = BTreeMap::new();
    for row in rows {
        if let [SqlValue::String(owner), SqlValue::String(note), SqlValue::I64(seq)] =
            row.as_slice()
        {
            owners.entry(owner).or_default().push((note, *seq));
        }
    }
    let mut delivered = Vec::new();
    let mut failed = Vec::new();
    for (owner, docs) in owners {
        let ids = docs.iter().map(|(id, _)| id.to_string()).collect();
        let outcomes = if send(owner, ids) {
            &mut delivered
        } else {
            &mut failed
        };
        outcomes.extend(docs.into_iter().map(|(id, seq)| (owner, id, seq)));
    }
    let mut stmts = Vec::new();
    for (action, outcomes, mut params) in [
        ("DELETE FROM note_knowledge_dirty", delivered, vec![]),
        (
            "UPDATE note_knowledge_dirty SET retry_after=?",
            failed,
            vec![SqlValue::I64(at + 10)],
        ),
    ] {
        if outcomes.is_empty() {
            continue;
        }
        let values = vec!["(?,?,?)"; outcomes.len()].join(",");
        for (owner, id, seq) in outcomes {
            params.extend([
                SqlValue::String(owner.into()),
                SqlValue::String(id.into()),
                SqlValue::I64(seq),
            ]);
        }
        stmts.push((
            format!("{action} WHERE (owner_id,note_id,feed_seq) IN (VALUES {values})"),
            params,
        ));
    }
    stmts
}

pub(super) fn deliver() -> Result<(), NotesError> {
    let at = crate::db::now_unix();
    let (sql, params) = pending(at);
    let rows = read_strings(&sql, &params)?;
    let stmts = notify(
        &rows,
        at,
        |owner, ids| match tentaflow_addon_sdk::knowledge_changed(
            crate::index::COLLAB_STORE,
            owner,
            ids,
        ) {
            Ok(()) => true,
            Err(e) => {
                log::warn(&format!("notes: knowledge change notification failed: {e}"));
                false
            }
        },
    );
    if !stmts.is_empty() {
        crate::db::run_transaction(&stmts)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{feed, testdb};

    #[test]
    fn only_failed_owners_retry_and_a_late_ack_cannot_drop_a_newer_change() {
        let db = testdb::migrated();
        testdb::insert_note(&db, "note", "current", "title", "body");
        let (batch, _) = feed::parse_fanout(
            &testdb::rows(&db, &feed::fanout_stmt(0, 100, 256)),
            100,
            256,
        )
        .unwrap();
        let old = Removal {
            subject_type: "owner".into(),
            subject_id: "former".into(),
            note_id: "note".into(),
        };
        let mut stmts = vec![feed::mark_stmt(feed::MARK_FANOUT, 5)];
        enqueue(&mut stmts, &batch, &[old.clone(), old], 5);
        crate::migration_tests::assert_local(&db, &stmts);
        testdb::exec_all(&db, &stmts);
        let mut seen = Vec::new();
        let ack = notify(&testdb::rows(&db, &pending(10)), 10, |owner, ids| {
            assert_eq!(ids, vec!["note"]);
            seen.push(owner.to_owned());
            owner == "current"
        });
        assert_eq!(seen, vec!["current", "former"]);
        crate::migration_tests::assert_local(&db, &ack);
        testdb::exec_all(&db, &ack);
        assert!(testdb::rows(&db, &pending(19)).is_empty());
        let retry = notify(&testdb::rows(&db, &pending(20)), 20, |owner, _| {
            assert_eq!(owner, "former");
            true
        });
        assert_eq!(retry.len(), 1);
        let mut change = Vec::new();
        enqueue(&mut change, &batch, &[], 6);
        testdb::exec_all(&db, &change);
        testdb::exec_all(&db, &ack);
        testdb::exec_all(&db, &retry);
        assert_eq!(
            testdb::strings(&db, "SELECT owner_id FROM note_knowledge_dirty"),
            vec!["current"]
        );
        assert_eq!(
            testdb::scalar_i64(&db, "SELECT feed_seq FROM note_knowledge_dirty"),
            6
        );
        assert_eq!(
            testdb::scalar_i64(&db, "SELECT seq FROM note_feed_marks WHERE name='fanout'"),
            5
        );
    }
}
