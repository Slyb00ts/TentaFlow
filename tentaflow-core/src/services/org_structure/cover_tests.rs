//! Deputies, absences, the escalation chain and who may see what (WP9), on
//! real databases. The chain tests follow the list in docs §2.1a.

use super::availability::{self, AbsenceKind, DeputyScope};
use super::escalation::{escalation_chain, Chain, SkipReason};
use super::privacy;
use super::tests::{add_user, captures_of, day, Fixture, ORG};
use super::*;

/// Board { CEO(alice) head, deputy heads: Deputy CEO 1 (dora), Deputy CEO 2 (erin) }
/// Finance { CFO(bob) head -> CEO, Analyst(carol) -> CFO, Intern(ian) -> Analyst }
/// Ops { Ops head (zed) }, with a functional line Analyst -> Ops head.
struct Co {
    f: Fixture,
    alice: String,
    bob: String,
    carol: String,
    ian: String,
}

fn co() -> Co {
    let f = Fixture::new();
    let user = |name: &str| add_user(&f.pool, ORG, name);
    let (alice, bob, carol, ian) = (user("alice"), user("bob"), user("carol"), user("ian"));
    let (dora, erin, zed) = (user("dora"), user("erin"), user("zed"));
    user("tom");
    let board = f.unit("Board", None);
    let finance = f.unit("Finance", Some(&board.unit_id));
    let ops = f.unit("Ops", Some(&board.unit_id));
    let ceo = f.position(&board, "CEO", None);
    let deputy1 = f.position(&board, "Deputy CEO 1", Some(&ceo));
    let deputy2 = f.position(&board, "Deputy CEO 2", Some(&ceo));
    let cfo = f.position(&finance, "CFO", Some(&ceo));
    let analyst = f.position(&finance, "Analyst", Some(&cfo));
    let intern = f.position(&finance, "Intern", Some(&analyst));
    let ops_head = f.position(&ops, "Ops head", Some(&ceo));
    set_head(
        &f.pool,
        &f.ctx(),
        &board.unit_id,
        Some(&ceo.position_id),
        day(0),
    )
    .unwrap();
    set_head(
        &f.pool,
        &f.ctx(),
        &finance.unit_id,
        Some(&cfo.position_id),
        day(0),
    )
    .unwrap();
    set_deputy_heads(
        &f.pool,
        &f.ctx(),
        &board.unit_id,
        &[deputy1.position_id.clone(), deputy2.position_id.clone()],
        day(0),
    )
    .unwrap();
    for (position, who) in [
        (&ceo, &alice),
        (&cfo, &bob),
        (&analyst, &carol),
        (&intern, &ian),
        (&deputy1, &dora),
        (&deputy2, &erin),
        (&ops_head, &zed),
    ] {
        f.assign_user(position, who, 1.0, None).unwrap();
    }
    set_reporting_line(
        &f.pool,
        &f.ctx(),
        &NewLine {
            position_id: analyst.position_id.clone(),
            parent_position_id: ops_head.position_id.clone(),
            kind: LineKind::Functional,
            priority: 0,
            valid_from: day(0),
            valid_to: None,
        },
    )
    .unwrap();
    Co {
        f,
        alice,
        bob,
        carol,
        ian,
    }
}

impl Co {
    fn absent(&self, user: &str, from: i64, to: Option<i64>) {
        add_absence(
            &self.f.pool,
            &self.f.confirmed(),
            Actor { is_admin: true },
            &NewAbsence {
                user_id: user.to_string(),
                valid_from: day(from),
                valid_to: to.map(day),
                kind: AbsenceKind::Leave,
            },
        )
        .unwrap();
    }
}

fn who(chain: &Chain) -> Vec<&str> {
    chain.steps.iter().map(|s| s.user_id.as_str()).collect()
}

// ---------------------------------------------------------------------------
// Writes and who may do them
// ---------------------------------------------------------------------------

fn new_absence(user: &str, from: i64, to: Option<i64>) -> NewAbsence {
    NewAbsence {
        user_id: user.to_string(),
        valid_from: day(from),
        valid_to: to.map(day),
        kind: AbsenceKind::Other,
    }
}

const PERSON: Actor = Actor { is_admin: false };
const ADMIN: Actor = Actor { is_admin: true };

fn ctx_of<'a>(user: &'a str, confirmed: bool) -> WriteCtx<'a> {
    WriteCtx {
        org_id: ORG,
        actor_user_id: user,
        confirm_backdated: confirmed,
    }
}

