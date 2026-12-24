// ============ File: dispatch/project_studio/service.rs - requests of the service reports of a project ============

use std::collections::HashMap;

use rusqlite::Connection;
use tentaflow_protocol::project_studio::service::{
    ProjectServicePayload as S, ServiceCategory, ServiceEntryWire, ServiceOverrunWire,
    ServiceReportDetail, ServiceReportInfo, ServiceSettings, ServiceSettingsChange, ServiceSource,
};

use super::{
    attachments_from_json, db_error, display_name, is_admin, media, normalize_attachments,
    open_project_pool, ps, repository, require_active, require_project_access, require_read,
    AttachmentOwnerKind, HandlerContext, MessageBody, ProjectAccessWire, ProjectRecord,
    ProjectStudioPayload, ProtocolError,
};
use crate::db::DbPool;
use crate::project_studio::service::clock::Clock;
use crate::project_studio::service::steps::{self, Move, NewReport};
use crate::project_studio::service::store::{self, Entry, Listed, Mark, Report};
use crate::project_studio::service::{
    confirmation, is_open_to, notices, settings, watch, Refusal, Side,
};

const MAX_LIST: u32 = 200;
const EXPORT_PAGE: u32 = 200;

/// Who asks, about which project, and what they may do there.
struct Seat {
    user_id: String,
    record: ProjectRecord,
    access: ProjectAccessWire,
    side: Side,
    pool: DbPool,
    timezone: String,
}

fn failed(error: anyhow::Error) -> ProtocolError {
    if error.is::<Refusal>() {
        crate::dispatch::processes::error(error)
    } else {
        db_error("service_reports", format!("{error:#}"))
    }
}

fn refused(refusal: Refusal) -> ProtocolError {
    failed(refusal.into())
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn side_of(
    ctx: &HandlerContext,
    project_id: &str,
) -> Result<(ProjectRecord, ProjectAccessWire, Side), ProtocolError> {
    let org = require_read(ctx)?;
    let (record, _) = require_project_access(ctx, org, project_id)?;
    let (access, side) =
        repository::service_access(&record, &org.user_id, is_admin(ctx)).map_err(failed)?;
    Ok((record, access, side))
}

fn reader_of(
    ctx: &HandlerContext,
    project_id: &str,
) -> Result<(ProjectRecord, ProjectAccessWire, Side), ProtocolError> {
    let (record, access, side) = side_of(ctx, project_id)?;
    if !side.reads {
        return Err(crate::dispatch::ask_owner("service reports access denied"));
    }
    if !is_open_to(&access, side) {
        return Err(refused(Refusal::invalid("service_off")));
    }
    Ok((record, access, side))
}

/// The project of an attachment of a report, for a person who may read it.
pub(super) fn require_reader(
    ctx: &HandlerContext,
    project_id: &str,
) -> Result<ProjectRecord, ProtocolError> {
    Ok(reader_of(ctx, project_id)?.0)
}

pub(super) fn may_read(ctx: &HandlerContext, project_id: &str) -> Result<bool, ProtocolError> {
    let (_, access, side) = side_of(ctx, project_id)?;
    Ok(is_open_to(&access, side))
}

/// Whether the person may put a file into the project for a service report.
pub(super) fn may_write(ctx: &HandlerContext, project_id: &str) -> Result<bool, ProtocolError> {
    let (_, access, side) = side_of(ctx, project_id)?;
    Ok(side.any() && is_open_to(&access, side))
}

fn seat(ctx: &HandlerContext, project_id: &str) -> Result<Seat, ProtocolError> {
    let org = require_read(ctx)?;
    let (record, access, side) = reader_of(ctx, project_id)?;
    Ok(Seat {
        user_id: org.user_id.clone(),
        pool: open_project_pool(project_id)?,
        timezone: settings::timezone(&ctx.state.db, &org.org_id).map_err(failed)?,
        record,
        access,
        side,
    })
}

/// A seat from which something is changed.
fn writing_seat(ctx: &HandlerContext, project_id: &str) -> Result<Seat, ProtocolError> {
    let seat = seat(ctx, project_id)?;
    require_active(&seat.record)?;
    Ok(seat)
}

/// Times, working hours and days off move the deadlines of both sides, so
/// only the owner of the project changes them.
fn owners_seat(ctx: &HandlerContext, project_id: &str) -> Result<Seat, ProtocolError> {
    let seat = writing_seat(ctx, project_id)?;
    if !seat.access.is_owner {
        return Err(refused(Refusal::denied("service_owner_only")));
    }
    Ok(seat)
}

impl Seat {
    /// Nothing is changed in a project that is closed, or in a copy whose
    /// original still watches the deadlines.
    fn is_open(&self, conn: &Connection) -> anyhow::Result<bool> {
        Ok(!self.access.archived && !self.access.ended && !settings::is_copy_on(conn)?)
    }
}

/// Turns rows into what the screens show at one moment.
struct View<'a> {
    seat: &'a Seat,
    clock: Clock,
    now_ms: i64,
    open: bool,
    names: HashMap<String, (String, String)>,
}

