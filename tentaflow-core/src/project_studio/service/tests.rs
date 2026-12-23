// ============ File: project_studio/service/tests.rs - deadlines, steps and overruns of service reports ============

use chrono::DateTime;
use parking_lot::{Mutex, MutexGuard};
use rusqlite::params;
use tentaflow_protocol::processes::ManualDayOff;
use tentaflow_protocol::project_studio::access::{ProjectArea, ProjectPermissionLevel};
use tentaflow_protocol::project_studio::service::{
    ServiceCategory, ServiceSettings, ServiceSource, ServiceState, ServiceStep as Step,
    ServiceTarget, ServiceTimeUnit,
};

use super::clock::Clock;
use super::steps::{self, Move, NewReport};
use super::store::{self, Mark, Report};
use super::{settings, watch, Refusal, Side};
use crate::db::DbPool;
use crate::project_studio::models::MemberInput;
use crate::project_studio::{db, project_db, repository};

const ORG: &str = "org-service";
const TIMEZONE: &str = "Europe/Warsaw";
const CUSTOMER: Side = Side {
    customer: true,
    contractor: false,
    reads: true,
};
const CONTRACTOR: Side = Side {
    customer: false,
    contractor: true,
    reads: true,
};

fn at(text: &str) -> i64 {
    DateTime::parse_from_rfc3339(text)
        .unwrap()
        .timestamp_millis()
}

/// A Monday morning in the week before Christmas. Counted from here, a critical
/// report has to be taken up by Tuesday 22 December, 16:00, and repaired by
/// Wednesday 30 December, 16:00.
fn monday() -> i64 {
    at("2026-12-21T08:00:00+01:00")
}

fn code(error: anyhow::Error) -> (&'static str, bool) {
    let refusal = error
        .downcast_ref::<Refusal>()
        .expect("a refusal with a code");
    (refusal.code, refusal.denied)
}

/// One project with the module on. The registry is one for the whole process,
/// so the tests that set or clear its hints go one after another.
struct Site {
    _alone: MutexGuard<'static, ()>,
    core: DbPool,
    id: String,
    pool: DbPool,
}

impl Site {
    fn new() -> Self {
        Self::with_modules("[\"tasks\",\"service\"]")
    }

    fn with_modules(modules: &str) -> Self {
        static ALONE: Mutex<()> = Mutex::new(());
        let alone = ALONE.lock();
        let root = tempfile::tempdir().unwrap().keep();
        let _ = db::init(&root.join("projects.db"));
        let core = crate::dispatch::state::AppState::for_test().db.clone();
        let id = uuid::Uuid::new_v4().to_string();
        let home = root.join(&id);
        std::fs::create_dir_all(&home).unwrap();
        let member = |user: &str, function: &str| MemberInput {
            user_id: user.into(),
            functions: vec![function.into()],
            project_admin: false,
            expires_at: None,
        };
        repository::create_project(
            &id,
            ORG,
            &id,
            "",
            "custom",
            modules,
            "owner",
            &home.to_string_lossy(),
            "",
            None,
            false,
            false,
            false,
            &[
                member("anna", "customer"),
                member("jan", "developer"),
                member("ewa", "observer"),
            ],
        )
        .unwrap();
        let pool = project_db::open(&id).unwrap();
        Self {
            _alone: alone,
            core,
            id,
            pool,
        }
    }

    fn report(&self, category: Option<ServiceCategory>, now_ms: i64) -> Report {
        let new = NewReport {
            description: "Raport miesięczny nie otwiera się. Biały ekran.",
            source: ServiceSource::Program,
            reporter: "",
            arrived_ms: None,
            category,
            attachments_json: "",
        };
        steps::create(
            &self.id, &self.pool, TIMEZONE, &new, CUSTOMER, "anna", now_ms,
        )
        .unwrap()
    }

    fn take(&self, report: &Report, step: &Move<'_>, now_ms: i64) -> anyhow::Result<Report> {
        let customers = [
            Step::Category,
            Step::Accept,
            Step::Reject,
            Step::Withdraw,
            Step::Answer,
        ];
        let (side, me) = if customers.contains(&step.step) {
            (CUSTOMER, "anna")
        } else {
            (CONTRACTOR, "jan")
        };
        steps::take(
            &self.id,
            &self.pool,
            TIMEZONE,
            &report.report_id,
            step,
            side,
            me,
            now_ms,
        )
    }

