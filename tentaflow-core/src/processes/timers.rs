// ============ File: timers.rs - durable process timer slot arithmetic and transition planning ============

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Days, Duration, LocalResult, NaiveDate, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::json;
use tentaflow_protocol::processes::{
    ProcessCalendarPin, ProcessNodeKind, ProcessTimerKind, ProcessTimerSpec, ProcessTimerStatus,
};
use uuid::Uuid;

use super::repository::{
    self, CancelledJobClaim, PlannedEvent, ProcessTimer, RuntimePlan, TimerSnapshot, TimerUpdate,
};
use super::runtime::{self, RuntimeIdSourceHandle, StartCause};
use crate::db::DbPool;
use crate::project_studio::schedules::{compute_next_run, parse_timezone};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerAdvanceMode {
    Fire,
    Restore,
}

#[derive(Debug, Clone)]
pub struct TimerAdvance {
    pub selected_occurrence: u64,
    pub planned_due_at_ms: i64,
    pub skipped_count: u64,
    pub next_occurrence: u64,
    pub next_due_at_ms: Option<i64>,
    pub status: ProcessTimerStatus,
}

fn instant(at_ms: i64) -> Result<DateTime<Utc>> {
    DateTime::from_timestamp_millis(at_ms)
        .context("timer instant exceeds the supported date horizon")
}

fn timezone(name: &str) -> Result<Tz> {
    ensure!(
        !name.trim().is_empty(),
        "process timers require an explicit IANA timezone"
    );
    parse_timezone(name)
}

fn checked_occurrence(occurrence: u64) -> Result<u64> {
    ensure!(occurrence > 0, "timer occurrence must be positive");
    i64::try_from(occurrence).context("timer occurrence exceeds SQLite INTEGER range")?;
    Ok(occurrence)
}

fn local_date(at: DateTime<Utc>, tz: Tz) -> Result<NaiveDate> {
    let offset = tz
        .offset_from_utc_datetime(&at.naive_utc())
        .fix()
        .local_minus_utc();
    at.naive_utc()
        .checked_add_signed(Duration::seconds(i64::from(offset)))
        .map(|local| local.date())
        .context("timer timezone exceeds the supported calendar horizon")
}

fn elapsed_due(anchor_at_ms: i64, seconds: u32, occurrence: u64) -> Result<i64> {
    checked_occurrence(occurrence)?;
    let elapsed = i128::from(seconds)
        .checked_mul(1000)
        .and_then(|period| period.checked_mul(i128::from(occurrence)))
        .context("timer interval arithmetic overflow")?;
    let due = i64::try_from(i128::from(anchor_at_ms) + elapsed)
        .context("timer due instant exceeds SQLite INTEGER range")?;
    instant(due)?;
    Ok(due)
}

fn daily_after(hour: u8, minute: u8, zone: &str, cursor: DateTime<Utc>) -> Result<i64> {
    let tz = timezone(zone)?;
    ensure!(
        hour < 24 && minute < 60,
        "daily timer wall-clock time is invalid"
    );
    local_date(cursor, tz)?
        .checked_add_days(Days::new(3))
        .context("daily timer exceeds the supported calendar horizon")?;
    compute_next_run("cron", &format!("{minute} {hour} * * *"), zone, cursor)?
        .map(|next| next.timestamp_millis())
        .context("daily timer has no next due instant")
}

pub fn resolve_timer_due(
    spec: &ProcessTimerSpec,
    zone: &str,
    kind: ProcessTimerKind,
    anchor_at_ms: i64,
    calendar_pin: Option<&ProcessCalendarPin>,
) -> Result<i64> {
    timezone(zone)?;
    let anchor = instant(anchor_at_ms)?;
    match spec {
        ProcessTimerSpec::Date { at } => {
            let at = DateTime::parse_from_rfc3339(at)
                .context("timer Date requires an RFC3339 instant")?;
            ensure!(
                at.timestamp_subsec_nanos() % 1_000_000 == 0,
                "timer Date supports millisecond precision"
            );
            let due = at.timestamp_millis();
            instant(due)?;
            ensure!(
                kind != ProcessTimerKind::Start || due > anchor_at_ms,
                "start timer Date must be in the future at publication"
            );
            Ok(due)
        }
        ProcessTimerSpec::Duration { seconds } => {
            ensure!(
                (1..=31_536_000).contains(seconds),
                "timer Duration is outside the supported range"
            );
            elapsed_due(anchor_at_ms, *seconds, 1)
        }
        ProcessTimerSpec::WorkingDuration { seconds } => {
            let pin = calendar_pin.context("WorkingDuration requires an immutable calendar pin")?;
            ensure!(
                pin.timezone_data.iana_name == zone,
                "working timer timezone differs from its immutable pin"
            );
            super::calendar::working_due(pin, anchor_at_ms, *seconds)
        }
        ProcessTimerSpec::Cycle {
            seconds,
            total_firings,
        } => {
            ensure!(
                kind == ProcessTimerKind::Start,
                "Cycle is only supported on timer starts"
            );
            ensure!(
                (300..=31_536_000).contains(seconds),
                "timer Cycle is outside the supported range"
            );
            ensure!(
                total_firings.is_none_or(|count| count > 0),
                "timer Cycle count must be positive"
            );
            elapsed_due(anchor_at_ms, *seconds, 1)
        }
        ProcessTimerSpec::Daily {
            hour,
            minute,
            total_firings,
        } => {
            ensure!(
                kind == ProcessTimerKind::Start,
                "Daily is only supported on timer starts"
            );
            ensure!(
                total_firings.is_none_or(|count| count > 0),
                "daily timer count must be positive"
            );
            daily_after(*hour, *minute, zone, anchor)
        }
    }
}

