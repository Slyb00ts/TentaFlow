// ===== File: services/data_watch/judge.rs - what in the data is not as it usually is =====

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::measure::{Kind, Measured};
use super::store::Past;

/// Fewer runs do not say yet what is usual.
const RUNS_TO_KNOW: usize = 5;
/// A column is new, gone or of another kind when the runs so many before agree on it. A
/// field that is only sometimes there is no news.
const RUNS_TO_AGREE: usize = 5;
/// Empty fields: this much more of the rows than usual, in hundredths.
const EMPTY_MORE: f64 = 10.0;
/// A run that takes a second longer took no longer for anybody.
const LONGER_MS: f64 = 5_000.0;
/// The rest of a long list of remarks helps nobody.
const MOST_REMARKS: usize = 50;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Columns {
    /// Tell of every change.
    #[default]
    Any,
    /// Tell only when one is gone.
    Missing,
    No,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    /// Tell, and hand the data on.
    #[default]
    On,
    Stop,
}

/// The rules, as the editor stores them. An empty limit is no limit.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub rows_min: Option<u64>,
    pub rows_max: Option<u64>,
    /// How much more or less than usual, in hundredths of the usual.
    pub rows_pct: Option<f64>,
    pub minutes_max: Option<f64>,
    pub minutes_pct: Option<f64>,
    pub columns: Columns,
    pub empty: bool,
    pub then: Then,
}

/// One thing that is not as usual, with its numbers. Holds names of columns, no values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum Remark {
    RowsFew { is: u64, limit: u64 },
    RowsMany { is: u64, limit: u64 },
    RowsOdd { is: u64, usual: u64 },
    SizeOdd { is: u64, usual: u64 },
    TimeLong { is_ms: u64, limit_ms: u64 },
    TimeOdd { is_ms: u64, usual_ms: u64 },
    ColumnGone { column: String },
    ColumnNew { column: String },
    ColumnKind { column: String, was: Kind, is: Kind },
    RowsEmpty { is: u64 },
    FieldsEmpty { column: String, is: u64, usual: u64 },
}