    fn step(&self, report: &Report, step: Step, text: &str, now_ms: i64) -> Report {
        self.take(report, &plain(step, text), now_ms).unwrap()
    }

    fn judge(&self, report: &Report, category: ServiceCategory, now_ms: i64) -> Report {
        let step = Move {
            category: Some(category),
            ..plain(Step::Category, "Ustalone razem.")
        };
        self.take(report, &step, now_ms).unwrap()
    }

    fn look(&self, now_ms: i64) {
        watch::look(&self.core, &self.id, now_ms).unwrap();
    }

    fn overruns(&self, report: &Report) -> Vec<Mark> {
        store::overruns_on(&self.pool.read().unwrap(), &report.report_id).unwrap()
    }

    fn overrun_targets(&self, report: &Report) -> Vec<(ServiceTarget, i64)> {
        self.overruns(report)
            .iter()
            .map(|mark| (mark.target, mark.due_ms))
            .collect()
    }

    fn kinds(&self, report: &Report) -> Vec<String> {
        store::entries_on(&self.pool.read().unwrap(), &report.report_id)
            .unwrap()
            .into_iter()
            .map(|entry| entry.kind)
            .collect()
    }

    fn count(&self, sql: &str) -> i64 {
        self.pool
            .read()
            .unwrap()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn notices(&self, user: &str, kind: &str) -> i64 {
        db::pool()
            .unwrap()
            .read()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM notifications WHERE project_id=?1 AND user_id=?2 AND kind=?3",
                params![self.id, user, kind],
                |row| row.get(0),
            )
            .unwrap()
    }
}

fn plain(step: Step, text: &str) -> Move<'_> {
    Move {
        step,
        text,
        element: "",
        category: None,
        attachments_json: "",
    }
}

fn clock(settings: ServiceSettings) -> Clock {
    Clock::new(settings, TIMEZONE).unwrap()
}

#[test]
fn deadlines_run_only_in_working_time() {
    let clock = clock(settings::contract_settings());
    for (arrived, reaction, repair) in [
        // Friday a minute before closing: that minute counts.
        (
            "2026-12-18T15:59:00+01:00",
            "2026-12-22T15:59:00+01:00",
            "2026-12-30T15:59:00+01:00",
        ),
        // From closing time on, and on Saturday, the count starts on Monday.
        (
            "2026-12-18T16:00:00+01:00",
            "2026-12-22T16:00:00+01:00",
            "2026-12-30T16:00:00+01:00",
        ),
        (
            "2026-12-19T14:20:00+01:00",
            "2026-12-22T16:00:00+01:00",
            "2026-12-30T16:00:00+01:00",
        ),
        // New Year and Epiphany are in the middle.
        (
            "2026-12-31T15:00:00+01:00",
            "2027-01-05T15:00:00+01:00",
            "2027-01-12T15:00:00+01:00",
        ),
    ] {
        let deadlines = clock
            .deadlines(Some(ServiceCategory::Critical), at(arrived), None)
            .unwrap();
        assert_eq!(
            deadlines.reaction.due_ms,
            at(reaction),
            "reaction to {arrived}"
        );
        assert_eq!(deadlines.repair.due_ms, at(repair), "repair of {arrived}");
    }
}

#[test]
fn a_category_counts_in_its_own_unit() {
    let mut settings = settings::contract_settings();
    settings.low.unit = ServiceTimeUnit::CalendarDays;
    let clock = clock(settings);
    let arrived = at("2026-12-21T10:00:00+01:00");
    let serious = clock
        .deadlines(Some(ServiceCategory::Serious), arrived, None)
        .unwrap();
    assert_eq!(serious.reaction.due_ms, at("2026-12-28T10:00:00+01:00"));
    let low = clock
        .deadlines(Some(ServiceCategory::Low), arrived, None)
        .unwrap();
    assert_eq!(low.reaction.due_ms, at("2027-01-04T10:00:00+01:00"));
    // The clocks change on 28 March: the hour of the day stays.
    let spring = at("2027-03-20T10:00:00+01:00");
    let low = clock
        .deadlines(Some(ServiceCategory::Low), spring, None)
        .unwrap();
    assert_eq!(low.counted_from_ms, at("2027-03-22T08:00:00+01:00"));
    assert_eq!(low.reaction.due_ms, at("2027-04-05T08:00:00+02:00"));
}