fn daily_date_due(date: NaiveDate, hour: u8, minute: u8, zone: &str) -> Result<i64> {
    let tz = timezone(zone)?;
    let midnight = date
        .and_hms_opt(0, 0, 0)
        .context("daily timer midnight is invalid")?;
    let start = match tz.from_local_datetime(&midnight) {
        LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => at,
        LocalResult::None => {
            let shifted = midnight
                .checked_add_signed(Duration::hours(1))
                .context("daily timer midnight exceeds the supported calendar horizon")?;
            match tz.from_local_datetime(&shifted) {
                LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => at,
                LocalResult::None => {
                    anyhow::bail!("daily timer date has no supported midnight in '{zone}'")
                }
            }
        }
    };
    let cursor = start
        .with_timezone(&Utc)
        .checked_sub_signed(Duration::milliseconds(1))
        .context("daily timer cursor exceeds the supported date horizon")?;
    let due = daily_after(hour, minute, zone, cursor)?;
    ensure!(
        local_date(instant(due)?, tz)? == date,
        "daily timer date has no supported firing instant in '{zone}'"
    );
    Ok(due)
}

fn due_for_occurrence(
    timer: &ProcessTimer,
    occurrence: u64,
    calendar_pin: Option<&ProcessCalendarPin>,
) -> Result<i64> {
    checked_occurrence(occurrence)?;
    match &timer.rule {
        ProcessTimerSpec::Cycle { seconds, .. } => {
            resolve_timer_due(
                &timer.rule,
                &timer.timezone,
                timer.kind.clone(),
                timer.anchor_at_ms,
                calendar_pin,
            )?;
            elapsed_due(timer.anchor_at_ms, *seconds, occurrence)
        }
        ProcessTimerSpec::Daily { hour, minute, .. } => {
            let first = resolve_timer_due(
                &timer.rule,
                &timer.timezone,
                timer.kind.clone(),
                timer.anchor_at_ms,
                calendar_pin,
            )?;
            let first_date = local_date(instant(first)?, timezone(&timer.timezone)?)?;
            let date = first_date
                .checked_add_days(Days::new(occurrence - 1))
                .context("daily timer occurrence exceeds the supported calendar horizon")?;
            daily_date_due(date, *hour, *minute, &timer.timezone)
        }
        _ => {
            ensure!(
                occurrence == 1,
                "one-shot timer has more than one occurrence"
            );
            resolve_timer_due(
                &timer.rule,
                &timer.timezone,
                timer.kind.clone(),
                timer.anchor_at_ms,
                calendar_pin,
            )
        }
    }
}

pub fn next_timer_occurrence(
    timer: &ProcessTimer,
    at_ms: i64,
    mode: TimerAdvanceMode,
    calendar_pin: Option<&ProcessCalendarPin>,
) -> Result<TimerAdvance> {
    instant(at_ms)?;
    checked_occurrence(timer.occurrence)?;
    let due = timer
        .due_at_ms
        .context("timer has no pending due instant")?;
    ensure!(
        due_for_occurrence(timer, timer.occurrence, calendar_pin)? == due,
        "persisted timer due does not match its anchored occurrence"
    );
    let total = match &timer.rule {
        ProcessTimerSpec::Cycle { total_firings, .. }
        | ProcessTimerSpec::Daily { total_firings, .. } => *total_firings,
        _ => Some(1),
    };
    ensure!(
        timer.total_firings == total,
        "timer count does not match its pinned rule"
    );
    ensure!(
        total.is_none_or(|count| count > 0 && timer.occurrence <= u64::from(count)),
        "timer occurrence exceeds its finite count"
    );
    if due > at_ms {
        ensure!(mode == TimerAdvanceMode::Restore, "timer is not due");
        return Ok(TimerAdvance {
            selected_occurrence: timer.occurrence,
            planned_due_at_ms: due,
            skipped_count: 0,
            next_occurrence: timer.occurrence,
            next_due_at_ms: Some(due),
            status: ProcessTimerStatus::Pending,
        });
    }
    if !matches!(
        &timer.rule,
        ProcessTimerSpec::Cycle { .. } | ProcessTimerSpec::Daily { .. }
    ) {
        return Ok(TimerAdvance {
            selected_occurrence: 1,
            planned_due_at_ms: due,
            skipped_count: u64::from(mode == TimerAdvanceMode::Restore),
            next_occurrence: 1,
            next_due_at_ms: None,
            status: if mode == TimerAdvanceMode::Fire {
                ProcessTimerStatus::Fired
            } else {
                ProcessTimerStatus::Missed
            },
        });
    }
    let latest = match &timer.rule {
        ProcessTimerSpec::Cycle { seconds, .. } => {
            let slots = (i128::from(at_ms) - i128::from(timer.anchor_at_ms))
                / (i128::from(*seconds) * 1000);
            u64::try_from(slots)
                .context("timer elapsed slots exceed the supported counter range")?
        }
        ProcessTimerSpec::Daily { .. } => {
            let tz = timezone(&timer.timezone)?;
            let first = resolve_timer_due(
                &timer.rule,
                &timer.timezone,
                timer.kind.clone(),
                timer.anchor_at_ms,
                calendar_pin,
            )?;
            let first_date = local_date(instant(first)?, tz)?;
            let current_date = local_date(instant(at_ms)?, tz)?;
            let days = (current_date - first_date).num_days();
            let guess = u64::try_from(days)
                .context("daily timer precedes its first slot")?
                .checked_add(1)
                .context("daily timer slot overflow")?;
            let guess = total.map_or(guess, |count| guess.min(u64::from(count)));
            if due_for_occurrence(timer, guess, calendar_pin)? > at_ms {
                guess
                    .checked_sub(1)
                    .context("daily timer has no due slot")?
            } else {
                guess
            }
        }
        _ => anyhow::bail!("timer rule does not have repeated slots"),
    };
    let selected = total.map_or(latest, |count| latest.min(u64::from(count)));
    checked_occurrence(selected)?;
    ensure!(
        selected >= timer.occurrence,
        "timer selected slot precedes its pending occurrence"
    );
    let planned_due_at_ms = due_for_occurrence(timer, selected, calendar_pin)?;
    let skipped_count = selected - timer.occurrence + u64::from(mode == TimerAdvanceMode::Restore);
    if total.is_some_and(|count| selected == u64::from(count)) {
        return Ok(TimerAdvance {
            selected_occurrence: selected,
            planned_due_at_ms,
            skipped_count,
            next_occurrence: selected,
            next_due_at_ms: None,
            status: ProcessTimerStatus::Fired,
        });
    }
    let next_occurrence = checked_occurrence(
        selected
            .checked_add(1)
            .context("timer occurrence overflow")?,
    )?;
    let next_due = due_for_occurrence(timer, next_occurrence, calendar_pin)?;
    ensure!(
        next_due > at_ms,
        "next timer occurrence is not strictly in the future"
    );
    Ok(TimerAdvance {
        selected_occurrence: selected,
        planned_due_at_ms,
        skipped_count,
        next_occurrence,
        next_due_at_ms: Some(next_due),
        status: ProcessTimerStatus::Pending,
    })
}

