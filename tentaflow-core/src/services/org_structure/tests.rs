use chrono::{Days, NaiveDate};
use tempfile::TempDir;

use super::*;
use crate::db::DbPool;
use crate::services::org::{self, DEFAULT_ORG_ID};
use crate::sync::core_capture::load_core_write_capture;
use crate::sync::ledger::{
    ActionType, BaselineEpoch, HybridLogicalTimestamp, OperationId, PartitionId, SyncOperation,
    SyncOperationBody,
};
use crate::sync::runtime::SqlWriteAction;

pub(super) const ORG: &str = DEFAULT_ORG_ID;

pub(super) struct Fixture {
    _dir: TempDir,
    pub(super) pool: DbPool,
    pub(super) actor: String,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let pool = crate::db::init(&dir.path().join("org_structure.db")).unwrap();
        let actor = add_user(&pool, ORG, "admin");
        Self {
            _dir: dir,
            pool,
            actor,
        }
    }

    pub(super) fn ctx(&self) -> WriteCtx<'_> {
        self.ctx_in(ORG)
    }

    pub(super) fn ctx_in<'a>(&'a self, org_id: &'a str) -> WriteCtx<'a> {
        WriteCtx {
            org_id,
            actor_user_id: &self.actor,
            confirm_backdated: false,
        }
    }

    pub(super) fn confirmed(&self) -> WriteCtx<'_> {
        WriteCtx {
            confirm_backdated: true,
            ..self.ctx()
        }
    }

    pub(super) fn unit(&self, name: &str, parent: Option<&str>) -> Unit {
        create_unit(
            &self.pool,
            &self.ctx(),
            &NewUnit {
                name: name.into(),
                code: None,
                type_id: None,
                parent_unit_id: parent.map(str::to_string),
                color: None,
                short_name: None,
                valid_from: day(0),
                valid_to: None,
            },
        )
        .unwrap()
        .value
    }

    pub(super) fn position(&self, unit: &Unit, name: &str, parent: Option<&Position>) -> Position {
        self.position_with(unit, name, parent, false)
    }

    pub(super) fn position_with(
        &self,
        unit: &Unit,
        name: &str,
        parent: Option<&Position>,
        is_staff: bool,
    ) -> Position {
        create_position(
            &self.pool,
            &self.ctx(),
            &NewPosition {
                unit_id: unit.unit_id.clone(),
                name: name.into(),
                code: None,
                role_id: None,
                is_manager: None,
                is_staff,
                parent_position_id: parent.map(|p| p.position_id.clone()),
                valid_from: day(0),
                valid_to: None,
            },
        )
        .unwrap()
        .value
    }

    pub(super) fn assign_user(
        &self,
        position: &Position,
        user: &str,
        share: f64,
        is_primary: Option<bool>,
    ) -> Result<Written<Assignment>> {
        assign(
            &self.pool,
            &self.ctx(),
            &NewAssignment {
                position_id: position.position_id.clone(),
                subject: Subject::User(user.to_string()),
                kind: AssignmentType::Permanent,
                share,
                is_primary,
                valid_from: day(0),
                valid_to: None,
            },
        )
    }

    fn lines(&self, position: &Position) -> Vec<(String, String, Option<String>)> {
        let conn = self.pool.read().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT parent_position_id, valid_from, valid_to FROM org_reporting_lines \
                 WHERE position_id = ?1 AND kind = 'primary' ORDER BY valid_from",
            )
            .unwrap();
        stmt.query_map([&position.position_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }
}

pub(super) fn add_user(pool: &DbPool, org_id: &str, username: &str) -> String {
    let id = crate::db::repository::create_user_account(
        pool,
        &format!("{username}-{org_id}"),
        "hash",
        username,
        &format!("{username}@example.test"),
    )
    .unwrap();
    let role_id: String = pool
        .read()
        .unwrap()
        .query_row(
            "SELECT role_id FROM roles WHERE org_id = ?1 OR org_id IS NULL LIMIT 1",
            [org_id],
            |r| r.get(0),
        )
        .or_else(|_| {
            pool.read()
                .unwrap()
                .query_row("SELECT role_id FROM roles LIMIT 1", [], |r| r.get(0))
        })
        .unwrap();
    org::add_membership(pool, org_id, &id, &role_id, "test").unwrap();
    id
}