#[test]
fn an_overrun_is_written_and_told_once_whoever_looks_and_however_often() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    let due = at("2026-12-22T16:00:00+01:00");
    site.look(due);
    assert!(
        site.overruns(&report).is_empty(),
        "the last minute is still in time"
    );

    let late = due + 60_000;
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| watch::settle_due(&site.pool, TIMEZONE, late).unwrap());
        }
    });
    site.look(late);
    // A restart forgets every hint and looks at everything again.
    watch::rebuild_hints().unwrap();
    site.look(late + 60_000);

    assert_eq!(
        site.overrun_targets(&report),
        [(ServiceTarget::Reaction, due)]
    );
    let kinds = site.kinds(&report);
    assert_eq!(kinds.iter().filter(|kind| *kind == "overrun").count(), 1);
    assert_eq!(kinds.iter().filter(|kind| *kind == "warning").count(), 1);
    assert_eq!(site.notices("jan", "service_overrun"), 1);
    assert_eq!(site.notices("jan", "service_warning"), 1);
    assert_eq!(
        site.notices("anna", "service_overrun"),
        0,
        "it is the contractor's deadline"
    );
}

#[test]
fn a_notice_that_was_sent_before_a_crash_is_not_sent_again() {
    let site = Site::new();
    site.report(Some(ServiceCategory::Critical), monday());
    let late = at("2026-12-23T09:00:00+01:00");
    site.look(late);
    let forget = "UPDATE service_report_marks SET announced=0";
    site.pool.write().unwrap().execute(forget, []).unwrap();
    db::pool()
        .unwrap()
        .write()
        .unwrap()
        .execute(
            "UPDATE notifications SET read_at='read' WHERE project_id=?1",
            [&site.id],
        )
        .unwrap();
    site.look(late);
    assert_eq!(site.notices("jan", "service_overrun"), 1);
}

#[test]
fn a_warning_that_says_nothing_new_is_not_sent() {
    let site = Site::new();
    let report = site.report(None, monday());
    let tuesday = at("2026-12-22T14:00:00+01:00");
    site.look(tuesday);
    // The category starts the count again, with the same deadline.
    site.judge(&report, ServiceCategory::Critical, tuesday);
    site.look(tuesday);
    assert_eq!(site.notices("jan", "service_warning"), 1);

    // A call written down after its time had passed.
    let new = NewReport {
        description: "Eksport kończy się błędem.",
        source: ServiceSource::Phone,
        reporter: "Piotr",
        arrived_ms: Some(monday()),
        category: None,
        attachments_json: "",
    };
    let late = at("2026-12-23T10:00:00+01:00");
    let call = steps::create(
        &site.id, &site.pool, TIMEZONE, &new, CONTRACTOR, "jan", late,
    )
    .unwrap();
    site.judge(&call, ServiceCategory::Critical, late);
    site.look(late);
    let told = site.notices("jan", "service_overrun");
    assert_eq!(told, 2, "one of each report");
    assert_eq!(site.notices("jan", "service_warning"), 1);
}

#[test]
fn without_a_category_there_is_a_warning_and_no_overrun() {
    let site = Site::new();
    let report = site.report(None, monday());
    let wednesday = at("2026-12-23T10:00:00+01:00");
    site.look(wednesday);
    assert!(site.overruns(&report).is_empty());
    assert_eq!(site.kinds(&report), ["created", "warning"]);

    let low = site.judge(&report, ServiceCategory::Low, wednesday);
    assert!(
        site.overruns(&low).is_empty(),
        "counted from the start as a low one"
    );

    // Judged as critical, it has been late since Tuesday, not since today.
    let critical = site.judge(&report, ServiceCategory::Critical, wednesday + 60_000);
    let due = at("2026-12-22T16:00:00+01:00");
    assert_eq!(
        site.overrun_targets(&critical),
        [(ServiceTarget::Reaction, due)]
    );
}