/// The timer event is inserted in front of the plan's events, so every index a
/// result disposition carries moves with them.
fn shift_io_disposition(disposition: &mut repository::ActivityIoResultDisposition) {
    match disposition {
        repository::ActivityIoResultDisposition::Applied { output_event_index, .. } => {
            *output_event_index += 1
        }
        repository::ActivityIoResultDisposition::Blocked { incident_event_index, .. } => {
            *incident_event_index += 1
        }
        repository::ActivityIoResultDisposition::Retained { route_event_index, .. } => {
            *route_event_index += 1
        }
    }
}

pub fn plan_timer_fire(snapshot: &TimerSnapshot, at_ms: i64,
    signal_admission: Option<&runtime::SignalAdmissionResolver<'_>>,
    id_source: Option<RuntimeIdSourceHandle>,
) -> Result<RuntimePlan> {
    let timer = match snapshot {
        TimerSnapshot::Start { timer, .. }
        | TimerSnapshot::Catch { timer, .. }
        | TimerSnapshot::Boundary { timer, .. } => timer,
    };
    let model = match snapshot {
        TimerSnapshot::Start { version, .. } => &version.model,
        TimerSnapshot::Catch { snapshot, .. } | TimerSnapshot::Boundary { snapshot, .. } => {
            &snapshot.model
        }
    };
    let calendar_pin = if timer.kind == ProcessTimerKind::Start {
        let process_id = timer.start_process_id.as_deref()
            .context("start timer lacks its pinned process ID")?;
        if process_id == model.process_id {
            model.calendar_pin.as_ref()
        } else {
            model.additional_processes.iter()
                .find(|body| body.process_id == process_id)
                .context("start timer selected process is outside its pinned version")?
                .calendar_pin.as_ref()
        }
    } else {
        model.calendar_pin.as_ref()
    };
    let advance = next_timer_occurrence(
        timer,
        at_ms,
        TimerAdvanceMode::Fire,
        calendar_pin,
    )?;
    let id_source = id_source.unwrap_or_else(runtime::random_runtime_id_source);
    let mut plan = match snapshot {
        TimerSnapshot::Start {
            actor,
            timer,
            version,
        } => {
            let instance_id = Uuid::new_v4().to_string();
            let process_id = timer.start_process_id.as_deref()
                .context("start timer lacks its pinned process ID")?;
            let body = super::model::selected_body(&version.model, process_id, &[])?;
            let start = body.nodes.iter().find(|node| node.id == timer.node_id
                && matches!(node.kind, ProcessNodeKind::TimerStart { .. }))
                .context("start timer node differs from its pinned process")?;
            runtime::plan_start(
                &version.model,
                process_id,
                &start.id,
                &instance_id,
                actor,
                &timer.definition_id,
                timer.version,
                serde_json::to_value(body.variables)?,
                StartCause::Timer {
                    timer_id: timer.timer_id.clone(),
                    occurrence: advance.selected_occurrence,
                },
                at_ms,
                repository::StartInputRef::Timer {
                    timer_id: timer.timer_id.clone(),
                    expected_timer_revision: timer.revision,
                    fired_occurrence: advance.selected_occurrence,
                },
            signal_admission)?
        }
        TimerSnapshot::Catch {
            timer, snapshot, ..
        } => runtime::plan_timer_catch(snapshot, timer, at_ms,
            repository::AcceptedInputRef::Timer {
                timer_id: timer.timer_id.clone(),
                expected_timer_revision: timer.revision,
                fired_occurrence: advance.selected_occurrence,
            }, signal_admission, id_source.clone())?,
        TimerSnapshot::Boundary {
            timer, snapshot, ..
        } => runtime::plan_timer_boundary(snapshot, timer, at_ms,
            repository::AcceptedInputRef::Timer {
                timer_id: timer.timer_id.clone(),
                expected_timer_revision: timer.revision,
                fired_occurrence: advance.selected_occurrence,
            }, signal_admission, id_source.clone())?,
    };
    let skipped_from = (advance.skipped_count > 0).then_some(timer.occurrence);
    let skipped_through = (advance.skipped_count > 0).then(|| advance.selected_occurrence - 1);
    let mut event = PlannedEvent {
        scope_id: timer
            .scope_id
            .clone()
            .or_else(|| plan.start_instance_id.clone())
            .context("timer fire scope missing")?,
        kind: "timer_fired".into(),
        node_id: Some(timer.node_id.clone()),
        data: json!({"timer_id":timer.timer_id,"kind":timer.kind,"occurrence":advance.selected_occurrence,
            "planned_due_at_ms":advance.planned_due_at_ms,"fired_at_ms":at_ms,"skipped_count":advance.skipped_count,
            "skipped_from_occurrence":skipped_from,"skipped_through_occurrence":skipped_through}),
    };
    if let Some(working_time) = super::calendar::working_time_summary(
        &timer.rule,
        model.calendar_pin.as_ref(),
        Some(advance.planned_due_at_ms),
    )? {
        event.data["working_time"] = serde_json::to_value(working_time)?;
        event.data["timezone"] = json!(timer.timezone);
    }
    let timer_event_index = if let TimerSnapshot::Boundary { snapshot, .. } = snapshot {
        let node = super::repository::scope_node(
            &snapshot.model,
            &snapshot.instance.process_id,
            &snapshot.scopes,
            &snapshot.instance.instance_id,
            timer
                .scope_id
                .as_deref()
                .context("boundary timer scope missing")?,
            &timer.node_id,
        )?;
        let tentaflow_protocol::processes::ProcessNodeKind::BoundaryTimer {
            attached_to_id,
            cancel_activity,
            ..
        } = &node.kind
        else {
            anyhow::bail!("boundary timer references another node kind");
        };
        let fields = event
            .data
            .as_object_mut()
            .context("timer event must be an object")?;
        fields.insert("attached_to_id".into(), json!(attached_to_id));
        fields.insert("attached_token_id".into(), json!(timer.token_id));
        fields.insert("cancel_activity".into(), json!(cancel_activity));
        fields.insert(
            "cancelled_user_task_ids".into(),
            json!(plan.cancel_user_task_ids),
        );
        fields.insert("cancelled_job_ids".into(), json!(plan.cancel_job_ids));
        plan.events.insert(0, event);
        plan.event_sources = std::mem::take(&mut plan.event_sources).into_iter()
            .map(|(index, token_id)| (index + 1, token_id)).collect();
        for index in plan.event_ids.keys().rev().cloned().collect::<Vec<_>>() {
            if let Some(event_id) = plan.event_ids.remove(&index) {
                plan.event_ids.insert(index + 1, event_id);
            }
        }
        for attempt in &mut plan.termination_attempts {
            match attempt {
                repository::TerminationAttempt::Success(source) => source.source_event_index += 1,
                repository::TerminationAttempt::ReturnFailure(failure) => failure.source_event_index += 1,
            }
        }
        for effect in &mut plan.variable_effects {
            match effect {
                repository::VariableEffect::Mapped { event_index, .. }
                | repository::VariableEffect::ScopeEntry { event_index, .. }
                | repository::VariableEffect::RepetitionEntry { event_index, .. } => *event_index += 1,
                repository::VariableEffect::RepetitionAggregate {
                    event_index,
                    output_event_index,
                    ..
                } => {
                    *event_index += 1;
                    if let Some(index) = output_event_index {
                        *index += 1;
                    }
                }
            }
        }
        for message in &mut plan.create_messages {
            message.source_event_index += 1;
        }
        for closed in &mut plan.closed_service_dispatches {
            closed.event_index += 1;
        }
        for signal in &mut plan.create_signals {
            signal.source_event_index += 1;
        }
        for fact in &mut plan.activity_io_inputs {
            match fact {
                repository::ActivityIoInputFact::Captured { event_index, .. } => *event_index += 1,
                repository::ActivityIoInputFact::Failed { incident_event_index, .. } => {
                    *incident_event_index += 1
                }
            }
        }
        for fact in &mut plan.activity_io_results {
            fact.result_event_index += 1;
            shift_io_disposition(&mut fact.disposition);
        }
        for fact in &mut plan.activity_io_continuations {
            fact.approval_event_index += 1;
            shift_io_disposition(&mut fact.disposition);
        }
        for failure in &mut plan.scope_return_failures {
            failure.incident_event_index += 1;
            for index in &mut failure.end_event_indices {
                *index += 1;
            }
        }
        if let Some(capacity) = plan.repetition_capacity.as_mut() {
            capacity.event_index += 1;
        }
        0
    } else {
        plan.events.push(event);
        plan.events.len() - 1
    };
    let timer_event_id = id_source.borrow_mut().next_id("runtime");
    ensure!(
        id_source.borrow().error().is_none(),
        "timer event identifier allocation failed"
    );
    ensure!(
        plan.event_ids
            .insert(timer_event_index, timer_event_id)
            .is_none(),
        "timer event identifier was already assigned"
    );
    plan.timer_updates.push(TimerUpdate {
        timer_id: timer.timer_id.clone(),
        expected_revision: timer.revision,
        fired_occurrence: Some(advance.selected_occurrence),
        occurrence: advance.next_occurrence,
        due_at_ms: advance.next_due_at_ms,
        status: advance.status,
        last_reason: None,
        next_check_at_ms: advance.next_due_at_ms.unwrap_or(at_ms),
    });
    Ok(plan)
}