pub(super) fn today() -> NaiveDate {
    validate::today_in_zone(DEFAULT_TIMEZONE).unwrap()
}

/// The organization's today plus `offset` days.
pub(super) fn day(offset: i64) -> NaiveDate {
    if offset >= 0 {
        today() + Days::new(offset as u64)
    } else {
        today() - Days::new(offset.unsigned_abs())
    }
}

pub(super) fn s(date: NaiveDate) -> String {
    validate::format_date(date)
}

#[test]
fn a_cycle_that_exists_only_in_a_future_interval_is_rejected_and_leaves_no_trace() {
    let f = Fixture::new();
    let unit = f.unit("Board", None);
    let a = f.position(&unit, "A", None);
    let b = f.position(&unit, "B", Some(&a));
    let c = f.position(&unit, "C", Some(&b));

    // Today A is the root; from day 30 it would report to C, closing A -> C -> B -> A.
    let err = move_position(
        &f.pool,
        &f.ctx(),
        &a.position_id,
        Some(&c.position_id),
        day(30),
    )
    .unwrap_err();

    assert_eq!(err, OrgStructureError::ReportingCycle { date: s(day(30)) });
    assert!(
        f.lines(&a).is_empty(),
        "the rejected write must not persist"
    );
}

#[test]
fn a_rejected_write_leaves_neither_rows_captures_nor_audit_behind() {
    let f = Fixture::new();
    let unit = f.unit("Board", None);
    let a = f.position(&unit, "A", None);
    let b = f.position(&unit, "B", Some(&a));
    let audit_before = audit_count(&f.pool);
    let captures_before = capture_count(&f.pool);

    move_position(
        &f.pool,
        &f.ctx(),
        &a.position_id,
        Some(&b.position_id),
        day(3),
    )
    .unwrap_err();

    assert_eq!(audit_count(&f.pool), audit_before);
    assert_eq!(capture_count(&f.pool), captures_before);
}

fn audit_count(pool: &DbPool) -> i64 {
    pool.read()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM audit_log", [], |r| r.get(0))
        .unwrap()
}