#[test]
fn a_recorded_overrun_outlives_a_milder_category() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    // Nobody looked in the meantime: the step itself finds what is late.
    let judged = site.judge(
        &report,
        ServiceCategory::Low,
        at("2026-12-23T10:00:00+01:00"),
    );
    let overruns = site.overruns(&judged);
    assert_eq!(overruns.len(), 1);
    assert_eq!(overruns[0].category, Some(ServiceCategory::Critical));
    assert_eq!(overruns[0].late_minutes, 2 * 60, "Wednesday from 8 to 10");
    assert_eq!(
        judged.deadlines.reaction.due_ms,
        at("2027-01-13T16:00:00+01:00")
    );
}

/// A penalty is counted for every begun hour, so the seconds after a full one
/// matter, and the night after a full day does not.
#[test]
fn an_overrun_counts_the_minute_it_has_begun() {
    for (judged_at, late_minutes) in [
        ("2026-12-23T09:00:00+01:00", 60),
        ("2026-12-23T09:00:30+01:00", 61),
        ("2026-12-23T21:15:00+01:00", 8 * 60),
    ] {
        let site = Site::new();
        let report = site.report(Some(ServiceCategory::Critical), monday());
        let judged = site.judge(&report, ServiceCategory::Low, at(judged_at));
        assert_eq!(
            site.overruns(&judged)[0].late_minutes,
            late_minutes,
            "{judged_at}"
        );
    }
}

#[test]
fn a_workaround_in_time_moves_the_repair_and_never_brings_it_closer() {
    let site = Site::new();
    let before = at("2026-12-30T16:00:00+01:00");

    let report = site.report(Some(ServiceCategory::Critical), monday());
    let given = at("2026-12-22T12:00:00+01:00");
    let moved = site.step(&report, Step::Workaround, "Raport z menu Archiwum.", given);
    assert_eq!(
        moved.deadlines.repair.due_ms,
        at("2027-01-04T12:00:00+01:00")
    );
    assert_eq!(
        moved.deadlines.repair_due_before_workaround_ms,
        Some(before)
    );
    assert_eq!(
        moved.reacted_ms,
        Some(given),
        "who gives a workaround has begun to repair"
    );

    let report = site.report(Some(ServiceCategory::Critical), monday());
    let mut settings = settings::contract_settings();
    settings.critical.workaround_lasts = 8;
    steps::save_settings(&site.id, &site.pool, TIMEZONE, settings, "owner", monday()).unwrap();
    let short = site.step(&report, Step::Workaround, "Raport z menu Archiwum.", given);
    assert_eq!(short.deadlines.repair.due_ms, before);
}

#[test]
fn a_workaround_after_the_repair_was_due_moves_nothing() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    let started = site.step(&report, Step::Start, "", monday());
    let given = at("2026-12-31T09:00:00+01:00");
    let late = site.step(&started, Step::Workaround, "Raport z menu Archiwum.", given);
    let repair_due = at("2026-12-30T16:00:00+01:00");
    assert_eq!(late.deadlines.repair.due_ms, repair_due);
    let workaround_due = at("2026-12-22T16:00:00+01:00");
    let mut targets = site.overrun_targets(&late);
    targets.sort_by_key(|(_, due_ms)| *due_ms);
    assert_eq!(
        targets,
        [
            (ServiceTarget::Workaround, workaround_due),
            (ServiceTarget::Repair, repair_due)
        ]
    );
}

#[test]
fn a_repair_without_a_workaround_is_no_overrun() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    let started = site.step(&report, Step::Start, "", monday());
    let repaired = site.step(
        &started,
        Step::Repair,
        "Poprawione.",
        at("2026-12-29T12:00:00+01:00"),
    );
    site.look(at("2027-02-01T12:00:00+01:00"));
    assert!(site.overruns(&repaired).is_empty());
    let closed = site.step(&repaired, Step::Accept, "", at("2027-02-01T12:00:00+01:00"));
    assert_eq!(closed.state, ServiceState::Closed);
    assert!(
        site.overruns(&closed).is_empty(),
        "the customer's time to check is not counted"
    );
}