#[derive(Debug)]
pub struct TimerDrainOutcome {
    pub fired: u32,
    pub cancelled_claims: Vec<CancelledJobClaim>,
    pub completion: Result<()>,
}

pub fn drain_due(pool: &DbPool, at_ms: i64) -> TimerDrainOutcome {
    let mut drained = TimerDrainOutcome {
        fired: 0,
        cancelled_claims: Vec::new(),
        completion: Ok(()),
    };
    let candidates = match repository::due_timers(pool, at_ms, 32) {
        Ok(candidates) => candidates,
        Err(error) => {
            drained.completion = Err(error);
            return drained;
        }
    };
    for candidate in candidates {
        let outcome = (|| {
            let snapshot = repository::timer_snapshot(pool, &candidate)?;
            let (actor, revision) = match &snapshot {
                TimerSnapshot::Start { actor, .. } => (actor, None),
                TimerSnapshot::Catch {
                    actor, snapshot, ..
                }
                | TimerSnapshot::Boundary {
                    actor, snapshot, ..
                } => (actor, Some(snapshot.instance.revision)),
            };
            repository::fire_timer(pool, &candidate, actor, revision,
                repository::ProcessPlanInput::Canonical, at_ms)
        })();
        match outcome {
            Ok(Some(committed)) => {
                drained.fired += 1;
                drained.cancelled_claims.extend(committed.cancelled_claims);
            }
            Ok(None) => {}
            Err(error) => {
                let reason = format!("{error:#}");
                tracing::warn!(
                    timer_id = candidate.timer_id,
                    reason,
                    "process timer could not fire"
                );
                let recorded = if error
                    .downcast_ref::<repository::ProcessAuthorityDenied>()
                    .is_some()
                {
                    repository::record_timer_blocked(pool, &candidate, &reason, at_ms)
                } else {
                    repository::record_timer_failed(pool, &candidate, &reason, at_ms)
                };
                if let Err(error) = recorded {
                    // Earlier candidates have committed; their cancellation signals must survive this failure.
                    drained.completion = Err(error);
                    break;
                }
            }
        }
    }
    drained
}