/// The middle value, `None` while too few runs are known.
fn usual(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut values: Vec<f64> = values.collect();
    if values.len() < RUNS_TO_KNOW {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(match values.len() % 2 {
        0 => (values[middle - 1] + values[middle]) / 2.0,
        _ => values[middle],
    })
}

/// Nothing is a fraction of a usual zero, so then only the limits in numbers count.
fn is_off(is: f64, usual: f64, percent: f64) -> bool {
    usual > 0.0 && (is - usual).abs() > usual * percent / 100.0
}

fn share(empty: u64, rows: u64) -> f64 {
    empty as f64 * 100.0 / rows.max(1) as f64
}

/// `before`: the runs before this one, the latest first.
pub fn remarks(
    rules: &Rules,
    now: &Measured,
    took_ms: Option<u64>,
    before: &[Past],
) -> Vec<Remark> {
    let mut found = Vec::new();
    volume(rules, now, before, &mut found);
    if let Some(took_ms) = took_ms {
        time(rules, took_ms, before, &mut found);
    }
    columns(rules, now, before, &mut found);
    if rules.empty {
        empty(now, before, &mut found);
    }
    found.truncate(MOST_REMARKS);
    found
}

fn volume(rules: &Rules, now: &Measured, before: &[Past], found: &mut Vec<Remark>) {
    let Some(is) = now.rows else {
        // A file without rows is as long as it is.
        let sizes = before.iter().map(|past| past.size as f64);
        if let (Some(percent), Some(usual)) = (rules.rows_pct, usual(sizes)) {
            if is_off(now.size as f64, usual, percent) {
                found.push(Remark::SizeOdd {
                    is: now.size,
                    usual: usual.round() as u64,
                });
            }
        }
        return;
    };
    if let Some(limit) = rules.rows_min.filter(|limit| is < *limit) {
        found.push(Remark::RowsFew { is, limit });
        return;
    }
    if let Some(limit) = rules.rows_max.filter(|limit| is > *limit) {
        found.push(Remark::RowsMany { is, limit });
        return;
    }
    let rows = before.iter().filter_map(|past| past.rows);
    if let (Some(percent), Some(usual)) = (rules.rows_pct, usual(rows.map(|rows| rows as f64))) {
        if is_off(is as f64, usual, percent) {
            found.push(Remark::RowsOdd {
                is,
                usual: usual.round() as u64,
            });
        }
    }
}

fn time(rules: &Rules, is_ms: u64, before: &[Past], found: &mut Vec<Remark>) {
    let limit_ms = rules.minutes_max.map(|minutes| (minutes * 60_000.0) as u64);
    if let Some(limit_ms) = limit_ms.filter(|limit| is_ms > *limit) {
        found.push(Remark::TimeLong { is_ms, limit_ms });
        return;
    }
    let times = before.iter().filter_map(|past| past.took_ms);
    if let (Some(percent), Some(usual)) = (rules.minutes_pct, usual(times.map(|ms| ms as f64))) {
        let is = is_ms as f64;
        if is - usual > LONGER_MS && is_off(is, usual, percent) {
            found.push(Remark::TimeOdd {
                is_ms,
                usual_ms: usual.round() as u64,
            });
        }
    }
}

fn columns(rules: &Rules, now: &Measured, before: &[Past], found: &mut Vec<Remark>) {
    // Data without rows in a document has no columns to look at.
    if rules.columns == Columns::No || now.columns.is_empty() {
        return;
    }
    let before: Vec<_> = before
        .iter()
        .filter(|past| !past.columns.is_empty())
        .take(RUNS_TO_AGREE)
        .collect();
    let Some(last) = before.first() else {
        return;
    };
    let is: BTreeMap<&str, Option<Kind>> = now
        .columns
        .iter()
        .map(|column| (column.name.as_str(), column.kind))
        .collect();
    for column in &last.columns {
        let name = column.name.as_str();
        if !is.contains_key(name) && before.iter().all(|past| past.column(name).is_some()) {
            found.push(Remark::ColumnGone {
                column: name.to_string(),
            });
        }
    }
    if rules.columns == Columns::Missing {
        return;
    }
    for (name, kind) in is {
        let known: Vec<_> = before.iter().filter_map(|past| past.column(name)).collect();
        let column = name.to_string();
        if known.is_empty() {
            found.push(Remark::ColumnNew { column });
            continue;
        }
        let mut kinds = known.iter().filter_map(|column| column.kind);
        let (Some(was), Some(is)) = (kinds.next(), kind) else {
            continue;
        };
        if is != was && kinds.all(|kind| kind == was) {
            found.push(Remark::ColumnKind { column, was, is });
        }
    }
}

fn empty(now: &Measured, before: &[Past], found: &mut Vec<Remark>) {
    let Some(rows) = now.rows.filter(|rows| *rows > 0) else {
        return;
    };
    let before = || {
        let filled = |past: &&Past| past.rows.is_some_and(|rows| rows > 0);
        before.iter().filter(filled)
    };
    let shares = before().map(|past| share(past.empty_rows, past.rows.unwrap_or_default()));
    if share(now.empty_rows, rows) > usual(shares).unwrap_or(0.0) {
        found.push(Remark::RowsEmpty { is: now.empty_rows });
    }
    for column in &now.columns {
        let shares = before().filter_map(|past| {
            let known = past.column(&column.name)?;
            Some(share(known.empty, past.rows.unwrap_or_default()))
        });
        let is = share(column.empty, rows);
        if let Some(usual) = usual(shares).filter(|usual| is - usual > EMPTY_MORE) {
            found.push(Remark::FieldsEmpty {
                column: column.name.clone(),
                is: is.round() as u64,
                usual: usual.round() as u64,
            });
        }
    }
}

/// Reads the rules out of a block's settings. The editor leaves an empty text where a
/// number was taken back.
pub fn rules(config: &Value) -> Result<Rules, String> {
    let mut config = config.clone();
    if let Some(fields) = config.as_object_mut() {
        fields.retain(|_, value| !value.is_null() && value.as_str() != Some(""));
    }
    serde_json::from_value(config).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::measure::Column;
    use super::*;

    fn column(name: &str, kind: Kind, empty: u64) -> Column {
        Column {
            name: name.into(),
            kind: Some(kind),
            empty,
        }
    }

    fn now(rows: u64, columns: &[Column]) -> Measured {
        Measured {
            rows: Some(rows),
            size: rows * 10,
            columns: columns.to_vec(),
            ..Measured::default()
        }
    }

    fn past(rows: u64, took_ms: u64, columns: &[Column]) -> Past {
        Past {
            rows: Some(rows),
            took_ms: Some(took_ms),
            size: rows * 10,
            empty_rows: 0,
            columns: columns.to_vec(),
        }
    }

    fn read(config: Value) -> Rules {
        rules(&config).unwrap()
    }

    #[test]
    fn limits_in_numbers_count_from_the_first_run() {
        let rules = read(json!({"rows_min": 100, "rows_max": 1000, "minutes_max": 10}));
        let of = |rows, took_ms| remarks(&rules, &now(rows, &[]), Some(took_ms), &[]);
        assert_eq!(of(100, 600_000), []);
        assert_eq!(of(99, 0), [Remark::RowsFew { is: 99, limit: 100 }]);
        assert_eq!(
            of(1001, 600_001),
            [
                Remark::RowsMany {
                    is: 1001,
                    limit: 1000
                },
                Remark::TimeLong {
                    is_ms: 600_001,
                    limit_ms: 600_000
                }
            ]
        );
    }

    #[test]
    fn hundredths_count_from_what_is_usual_once_it_is_known() {
        let rules = read(json!({"rows_pct": 50, "minutes_pct": 100}));
        let runs = |n: usize| -> Vec<Past> {
            // One day without data does not change what is usual.
            let rows = [200, 0, 210, 190, 205, 200];
            rows[..n]
                .iter()
                .map(|rows| past(*rows, 30_000, &[]))
                .collect()
        };
        let of = |rows, took_ms, n| remarks(&rules, &now(rows, &[]), Some(took_ms), &runs(n));
        assert_eq!(of(10, 300_000, 4), []);
        assert_eq!(of(100, 60_000, 6), []);
        assert_eq!(
            of(99, 60_001, 6),
            [
                Remark::RowsOdd { is: 99, usual: 200 },
                Remark::TimeOdd {
                    is_ms: 60_001,
                    usual_ms: 30_000
                }
            ]
        );
        assert_eq!(
            of(301, 0, 6),
            [Remark::RowsOdd {
                is: 301,
                usual: 200
            }]
        );
        // Twice as long as a second is no trouble.
        let quick: Vec<_> = (0..6).map(|_| past(200, 1_000, &[])).collect();
        assert_eq!(remarks(&rules, &now(200, &[]), Some(5_000), &quick), []);
        // A usual zero has no hundredths.
        let nothing: Vec<_> = (0..6).map(|_| past(0, 0, &[])).collect();
        assert_eq!(remarks(&rules, &now(500, &[]), None, &nothing), []);
    }

    #[test]
    fn a_file_without_rows_is_watched_by_its_size() {
        let rules = read(json!({"rows_min": 1, "rows_pct": 50}));
        let file = |size| Measured {
            size,
            ..Measured::default()
        };
        let before: Vec<_> = (0..5)
            .map(|_| Past {
                rows: None,
                ..past(100, 0, &[])
            })
            .collect();
        assert_eq!(remarks(&rules, &file(900), None, &before), []);
        assert_eq!(
            remarks(&rules, &file(10), None, &before),
            [Remark::SizeOdd {
                is: 10,
                usual: 1000
            }]
        );
    }

    #[test]
    fn a_change_of_columns_is_told_against_the_runs_before() {
        let usual = [
            column("data", Kind::DateYmd, 0),
            column("numer", Kind::Number, 0),
        ];
        let changed = [
            column("data", Kind::DateDots, 0),
            column("oddział", Kind::Text, 0),
        ];
        let gone = Remark::ColumnGone {
            column: "numer".into(),
        };
        let before = [past(5, 0, &usual)];
        let of = |columns: &str, before: &[Past]| {
            remarks(
                &read(json!({ "columns": columns })),
                &now(5, &changed),
                None,
                before,
            )
        };
        assert_eq!(
            of("any", &before),
            [
                gone.clone(),
                Remark::ColumnKind {
                    column: "data".into(),
                    was: Kind::DateYmd,
                    is: Kind::DateDots
                },
                Remark::ColumnNew {
                    column: "oddział".into()
                },
            ]
        );
        assert_eq!(of("missing", &before), [gone]);
        assert_eq!(of("no", &before), []);
        assert_eq!(of("any", &[]), []);
        // Nothing came: there are no columns that could be gone.
        let any = read(json!({}));
        assert_eq!(remarks(&any, &now(0, &[]), None, &before), []);
    }

    #[test]
    fn a_field_that_comes_and_goes_is_no_news() {
        let with = [
            column("wynik", Kind::Number, 0),
            column("uwagi", Kind::Text, 0),
        ];
        let without = [column("wynik", Kind::Text, 0)];
        let before = [past(5, 0, &with), past(5, 0, &without)];
        let rules = read(json!({}));
        assert_eq!(remarks(&rules, &now(5, &without), None, &before), []);
        assert_eq!(remarks(&rules, &now(5, &with), None, &before), []);
    }

    #[test]
    fn empty_rows_and_fields_are_told_when_there_are_more_than_usual() {
        let rules = read(json!({"empty": true, "columns": "no"}));
        let of = |empty_rows, empty, before: &[Past]| {
            let measured = Measured {
                empty_rows,
                ..now(100, &[column("pesel", Kind::Number, empty)])
            };
            remarks(&rules, &measured, None, before)
        };
        assert_eq!(of(0, 90, &[]), []);
        assert_eq!(of(1, 0, &[]), [Remark::RowsEmpty { is: 1 }]);
        let before: Vec<_> = (0..5)
            .map(|_| Past {
                empty_rows: 2,
                ..past(100, 0, &[column("pesel", Kind::Number, 5)])
            })
            .collect();
        assert_eq!(of(2, 15, &before), []);
        assert_eq!(
            of(3, 16, &before),
            [
                Remark::RowsEmpty { is: 3 },
                Remark::FieldsEmpty {
                    column: "pesel".into(),
                    is: 16,
                    usual: 5
                }
            ]
        );
    }

    #[test]
    fn a_limit_taken_back_in_the_editor_is_no_limit() {
        let rules = read(json!({"rows_min": "", "rows_max": null, "then": "stop"}));
        assert_eq!((rules.rows_min, rules.rows_max), (None, None));
        assert_eq!(rules.then, Then::Stop);
        assert!(super::rules(&json!({"rows_min": -1})).is_err());
        assert!(super::rules(&json!({"columns": "all"})).is_err());
    }
}