#[test]
fn a_mistaken_start_is_taken_back_with_an_entry_in_the_history() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    let started = site.step(&report, Step::Start, "", monday() + 60_000);
    let undone = site.step(&started, Step::UndoStart, "", monday() + 120_000);
    assert_eq!((undone.state, undone.reacted_ms), (ServiceState::New, None));
    assert_eq!(site.kinds(&report), ["created", "start", "undo_start"]);

    // The deadline of the reaction runs again, as if nobody had started.
    site.look(at("2026-12-23T08:00:00+01:00"));
    assert_eq!(site.overruns(&report).len(), 1);

    let started = site.step(&report, Step::Start, "", at("2026-12-23T09:00:00+01:00"));
    let waiting = site.step(
        &started,
        Step::Wait,
        "Podaj wersję.",
        at("2026-12-23T09:10:00+01:00"),
    );
    let refused = site.take(
        &waiting,
        &plain(Step::UndoStart, ""),
        at("2026-12-23T09:20:00+01:00"),
    );
    assert_eq!(code(refused.unwrap_err()), ("service_step_passed", false));
}

#[test]
fn a_cause_outside_the_program_needs_an_element_and_the_customer_may_reject_it() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    let now = at("2026-12-22T10:00:00+01:00");
    let unnamed = site.take(&report, &plain(Step::Outside, "To nie my."), now);
    assert_eq!(
        code(unnamed.unwrap_err()),
        ("service_element_missing", false)
    );

    let step = Move {
        element: "Router w siedzibie",
        ..plain(Step::Outside, "")
    };
    let outside = site.take(&report, &step, now).unwrap();
    assert_eq!(
        (outside.state, outside.running()),
        (ServiceState::Check, None)
    );

    let back = site.step(&outside, Step::Reject, "Router działa.", now + 60_000);
    assert_eq!(
        (back.state, back.finished_ms),
        (ServiceState::Repairing, None)
    );
    assert_eq!(back.element, "");
    assert_eq!(
        back.deadlines, report.deadlines,
        "the time runs on from the start"
    );
    site.look(at("2026-12-31T08:00:00+01:00"));
    let due = at("2026-12-30T16:00:00+01:00");
    assert_eq!(site.overrun_targets(&back), [(ServiceTarget::Repair, due)]);
}

#[test]
fn waiting_for_the_customer_stops_no_deadline_but_is_not_the_contractors_time() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    let silent = site.take(&report, &plain(Step::Wait, " "), monday());
    assert_eq!(code(silent.unwrap_err()), ("service_wait_text", false));

    let hour = 60 * 60 * 1000;
    let waiting = site.step(
        &report,
        Step::Wait,
        "1. Otwórz ustawienia.",
        monday() + hour,
    );
    assert_eq!(waiting.running(), Some(ServiceTarget::Reaction));
    assert_eq!(waiting.deadlines, report.deadlines);
    let answered = site.step(&waiting, Step::Answer, "Zrobione.", monday() + 3 * hour);
    assert_eq!(answered.state, ServiceState::New);

    let entries = store::entries_on(&site.pool.read().unwrap(), &report.report_id).unwrap();
    let spells = store::contractor_spells(&answered, &entries, monday() + 4 * hour);
    assert_eq!(
        spells,
        [
            (monday(), monday() + hour),
            (monday() + 3 * hour, monday() + 4 * hour)
        ]
    );
}

#[test]
fn a_report_is_closed_only_with_a_category() {
    let site = Site::new();
    let report = site.report(None, monday());
    let repaired = site.step(&report, Step::Repair, "Poprawione.", monday() + 60_000);
    let now = monday() + 120_000;
    let refused = site.take(&repaired, &plain(Step::Accept, ""), now);
    assert_eq!(
        code(refused.unwrap_err()),
        ("service_category_first", false)
    );

    let step = Move {
        category: Some(ServiceCategory::Low),
        ..plain(Step::Accept, "")
    };
    let closed = site.take(&repaired, &step, now).unwrap();
    assert_eq!(closed.category, Some(ServiceCategory::Low));
    assert_eq!(
        site.kinds(&report),
        ["created", "repair", "category", "accept"]
    );
}