#[test]
fn a_person_writes_their_own_absences_and_nobody_elses() {
    let c = co();
    let own = add_absence(
        &c.f.pool,
        &ctx_of(&c.carol, false),
        PERSON,
        &new_absence(&c.carol, 1, Some(3)),
    )
    .unwrap()
    .value;
    assert_eq!(own.source, "manual");
    assert_eq!(own.created_by.as_deref(), Some(c.carol.as_str()));

    let refused = add_absence(
        &c.f.pool,
        &ctx_of(&c.carol, false),
        PERSON,
        &new_absence(&c.ian, 1, Some(3)),
    )
    .unwrap_err();
    assert_eq!(refused.code(), "not_permitted");
    let again = add_absence(
        &c.f.pool,
        &ctx_of(&c.carol, false),
        PERSON,
        &new_absence(&c.carol, 2, Some(5)),
    )
    .unwrap_err();
    assert_eq!(
        again.code(),
        "absence_overlap",
        "the same days are entered once"
    );

    // Change and delete: own yes, another's no.
    let patch = AbsencePatch {
        kind: Some(AbsenceKind::Leave),
        ..Default::default()
    };
    let changed = update_absence(&c.f.pool, &ctx_of(&c.carol, false), PERSON, &own.id, &patch)
        .unwrap()
        .value;
    assert_eq!(changed.kind, AbsenceKind::Leave);

    let theirs = add_absence(
        &c.f.pool,
        &c.f.ctx(),
        ADMIN,
        &new_absence(&c.ian, 1, Some(3)),
    )
    .unwrap()
    .value;
    for result in [
        update_absence(
            &c.f.pool,
            &ctx_of(&c.carol, false),
            PERSON,
            &theirs.id,
            &patch,
        )
        .map(|_| ()),
        delete_absence(&c.f.pool, &ctx_of(&c.carol, false), PERSON, &theirs.id).map(|_| ()),
    ] {
        assert_eq!(result.unwrap_err().code(), "not_permitted");
    }
    delete_absence(&c.f.pool, &ctx_of(&c.carol, false), PERSON, &own.id).unwrap();
    assert!(availability::get_absence(&c.f.pool, ORG, &own.id).is_err());
    // The administrator may change anyone's.
    update_absence(&c.f.pool, &c.f.ctx(), ADMIN, &theirs.id, &patch).unwrap();
}

// ---------------------------------------------------------------------------
// Replication, audit, projection
// ---------------------------------------------------------------------------

#[test]
fn an_absence_has_no_reason_in_its_row_its_capture_or_its_audit_entry() {
    let c = co();
    add_absence(
        &c.f.pool,
        &c.f.ctx(),
        ADMIN,
        &new_absence(&c.carol, 1, Some(3)),
    )
    .unwrap();
    let conn = c.f.pool.read().unwrap();
    let has_reason_column: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('org_absences') WHERE name = 'reason')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!has_reason_column);
    let captured = format!("{:?}", captures_of(&c.f.pool, "core.org_absence"));
    assert!(!captured.contains("reason"), "{captured}");
    let recorded: String = conn
        .query_row(
            "SELECT details FROM audit_log WHERE action = 'org.absence.add'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!recorded.contains("reason"), "{recorded}");
}

#[test]
fn only_the_covered_person_or_an_administrator_may_write_a_deputy() {
    assert!(ensure_may_write_deputy("u-1", false, "u-1").is_ok());
    assert!(ensure_may_write_deputy("admin", true, "u-1").is_ok());
    assert_eq!(
        ensure_may_write_deputy("manager", false, "u-1")
            .unwrap_err()
            .code(),
        "not_permitted"
    );
}

// ---------------------------------------------------------------------------
// Who may be a deputy, and what presence on another day gives away
// ---------------------------------------------------------------------------

#[test]
fn the_chain_asked_about_another_day_does_not_reveal_an_absence_the_asker_may_not_see() {
    let c = co();
    c.absent(&c.bob, 5, Some(8));
    let chain_for = |viewer: &str| {
        let (snap, avail, _) =
            privacy::limited_availability(&c.f.pool, ORG, viewer, false, Some(day(6))).unwrap();
        escalation_chain(&snap, &avail, &c.carol, &DeputyScope::Escalations)
    };
    // Alice sees Bob's dates: his level is skipped as unavailable.
    let alice = chain_for(&c.alice);
    assert!(alice
        .skipped
        .iter()
        .any(|s| s.reason == SkipReason::Unavailable));
    assert!(!who(&alice).contains(&c.bob.as_str()));
    // Ian, under Carol, sees Bob as at his desk.
    let ian = chain_for(&c.ian);
    assert_eq!(who(&ian)[0], c.bob.as_str());
    assert!(ian.skipped.is_empty());
}

#[test]
fn a_calendar_lists_only_entries_whose_dates_the_viewer_may_see() {
    let co = co();
    co.absent(&co.carol, 3, Some(6));
    co.absent(&co.bob, 40, Some(50));
    let seen_by = |viewer: &str, admin: bool| -> Vec<String> {
        privacy::cover_between(&co.f.pool, ORG, viewer, admin, day(0), day(30))
            .unwrap()
            .absences
            .into_iter()
            .map(|a| a.user_id)
            .collect()
    };
    let carol = vec![co.carol.clone()];
    assert_eq!(seen_by(&co.carol, false), carol, "the person");
    assert_eq!(seen_by(&co.bob, false), carol, "the manager");
    assert_eq!(
        seen_by(&co.ian, true),
        carol,
        "an administrator, outside the period nothing"
    );
    assert!(
        seen_by(&co.ian, false).is_empty(),
        "a report sees no dates of the manager"
    );
    assert!(privacy::cover_between(&co.f.pool, ORG, &co.bob, true, day(0), day(101)).is_err());
}