pub(super) fn capture_count(pool: &DbPool) -> i64 {
    pool.read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM __tentaflow_core_sync_captures",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

pub(super) fn captures_of(
    pool: &DbPool,
    resource_type: &str,
) -> Vec<crate::sync::core_capture::CoreWriteCapture> {
    let conn = pool.read().unwrap();
    let ids: Vec<String> = conn
        .prepare(
            "SELECT capture_id FROM __tentaflow_core_sync_captures WHERE resource_type = ?1 \
             ORDER BY created_at_ms, rowid",
        )
        .unwrap()
        .query_map([resource_type], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    ids.iter()
        .map(|id| load_core_write_capture(&conn, id).unwrap().unwrap())
        .collect()
}

pub(super) fn operation_from(
    capture: &crate::sync::core_capture::CoreWriteCapture,
) -> SyncOperation {
    SyncOperation {
        op_id: OperationId::from_hash([9; 32]),
        operation_hash: [9; 32],
        body: SyncOperationBody {
            org_id: capture.org_id.clone(),
            partition_id: PartitionId::new(format!("core/org/{ORG}/org-structure")).unwrap(),
            node_seq: 1,
            addon_id: crate::sync::core_registry::CORE_SYNC_ADDON_ID.to_string(),
            resource_type: capture.resource_type.clone(),
            resource_id: capture.resource_id.clone(),
            table_name: capture.table_name.clone(),
            primary_key: capture.primary_key.clone(),
            action: match capture.action {
                SqlWriteAction::Insert => ActionType::Insert,
                SqlWriteAction::Update => ActionType::Update,
                SqlWriteAction::Delete => ActionType::Delete,
            },
            changed_fields: capture.changed_fields.clone(),
            before_hash: None,
            after_hash: None,
            actor_user_id: String::new(),
            actor_device_id: "peer".to_string(),
            actor_node_id: "peer".to_string(),
            hlc_timestamp: HybridLogicalTimestamp {
                wall_time_ms: capture.hlc.wall_time_ms,
                logical: capture.hlc.logical,
                node_id: "peer".to_string(),
            },
            epoch: BaselineEpoch::default(),
            environment: crate::sync::ledger::NodeEnvironment::default(),
            prev_node_hash: None,
            payload_hash: [0; 32],
            acl_snapshot_hash: [0; 32],
            policy_epoch: 0,
            encryption_info: None,
        },
        signature: Vec::new(),
    }
}

/// Replays every capture of a source node on a second, empty node and expects
/// the same structure at every date. This is the whole replication path:
/// capture shape -> registry -> materializer -> tables.
#[test]
fn a_peer_that_replays_the_captures_ends_up_with_the_same_structure() {
    let f = Fixture::new();
    let unit = f.unit("Board", None);
    let ceo = f.position(&unit, "CEO", None);
    let clerk = f.position(&unit, "Clerk", Some(&ceo));
    let cfo = f.position(&unit, "CFO", Some(&ceo));
    set_head(
        &f.pool,
        &f.ctx(),
        &unit.unit_id,
        Some(&ceo.position_id),
        day(0),
    )
    .unwrap();
    set_deputy_heads(
        &f.pool,
        &f.ctx(),
        &unit.unit_id,
        &[cfo.position_id.clone()],
        day(0),
    )
    .unwrap();
    move_position(
        &f.pool,
        &f.ctx(),
        &clerk.position_id,
        Some(&cfo.position_id),
        day(10),
    )
    .unwrap();
    let user = add_user(&f.pool, ORG, "anna");
    let held = f.assign_user(&clerk, &user, 0.75, None).unwrap().value;
    end_assignment(&f.pool, &f.ctx(), &held.id, day(20)).unwrap();
    let division = create_unit_type(&f.pool, &f.ctx(), "Division", None, Some("building"))
        .unwrap()
        .value;
    let doomed = create_unit_type(&f.pool, &f.ctx(), "Doomed", None, None)
        .unwrap()
        .value;
    delete_unit_type(&f.pool, &f.ctx(), &doomed.id).unwrap();
    create_external_person(
        &f.pool,
        &f.ctx(),
        &NewExternalPerson {
            display_name: "Jan".into(),
            email: None,
            note: Some("contractor".into()),
        },
    )
    .unwrap();
    set_timezone(&f.pool, &f.ctx(), "Europe/London").unwrap();

    let peer_dir = TempDir::new().unwrap();
    let peer = crate::db::init(&peer_dir.path().join("peer.db")).unwrap();
    let all: Vec<_> = {
        let conn = f.pool.read().unwrap();
        let ids: Vec<String> = conn
            .prepare(
                "SELECT capture_id FROM __tentaflow_core_sync_captures \
                 WHERE resource_type LIKE 'core.org_%' AND resource_type NOT IN ('core.org_membership','core.organization') \
                 ORDER BY created_at_ms, rowid",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        ids.iter()
            .map(|id| load_core_write_capture(&conn, id).unwrap().unwrap())
            .collect()
    };
    for capture in &all {
        crate::sync::core_materializer::apply_core_operation(&peer, &operation_from(capture))
            .unwrap_or_else(|e| panic!("applying {}: {e:?}", capture.resource_type));
    }

    for offset in [0, 9, 10, 19, 20, 40] {
        assert_eq!(
            list_units_at(&f.pool, ORG, day(offset)).unwrap(),
            list_units_at(&peer, ORG, day(offset)).unwrap(),
            "units at +{offset}"
        );
        assert_eq!(
            list_positions_at(&f.pool, ORG, day(offset)).unwrap(),
            list_positions_at(&peer, ORG, day(offset)).unwrap(),
            "positions at +{offset}"
        );
        assert_eq!(
            list_reporting_lines_at(&f.pool, ORG, day(offset)).unwrap(),
            list_reporting_lines_at(&peer, ORG, day(offset)).unwrap(),
            "lines at +{offset}"
        );
        assert_eq!(
            list_assignments_at(&f.pool, ORG, day(offset)).unwrap(),
            list_assignments_at(&peer, ORG, day(offset)).unwrap(),
            "assignments at +{offset}"
        );
        assert_eq!(
            list_deputy_heads_at(&f.pool, ORG, day(offset)).unwrap(),
            list_deputy_heads_at(&peer, ORG, day(offset)).unwrap(),
            "deputies at +{offset}"
        );
    }
    assert_eq!(list_unit_types(&peer, ORG).unwrap(), vec![division]);
    assert_eq!(
        list_external_persons(&f.pool, ORG).unwrap(),
        list_external_persons(&peer, ORG).unwrap()
    );
    assert_eq!(get_settings(&peer, ORG).unwrap().timezone, "Europe/London");
}

// ---------------------------------------------------------------------------
// Review round: interval containment, head/deputy collisions, cleanup on
// removal, primary assignment, dated renames, ended-position report.
// ---------------------------------------------------------------------------

fn new_position(unit: &Unit, name: &str, valid_to: Option<NaiveDate>) -> NewPosition {
    NewPosition {
        unit_id: unit.unit_id.clone(),
        name: name.into(),
        code: None,
        role_id: None,
        is_manager: None,
        is_staff: false,
        parent_position_id: None,
        valid_from: day(0),
        valid_to,
    }
}

/// Every write that takes an id must refuse an id of another organization, and
/// say so with the typed error rather than "not found".
#[test]
fn every_write_refuses_ids_of_another_organization() {
    let f = Fixture::new();
    let other = org::create_organization(&f.pool, "Other", "other", None, None, None, None)
        .unwrap()
        .org_id;
    let foreign = f.ctx_in(&other);
    let unit_type = create_unit_type(&f.pool, &f.ctx(), "Division", None, None)
        .unwrap()
        .value;
    let unit = f.unit("Board", None);
    let boss = f.position(&unit, "Boss", None);
    let clerk = f.position(&unit, "Clerk", Some(&boss));
    let user = add_user(&f.pool, ORG, "anna");
    let held = f.assign_user(&clerk, &user, 1.0, None).unwrap().value;
    let external = create_external_person(
        &f.pool,
        &f.ctx(),
        &NewExternalPerson {
            display_name: "Jan".into(),
            email: None,
            note: None,
        },
    )
    .unwrap()
    .value;
    let pool = &f.pool;
    let ctx = &foreign;

    type Attempt<'a> = Box<dyn Fn() -> Result<()> + 'a>;
    let attempts: Vec<(&str, Attempt<'_>)> = vec![
        (
            "update_unit_type",
            Box::new(|| {
                update_unit_type(
                    pool,
                    ctx,
                    &unit_type.id,
                    &UnitTypePatch {
                        name: Some("X".into()),
                        ..Default::default()
                    },
                )
                .map(drop)
            }),
        ),
        (
            "delete_unit_type",
            Box::new(|| delete_unit_type(pool, ctx, &unit_type.id).map(drop)),
        ),
        (
            "create_unit(type)",
            Box::new(|| {
                create_unit(
                    pool,
                    ctx,
                    &NewUnit {
                        name: "X".into(),
                        code: None,
                        type_id: Some(unit_type.id.clone()),
                        parent_unit_id: None,
                        color: None,
                        short_name: None,
                        valid_from: day(0),
                        valid_to: None,
                    },
                )
                .map(drop)
            }),
        ),
        (
            "create_unit(parent)",
            Box::new(|| {
                create_unit(
                    pool,
                    ctx,
                    &NewUnit {
                        name: "X".into(),
                        code: None,
                        type_id: None,
                        parent_unit_id: Some(unit.unit_id.clone()),
                        color: None,
                        short_name: None,
                        valid_from: day(0),
                        valid_to: None,
                    },
                )
                .map(drop)
            }),
        ),
        (
            "update_unit",
            Box::new(|| {
                update_unit(
                    pool,
                    ctx,
                    &unit.unit_id,
                    &UnitPatch {
                        name: Some("X".into()),
                        ..Default::default()
                    },
                    day(0),
                )
                .map(drop)
            }),
        ),
        (
            "move_unit",
            Box::new(|| move_unit(pool, ctx, &unit.unit_id, None, day(0)).map(drop)),
        ),
        (
            "end_unit",
            Box::new(|| end_unit(pool, ctx, &unit.unit_id, day(5)).map(drop)),
        ),
        (
            "set_head",
            Box::new(|| set_head(pool, ctx, &unit.unit_id, None, day(0)).map(drop)),
        ),
        (
            "set_deputy_heads",
            Box::new(|| set_deputy_heads(pool, ctx, &unit.unit_id, &[], day(0)).map(drop)),
        ),
        (
            "create_position",
            Box::new(|| create_position(pool, ctx, &new_position(&unit, "X", None)).map(drop)),
        ),
        (
            "update_position",
            Box::new(|| {
                update_position(
                    pool,
                    ctx,
                    &clerk.position_id,
                    &PositionPatch {
                        name: Some("X".into()),
                        ..Default::default()
                    },
                    day(0),
                )
                .map(drop)
            }),
        ),
        (
            "move_position",
            Box::new(|| move_position(pool, ctx, &clerk.position_id, None, day(0)).map(drop)),
        ),
        (
            "set_reporting_line",
            Box::new(|| {
                set_reporting_line(
                    pool,
                    ctx,
                    &NewLine {
                        position_id: clerk.position_id.clone(),
                        parent_position_id: boss.position_id.clone(),
                        kind: LineKind::Functional,
                        priority: 0,
                        valid_from: day(0),
                        valid_to: None,
                    },
                )
                .map(drop)
            }),
        ),
        (
            "end_position",
            Box::new(|| end_position(pool, ctx, &clerk.position_id, day(5)).map(drop)),
        ),
        (
            "assign(position)",
            Box::new(|| {
                assign(
                    pool,
                    ctx,
                    &NewAssignment {
                        position_id: clerk.position_id.clone(),
                        subject: Subject::External(external.id.clone()),
                        kind: AssignmentType::Contractor,
                        share: 1.0,
                        is_primary: None,
                        valid_from: day(0),
                        valid_to: None,
                    },
                )
                .map(drop)
            }),
        ),
        (
            "update_assignment",
            Box::new(|| {
                update_assignment(
                    pool,
                    ctx,
                    &held.id,
                    &AssignmentPatch {
                        share: Some(0.5),
                        ..Default::default()
                    },
                    day(0),
                )
                .map(drop)
            }),
        ),
        (
            "end_assignment",
            Box::new(|| end_assignment(pool, ctx, &held.id, day(5)).map(drop)),
        ),
    ];
    for (name, attempt) in attempts {
        let err = attempt().expect_err(name);
        assert!(
            matches!(err, OrgStructureError::CrossOrgReference { .. }),
            "{name}: {err:?}"
        );
    }
    // The external person is a reference too, from a position of the caller's own org.
    let own_unit = create_unit(
        pool,
        ctx,
        &NewUnit {
            name: "Own".into(),
            code: None,
            type_id: None,
            parent_unit_id: None,
            color: None,
            short_name: None,
            valid_from: day(0),
            valid_to: None,
        },
    )
    .unwrap()
    .value;
    let own_position = create_position(pool, ctx, &new_position(&own_unit, "Own", None))
        .unwrap()
        .value;
    let err = assign(
        pool,
        ctx,
        &NewAssignment {
            position_id: own_position.position_id,
            subject: Subject::External(external.id.clone()),
            kind: AssignmentType::Contractor,
            share: 1.0,
            is_primary: None,
            valid_from: day(0),
            valid_to: None,
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            OrgStructureError::CrossOrgReference {
                entity: "external person",
                ..
            }
        ),
        "{err:?}"
    );
    // Nothing of org A changed.
    assert_eq!(
        list_positions_at(pool, ORG, day(0))
            .unwrap()
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Boss", "Clerk"]
    );
}