impl<'a> View<'a> {
    fn new(seat: &'a Seat, conn: &Connection, now_ms: i64) -> anyhow::Result<Self> {
        Ok(Self {
            clock: Clock::new(settings::read_on(conn)?, &seat.timezone)?,
            open: seat.is_open(conn)?,
            names: HashMap::new(),
            seat,
            now_ms,
        })
    }

    fn learn_names<'b>(&mut self, ids: impl Iterator<Item = &'b str>) {
        let mut ids: Vec<String> = ids
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect();
        ids.sort();
        ids.dedup();
        self.names = repository::resolve_user_refs(&ids);
    }

    fn info(&self, listed: &Listed) -> anyhow::Result<ServiceReportInfo> {
        let report = &listed.report;
        let side = self.seat.side;
        let clock = report
            .running()
            .map(|target| {
                let (deadline, _, _) = report.line(target);
                self.clock
                    .reading(report.category, target, deadline, self.now_ms)
            })
            .transpose()?;
        let steps = if self.open {
            steps::allowed(report, side, &self.seat.user_id, listed.just_started)
        } else {
            Vec::new()
        };
        Ok(ServiceReportInfo {
            report_id: report.report_id.clone(),
            report_no: report.report_no,
            title: report.title.clone(),
            category: report.category,
            state: report.state,
            source: report.source,
            reporter: if report.reporter.is_empty() {
                display_name(&self.names, &report.author_id)
            } else {
                report.reporter.clone()
            },
            repairer: display_name(&self.names, &report.repairer_id),
            arrived_ms: report.arrived_ms,
            counted_from_ms: report.deadlines.counted_from_ms,
            finished_ms: report.finished_ms,
            outside: report.outside,
            closed_ms: report.closed_ms,
            clock,
            overruns: listed.overruns,
            last_note: listed.last_note.clone(),
            last_note_by: display_name(&self.names, &listed.last_note_by),
            last_note_ms: listed.last_note_ms,
            my_turn: self.open && steps::my_turn(report, side),
            steps,
        })
    }

    fn overrun(
        &self,
        mark: &Mark,
        category: ServiceCategory,
    ) -> anyhow::Result<ServiceOverrunWire> {
        let late_minutes = match mark.until_ms {
            Some(_) => mark.late_minutes,
            None => self
                .clock
                .minutes_late(mark.unit, mark.due_ms, self.now_ms)?,
        };
        Ok(ServiceOverrunWire {
            target: mark.target,
            category,
            due_ms: mark.due_ms,
            until_ms: mark.until_ms,
            late_minutes,
            day_minutes: mark.day_minutes,
            unit: mark.unit,
        })
    }

    fn detail(&self, found: Found, with_entries: bool) -> anyhow::Result<ServiceReportDetail> {
        let Found {
            report,
            entries,
            marks,
            just_started,
        } = found;
        let unit = self.clock.terms(report.category).unit;
        let mut contractor_minutes = 0;
        for (from, until) in store::contractor_spells(&report, &entries, self.now_ms) {
            contractor_minutes += self.clock.minutes_between(unit, from, until)?;
        }
        let note = entries
            .iter()
            .rev()
            .find(|entry| !entry.text.is_empty() && !entry.author_id.is_empty());
        let listed = Listed {
            overruns: marks.len() as u32,
            just_started,
            last_note: note.map(|entry| entry.text.clone()).unwrap_or_default(),
            last_note_by: note
                .map(|entry| entry.author_id.clone())
                .unwrap_or_default(),
            last_note_ms: note.map_or(0, |entry| entry.at_ms),
            report,
        };
        let info = self.info(&listed)?;
        let Listed { report, .. } = listed;
        let overruns = marks
            .iter()
            .filter_map(|mark| Some(self.overrun(mark, mark.category?)))
            .collect::<anyhow::Result<_>>()?;
        let entries = if with_entries {
            entries.into_iter().map(|entry| self.entry(entry)).collect()
        } else {
            Vec::new()
        };
        Ok(ServiceReportDetail {
            info,
            description: report.description,
            received_ms: report.received_ms,
            reacted_ms: report.reacted_ms,
            workaround_ms: report.workaround_ms,
            reaction_due_ms: report.deadlines.reaction.due_ms,
            workaround_due_ms: report.deadlines.workaround_due_ms,
            repair_due_ms: report.deadlines.repair.due_ms,
            repair_due_before_workaround_ms: report.deadlines.repair_due_before_workaround_ms,
            element: report.element,
            contractor_minutes,
            day_minutes: self.clock.day_minutes(unit),
            entries,
            overruns,
        })
    }

    fn entry(&self, entry: Entry) -> ServiceEntryWire {
        ServiceEntryWire {
            entry_id: entry.entry_id,
            at_ms: entry.at_ms,
            author: display_name(&self.names, &entry.author_id),
            kind: entry.kind,
            text: entry.text,
            attachments: attachments_from_json(&entry.attachments_json),
            category_before: entry.details.category_before,
            category_after: entry.details.category_after,
            repair_due_before_ms: entry.details.repair_due_before_ms,
            repair_due_after_ms: entry.details.repair_due_after_ms,
            target: entry.details.target,
        }
    }
}