#[test]
fn a_receipt_of_an_e_mail_changes_no_deadline() {
    let site = Site::new();
    let new = NewReport {
        description: "Nie działa np. eksport. Proszę o pomoc.",
        source: ServiceSource::Email,
        reporter: "Maria Nowak",
        arrived_ms: Some(at("2026-12-18T17:30:00+01:00")),
        category: None,
        attachments_json: "",
    };
    let create = |new: &NewReport<'_>, now_ms| {
        steps::create(
            &site.id, &site.pool, TIMEZONE, new, CONTRACTOR, "jan", now_ms,
        )
    };
    let report = create(&new, at("2026-12-21T09:15:00+01:00")).unwrap();
    assert_eq!(report.title, "Nie działa np. eksport");
    assert_eq!(report.deadlines.counted_from_ms, monday());
    let received = site.step(&report, Step::Receive, "", at("2026-12-21T09:20:00+01:00"));
    assert_eq!(received.deadlines, report.deadlines);
    assert_eq!(received.reacted_ms, None);

    let ahead = create(&new, at("2026-12-18T17:00:00+01:00"));
    assert_eq!(code(ahead.unwrap_err()), ("service_arrival_range", false));
    let judged = NewReport {
        category: Some(ServiceCategory::Low),
        ..new
    };
    let judged = create(&judged, at("2026-12-21T09:15:00+01:00"));
    assert_eq!(
        code(judged.unwrap_err()),
        ("service_customer_decides", true)
    );
}

#[test]
fn each_side_has_its_own_steps() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    let take = |step: Step, side: Side| {
        let step = Move {
            category: Some(ServiceCategory::Low),
            ..plain(step, "Powód.")
        };
        steps::take(
            &site.id,
            &site.pool,
            TIMEZONE,
            &report.report_id,
            &step,
            side,
            "x",
            monday(),
        )
        .map_err(code)
        .unwrap_err()
    };
    assert_eq!(
        take(Step::Category, CONTRACTOR),
        ("service_customer_decides", true)
    );
    assert_eq!(
        take(Step::Accept, CONTRACTOR),
        ("service_customer_only", true)
    );
    assert_eq!(
        take(Step::Withdraw, CONTRACTOR),
        ("service_customer_only", true)
    );
    assert_eq!(
        take(Step::Start, CUSTOMER),
        ("service_contractor_only", true)
    );
    let onlooker = Side {
        reads: true,
        ..Side::default()
    };
    assert_eq!(
        take(Step::Comment, onlooker),
        ("service_side_missing", true)
    );
}

#[test]
fn the_side_comes_from_the_functions_a_person_was_given() {
    let site = Site::new();
    let project = repository::get_project(ORG, &site.id).unwrap().unwrap();
    let of = |user: &str, admin: bool| repository::service_access(&project, user, admin).unwrap();
    let (customer, side) = of("anna", false);
    assert_eq!(side, CUSTOMER);
    assert!(!customer.can_create_tasks);
    for area in ProjectArea::ALL {
        assert!(
            !customer.allows(area, ProjectPermissionLevel::Read),
            "{area:?}"
        );
    }
    assert_eq!(of("jan", false).1, CONTRACTOR);
    // The owner has to be given the customer's side like anybody else.
    assert_eq!(of("owner", false).1, CONTRACTOR);
    let onlooker = Side {
        reads: true,
        ..Side::default()
    };
    assert_eq!(of("ewa", false).1, onlooker);
    assert_eq!(of("administrator", true).1, onlooker);
    assert_eq!(of("stranger", false).1, Side::default());

    let people: Vec<_> = repository::service_people(&site.id)
        .unwrap()
        .into_iter()
        .map(|person| (person.user_id, person.side))
        .collect();
    let expected = [
        ("anna", CUSTOMER),
        ("jan", CONTRACTOR),
        ("owner", CONTRACTOR),
    ];
    assert_eq!(
        people,
        expected.map(|(user, side)| (user.to_string(), side))
    );
}

