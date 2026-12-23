//! Who reports to whom without anybody entering it, and what the editor's
//! operations may do to that.

use super::batch::{self, Decision, Op};
use super::query::Snapshot;
use super::tests::{add_user, day, Fixture, ORG};
use super::*;

/// Company { CEO } > Division { Director } > Team { Lead, Tester }: only heads are named, no
/// reporting line is entered.
struct Company {
    company: Unit,
    division: Unit,
    team: Unit,
    ceo: Position,
    director: Position,
    lead: Position,
    tester: Position,
}

fn company(f: &Fixture) -> Company {
    let company = f.unit("Company", None);
    let division = f.unit("Division", Some(&company.unit_id));
    let team = f.unit("Team", Some(&division.unit_id));
    let ceo = f.position(&company, "CEO", None);
    let director = f.position(&division, "Director", None);
    let lead = f.position(&team, "Lead", None);
    let tester = f.position(&team, "Tester", None);
    for (unit, head) in [(&company, &ceo), (&division, &director), (&team, &lead)] {
        set_head(
            &f.pool,
            &f.ctx(),
            &unit.unit_id,
            Some(&head.position_id),
            day(0),
        )
        .unwrap();
    }
    Company {
        company,
        division,
        team,
        ceo,
        director,
        lead,
        tester,
    }
}

fn snapshot(f: &Fixture, on: i64) -> Snapshot {
    Snapshot::load(&f.pool.read().unwrap(), ORG, day(on)).unwrap()
}

fn manager(f: &Fixture, user: &str) -> Option<String> {
    snapshot(f, 0).manager_of(user).map(|m| m.user_id)
}

#[test]
fn a_position_reports_to_the_head_of_its_unit_and_a_vacancy_sends_it_one_level_up() {
    let f = Fixture::new();
    let c = company(&f);
    let snap = snapshot(&f, 0);
    let parent = |p: &Position| snap.primary_parent_of(&p.position_id).map(str::to_string);
    assert_eq!(parent(&c.tester), Some(c.lead.position_id.clone()));
    assert_eq!(parent(&c.lead), Some(c.director.position_id.clone()));
    assert_eq!(parent(&c.director), Some(c.ceo.position_id.clone()));
    assert_eq!(parent(&c.ceo), None);

    let tester = add_user(&f.pool, ORG, "tester");
    let director = add_user(&f.pool, ORG, "director");
    f.assign_user(&c.tester, &tester, 1.0, None).unwrap();
    f.assign_user(&c.director, &director, 1.0, None).unwrap();
    assert_eq!(
        manager(&f, &tester),
        Some(director),
        "nobody leads the team, so the division answers for it"
    );

    let lead = add_user(&f.pool, ORG, "lead");
    f.assign_user(&c.lead, &lead, 1.0, None).unwrap();
    assert_eq!(manager(&f, &tester), Some(lead));
}

#[test]
fn a_loop_through_the_heads_of_units_is_refused_and_named_on_the_operation_that_closes_it() {
    let f = Fixture::new();
    let c = company(&f);
    // The CEO under the tester: tester -> lead -> director -> CEO -> tester.
    let refused = move_position(
        &f.pool,
        &f.ctx(),
        &c.ceo.position_id,
        Some(&c.tester.position_id),
        day(0),
    );
    assert_eq!(refused.unwrap_err().code(), "reporting_cycle");

    // The same loop made of two harmless steps, inside a batch.
    let ops = [
        Op::PositionTransfer {
            position_id: c.tester.position_id.clone(),
            unit_id: c.company.unit_id.clone(),
            from: day(0),
        },
        Op::PositionMove {
            position_id: c.ceo.position_id.clone(),
            new_parent_position_id: Some(c.tester.position_id.clone()),
            from: day(0),
        },
    ];
    let looped = batch::run(&f.pool, &f.ctx(), true, |b| {
        for (i, op) in ops.iter().enumerate() {
            b.begin_op(i);
            b.apply(op, false).unwrap();
        }
        Ok(Decision {
            value: b.reporting_loop()?,
            keep: false,
            summary: serde_json::json!({}),
        })
    })
    .unwrap();
    assert_eq!(looped, Some((1, day(0))));
}

#[test]
fn a_position_that_changes_its_unit_leaves_its_place_there_and_follows_the_new_head() {
    let f = Fixture::new();
    let c = company(&f);
    move_position(
        &f.pool,
        &f.ctx(),
        &c.lead.position_id,
        Some(&c.ceo.position_id),
        day(0),
    )
    .unwrap();
    transfer_position(
        &f.pool,
        &f.ctx(),
        &c.lead.position_id,
        &c.division.unit_id,
        day(5),
    )
    .unwrap();

    let before = snapshot(&f, 4);
    let team = |snap: &Snapshot| snap.unit(&c.team.unit_id).unwrap().head_position_id.clone();
    assert_eq!(team(&before), Some(c.lead.position_id.clone()));
    let after = snapshot(&f, 5);
    assert_eq!(team(&after), None);
    assert_eq!(after.explicit_parent_of(&c.lead.position_id), None);
    assert_eq!(
        after.primary_parent_of(&c.lead.position_id),
        Some(c.director.position_id.as_str())
    );
    assert_eq!(
        after.primary_parent_of(&c.tester.position_id),
        Some(c.director.position_id.as_str()),
        "a team without a head reports to the unit above"
    );
}

#[test]
fn a_change_made_today_reaches_a_version_planned_for_later_that_did_not_touch_the_field() {
    let f = Fixture::new();
    let c = company(&f);
    let rename = |name: &str, code: Option<&str>, from: i64| {
        let patch = UnitPatch {
            name: (!name.is_empty()).then(|| name.to_string()),
            code: code.map(|c| Some(c.to_string())),
            ..UnitPatch::default()
        };
        update_unit(&f.pool, &f.ctx(), &c.team.unit_id, &patch, day(from)).unwrap();
    };
    rename("Quality", None, 30);
    rename("", Some("QA"), 1);
    let later = snapshot(&f, 30);
    let unit = later.unit(&c.team.unit_id).unwrap();
    assert_eq!(unit.name, "Quality", "the plan keeps what it changes");
    assert_eq!(unit.code.as_deref(), Some("QA"), "and takes the rest over");
}

#[test]
fn a_photo_is_a_small_jpeg_of_a_member() {
    let f = Fixture::new();
    let member = add_user(&f.pool, ORG, "member");
    let subject = Subject::User(member);
    let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
    set_photo(&f.pool, &f.ctx(), &subject, Some(&jpeg)).unwrap();
    let stored = photos_of(&f.pool, ORG, std::slice::from_ref(&subject)).unwrap();
    assert_eq!(stored[0].image, jpeg);

    let big = [&jpeg[..], &vec![0; MAX_PHOTO_BYTES][..]].concat();
    for bad in [&b"<svg onload=alert(1)>"[..], &big[..]] {
        let refused = set_photo(&f.pool, &f.ctx(), &subject, Some(bad));
        assert_eq!(refused.unwrap_err().code(), "invalid_value");
    }
    let stranger = Subject::User("nobody".into());
    assert!(set_photo(&f.pool, &f.ctx(), &stranger, Some(&jpeg)).is_err());

    set_photo(&f.pool, &f.ctx(), &subject, None).unwrap();
    assert!(photo_refs(&f.pool, ORG).unwrap().is_empty());
}