/// A report with everything that hangs on it.
struct Found {
    report: Report,
    entries: Vec<Entry>,
    marks: Vec<Mark>,
    just_started: bool,
}

impl Found {
    fn read_on(conn: &Connection, report: Report) -> anyhow::Result<Self> {
        Ok(Self {
            entries: store::entries_on(conn, &report.report_id)?,
            marks: store::overruns_on(conn, &report.report_id)?,
            just_started: store::just_started_on(conn, &report.report_id)?,
            report,
        })
    }

    fn people(&self) -> impl Iterator<Item = &str> {
        let report = &self.report;
        [report.author_id.as_str(), report.repairer_id.as_str()]
            .into_iter()
            .chain(self.entries.iter().map(|entry| entry.author_id.as_str()))
    }
}

fn answer(payload: S) -> Result<MessageBody, ProtocolError> {
    Ok(ps(ProjectStudioPayload::Service(payload)))
}

pub(super) fn dispatch(ctx: &HandlerContext, payload: &S) -> Result<MessageBody, ProtocolError> {
    match payload {
        S::ReportsListRequest {
            project_id,
            closed,
            search,
            limit,
            offset,
        } => {
            let seat = seat(ctx, project_id)?;
            list(&seat, *closed, search, *limit, *offset)
                .map_err(failed)
                .and_then(answer)
        }
        S::ReportGetRequest {
            project_id,
            report_id,
        } => {
            let seat = seat(ctx, project_id)?;
            let (report, now_ms) = one(&seat, report_id).map_err(failed)?;
            answer(S::ReportGetResponse { report, now_ms })
        }
        S::ReportCreateRequest {
            project_id,
            description,
            source,
            reporter,
            reporter_email,
            arrived_ms,
            category,
            attachments_json,
        } => {
            let seat = writing_seat(ctx, project_id)?;
            confirmation::check_address(*source, reporter_email).map_err(refused)?;
            let new = NewReport {
                description,
                source: *source,
                reporter,
                arrived_ms: *arrived_ms,
                category: *category,
                attachments_json: &normalize_attachments(
                    ctx,
                    &seat.record,
                    None,
                    attachments_json,
                )?,
            };
            create(&ctx.state.db, &seat, &new, reporter_email)
                .map_err(failed)
                .and_then(answer)
        }
        S::ReportStepRequest {
            project_id,
            report_id,
            step,
            text,
            element,
            category,
            attachments_json,
        } => {
            let seat = writing_seat(ctx, project_id)?;
            let owner = media::AttachmentOwner {
                kind: AttachmentOwnerKind::ServiceReport,
                id: report_id.clone(),
                step_index: None,
            };
            let step = Move {
                step: *step,
                text,
                element,
                category: *category,
                attachments_json: &normalize_attachments(
                    ctx,
                    &seat.record,
                    Some(&owner),
                    attachments_json,
                )?,
            };
            take_step(&seat, report_id, &step)
                .map_err(failed)
                .and_then(answer)
        }
        S::StartPreviewRequest {
            project_id,
            arrived_ms,
        } => {
            let seat = seat(ctx, project_id)?;
            start_preview(&seat, *arrived_ms)
                .map_err(failed)
                .and_then(answer)
        }
        S::SettingsGetRequest { project_id } => {
            let seat = seat(ctx, project_id)?;
            settings_get(&seat).map_err(failed).and_then(answer)
        }
        S::SettingsSaveRequest {
            project_id,
            settings,
        } => {
            let seat = owners_seat(ctx, project_id)?;
            settings_save(&seat, settings.clone())
                .map_err(failed)
                .and_then(answer)
        }
        S::WatchTakeRequest { project_id } => {
            let seat = owners_seat(ctx, project_id)?;
            watch::take_over(project_id, &seat.pool).map_err(failed)?;
            answer(S::WatchTakeResult { ok: true })
        }
        S::ReportsExportRequest { project_id, offset } => {
            let seat = seat(ctx, project_id)?;
            export(&seat, *offset).map_err(failed).and_then(answer)
        }
        S::ReportsListResponse { .. }
        | S::ReportGetResponse { .. }
        | S::ReportCreateResponse { .. }
        | S::ReportStepResponse { .. }
        | S::StartPreviewResponse { .. }
        | S::SettingsGetResponse { .. }
        | S::SettingsSaveResponse { .. }
        | S::WatchTakeResult { .. }
        | S::ReportsExportResponse { .. } => Err(ProtocolError::bad_request(
            "unexpected service response from client",
        )),
    }
}