#[test]
fn nothing_is_saved_when_the_hint_cannot_be_set_first() {
    let site = Site::new();
    // No such project in the registry, so its hint is refused.
    let new = NewReport {
        description: "Nie działa.",
        source: ServiceSource::Program,
        reporter: "",
        arrived_ms: None,
        category: None,
        attachments_json: "",
    };
    let lost = steps::create(
        "missing",
        &site.pool,
        TIMEZONE,
        &new,
        CUSTOMER,
        "anna",
        monday(),
    );
    assert!(lost.is_err());
    assert_eq!(site.count("SELECT COUNT(*) FROM service_reports"), 0);
}

#[test]
fn a_lost_or_outdated_hint_is_built_again_from_the_project() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    let next = watch::hint(&site.id).unwrap().flatten().unwrap();
    assert_eq!(Some(next), report.next_check_ms);
    assert!(monday() < next && next < report.deadlines.reaction.due_ms);

    for damage in [
        "DELETE FROM service_clock_hints WHERE project_id=?1",
        "UPDATE service_clock_hints SET next_check_ms=9000000000000 WHERE project_id=?1",
    ] {
        db::pool()
            .unwrap()
            .write()
            .unwrap()
            .execute(damage, [&site.id])
            .unwrap();
        watch::rebuild_hints().unwrap();
        while watch::run_due_once(&site.core, monday()).unwrap() > 0 {}
        assert_eq!(watch::hint(&site.id).unwrap().flatten(), Some(next));
    }
}

#[test]
fn a_project_without_the_module_has_nothing_to_look_at() {
    let site = Site::with_modules("[\"tasks\"]");
    watch::rebuild_hints().unwrap();
    assert_eq!(watch::hint(&site.id).unwrap(), None);
}

#[test]
fn a_module_that_is_switched_off_keeps_its_deadlines_for_later() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    repository::update_project_modules(ORG, &site.id, "[\"tasks\"]").unwrap();
    let late = at("2026-12-23T09:00:00+01:00");
    site.look(late);
    assert!(site.overruns(&report).is_empty());
    assert!(watch::hint(&site.id).unwrap().flatten().unwrap() > late);

    repository::update_project_modules(ORG, &site.id, "[\"tasks\",\"service\"]").unwrap();
    site.look(late);
    let due = at("2026-12-22T16:00:00+01:00");
    assert_eq!(
        site.overrun_targets(&report),
        [(ServiceTarget::Reaction, due)]
    );
}

#[test]
fn a_day_off_added_later_moves_open_deadlines_and_leaves_recorded_overruns() {
    let site = Site::new();
    let late = site.report(Some(ServiceCategory::Critical), monday());
    let now = at("2026-12-23T09:00:00+01:00");
    let fresh = site.report(Some(ServiceCategory::Critical), now);
    let mut settings = settings::contract_settings();
    settings.calendar.manual_days_off = vec![ManualDayOff {
        date: "2026-12-29".into(),
        reason: "Przeprowadzka biura".into(),
    }];
    let save = |settings: ServiceSettings| {
        steps::save_settings(&site.id, &site.pool, TIMEZONE, settings, "owner", now).unwrap()
    };
    assert_eq!(save(settings.clone()), 2);
    assert_eq!(save(settings), 0, "the same settings change nothing");

    let read =
        |report: &Report| store::read_on(&site.pool.read().unwrap(), &report.report_id).unwrap();
    // 7 hours on the 23rd, 8 on the 28th, and one on the 30th.
    assert_eq!(
        fresh.deadlines.reaction.due_ms,
        at("2026-12-29T09:00:00+01:00")
    );
    assert_eq!(
        read(&fresh).deadlines.reaction.due_ms,
        at("2026-12-30T09:00:00+01:00")
    );
    assert_eq!(
        read(&late).deadlines.repair.due_ms,
        at("2026-12-31T16:00:00+01:00")
    );
    assert_eq!(site.kinds(&fresh), ["created", "recounted"]);
    let due = at("2026-12-22T16:00:00+01:00");
    assert_eq!(
        site.overrun_targets(&late),
        [(ServiceTarget::Reaction, due)]
    );

    let changes = settings::changes(&site.pool).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        (changes[0].at_ms, changes[0].author_id.as_str()),
        (now, "owner")
    );
    assert!(changes[0].before.calendar.manual_days_off.is_empty());
    assert_eq!(changes[0].after.calendar.manual_days_off.len(), 1);
}

