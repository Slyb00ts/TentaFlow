// ===== File: services/data_watch/store.rs - the numbers of the runs, in `data_watch_runs` =====

use anyhow::Result;
use rusqlite::params;

use super::judge::{remarks, Remark, Rules};
use super::measure::{Column, Measured};
use crate::db::{repository, DbPool};

pub const TABLE: &str = "
CREATE TABLE data_watch_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL,
    -- The block in the flow.
    node_id TEXT NOT NULL,
    execution_id INTEGER,
    at_ms INTEGER NOT NULL,
    -- From the start of the flow to this block.
    took_ms INTEGER,
    -- NULL for a file without rows.
    row_count INTEGER,
    empty_rows INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL,
    -- JSON: name, kind and the number of empty fields of every column. No values.
    columns TEXT NOT NULL,
    -- JSON: what was not as usual; [] when nothing.
    remarks TEXT NOT NULL,
    -- Somebody at the screen started it and saw how it ended.
    by_hand INTEGER NOT NULL
);
CREATE INDEX idx_data_watch_runs_block ON data_watch_runs(flow_id, node_id, id);
";

/// What is usual is said by so many last runs.
const RUNS_BEFORE: i64 = 20;
/// Kept for the history of one block.
const RUNS_KEPT: i64 = 500;

/// A run before this one.
#[derive(Debug, Clone, PartialEq)]
pub struct Past {
    pub rows: Option<u64>,
    pub took_ms: Option<u64>,
    pub size: u64,
    pub empty_rows: u64,
    pub columns: Vec<Column>,
}

impl Past {
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|column| column.name == name)
    }
}

/// The run a block looks at.
#[derive(Debug, Clone)]
pub struct Run {
    pub flow_id: String,
    pub node_id: String,
    pub execution_id: i64,
    pub at_ms: i64,
    pub took_ms: Option<u64>,
    pub by_hand: bool,
}

fn before(conn: &rusqlite::Connection, run: &Run) -> Result<Vec<Past>> {
    let mut stmt = conn.prepare_cached(
        "SELECT row_count, took_ms, size_bytes, empty_rows, columns FROM data_watch_runs \
         WHERE flow_id = ?1 AND node_id = ?2 ORDER BY id DESC LIMIT ?3",
    )?;
    let mut rows = stmt.query(params![run.flow_id, run.node_id, RUNS_BEFORE])?;
    let mut past = Vec::new();
    while let Some(row) = rows.next()? {
        past.push(Past {
            rows: row.get::<_, Option<i64>>(0)?.map(|count| count as u64),
            took_ms: row.get::<_, Option<i64>>(1)?.map(|ms| ms as u64),
            size: row.get::<_, i64>(2)? as u64,
            empty_rows: row.get::<_, i64>(3)? as u64,
            columns: serde_json::from_str(&row.get::<_, String>(4)?)?,
        });
    }
    Ok(past)
}

/// Compares the run with those before it and keeps its numbers. Two runs that end at the
/// same moment stand one after the other.
pub fn look(db: &DbPool, run: &Run, rules: &Rules, now: &Measured) -> Result<Vec<Remark>> {
    repository::with_writer_tx(db, |tx| {
        let found = remarks(rules, now, run.took_ms, &before(tx, run)?);
        tx.execute(
            "INSERT INTO data_watch_runs(flow_id, node_id, execution_id, at_ms, took_ms, \
             row_count, empty_rows, size_bytes, columns, remarks, by_hand) \
             VALUES (?1, ?2, NULLIF(?3, 0), ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                run.flow_id,
                run.node_id,
                run.execution_id,
                run.at_ms,
                run.took_ms.map(|ms| ms as i64),
                now.rows.map(|count| count as i64),
                now.empty_rows as i64,
                now.size as i64,
                serde_json::to_string(&now.columns)?,
                serde_json::to_string(&found)?,
                run.by_hand,
            ],
        )?;
        tx.execute(
            "DELETE FROM data_watch_runs WHERE flow_id = ?1 AND node_id = ?2 AND id <= ( \
                 SELECT id FROM data_watch_runs WHERE flow_id = ?1 AND node_id = ?2 \
                 ORDER BY id DESC LIMIT 1 OFFSET ?3)",
            params![run.flow_id, run.node_id, RUNS_KEPT],
        )?;
        Ok(found)
    })
}

/// A block whose last run on its own brought odd data.
#[derive(Debug, Clone, PartialEq)]
pub struct Odd {
    pub flow_id: String,
    pub flow: String,
    pub node_id: String,
    pub at_ms: i64,
    pub remarks: Vec<Remark>,
}