fn list(seat: &Seat, closed: bool, search: &str, limit: u32, offset: u32) -> anyhow::Result<S> {
    let now_ms = now_ms();
    let project_id = &seat.record.project_id;
    let has_customer = repository::service_people(project_id)?
        .iter()
        .any(|person| person.side.customer);
    let conn = seat.pool.read()?;
    let mut view = View::new(seat, &conn, now_ms)?;
    let counts = store::counts_on(&conn, now_ms, view.clock.midnight(now_ms)?)?;
    let my_turn = if view.open {
        store::turns_on(&conn, seat.side)?
    } else {
        0
    };
    let copy = settings::is_copy_on(&conn)?;
    let calendar = settings::read_on(&conn)?.calendar;
    let (listed, total) = store::list_on(&conn, closed, search, limit.clamp(1, MAX_LIST), offset)?;
    drop(conn);
    view.learn_names(listed.iter().flat_map(|listed| {
        let report = &listed.report;
        [&report.author_id, &report.repairer_id, &listed.last_note_by].map(String::as_str)
    }));
    Ok(S::ReportsListResponse {
        reports: listed
            .iter()
            .map(|listed| view.info(listed))
            .collect::<anyhow::Result<_>>()?,
        total,
        open: counts.open,
        closed: counts.closed,
        late: counts.late,
        ends_today: counts.ends_today,
        my_turn,
        calendar,
        days_off: view.clock.coming_days_off(now_ms)?,
        customer: seat.side.customer,
        contractor: seat.side.contractor,
        owner: seat.access.is_owner,
        can_report: view.open && seat.side.any(),
        has_customer,
        copy,
        now_ms,
    })
}