#[cfg(test)]
mod tests {
    use super::super::runtime::test_support::*;
    use super::*;
    use std::collections::BTreeMap;
    use tentaflow_protocol::processes::{
        ActivityVerification, ProcessInstance, ProcessInstanceStatus, ProcessMessageDeclaration,
        ProcessMessageStatus, ProcessMessageTargetSpec, ProcessModel, ProcessNode, ProcessNodeKind,
    };

    fn at(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .timestamp_millis()
    }

    fn timer(rule: ProcessTimerSpec, zone: &str, anchor: i64) -> ProcessTimer {
        let total_firings = match &rule {
            ProcessTimerSpec::Cycle { total_firings, .. }
            | ProcessTimerSpec::Daily { total_firings, .. } => *total_firings,
            _ => Some(1),
        };
        let due = resolve_timer_due(&rule, zone, ProcessTimerKind::Start, anchor, None).unwrap();
        ProcessTimer {
            scope_id: None,
            timer_id: Uuid::new_v4().to_string(),
            org_id: Uuid::new_v4().to_string(),
            definition_id: Uuid::new_v4().to_string(),
            version: 1,
            start_process_id: Some("Process_1".into()),
            node_id: "Start_1".into(),
            kind: ProcessTimerKind::Start,
            instance_id: None,
            token_id: None,
            rule,
            timezone: zone.into(),
            anchor_at_ms: anchor,
            due_at_ms: Some(due),
            occurrence: 1,
            total_firings,
            revision: 1,
            status: ProcessTimerStatus::Pending,
            last_reason: None,
            next_check_at_ms: due,
            created_at_ms: anchor,
            updated_at_ms: anchor,
            race_id: None,
        }
    }

    fn catch_model(rule: ProcessTimerSpec) -> ProcessModel {
        let mut model = super::super::model::starter_model();
        model.timer_timezone = Some("Europe/Warsaw".into());
        model.nodes.insert(
            1,
            ProcessNode {
                id: "Wait".into(),
                name: "Wait for the due instant".into(),
                kind: ProcessNodeKind::TimerCatch { timer: rule },
                repeat: None,
                activity_io: None,
            },
        );
        model.sequence_flows = vec![
            edge("ToWait", "Start_1", "Wait"),
            edge("ToEnd", "Wait", "End_1"),
        ];
        model
    }

    fn start_at(fixture: &Fixture, model: &ProcessModel, at_ms: i64) -> ProcessInstance {
        let version = publish_model(fixture, model);
        let id = Uuid::new_v4().to_string();
        let variables = serde_json::to_value(&model.variables).unwrap();
        let command = stamp("timed manual start");
        let plan = runtime::plan_start(
            &version.model, &version.model.process_id, crate::processes::runtime::test_support::ordinary_start_id(&version.model),
            &id,
            &fixture.owner,
            &version.definition_id,
            version.version,
            variables.clone(),
            StartCause::Manual,
            at_ms,
            runtime::test_support::manual_input(&command),
        None)
        .unwrap();
        repository::start_instance(
            &fixture.db,
            &fixture.owner,
            &command,
            &id,
            &version.definition_id,
            version.version,
            &variables, None, None,
            repository::ProcessPlanInput::Supplied(&plan),
            at_ms,
        )
        .unwrap()
    }

