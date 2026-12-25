// =============================================================================
// File: files.rs - the files of the store the rows of a table name.
//
//       A column of files ([`crate::catalog::Kind::File`]) holds where a file
//       is, its version and its SHA-256. TentaFlow reads them once a day, as
//       [`crate::issuer::CHECKER`], to see whether each file is still there as
//       it was.
// =============================================================================

use serde_json::Value;

use crate::catalog::FILE_FIELDS;
use crate::decide::CATALOG;
use crate::look::{name, text};

/// So many files of one table at most; a table that names more is not
/// checked.
pub const MOST: usize = 200_000;

/// A file a row names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The column it is in.
    pub column: String,
    /// The instance of the store.
    pub store: String,
    pub bucket: String,
    pub key: String,
    /// `None`: whatever version is the latest.
    pub version: Option<String>,
    /// In hex, lower case.
    pub sha256: Option<String>,
}

/// The query for every file these columns of a table name, each once, and one
/// row beyond [`MOST`].
pub fn query(schema: &str, table: &str, columns: &[String]) -> String {
    let from = format!("{}.{}.{}", name(CATALOG), name(schema), name(table));
    let one = |column: &String| {
        let at = format!("r.{}", name(column));
        let fields = FILE_FIELDS.map(|f| format!("{at}.\"{f}\""));
        format!(
            "SELECT DISTINCT {}, {} FROM {from} AS r WHERE {at}.\"key\" IS NOT NULL",
            text(column),
            fields.join(", ")
        )
    };
    let each: Vec<String> = columns.iter().map(one).collect();
    format!(
        "SELECT * FROM (\n{}\n) AS f LIMIT {}",
        each.join("\nUNION ALL\n"),
        MOST + 1
    )
}

/// The files of an answer to [`query`]; a row without a store, a bucket or a
/// key names none.
pub fn read(rows: &[Vec<Value>]) -> Vec<Named> {
    let text = |row: &[Value], at: usize| {
        let t = row.get(at)?.as_str()?;
        (!t.is_empty()).then(|| t.to_string())
    };
    let named = |row: &Vec<Value>| {
        Some(Named {
            column: text(row, 0)?,
            store: text(row, 1)?,
            bucket: text(row, 2)?,
            key: text(row, 3)?,
            version: text(row, 4),
            sha256: text(row, 5).map(|s| s.to_lowercase()),
        })
    };
    rows.iter().filter_map(named).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_query_reads_each_file_of_each_column_once() {
        let columns = ["skan".to_string(), "Opis badania".to_string()];
        let sql = query("onkologia", "Badania 2026", &columns);
        let one = |name: &str, at: &str| {
            format!(
                "SELECT DISTINCT {name}, r.{at}.\"store\", r.{at}.\"bucket\", r.{at}.\"key\", \
                 r.{at}.\"version\", r.{at}.\"sha256\" FROM dane.onkologia.\"Badania 2026\" AS r \
                 WHERE r.{at}.\"key\" IS NOT NULL"
            )
        };
        let expected = format!(
            "SELECT * FROM (\n{}\nUNION ALL\n{}\n) AS f LIMIT {}",
            one("'skan'", "skan"),
            one("'Opis badania'", "\"Opis badania\""),
            MOST + 1
        );
        assert_eq!(sql, expected);
    }

    #[test]
    fn a_row_names_a_file_when_it_says_where_it_is() {
        let rows = vec![
            vec![
                json!("skan"),
                json!("s3-1"),
                json!("badania"),
                json!("RTG/kolano.dcm"),
                json!("v-2"),
                json!("AB12"),
            ],
            vec![
                json!("skan"),
                json!("s3-1"),
                json!("badania"),
                json!("RTG/bark.dcm"),
                json!(""),
                Value::Null,
            ],
            vec![
                json!("skan"),
                json!("s3-1"),
                Value::Null,
                json!("RTG/bez-koszyka.dcm"),
                Value::Null,
                Value::Null,
            ],
            vec![json!("skan"), json!("s3-1"), json!("badania"), json!("")],
        ];
        let named = |key: &str, version: Option<&str>, sha256: Option<&str>| Named {
            column: "skan".into(),
            store: "s3-1".into(),
            bucket: "badania".into(),
            key: key.into(),
            version: version.map(str::to_string),
            sha256: sha256.map(str::to_string),
        };
        assert_eq!(
            read(&rows),
            [
                named("RTG/kolano.dcm", Some("v-2"), Some("ab12")),
                named("RTG/bark.dcm", None, None),
            ]
        );
    }
}