fn one(seat: &Seat, report_id: &str) -> anyhow::Result<(ServiceReportDetail, i64)> {
    let now_ms = now_ms();
    let conn = seat.pool.read()?;
    let mut view = View::new(seat, &conn, now_ms)?;
    let found = Found::read_on(&conn, store::read_on(&conn, report_id)?)?;
    drop(conn);
    view.learn_names(found.people());
    Ok((view.detail(found, true)?, now_ms))
}

fn create(
    core_db: &DbPool,
    seat: &Seat,
    new: &NewReport<'_>,
    reporter_email: &str,
) -> anyhow::Result<S> {
    let project_id = &seat.record.project_id;
    let now_ms = now_ms();
    let report = steps::create(
        project_id,
        &seat.pool,
        &seat.timezone,
        new,
        seat.side,
        &seat.user_id,
        now_ms,
    )?;
    notices::announce_new(&seat.record, &report, seat.side, &seat.user_id, now_ms);
    confirmation::send(
        core_db,
        &seat.record,
        &seat.pool,
        &seat.timezone,
        &report,
        reporter_email,
        now_ms,
    );
    Ok(S::ReportCreateResponse {
        report_id: report.report_id,
        report_no: report.report_no,
        counted_from_ms: report.deadlines.counted_from_ms,
    })
}

fn take_step(seat: &Seat, report_id: &str, step: &Move<'_>) -> anyhow::Result<S> {
    let project_id = &seat.record.project_id;
    let now_ms = now_ms();
    let report = steps::take(
        project_id,
        &seat.pool,
        &seat.timezone,
        report_id,
        step,
        seat.side,
        &seat.user_id,
        now_ms,
    )?;
    notices::announce_step(
        &seat.record,
        &report,
        step.step,
        seat.side,
        &seat.user_id,
        now_ms,
    );
    let (report, now_ms) = one(seat, report_id)?;
    Ok(S::ReportStepResponse { report, now_ms })
}

fn start_preview(seat: &Seat, arrived_ms: Option<i64>) -> anyhow::Result<S> {
    // The person writing down an e-mail or a call picks when it came.
    let source = arrived_ms.map_or(ServiceSource::Program, |_| ServiceSource::Email);
    let arrived_ms = steps::arrival(source, arrived_ms, now_ms())?;
    let clock = settings::clock(&seat.pool, &seat.timezone)?;
    Ok(S::StartPreviewResponse {
        arrived_ms,
        counted_from_ms: clock.counted_from(arrived_ms)?,
    })
}

fn settings_get(seat: &Seat) -> anyhow::Result<S> {
    let changes = settings::changes(&seat.pool)?;
    let authors: Vec<String> = changes
        .iter()
        .map(|change| change.author_id.clone())
        .collect();
    let names = repository::resolve_user_refs(&authors);
    let conn = seat.pool.read()?;
    let open = store::counts_on(&conn, 0, 0)?.open;
    Ok(S::SettingsGetResponse {
        settings: settings::read_on(&conn)?,
        changes: changes
            .into_iter()
            .map(|change| ServiceSettingsChange {
                at_ms: change.at_ms,
                author: display_name(&names, &change.author_id),
                before: change.before,
                after: change.after,
            })
            .collect(),
        open,
        can_change: seat.access.is_owner && seat.is_open(&conn)?,
    })
}