    #[test]
    fn boundary_timer_termination_preserves_local_event_and_mapping_indices() {
        let fixture = Fixture::new();
        let receiver = super::super::messages::test_support::published(
            &fixture,
            &super::super::messages::test_support::receiving_model(true, false),
        );
        let mut model = with_boundaries(user_model(None), "Work", &[("Limit", true, 1)]);
        model.messages.push(ProcessMessageDeclaration {
            message_id: "ThrowDecl".into(),
            name: "EvidenceReady".into(),
        });
        model.nodes.push(ProcessNode {
            id: "Throw".into(),
            name: "Queue evidence".into(),
            kind: ProcessNodeKind::MessageThrow {
                message_ref: "ThrowDecl".into(),
                target: ProcessMessageTargetSpec::Start {
                    definition_id: receiver.definition_id,
                    process_id: None,
                    start_node_id: None,
                },
                correlation_expression: "'case-1'".into(),
                payload_expression: "{'customer_ID': 23}".into(),
                ttl_seconds: 120,
            },
            repeat: None,
            activity_io: None,
        });
        let body = tentaflow_protocol::processes::ProcessSubProcess {
            nodes: vec![
                ProcessNode { id: "ChildStart".into(), name: "Enter child".into(),
                    kind: ProcessNodeKind::Start,
                    repeat: None,   activity_io: None,},
                ProcessNode { id: "ChildTerminate".into(), name: "Terminate child".into(),
                    kind: ProcessNodeKind::TerminateEnd,
                    repeat: None,   activity_io: None,},
            ],
            sequence_flows: vec![edge("ChildToTerminate", "ChildStart", "ChildTerminate")],
            variables: BTreeMap::new(),
            diagram: Default::default(),
            modeling: None,
        };
        model.nodes.push(ProcessNode { id: "Scope".into(), name: "Timer child".into(),
            kind: ProcessNodeKind::SubProcess { body,
                input_mapping: BTreeMap::new(), output_mapping: BTreeMap::new() },
            repeat: None,   activity_io: None,});
        model.sequence_flows.iter_mut().find(|flow| flow.id == "From_Limit")
            .unwrap().target_id = "Throw".into();
        model.sequence_flows.push(edge("ThrowScope", "Throw", "Scope"));
        model.sequence_flows.push(edge("ScopeToEnd", "Scope", "End_1"));
        let anchor = Utc::now().timestamp_millis();
        let started = start_at(&fixture, &model, anchor);
        let before = repository::runtime_snapshot(&fixture.db, &fixture.owner,
            &started.instance_id).unwrap();
        let due = before.timers.iter().find(|timer| timer.node_id == "Limit")
            .unwrap().due_at_ms.unwrap();
        let candidate = repository::due_timers(&fixture.db, due, 32).unwrap()
            .into_iter().find(|timer| timer.timer_id == before.timers[0].timer_id).unwrap();
        let snapshot = repository::timer_snapshot(&fixture.db, &candidate).unwrap();
        let plan = plan_timer_fire(&snapshot, due, None, None).unwrap();
        assert_eq!(plan.events[0].kind, "timer_fired");
        assert_eq!(plan.create_messages.len(), 1);
        let queued_index = plan.create_messages[0].source_event_index;
        assert!(queued_index > 0);
        assert_eq!(plan.events[queued_index].kind, "message_queued");
        assert!(plan.event_sources.contains_key(&queued_index));
        assert!(!plan.event_ids.contains_key(&queued_index));
        assert!(plan.events.iter().any(|event| event.kind == "terminate_end_reached"));
        assert!(plan.event_sources.iter().all(|(index, token_id)|
            *index > 0 && plan.events.get(*index).is_some_and(|event|
                event.node_id.is_some() && !token_id.is_empty())));
        assert!(plan.variable_effects.iter().any(|effect| match effect {
            repository::VariableEffect::Mapped { event_index, .. }
            | repository::VariableEffect::ScopeEntry { event_index, .. }
            | repository::VariableEffect::RepetitionEntry { event_index, .. }
            | repository::VariableEffect::RepetitionAggregate { event_index, .. } => *event_index > 0,
        }));
        let committed = repository::fire_timer(&fixture.db, &candidate, &fixture.owner,
            Some(before.instance.revision), repository::ProcessPlanInput::Supplied(&plan), due).unwrap().unwrap().instance;
        assert_eq!(committed.status, ProcessInstanceStatus::Completed);
        assert_eq!(committed.outgoing_messages.len(), 1);
        assert_eq!(committed.outgoing_messages[0].status, ProcessMessageStatus::Pending);
        let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
        let persisted = repository::runtime_snapshot(&reopened, &fixture.owner,
            &started.instance_id).unwrap();
        assert_eq!(persisted.instance.status, ProcessInstanceStatus::Completed);
        assert_eq!(persisted.instance.variables, committed.variables);
        let events = repository::list_events(&reopened, &fixture.owner,
            &started.instance_id, 0, 200).unwrap().0;
        let queued_event = events.iter().find(|event| event.kind == "message_queued").unwrap();
        let source_event_id: String = reopened.read().unwrap().query_row(
            "SELECT source_event_id FROM bpmn_messages WHERE message_id=?1",
            [committed.outgoing_messages[0].message_id.as_str()],
            |row| row.get(0),
        ).unwrap();
        assert_eq!(source_event_id, queued_event.event_id);
        assert_eq!(events.iter()
            .filter(|event| event.kind == "terminate_end_reached").count(), 1);
    }

