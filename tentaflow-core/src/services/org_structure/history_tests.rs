//! History and diff: the pure comparison of two views, and the audit trail read
//! back through the versioned rows with the privacy rule of §6.3.

use tentaflow_protocol::org_structure::{
    OrgAssignment, OrgAssignmentType, OrgPosition, OrgStructureView, OrgSubject, OrgUnit,
};

use super::history::{self, DiffContext, HistoryQuery, Privacy};
use super::tests::{add_user, Fixture, ORG};

const ADMIN: Privacy<'static> = Privacy {
    personal_visible: true,
    viewer_user_id: "admin",
};

fn viewer(id: &str) -> Privacy<'_> {
    Privacy {
        personal_visible: false,
        viewer_user_id: id,
    }
}

fn unit(id: &str, name: &str, parent: Option<&str>, head: Option<&str>) -> OrgUnit {
    OrgUnit {
        id: format!("row-{id}"),
        unit_id: id.into(),
        name: name.into(),
        parent_unit_id: parent.map(str::to_string),
        head_position_id: head.map(str::to_string),
        valid_from: "2026-01-01".into(),
        ..Default::default()
    }
}

fn position(id: &str, unit_id: &str, name: &str, parent: Option<&str>) -> OrgPosition {
    OrgPosition {
        id: format!("row-{id}"),
        position_id: id.into(),
        unit_id: unit_id.into(),
        name: name.into(),
        primary_parent_position_id: parent.map(str::to_string),
        valid_from: "2026-01-01".into(),
        ..Default::default()
    }
}

fn holder(position_id: &str, user: &str, name: &str) -> OrgAssignment {
    OrgAssignment {
        id: format!("a-{position_id}-{user}"),
        position_id: position_id.into(),
        subject: OrgSubject::User(user.into()),
        assignment_type: OrgAssignmentType::Permanent,
        share: 1.0,
        is_primary: true,
        valid_from: "2026-01-01".into(),
        valid_to: None,
        display_name: name.into(),
    }
}

fn view(at: &str) -> OrgStructureView {
    OrgStructureView {
        at: at.into(),
        timezone: "Europe/Warsaw".into(),
        ..Default::default()
    }
}

/// A company: Board > IT (head: CTO held by Adam) > DevOps (lead held by Ewa).
fn before() -> OrgStructureView {
    let mut v = view("2026-09-30");
    v.units = vec![
        unit("board", "Board", None, None),
        unit("it", "IT", Some("board"), Some("cto")),
        unit("devops", "DevOps", Some("it"), Some("lead")),
    ];
    v.positions = vec![
        position("cto", "it", "CTO", None),
        position("lead", "devops", "Lead", Some("cto")),
    ];
    v.assignments = vec![holder("cto", "adam", "Adam"), holder("lead", "ewa", "Ewa")];
    v
}

fn item<'a>(
    items: &'a [tentaflow_protocol::org_history::OrgDiffItem],
    entity: &str,
    id: &str,
    field: Option<&str>,
) -> &'a tentaflow_protocol::org_history::OrgDiffItem {
    items
        .iter()
        .find(|i| i.entity == entity && i.id == id && i.field.as_deref() == field)
        .unwrap_or_else(|| panic!("no {entity} {id} {field:?} in {items:#?}"))
}

#[test]
fn a_viewer_sees_no_other_persons_history_in_a_diff() {
    let a = before();
    let mut b = before();
    b.assignments.retain(|x| x.position_id != "lead");
    b.assignments.push(holder("lead", "kasia", "Kasia"));
    b.units[1].head_position_id = Some("lead".into());

    let for_ewa = history::diff_views(&a, &b, &viewer("ewa"), &DiffContext::default());
    let people: Vec<_> = for_ewa
        .iter()
        .filter(|i| i.entity == "assignment")
        .collect();
    assert_eq!(people.len(), 1, "only her own leaving: {people:?}");
    assert_eq!(people[0].subject, Some(OrgSubject::User("ewa".into())));

    let for_stranger = history::diff_views(&a, &b, &viewer("nobody"), &DiffContext::default());
    assert!(
        for_stranger.iter().all(|i| i.entity != "assignment"),
        "{for_stranger:?}"
    );
    let head = |items: &[tentaflow_protocol::org_history::OrgDiffItem]| {
        let i = item(items, "unit", "it", Some("head_position_id")).clone();
        (i.before_label.unwrap(), i.after_label.unwrap())
    };
    assert_eq!(
        head(&for_stranger),
        ("CTO".to_string(), "Lead".to_string()),
        "labels name positions, not people, for a viewer who may not see them"
    );
    let for_admin = history::diff_views(&a, &b, &ADMIN, &DiffContext::default());
    assert_eq!(head(&for_admin), ("Adam".to_string(), "Kasia".to_string()));
}

// ---------------------------------------------------------------------------
// The audit trail
// ---------------------------------------------------------------------------

struct World {
    f: Fixture,
}

fn world() -> World {
    let f = Fixture::new();
    add_user(&f.pool, ORG, "other");
    World { f }
}

fn admin(w: &World) -> Privacy<'_> {
    Privacy {
        personal_visible: true,
        viewer_user_id: &w.f.actor,
    }
}

#[test]
fn another_organizations_changes_are_not_listed() {
    let w = world();
    w.f.unit("Mine", None);
    let elsewhere = history::list_changes(
        &w.f.pool,
        "another-org",
        &admin(&w),
        &HistoryQuery::default(),
    );
    assert!(matches!(elsewhere, Ok(p) if p.total == 0));
}
