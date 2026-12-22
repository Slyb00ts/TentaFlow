// =============================================================================
// File: bus/bridge/journal/browse_tests.rs - the journal browser on a file (TB-05 D3)
// =============================================================================
// The keyset paging and the filters of `browse` against a real SQLite journal
// (the statement is the same text as for PostgreSQL apart from the spelling of
// the types, which `tests/bus_bridge_pg_journal.rs` covers on a server).
// =============================================================================

use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection};

use super::browse::{self, Query};
use super::sqlite::{file_path, SqliteDriver};

pub(crate) const SOURCE: &str = "tentabus-00000001";
pub(crate) const ORG: &str = "org-1";

/// One row to put in a journal file.
pub(crate) struct Seed {
    pub topic: String,
    pub partition: i32,
    pub offset: i64,
    pub at_ms: i64,
    pub key_hash: Option<Vec<u8>>,
    pub org: String,
    pub node: &'static str,
    /// The content and `payload_state` of the row (none by default).
    pub payload: Option<&'static [u8]>,
    pub state: &'static str,
}

impl Seed {
    pub fn new(topic: &str, partition: i32, offset: i64, at_ms: i64) -> Self {
        Self {
            topic: topic.to_string(),
            partition,
            offset,
            at_ms,
            key_hash: None,
            org: ORG.to_string(),
            node: "node-a",
            payload: None,
            state: "none",
        }
    }
}

/// Makes the journal file of `bridge_id` under `dir` and writes `rows` in it.
pub(crate) async fn seed_file(dir: &Path, bridge_id: &str, rows: Vec<Seed>) {
    let driver = SqliteDriver::open(dir, bridge_id, 3650, u64::MAX, true).expect("journal file");
    let conn = Connection::open(file_path(dir, bridge_id)).expect("open");
    for r in rows {
        conn.execute(
            "INSERT INTO message_log (source_id, org_id, topic, topic_generation, \
             topic_partition, msg_offset, published_at, logged_at, logged_by, key_hash, \
             size_bytes, payload, payload_state) \
             VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?6, ?7, ?8, 10, ?9, ?10)",
            params![
                SOURCE,
                r.org,
                r.topic,
                r.partition,
                r.offset,
                r.at_ms,
                r.node,
                r.key_hash,
                r.payload,
                r.state
            ],
        )
        .expect("insert");
    }
    drop(driver);
}

pub(crate) fn query(limit: usize) -> Query {
    Query {
        source_id: SOURCE.to_string(),
        org_id: ORG.to_string(),
        topics: vec!["orders".to_string(), "other".to_string()],
        topic: None,
        from_ms: 0,
        to_ms: i64::MAX / 4,
        partition: None,
        offset: None,
        correlation_id: None,
        key_hash: None,
        payload_state: None,
        limit,
        newer: false,
        cursor: None,
        with_payload: false,
    }
}

fn offsets(page: &browse::Page) -> Vec<i64> {
    page.rows.iter().map(|f| f.row.offset).collect()
}

#[tokio::test]
async fn keyset_pages_walk_the_file_without_gaps_and_the_filters_cut_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let now = crate::bus::now_ms();
    let hash = vec![7u8; 32];
    let mut rows: Vec<Seed> = (0..7)
        .map(|n| Seed::new("orders", 0, n, now - 1_000 + n * 10))
        .collect();
    rows[3].key_hash = Some(hash.clone());
    rows.push(Seed::new("orders", 1, 100, now - 500));
    // The very moment of offset 3 of partition 0, in another partition.
    rows.push(Seed::new("orders", 1, 200, now - 1_000 + 30));
    rows.push(Seed::new("other", 0, 0, now - 400));
    // Another organization's row in the same file is never part of the answer.
    rows.push(Seed {
        org: "org-2".to_string(),
        ..Seed::new("orders", 0, 900, now - 300)
    });
    seed_file(dir.path(), "b1", rows).await;
    let path = file_path(dir.path(), "b1");
    let run = |q: &Query| browse::query_file(&path, q, Duration::from_secs(5)).expect("page");

    // Older pages of 3, newest first, each from the cursor of the last row.
    let mut q = Query {
        topic: Some("orders".to_string()),
        partition: Some(0),
        ..query(3)
    };
    let first = run(&q);
    assert_eq!(offsets(&first), vec![6, 5, 4]);
    assert!(first.more);
    q.cursor = Some(browse::cursor_of(&first.rows[2].row));
    let second = run(&q);
    assert_eq!(offsets(&second), vec![3, 2, 1]);
    assert!(second.more);
    q.cursor = Some(browse::cursor_of(&second.rows[2].row));
    let third = run(&q);
    assert_eq!(offsets(&third), vec![0]);
    assert!(!third.more);

    // Newer from the cursor of offset 2: the three just after it, newest first.
    q.cursor = Some(browse::cursor_of(&second.rows[1].row));
    q.newer = true;
    let back = run(&q);
    assert_eq!(offsets(&back), vec![5, 4, 3]);
    assert!(back.more);

    // Two partitions share a moment: a page that ends between them loses
    // neither and repeats neither, in both directions.
    let at = |page: &browse::Page| (page.rows[0].row.partition, page.rows[0].row.offset);
    let mut one = Query {
        topic: Some("orders".to_string()),
        cursor: Some(browse::cursor_of(&first.rows[2].row)),
        ..query(1)
    };
    let mut walked = Vec::new();
    for _ in 0..3 {
        let page = run(&one);
        walked.push(at(&page));
        one.cursor = Some(browse::cursor_of(&page.rows[0].row));
    }
    assert_eq!(walked, vec![(1, 200), (0, 3), (0, 2)]);
    one.newer = true;
    let mut back = Vec::new();
    for _ in 0..3 {
        let page = run(&one);
        back.push(at(&page));
        one.cursor = Some(browse::cursor_of(&page.rows[0].row));
    }
    assert_eq!(back, vec![(0, 3), (1, 200), (0, 4)]);

    // A topic the caller may not read is not in the statement's list.
    let unlisted = Query {
        topics: vec!["orders".to_string()],
        topic: Some("other".to_string()),
        ..query(25)
    };
    assert!(run(&unlisted).rows.is_empty());

    // The key is looked up by its hash, and only inside the organization.
    let by_key = Query {
        key_hash: Some(hash),
        ..query(25)
    };
    assert_eq!(offsets(&run(&by_key)), vec![3]);
    let by_offset = Query {
        offset: Some(900),
        ..query(25)
    };
    assert!(run(&by_offset).rows.is_empty(), "org-2 stays invisible");
}