    #[test]
    fn due_rules_require_explicit_timezone_and_preserve_elapsed_and_absolute_instants() {
        let anchor = at("2026-03-29T00:30:00Z");
        let date = ProcessTimerSpec::Date {
            at: "2026-03-29T03:30:00+02:00".into(),
        };
        assert_eq!(
            resolve_timer_due(
                &date,
                "Europe/Warsaw",
                ProcessTimerKind::Start,
                anchor,
                None
            )
            .unwrap(),
            anchor + 3_600_000
        );
        assert!(resolve_timer_due(&date, "", ProcessTimerKind::Catch, anchor, None).is_err());
        assert!(
            resolve_timer_due(&date, "Mars/Unknown", ProcessTimerKind::Catch, anchor, None)
                .is_err()
        );
        assert!(resolve_timer_due(
            &date,
            "UTC",
            ProcessTimerKind::Start,
            anchor + 3_600_000,
            None
        )
        .is_err());
        assert_eq!(
            resolve_timer_due(
                &date,
                "UTC",
                ProcessTimerKind::Catch,
                anchor + 7_200_000,
                None
            )
            .unwrap(),
            anchor + 3_600_000
        );
        assert!(resolve_timer_due(
            &ProcessTimerSpec::Date {
                at: "2026-03-29T01:30:00.0001Z".into()
            },
            "UTC",
            ProcessTimerKind::Catch,
            anchor,
            None
        )
        .is_err());
        assert_eq!(
            resolve_timer_due(
                &ProcessTimerSpec::Duration { seconds: 7200 },
                "Europe/Warsaw",
                ProcessTimerKind::Catch,
                anchor,
                None
            )
            .unwrap(),
            anchor + 7_200_000
        );
        assert!(resolve_timer_due(
            &ProcessTimerSpec::Duration { seconds: 0 },
            "UTC",
            ProcessTimerKind::Catch,
            anchor,
            None
        )
        .is_err());
        assert!(resolve_timer_due(
            &ProcessTimerSpec::Cycle {
                seconds: 300,
                total_firings: None
            },
            "UTC",
            ProcessTimerKind::Catch,
            anchor,
            None
        )
        .is_err());
        assert!(resolve_timer_due(
            &ProcessTimerSpec::Duration { seconds: 1 },
            "UTC",
            ProcessTimerKind::Catch,
            DateTime::<Utc>::MAX_UTC.timestamp_millis(),
            None
        )
        .is_err());
    }

    #[test]
    fn daily_slots_reuse_actual_gap_fold_policy_and_calendar_coalescing() {
        let spring = timer(
            ProcessTimerSpec::Daily {
                hour: 2,
                minute: 30,
                total_firings: None,
            },
            "Europe/Warsaw",
            at("2026-03-27T23:00:00Z"),
        );
        assert_eq!(spring.due_at_ms, Some(at("2026-03-28T01:30:00Z")));
        assert_eq!(
            due_for_occurrence(&spring, 2, None).unwrap(),
            at("2026-03-29T01:30:00Z")
        );
        assert_eq!(
            due_for_occurrence(&spring, 3, None).unwrap(),
            at("2026-03-30T00:30:00Z")
        );
        let fired = next_timer_occurrence(
            &spring,
            at("2026-03-30T10:00:00Z"),
            TimerAdvanceMode::Fire,
            None,
        )
        .unwrap();
        assert_eq!(fired.selected_occurrence, 3);
        assert_eq!(fired.skipped_count, 2);
        assert_eq!(fired.next_due_at_ms, Some(at("2026-03-31T00:30:00Z")));
        let autumn = timer(
            ProcessTimerSpec::Daily {
                hour: 2,
                minute: 30,
                total_firings: Some(3),
            },
            "Europe/Warsaw",
            at("2026-10-23T23:00:00Z"),
        );
        assert_eq!(
            due_for_occurrence(&autumn, 2, None).unwrap(),
            at("2026-10-25T00:30:00Z")
        );
        assert_eq!(
            due_for_occurrence(&autumn, 3, None).unwrap(),
            at("2026-10-26T01:30:00Z")
        );
        let restore = next_timer_occurrence(
            &autumn,
            at("2026-10-25T01:00:00Z"),
            TimerAdvanceMode::Restore,
            None,
        )
        .unwrap();
        assert_eq!(restore.skipped_count, 2);
        assert_eq!(restore.next_occurrence, 3);
        assert_eq!(restore.next_due_at_ms, Some(at("2026-10-26T01:30:00Z")));
        assert!(due_for_occurrence(&autumn, i64::MAX as u64, None).is_err());
    }

    #[tokio::test]
    async fn catch_due_survives_restart_and_cancel_races_without_resurrection() {
        let fixture = Fixture::new();
        let at_ms = at("2026-01-01T00:00:00Z");
        let waiting = start_at(
            &fixture,
            &catch_model(ProcessTimerSpec::Duration { seconds: 60 }),
            at_ms,
        );
        let summary = &waiting.timers[0];
        assert_eq!(summary.due_at_ms, Some(at_ms + 60_000));
        let snapshot =
            repository::runtime_snapshot(&fixture.db, &fixture.owner, &waiting.instance_id)
                .unwrap();
        assert_eq!(snapshot.timers[0].anchor_at_ms, at_ms);
        assert_eq!(
            snapshot.timers[0].token_id.as_ref(),
            Some(&snapshot.tokens[0].token_id)
        );
        let owner = fixture.owner.clone();
        let path = fixture.directory.path().join("processes.db");
        let Fixture {
            directory,
            db,
            router,
            ..
        } = fixture;
        drop(router);
        drop(db);
        let reopened = crate::db::init(&path).unwrap();
        assert!(repository::due_timers(&reopened, at_ms + 59_999, 32)
            .unwrap()
            .is_empty());
        let candidate = repository::due_timers(&reopened, at_ms + 60_000, 32)
            .unwrap()
            .remove(0);
        let timer_snapshot = repository::timer_snapshot(&reopened, &candidate).unwrap();
        let plan = plan_timer_fire(&timer_snapshot, at_ms + 60_000, None, None).unwrap();
        repository::cancel_instance(
            &reopened,
            &owner,
            &stamp("cancel before timer commit"),
            &waiting.instance_id,
            waiting.revision,
        )
        .unwrap()
        .instance;
        assert!(repository::fire_timer(
            &reopened,
            &candidate,
            &owner,
            Some(waiting.revision),
            repository::ProcessPlanInput::Supplied(&plan),
            at_ms + 60_000
        )
        .unwrap()
        .is_none());
        assert!(!repository::record_timer_failed(
            &reopened,
            &candidate,
            "a late planning failure",
            at_ms + 60_000
        )
        .unwrap());
        assert_eq!(
            {
                let drained = drain_due(&reopened, at_ms + 120_000);
                drained.completion.unwrap();
                assert!(drained.cancelled_claims.is_empty());
                drained.fired
            },
            0
        );
        let cancelled =
            repository::get_instance(&reopened, &owner, &waiting.instance_id, None).unwrap();
        assert_eq!(cancelled.timers[0].status, ProcessTimerStatus::Cancelled);
        assert!(
            repository::list_events(&reopened, &owner, &waiting.instance_id, 0, 200)
                .unwrap()
                .0
                .iter()
                .all(|event| event.kind != "timer_fired")
        );
        drop(reopened);
        drop(directory);
    }