/// Blocks still in their flow whose last run nobody started by hand has remarks.
pub fn odd(db: &DbPool) -> Result<Vec<Odd>> {
    let conn = db.read()?;
    let mut stmt = conn.prepare_cached(
        "SELECT f.id, f.name, r.node_id, r.at_ms, r.remarks, f.flow_json \
         FROM (SELECT MAX(id) AS id FROM data_watch_runs WHERE by_hand = 0 \
               GROUP BY flow_id, node_id) last \
         JOIN data_watch_runs r ON r.id = last.id \
         JOIN flows f ON f.id = r.flow_id \
         WHERE r.remarks <> '[]'",
    )?;
    let mut rows = stmt.query([])?;
    let mut odd = Vec::new();
    while let Some(row) = rows.next()? {
        let node_id: String = row.get(2)?;
        let flow: serde_json::Value = serde_json::from_str(&row.get::<_, String>(5)?)?;
        let nodes = flow["nodes"].as_array();
        if !nodes.is_some_and(|nodes| nodes.iter().any(|node| node["id"] == node_id.as_str())) {
            continue;
        }
        odd.push(Odd {
            flow_id: row.get(0)?,
            flow: row.get(1)?,
            node_id,
            at_ms: row.get(3)?,
            remarks: serde_json::from_str(&row.get::<_, String>(4)?)?,
        });
    }
    Ok(odd)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::super::measure::text;
    use super::super::rules;
    use super::*;
    use crate::db::models::FlowParams;

    const FLOW: &str = r#"{"nodes":[{"id":"w","type":"data_watch"}],"edges":[]}"#;

    fn house() -> (DbPool, String) {
        let db = crate::db::init(Path::new(":memory:")).unwrap();
        let params = FlowParams {
            name: "Nocne pobranie",
            description: None,
            is_default: false,
            service_type: None,
            flow_json: FLOW,
            status: "active",
            published_model_name: None,
            actor_user_id: None,
        };
        let flow = repository::create_flow(&db, &params).unwrap();
        (db, flow)
    }

    fn run(flow: &str, by_hand: bool) -> Run {
        Run {
            flow_id: flow.into(),
            node_id: "w".into(),
            execution_id: 0,
            at_ms: 1,
            took_ms: Some(1_000),
            by_hand,
        }
    }

    fn table(rows: usize) -> Measured {
        let rows: String = (0..rows).map(|n| format!("{n};x\n")).collect();
        text(&format!("numer;badanie\n{rows}"))
    }

    #[test]
    fn a_run_is_compared_with_those_kept_before_it() {
        let (db, flow) = house();
        let rules = rules(&json!({"rows_pct": 50})).unwrap();
        for _ in 0..5 {
            assert_eq!(
                look(&db, &run(&flow, false), &rules, &table(10)).unwrap(),
                []
            );
        }
        let found = look(&db, &run(&flow, false), &rules, &table(2)).unwrap();
        assert_eq!(found, [Remark::RowsOdd { is: 2, usual: 10 }]);
        // Another block of the same flow knows nothing of it.
        let other = Run {
            node_id: "other".into(),
            ..run(&flow, false)
        };
        assert_eq!(look(&db, &other, &rules, &table(2)).unwrap(), []);
    }

    #[test]
    fn odd_data_is_told_of_until_the_next_run_is_as_usual() {
        let (db, flow) = house();
        let rules = rules(&json!({"rows_min": 5})).unwrap();
        look(&db, &run(&flow, false), &rules, &table(1)).unwrap();
        // A trial at the screen neither tells of odd data nor calls it off.
        look(&db, &run(&flow, true), &rules, &table(9)).unwrap();
        let told = odd(&db).unwrap();
        assert_eq!(told.len(), 1);
        assert_eq!(
            (told[0].flow.as_str(), told[0].node_id.as_str()),
            ("Nocne pobranie", "w")
        );
        assert_eq!(told[0].remarks, [Remark::RowsFew { is: 1, limit: 5 }]);
        look(&db, &run(&flow, false), &rules, &table(9)).unwrap();
        assert_eq!(odd(&db).unwrap(), []);
    }

    #[test]
    fn a_block_taken_out_of_the_flow_is_told_of_no_more() {
        let (db, flow) = house();
        let rules = rules(&json!({"rows_min": 5})).unwrap();
        look(&db, &run(&flow, false), &rules, &table(1)).unwrap();
        let sql = "UPDATE flows SET flow_json = '{\"nodes\":[],\"edges\":[]}' WHERE id = ?1";
        db.write().unwrap().execute(sql, [&flow]).unwrap();
        assert_eq!(odd(&db).unwrap(), []);
    }

    #[test]
    fn no_value_of_the_data_is_kept() {
        let (db, flow) = house();
        let rules = rules(&json!({"empty": true})).unwrap();
        let data = text("pesel;nazwisko\n44051401359;Kowalska\n;\n");
        look(&db, &run(&flow, false), &rules, &data).unwrap();
        let sql = "SELECT columns || remarks FROM data_watch_runs";
        let conn = db.read().unwrap();
        let kept: String = conn.query_row(sql, [], |row| row.get(0)).unwrap();
        assert!(kept.contains("nazwisko"), "{kept}");
        assert!(
            !kept.contains("Kowalska") && !kept.contains("44051401359"),
            "{kept}"
        );
    }
}