#[test]
fn settings_nobody_could_count_with_are_refused() {
    let refused = |change: &dyn Fn(&mut ServiceSettings)| {
        let mut settings = settings::contract_settings();
        change(&mut settings);
        code(settings::checked(settings).unwrap_err()).0
    };
    assert_eq!(
        refused(&|settings| settings.low.repair = 0),
        "service_time_range"
    );
    assert_eq!(
        refused(&|settings| settings.calendar.weekly_windows.clear()),
        "service_hours"
    );
    assert_eq!(
        refused(&|settings| {
            settings.calendar.manual_days_off = vec![ManualDayOff {
                date: "2027-05-28".into(),
                reason: " ".into(),
            }];
        }),
        "service_day_off_reason"
    );
}

#[test]
fn only_the_original_of_a_copied_project_writes_overruns() {
    let site = Site::new();
    let report = site.report(Some(ServiceCategory::Critical), monday());
    settings::set_copy(&site.pool, true).unwrap();
    let late = at("2026-12-23T09:00:00+01:00");
    site.look(late);
    assert!(site.overruns(&report).is_empty());
    assert_eq!(watch::hint(&site.id).unwrap(), Some(None));
    let refused = site.take(&report, &plain(Step::Start, ""), late);
    assert_eq!(code(refused.unwrap_err()), ("service_copy", false));

    watch::take_over(&site.id, &site.pool).unwrap();
    site.look(late);
    let due = at("2026-12-22T16:00:00+01:00");
    assert_eq!(
        site.overrun_targets(&report),
        [(ServiceTarget::Reaction, due)]
    );
}

#[test]
fn the_list_starts_with_what_is_most_urgent() {
    let site = Site::new();
    let low = site.report(Some(ServiceCategory::Low), monday());
    let critical = site.report(Some(ServiceCategory::Critical), monday());
    let unjudged = site.report(None, monday() + 60_000);
    let repaired = site.report(Some(ServiceCategory::Critical), monday());
    site.step(
        &repaired,
        Step::Repair,
        "Poprawione 100%.",
        monday() + 60_000,
    );
    let closed = site.report(Some(ServiceCategory::Low), monday());
    site.step(&closed, Step::Withdraw, "Pomyłka.", monday() + 60_000);

    let conn = site.pool.read().unwrap();
    let numbers = |closed: bool, search: &str| {
        let (listed, total) = store::list_on(&conn, closed, search, 50, 0).unwrap();
        assert_eq!(listed.len(), total as usize);
        listed
            .iter()
            .map(|listed| listed.report.report_no)
            .collect::<Vec<_>>()
    };
    let order = [&critical, &unjudged, &low, &repaired].map(|report| report.report_no);
    assert_eq!(numbers(false, ""), order);
    assert_eq!(numbers(true, ""), [closed.report_no]);
    assert_eq!(numbers(false, &low.report_no.to_string()), [low.report_no]);
    assert_eq!(
        numbers(false, "%"),
        Vec::<u32>::new(),
        "a percent sign is a percent sign"
    );

    let (listed, _) = store::list_on(&conn, false, "", 50, 0).unwrap();
    assert_eq!(listed[3].last_note, "Poprawione 100%.");
    assert_eq!(listed[3].last_note_by, "jan");
    for side in [CUSTOMER, CONTRACTOR] {
        let mine = listed
            .iter()
            .filter(|listed| steps::my_turn(&listed.report, side))
            .count();
        assert_eq!(
            store::turns_on(&conn, side).unwrap(),
            mine as u32,
            "{side:?}"
        );
    }

    let tuesday = at("2026-12-22T12:00:00+01:00");
    let midnight = clock(settings::contract_settings())
        .midnight(tuesday)
        .unwrap();
    assert_eq!(midnight, at("2026-12-23T00:00:00+01:00"));
    let counts = store::counts_on(&conn, tuesday, midnight).unwrap();
    assert_eq!((counts.open, counts.closed), (4, 1));
    assert_eq!((counts.late, counts.ends_today), (0, 1));
    let (page, total) = store::page_on(&conn, 2, 3).unwrap();
    assert_eq!((page.len(), total), (2, 5));
}