    #[tokio::test]
    async fn current_flow_and_account_revocation_block_fire_with_bounded_reason_changed_retry() {
        let fixture = Fixture::new();
        let flow_id = flow(&fixture.db, &fixture.owner, &graph("authorized", None));
        let mut model = service_model(
            &flow_id,
            ActivityVerification::Condition {
                expression: "true".into(),
            },
        );
        model.timer_timezone = Some("UTC".into());
        model.nodes.insert(
            1,
            ProcessNode {
                id: "Wait".into(),
                name: "Wait before authorized execution".into(),
                kind: ProcessNodeKind::TimerCatch {
                    timer: ProcessTimerSpec::Duration { seconds: 60 },
                },
                repeat: None,
                activity_io: None,
            },
        );
        model.sequence_flows = vec![
            edge("ToWait", "Start_1", "Wait"),
            edge("ToService", "Wait", "Service"),
            edge("ToEnd", "Service", "End_1"),
        ];
        let at_ms = at("2026-01-01T00:00:00Z");
        let waiting = start_at(&fixture, &model, at_ms);
        let due = at_ms + 60_000;
        crate::db::repository::resource_permissions::set(
            &fixture.db,
            "flow",
            &flow_id,
            "user",
            &fixture.owner.user_id,
            "deny",
        )
        .unwrap();
        assert_eq!(
            {
                let drained = drain_due(&fixture.db, due);
                drained.completion.unwrap();
                assert!(drained.cancelled_claims.is_empty());
                drained.fired
            },
            0
        );
        assert!(repository::due_timers(&fixture.db, due + 59_999, 32)
            .unwrap()
            .is_empty());
        assert_eq!(
            {
                let drained = drain_due(&fixture.db, due + 60_000);
                drained.completion.unwrap();
                assert!(drained.cancelled_claims.is_empty());
                drained.fired
            },
            0
        );
        let history =
            repository::list_events(&fixture.db, &fixture.owner, &waiting.instance_id, 0, 200)
                .unwrap()
                .0;
        assert_eq!(
            history
                .iter()
                .filter(|event| event.kind == "timer_blocked")
                .count(),
            1
        );
        assert_eq!(
            repository::get_instance(&fixture.db, &fixture.owner, &waiting.instance_id, None)
                .unwrap()
                .timers[0]
                .status,
            ProcessTimerStatus::Blocked
        );
        assert!(
            crate::db::repository::list_flow_executions_for_flow(&fixture.db, &flow_id, 10)
                .unwrap()
                .is_empty()
        );
        crate::db::repository::resource_permissions::set(
            &fixture.db,
            "flow",
            &flow_id,
            "user",
            &fixture.owner.user_id,
            "allow",
        )
        .unwrap();
        let candidate = repository::due_timers(&fixture.db, due + 120_000, 32)
            .unwrap()
            .remove(0);
        let snapshot = repository::timer_snapshot(&fixture.db, &candidate).unwrap();
        let plan = plan_timer_fire(&snapshot, due + 120_000, None, None).unwrap();
        crate::db::repository::update_user_account(
            &fixture.db,
            &fixture.owner.user_id,
            "Process owner",
            "owner@example.test",
            false,
        )
        .unwrap();
        let error = repository::fire_timer(
            &fixture.db,
            &candidate,
            &fixture.owner,
            Some(waiting.revision),
            repository::ProcessPlanInput::Supplied(&plan),
            due + 120_000,
        )
        .unwrap_err();
        assert!(error
            .downcast_ref::<repository::ProcessAuthorityDenied>()
            .is_some());
        assert!(repository::record_timer_blocked(
            &fixture.db,
            &candidate,
            &error.to_string(),
            due + 120_000
        )
        .unwrap());
        assert!(
            repository::get_instance(&fixture.db, &fixture.owner, &waiting.instance_id, None)
                .is_err()
        );
        crate::db::repository::update_user_account(
            &fixture.db,
            &fixture.owner.user_id,
            "Process owner",
            "owner@example.test",
            true,
        )
        .unwrap();
        assert_eq!(
            {
                let drained = drain_due(&fixture.db, due + 180_000);
                drained.completion.unwrap();
                assert!(drained.cancelled_claims.is_empty());
                drained.fired
            },
            1
        );
        let current =
            repository::runtime_snapshot(&fixture.db, &fixture.owner, &waiting.instance_id)
                .unwrap();
        assert_eq!(current.jobs.len(), 1);
        assert_eq!(current.jobs[0].status, "queued");
        let history =
            repository::list_events(&fixture.db, &fixture.owner, &waiting.instance_id, 0, 200)
                .unwrap()
                .0;
        assert_eq!(
            history
                .iter()
                .filter(|event| event.kind == "timer_blocked")
                .count(),
            2
        );
        let fired = history
            .iter()
            .find(|event| event.kind == "timer_fired")
            .unwrap();
        assert_eq!(fired.data["planned_due_at_ms"], due);
        assert_eq!(fired.data["fired_at_ms"], due + 180_000);
        assert_eq!(fired.data["skipped_count"], 0);
    }

}