fn settings_save(seat: &Seat, wanted: ServiceSettings) -> anyhow::Result<S> {
    let project_id = &seat.record.project_id;
    let recounted = steps::save_settings(
        project_id,
        &seat.pool,
        &seat.timezone,
        wanted,
        &seat.user_id,
        now_ms(),
    )?;
    Ok(S::SettingsSaveResponse { recounted })
}

/// Reports in the order of their numbers, a page at a time; the browser makes
/// the table of them, so its headings are in the language of the reader.
fn export(seat: &Seat, offset: u32) -> anyhow::Result<S> {
    let now_ms = now_ms();
    let conn = seat.pool.read()?;
    let mut view = View::new(seat, &conn, now_ms)?;
    let (reports, total) = store::page_on(&conn, EXPORT_PAGE, offset)?;
    let found = reports
        .into_iter()
        .map(|report| Found::read_on(&conn, report))
        .collect::<anyhow::Result<Vec<_>>>()?;
    drop(conn);
    view.learn_names(found.iter().flat_map(Found::people));
    Ok(S::ReportsExportResponse {
        reports: found
            .into_iter()
            .map(|found| view.detail(found, false))
            .collect::<anyhow::Result<_>>()?,
        total,
        now_ms,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tentaflow_protocol::project_studio::service::{ServiceState, ServiceStep};
    use tentaflow_protocol::ProtocolErrorCode;

    use super::super::{OrgContext, PACKAGE_ID, PERM_READ};
    use super::*;
    use crate::dispatch::state::AppState;
    use crate::project_studio::models::MemberInput;

    const ORG: &str = "org-service-wire";

    /// A project of `owner` with a customer, a developer and an observer.
    fn project(modules: &str) -> (Arc<AppState>, String) {
        let root = tempfile::tempdir().unwrap().keep();
        let _ = crate::project_studio::db::init(&root.join("projects.db"));
        let state = AppState::for_test();
        crate::dispatch::app_gate::test_support::install_app(&state, PACKAGE_ID, &[PERM_READ]);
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
        (state, id)
    }

    fn session(state: &Arc<AppState>, user: &str) -> HandlerContext {
        HandlerContext {
            session: tentaflow_protocol::SessionAuth::UserSession {
                user_id: [7; 16],
                role: None,
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            origin: crate::dispatch::RequestOrigin::Local,
            org_context: Some(OrgContext {
                user_id: user.to_string(),
                org_id: ORG.to_string(),
                role_id: "role-x".to_string(),
                permissions: Default::default(),
            }),
        }
    }

    fn ask(state: &Arc<AppState>, user: &str, payload: S) -> Result<S, ProtocolError> {
        match dispatch(&session(state, user), &payload)? {
            MessageBody::ProjectStudioBody(ProjectStudioPayload::Service(answer)) => Ok(answer),
            _ => panic!("not an answer of the service reports"),
        }
    }

    fn refusal(answer: Result<S, ProtocolError>) -> (ProtocolErrorCode, String) {
        let error = answer.expect_err("refused");
        (
            error.code,
            error.reason.map(|reason| reason.code).unwrap_or_default(),
        )
    }

    fn list_request(project_id: &str) -> S {
        S::ReportsListRequest {
            project_id: project_id.into(),
            closed: false,
            search: String::new(),
            limit: 50,
            offset: 0,
        }
    }

    fn new_report(project_id: &str) -> S {
        S::ReportCreateRequest {
            project_id: project_id.into(),
            description: "Raport miesięczny nie otwiera się.".into(),
            source: ServiceSource::Program,
            reporter: String::new(),
            reporter_email: String::new(),
            arrived_ms: None,
            category: None,
            attachments_json: String::new(),
        }
    }

    #[test]
    fn only_the_owner_changes_the_times_and_the_customer_sees_the_change() {
        let (state, id) = project("[\"service\"]");
        let mut wanted = settings::contract_settings();
        wanted.critical.reaction = 8;
        let save = |user: &str| {
            let request = S::SettingsSaveRequest {
                project_id: id.clone(),
                settings: wanted.clone(),
            };
            ask(&state, user, request)
        };
        for user in ["anna", "jan"] {
            let expected = (
                ProtocolErrorCode::PolicyDenied,
                "service_owner_only".to_string(),
            );
            assert_eq!(refusal(save(user)), expected);
        }
        save("owner").unwrap();

        let S::SettingsGetResponse {
            settings,
            changes,
            can_change,
            ..
        } = ask(
            &state,
            "anna",
            S::SettingsGetRequest {
                project_id: id.clone(),
            },
        )
        .unwrap()
        else {
            panic!("settings")
        };
        assert!(!can_change);
        assert_eq!(settings.critical.reaction, 8);
        assert_eq!(changes.len(), 1);
        let reactions = (
            changes[0].before.critical.reaction,
            changes[0].after.critical.reaction,
        );
        assert_eq!(reactions, (16, 8));
    }

    #[test]
    fn the_server_checks_who_reports_who_repairs_and_who_judges() {
        let (state, id) = project("[\"service\"]");
        let denied = |code: &str| (ProtocolErrorCode::PolicyDenied, code.to_string());
        assert_eq!(
            refusal(ask(&state, "ewa", new_report(&id))),
            denied("service_side_missing")
        );
        let S::ReportCreateResponse {
            report_id,
            report_no,
            ..
        } = ask(&state, "anna", new_report(&id)).unwrap()
        else {
            panic!("a report")
        };
        assert_eq!(report_no, 1);

        let step = |user: &str, step: ServiceStep| {
            let request = S::ReportStepRequest {
                project_id: id.clone(),
                report_id: report_id.clone(),
                step,
                text: String::new(),
                element: String::new(),
                category: Some(ServiceCategory::Low),
                attachments_json: String::new(),
            };
            ask(&state, user, request)
        };
        let judged_by_developer = step("jan", ServiceStep::Category);
        assert_eq!(
            refusal(judged_by_developer),
            denied("service_customer_decides")
        );
        assert_eq!(
            refusal(step("anna", ServiceStep::Start)),
            denied("service_contractor_only")
        );
        let S::ReportStepResponse { report, .. } = step("anna", ServiceStep::Category).unwrap()
        else {
            panic!("a judged report")
        };
        assert_eq!(report.info.category, Some(ServiceCategory::Low));
        assert_eq!(report.info.state, ServiceState::New);
        assert!(!report.info.my_turn, "now it waits for the contractor");

        for (user, customer, contractor) in [
            ("anna", true, false),
            ("jan", false, true),
            ("ewa", false, false),
        ] {
            let S::ReportsListResponse {
                reports,
                can_report,
                my_turn,
                has_customer,
                ..
            } = ask(&state, user, list_request(&id)).unwrap()
            else {
                panic!("a list")
            };
            assert_eq!(reports.len(), 1);
            assert_eq!(can_report, customer || contractor, "{user}");
            assert_eq!(my_turn, u32::from(contractor), "{user}");
            assert_eq!(
                reports[0].steps.is_empty(),
                !customer && !contractor,
                "{user}"
            );
            assert!(has_customer);
        }
        let S::ReportsExportResponse { reports, total, .. } = ask(
            &state,
            "anna",
            S::ReportsExportRequest {
                project_id: id.clone(),
                offset: 0,
            },
        )
        .unwrap() else {
            panic!("a page of the table")
        };
        assert_eq!((reports.len(), total), (1, 1));
        assert!(reports[0].entries.is_empty());
    }

    /// Every report is confirmed by a letter to whoever reported it, or says why not.
    #[test]
    fn a_new_report_is_confirmed_by_e_mail_to_whoever_reported_it() {
        let (state, id) = project("[\"service\"]");
        let account = "INSERT INTO user_accounts(id, username, password_hash, display_name, email, \
                       preferred_language) VALUES ('anna', 'anna', '', 'Anna', 'anna@szpital.pl', 'pl')";
        state.db.write().unwrap().execute(account, []).unwrap();
        let told = |email: &str| {
            let mut request = new_report(&id);
            if let S::ReportCreateRequest {
                source,
                reporter_email,
                ..
            } = &mut request
            {
                *source = ServiceSource::Email;
                *reporter_email = email.into();
            }
            request
        };
        // The last thing the history says, and to whom letters wait.
        let created = |user: &str, request: S| {
            let S::ReportCreateResponse { report_id, .. } = ask(&state, user, request).unwrap()
            else {
                panic!("not created")
            };
            let request = S::ReportGetRequest {
                project_id: id.clone(),
                report_id,
            };
            let S::ReportGetResponse { report, .. } = ask(&state, user, request).unwrap() else {
                panic!("not read")
            };
            let last = report.entries.last().unwrap();
            (last.kind.clone(), last.text.clone())
        };
        let said = |kind: &str, text: &str| (kind.to_string(), text.to_string());

        assert_eq!(
            created("anna", new_report(&id)),
            said("no_confirmation_server", "")
        );
        let server = crate::services::mail::Server {
            host: "poczta.szpital.pl".into(),
            port: 587,
            protection: crate::services::mail::Protection::StartTls,
            login: String::new(),
            from: "tentaflow@szpital.pl".into(),
            authority: String::new(),
            flows_to: vec!["szpital.pl".into()],
        };
        crate::db::repository::set_setting(
            &state.db,
            crate::services::mail::SERVER_KEY,
            &serde_json::to_string(&server).unwrap(),
        )
        .unwrap();
        assert_eq!(
            created("anna", new_report(&id)),
            said("confirmation", "anna@szpital.pl")
        );
        assert_eq!(
            created("jan", told(" ewa@szpital.pl")),
            said("confirmation", "ewa@szpital.pl")
        );
        assert_eq!(
            created("jan", told("ewa@obcy.pl")),
            said("no_confirmation_domain", "ewa@obcy.pl")
        );
        // The account of the developer has no address.
        assert_eq!(
            created("jan", new_report(&id)),
            said("no_confirmation_address", "")
        );
        for (email, code) in [
            ("", "service_reporter_email_missing"),
            ("ewa", "service_reporter_email"),
        ] {
            assert_eq!(refusal(ask(&state, "jan", told(email))).1, code);
        }

        let conn = state.db.read().unwrap();
        let sql = "SELECT recipient, subject, text, origin FROM mail_outbox ORDER BY id";
        let mut stmt = conn.prepare(sql).unwrap();
        let letters: Vec<[String; 4]> = stmt
            .query_map([], |row| {
                Ok([row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?])
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(letters.len(), 2);
        let [to, subject, text, origin] = &letters[0];
        assert_eq!((to.as_str(), origin), ("anna@szpital.pl", &id));
        assert_eq!(
            subject,
            "Zgłoszenie nr 2 przyjęte: Raport miesięczny nie otwiera się"
        );
        assert!(text.contains("Kategoria: jeszcze nie wybrana"), "{text}");
        assert!(
            text.contains("Termin naprawy: ") && !text.contains('{'),
            "{text}"
        );
    }

    #[test]
    fn both_sides_may_add_files_and_an_observer_may_not() {
        let (state, id) = project("[\"service\"]");
        let upload = |user: &str| super::super::require_upload_access(&session(&state, user), &id);
        assert!(upload("anna").is_ok());
        assert!(upload("jan").is_ok());
        assert!(upload("ewa").is_err());
    }

    #[test]
    fn a_project_without_the_module_or_of_other_people_answers_nothing() {
        let (state, id) = project("[\"tasks\"]");
        let off = (ProtocolErrorCode::BadRequest, "service_off".to_string());
        assert_eq!(refusal(ask(&state, "anna", list_request(&id))), off);
        let (state, id) = project("[\"service\"]");
        let stranger = refusal(ask(&state, "stranger", list_request(&id)));
        assert_eq!(stranger, (ProtocolErrorCode::NotFound, String::new()));
    }
}
