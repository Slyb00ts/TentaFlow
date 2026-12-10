//! Batches at the service layer: the transaction, the savepoints and the
//! finishing work. Temporary ids and the wire shapes belong to the dispatch
//! layer and are tested there.

use super::batch::{self, Decision, Op};
use super::tests::{day, Fixture};
use super::*;

fn new_unit(name: &str, from: i64) -> Op {
    Op::UnitCreate(NewUnit {
        name: name.into(),
        code: None,
        type_id: None,
        parent_unit_id: None,
        color: None,
        valid_from: day(from),
        valid_to: None,
    })
}

struct Ran {
    /// `Ok(created id)` or the error code, per operation.
    outcomes: Vec<std::result::Result<Option<String>, &'static str>>,
    preview_units: usize,
}

/// Runs `ops` in order, later ones seeing what the earlier ones made through
/// `make` (which builds the operation from the ids made so far).
fn run_ops(
    f: &Fixture,
    commit: bool,
    ops: &[&dyn Fn(&[Option<String>]) -> Op],
    confirm_backdated: bool,
) -> Ran {
    batch::run(&f.pool, &f.ctx(), commit, |b| {
        let mut made: Vec<Option<String>> = Vec::new();
        let mut outcomes = Vec::new();
        for make in ops {
            match b.apply(&make(&made), confirm_backdated) {
                Ok(value) => {
                    let id = value.entity_id().map(str::to_string);
                    made.push(id.clone());
                    outcomes.push(Ok(id));
                }
                Err(e) => {
                    made.push(None);
                    outcomes.push(Err(e.code()));
                }
            }
        }
        let view = b.preview(Some(day(0))).unwrap();
        let failed = outcomes.iter().any(|o| o.is_err());
        Ok(Decision {
            value: Ran {
                outcomes,
                preview_units: view.units.len(),
            },
            keep: !failed,
            summary: serde_json::json!({ "ops": ops.len() }),
        })
    })
    .unwrap()
}

/// Units, not versions: setting a head adds a version of the unit.
fn units_in_db(f: &Fixture) -> i64 {
    f.pool
        .read()
        .unwrap()
        .query_row("SELECT COUNT(DISTINCT unit_id) FROM org_units", [], |r| {
            r.get(0)
        })
        .unwrap()
}

fn org_audit(f: &Fixture) -> Vec<(String, String)> {
    let conn = f.pool.read().unwrap();
    let mut stmt = conn
        .prepare("SELECT action, COALESCE(details, '') FROM audit_log WHERE action LIKE 'org.%' ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(std::result::Result::unwrap)
        .collect()
}

#[test]
fn one_refused_operation_is_reported_where_it_is_and_the_whole_batch_is_dropped() {
    let f = Fixture::new();
    let existing = f.unit("Existing", None);
    let before = org_audit(&f).len();
    let ran = run_ops(
        &f,
        true,
        &[
            &|_| new_unit("Made first", 0),
            &|_| Op::UnitEnd {
                unit_id: "no-such-unit".into(),
                from: day(0),
            },
            &|_| new_unit("Made last", 0),
        ],
        false,
    );
    assert_eq!(ran.outcomes[0].as_ref().map(|id| id.is_some()), Ok(true));
    assert_eq!(ran.outcomes[1], Err("not_found"));
    assert!(
        ran.outcomes[2].is_ok(),
        "the operations after a refusal still run"
    );
    assert_eq!(
        ran.preview_units, 3,
        "the preview shows the operations that ran"
    );
    assert_eq!(units_in_db(&f), 1, "nothing was saved");
    assert_eq!(org_audit(&f).len(), before, "and nothing was audited");
    assert_eq!(existing.name, "Existing");
}
