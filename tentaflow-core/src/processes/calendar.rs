// ============ File: calendar.rs - verified private calendar pins and real UTC working-time arithmetic ============

use std::collections::{BTreeMap, HashSet};
use std::ops::ControlFlow;
use std::sync::OnceLock;

use anyhow::{bail, ensure, Context, Result};
use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tentaflow_protocol::processes::{
    HolidayPolicy, ProcessCalendarPin, ProcessCalendarPinState, ProcessHolidayRuleKind,
    ProcessLegalRelease, ProcessModel, ProcessOffsetTransition, ProcessTimerSpec,
    ProcessTimezoneData, ProcessWorkCalendar, ProcessWorkingTimeSummary, WorkWindow,
};

mod data {
    include!(concat!(env!("OUT_DIR"), "/process_calendar_data.rs"));
}

const MAX_CALENDAR_BYTES: usize = 128 * 1024;
const MAX_DATES: usize = 6500;
const MAX_INTERSECTIONS: usize = 52000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const PIN_DOMAIN: &[u8] = b"tentaflow.process.calendar.pin\0";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneOffsets {
    initial_offset_seconds: i32,
    transitions: Vec<ProcessOffsetTransition>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TimezoneDataset {
    tzdb_release: String,
    valid_from_utc_ms: i64,
    valid_until_utc_ms: i64,
    zones: BTreeMap<String, ZoneOffsets>,
}

struct TrustedData {
    legal: ProcessLegalRelease,
    timezone: TimezoneDataset,
    manifest: serde_json::Value,
}

fn trusted_data() -> Result<&'static TrustedData> {
    static TRUSTED: OnceLock<std::result::Result<TrustedData, String>> = OnceLock::new();
    let result = TRUSTED.get_or_init(|| {
        let load = || -> Result<TrustedData> {
            let legal: ProcessLegalRelease = serde_json::from_slice(data::LEGAL_RELEASE_JSON)?;
            validate_legal(&legal)?;
            ensure!(
                legal.audit_manifest_sha256 == digest(data::LEGAL_AUDIT_JSON),
                "embedded legal audit manifest checksum mismatch"
            );
            let timezone: TimezoneDataset = serde_json::from_slice(data::TZDB_JSON)?;
            let manifest: serde_json::Value = serde_json::from_slice(data::TZDB_MANIFEST_JSON)?;
            ensure!(
                manifest["dataset_sha256"].as_str() == Some(digest(data::TZDB_JSON).as_str())
                    && manifest["release_id"].as_str() == Some(timezone.tzdb_release.as_str())
                    && manifest["horizon_start_ms"].as_i64() == Some(timezone.valid_from_utc_ms)
                    && manifest["horizon_end_ms"].as_i64() == Some(timezone.valid_until_utc_ms)
                    && manifest["zone_count"].as_u64() == Some(timezone.zones.len() as u64),
                "embedded complete timezone dataset identity mismatch"
            );
            Ok(TrustedData {
                legal,
                timezone,
                manifest,
            })
        };
        load().map_err(|error| format!("{error:#}"))
    });
    match result {
        Ok(data) => Ok(data),
        Err(error) => bail!("trusted calendar data is unavailable: {error}"),
    }
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn hash_text(value: &str) -> Result<()> {
    ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "calendar SHA-256 must be 64 lowercase hex characters"
    );
    Ok(())
}

fn bounded_text(value: &str, max_bytes: usize, label: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty()
            && value.len() <= max_bytes
            && !value.chars().any(char::is_control),
        "{label} is empty, contains controls or exceeds {max_bytes} UTF-8 bytes"
    );
    Ok(())
}

fn date(value: &str) -> Result<NaiveDate> {
    ensure!(
        value.len() == 10 && value.is_ascii(),
        "calendar date requires YYYY-MM-DD"
    );
    let parsed = NaiveDate::parse_from_str(value, "%Y-%m-%d").context("invalid calendar date")?;
    ensure!(
        parsed.format("%Y-%m-%d").to_string() == value,
        "noncanonical calendar date"
    );
    Ok(parsed)
}

pub fn validate_work_calendar(calendar: &ProcessWorkCalendar) -> Result<()> {
    bounded_text(&calendar.name, 256, "calendar name")?;
    ensure!(
        (1..=56).contains(&calendar.weekly_windows.len()),
        "calendar requires 1..56 weekly windows"
    );
    let mut previous: Option<&WorkWindow> = None;
    let mut per_day = [0u8; 7];
    for window in &calendar.weekly_windows {
        ensure!(
            (1..=7).contains(&window.weekday)
                && window.start_minute < window.end_minute
                && window.end_minute <= 1440,
            "calendar window requires weekday 1..7 and 0 <= start < end <= 1440"
        );
        let count = &mut per_day[usize::from(window.weekday - 1)];
        *count += 1;
        ensure!(
            *count <= 8,
            "calendar supports at most 8 windows per weekday"
        );
        if let Some(previous) = previous {
            ensure!(
                previous.weekday < window.weekday
                    || (previous.weekday == window.weekday
                        && previous.end_minute <= window.start_minute),
                "calendar windows must be sorted, unique and nonoverlapping"
            );
        }
        previous = Some(window);
    }
    ensure!(
        calendar.manual_days_off.len() <= 256,
        "calendar supports at most 256 manual closures"
    );
    let mut previous = None;
    for closure in &calendar.manual_days_off {
        let parsed = date(&closure.date)?;
        ensure!(
            closure.date.as_str() >= "2024-01-01" && closure.date.as_str() < "2041-01-01",
            "manual closure is outside calendar coverage"
        );
        ensure!(
            previous.is_none_or(|previous| previous < parsed),
            "manual closures must be sorted and unique"
        );
        bounded_text(&closure.reason, 128, "manual closure reason")?;
        previous = Some(parsed);
    }
    ensure!(
        serde_json::to_vec(calendar)?.len() <= MAX_CALENDAR_BYTES,
        "calendar configuration exceeds 128 KiB"
    );
    Ok(())
}

fn validate_legal(release: &ProcessLegalRelease) -> Result<()> {
    bounded_text(&release.release_id, 128, "legal release ID")?;
    date(&release.as_of_date)?;
    let start = date(&release.valid_from)?;
    let end = date(&release.valid_until)?;
    ensure!(start < end, "invalid legal coverage");
    hash_text(&release.audit_manifest_sha256)?;
    ensure!(
        (1..=8).contains(&release.sources.len()),
        "legal release requires 1..8 primary sources"
    );
    let mut previous = None;
    for source in &release.sources {
        bounded_text(&source.source_id, 128, "legal source ID")?;
        bounded_text(&source.url, 1024, "legal source URL")?;
        hash_text(&source.sha256)?;
        date(&source.retrieved_on)?;
        ensure!(
            previous.is_none_or(|previous: &str| previous < source.source_id.as_str()),
            "legal sources must be ordered and unique"
        );
        previous = Some(source.source_id.as_str());
    }
    ensure!(
        (1..=64).contains(&release.rules.len()),
        "legal release requires 1..64 rules"
    );
    let mut previous = None;
    for rule in &release.rules {
        bounded_text(&rule.rule_id, 128, "holiday rule ID")?;
        ensure!(
            previous.is_none_or(|previous: &str| previous < rule.rule_id.as_str()),
            "holiday rules must be ordered and unique"
        );
        previous = Some(rule.rule_id.as_str());
        ensure!(
            release
                .sources
                .iter()
                .any(|source| source.source_id == rule.source_id),
            "holiday rule has an unknown legal source"
        );
        let effective = date(&rule.effective_from)?;
        if let Some(until) = &rule.effective_until {
            ensure!(
                effective < date(until)?,
                "invalid holiday rule effective interval"
            );
        }
        match rule.kind {
            ProcessHolidayRuleKind::Fixed { month, day } => {
                NaiveDate::from_ymd_opt(2024, u32::from(month), u32::from(day))
                    .context("invalid fixed holiday date")?;
            }
            ProcessHolidayRuleKind::GregorianEasterOffset { days } => ensure!(
                (-366..=366).contains(&days),
                "Easter offset is out of bounds"
            ),
            ProcessHolidayRuleKind::Weekday { weekday } => {
                ensure!((1..=7).contains(&weekday), "invalid holiday weekday")
            }
        }
    }
    Ok(())
}

fn validate_timezone(zone: &ProcessTimezoneData) -> Result<()> {
    bounded_text(&zone.iana_name, 128, "calendar IANA name")?;
    bounded_text(&zone.release_id, 128, "timezone release ID")?;
    bounded_text(&zone.source_url, 1024, "timezone source URL")?;
    hash_text(&zone.source_sha256)?;
    hash_text(&zone.dataset_sha256)?;
    ensure!(
        zone.horizon_start_ms < zone.horizon_end_ms && zone.transitions.len() <= 128,
        "timezone horizon/transition count is invalid"
    );
    ensure!(
        zone.initial_offset_seconds > -86400 && zone.initial_offset_seconds < 86400,
        "invalid initial UTC offset"
    );
    let mut previous_at = zone.horizon_start_ms;
    let mut previous_offset = zone.initial_offset_seconds;
    for transition in &zone.transitions {
        ensure!(
            previous_at < transition.at_utc_ms && transition.at_utc_ms < zone.horizon_end_ms,
            "timezone transitions must be ordered inside coverage"
        );
        ensure!(
            transition.offset_seconds > -86400
                && transition.offset_seconds < 86400
                && transition.offset_seconds != previous_offset,
            "invalid or redundant timezone offset"
        );
        previous_at = transition.at_utc_ms;
        previous_offset = transition.offset_seconds;
    }
    Ok(())
}

fn trusted_timezone(data: &TrustedData, name: &str) -> Result<ProcessTimezoneData> {
    let zone = data
        .timezone
        .zones
        .get(name)
        .context("calendar IANA name is not in the complete retained timezone dataset")?;
    let field = |name: &str| -> Result<String> {
        Ok(data.manifest[name]
            .as_str()
            .context("embedded timezone manifest field missing")?
            .to_string())
    };
    Ok(ProcessTimezoneData {
        iana_name: name.to_string(),
        release_id: data.timezone.tzdb_release.clone(),
        horizon_start_ms: data.timezone.valid_from_utc_ms,
        horizon_end_ms: data.timezone.valid_until_utc_ms,
        initial_offset_seconds: zone.initial_offset_seconds,
        transitions: zone.transitions.clone(),
        source_url: field("source_url")?,
        source_sha256: field("source_sha256")?,
        dataset_sha256: field("dataset_sha256")?,
    })
}

fn pin_digest(pin: &ProcessCalendarPin) -> Result<String> {
    #[derive(Serialize)]
    struct Payload<'a> {
        calendar: &'a ProcessWorkCalendar,
        legal_release: &'a ProcessLegalRelease,
        timezone_data: &'a ProcessTimezoneData,
    }
    let mut hash = Sha256::new();
    hash.update(PIN_DOMAIN);
    hash.update(serde_json::to_vec(&Payload {
        calendar: &pin.calendar,
        legal_release: &pin.legal_release,
        timezone_data: &pin.timezone_data,
    })?);
    Ok(hex::encode(hash.finalize()))
}

fn calendar_bytes(
    calendar: Option<&ProcessWorkCalendar>,
    pin: Option<&ProcessCalendarPin>,
) -> Result<()> {
    #[derive(Serialize)]
    struct Fields<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        work_calendar: Option<&'a ProcessWorkCalendar>,
        #[serde(skip_serializing_if = "Option::is_none")]
        calendar_pin: Option<&'a ProcessCalendarPin>,
    }
    ensure!(
        serde_json::to_vec(&Fields {
            work_calendar: calendar,
            calendar_pin: pin
        })?
        .len()
            <= MAX_CALENDAR_BYTES,
        "calendar and complete pin exceed 128 KiB"
    );
    Ok(())
}

pub fn verify_calendar_pin(pin: &ProcessCalendarPin) -> Result<()> {
    validate_work_calendar(&pin.calendar)?;
    validate_legal(&pin.legal_release)?;
    validate_timezone(&pin.timezone_data)?;
    calendar_bytes(Some(&pin.calendar), Some(pin))?;
    hash_text(&pin.sha256)?;
    ensure!(
        pin.sha256 == pin_digest(pin)?,
        "calendar pin digest mismatch"
    );
    let trusted = trusted_data()?;
    ensure!(
        pin.legal_release == trusted.legal,
        "calendar pin legal release is unknown or differs from retained reviewed data"
    );
    ensure!(
        pin.timezone_data == trusted_timezone(trusted, &pin.timezone_data.iana_name)?,
        "calendar pin timezone release, provenance or complete offsets differ from retained data"
    );
    Ok(())
}

pub fn calendar_pin_state(model: &ProcessModel) -> Result<Option<ProcessCalendarPinState>> {
    if let Some(pin) = &model.calendar_pin {
        verify_calendar_pin(pin)?;
    }
    calendar_bytes(model.work_calendar.as_ref(), model.calendar_pin.as_ref())?;
    let Some(calendar) = &model.work_calendar else {
        ensure!(
            model.calendar_pin.is_none(),
            "calendar pin requires a configured private calendar"
        );
        return Ok(None);
    };
    validate_work_calendar(calendar)?;
    let zone = model
        .timer_timezone
        .as_deref()
        .context("configured calendar requires an explicit IANA timezone")?;
    trusted_timezone(trusted_data()?, zone)?;
    Ok(Some(match &model.calendar_pin {
        None => ProcessCalendarPinState::Unpinned,
        Some(pin) if &pin.calendar == calendar && pin.timezone_data.iana_name == zone => {
            ProcessCalendarPinState::Current
        }
        Some(_) => ProcessCalendarPinState::Stale,
    }))
}

pub fn mint_calendar_pin(
    calendar: &ProcessWorkCalendar,
    iana_name: &str,
) -> Result<ProcessCalendarPin> {
    validate_work_calendar(calendar)?;
    let trusted = trusted_data()?;
    let mut pin = ProcessCalendarPin {
        calendar: calendar.clone(),
        legal_release: trusted.legal.clone(),
        timezone_data: trusted_timezone(trusted, iana_name)?,
        sha256: String::new(),
    };
    pin.sha256 = pin_digest(&pin)?;
    verify_calendar_pin(&pin)?;
    Ok(pin)
}

pub(super) fn pinned_offset_at(pin: &ProcessCalendarPin, at_ms: i64) -> Result<i32> {
    verify_calendar_pin(pin)?;
    let zone = &pin.timezone_data;
    ensure!(
        at_ms >= zone.horizon_start_ms && at_ms < zone.horizon_end_ms,
        "instant is outside pinned timezone coverage"
    );
    let index = zone
        .transitions
        .partition_point(|transition| transition.at_utc_ms <= at_ms);
    Ok(if index == 0 {
        zone.initial_offset_seconds
    } else {
        zone.transitions[index - 1].offset_seconds
    })
}

pub(super) fn working_time_summary(
    rule: &ProcessTimerSpec,
    pin: Option<&ProcessCalendarPin>,
    due_at_ms: Option<i64>,
) -> Result<Option<ProcessWorkingTimeSummary>> {
    if !matches!(rule, ProcessTimerSpec::WorkingDuration { .. }) {
        return Ok(None);
    }
    let pin = pin.context("working timer has no immutable calendar pin")?;
    verify_calendar_pin(pin)?;
    Ok(Some(ProcessWorkingTimeSummary {
        calendar_name: pin.calendar.name.clone(),
        holiday_policy: pin.calendar.holiday_policy.clone(),
        pin_sha256: pin.sha256.clone(),
        legal_release_id: pin.legal_release.release_id.clone(),
        legal_as_of_date: pin.legal_release.as_of_date.clone(),
        tzdb_release_id: pin.timezone_data.release_id.clone(),
        due_offset_seconds: due_at_ms.map(|at| pinned_offset_at(pin, at)).transpose()?,
    }))
}

fn gregorian_easter(year: i32) -> Result<NaiveDate> {
    let a = year % 19;
    let b = year / 100;
    let c = year % 100;
    let d = b / 4;
    let e = b % 4;
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let i = c / 4;
    let k = c % 4;
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let value = h + l - 7 * m + 114;
    NaiveDate::from_ymd_opt(year, (value / 31) as u32, (value % 31 + 1) as u32)
        .context("Gregorian Easter is outside supported dates")
}

fn statutory_closed(release: &ProcessLegalRelease, day: NaiveDate) -> Result<bool> {
    for rule in &release.rules {
        if day < date(&rule.effective_from)?
            || rule
                .effective_until
                .as_ref()
                .map(|until| date(until))
                .transpose()?
                .is_some_and(|until| day >= until)
        {
            continue;
        }
        let closed = match rule.kind {
            ProcessHolidayRuleKind::Fixed {
                month,
                day: holiday_day,
            } => day.month() == u32::from(month) && day.day() == u32::from(holiday_day),
            ProcessHolidayRuleKind::Weekday { weekday } => {
                day.weekday().number_from_monday() == u32::from(weekday)
            }
            ProcessHolidayRuleKind::GregorianEasterOffset { days } => {
                gregorian_easter(day.year())?
                    .checked_add_signed(chrono::Duration::days(i64::from(days)))
                    .context("holiday arithmetic overflow")?
                    == day
            }
        };
        if closed {
            return Ok(true);
        }
    }
    Ok(false)
}

fn local_date(at_ms: i64, offset_seconds: i32) -> Result<NaiveDate> {
    let local = at_ms
        .checked_add(i64::from(offset_seconds) * 1000)
        .context("calendar offset arithmetic overflow")?;
    Ok(chrono::DateTime::from_timestamp_millis(local)
        .context("calendar date horizon exceeded")?
        .date_naive())
}

fn window_intersection(
    start: i64,
    end: i64,
    offset_seconds: i32,
    day: NaiveDate,
    window: &WorkWindow,
) -> Result<Option<(i64, i64)>> {
    let midnight = day
        .and_hms_opt(0, 0, 0)
        .context("invalid local calendar midnight")?
        .and_utc()
        .timestamp_millis();
    let offset = i64::from(offset_seconds) * 1000;
    let opening = midnight
        .checked_add(i64::from(window.start_minute) * 60000)
        .and_then(|at| at.checked_sub(offset))
        .context("calendar opening overflow")?;
    let closing = midnight
        .checked_add(i64::from(window.end_minute) * 60000)
        .and_then(|at| at.checked_sub(offset))
        .context("calendar closing overflow")?;
    let from = start.max(opening);
    let until = end.min(closing);
    Ok((from < until).then_some((from, until)))
}

/// Hands `visit` the stretches of working time from `from_ms` on, in order,
/// until it breaks. The first one starts at `from_ms` when work is open then.
fn walk_working_time<T>(
    pin: &ProcessCalendarPin,
    from_ms: i64,
    mut visit: impl FnMut(i64, i64) -> Result<ControlFlow<T>>,
) -> Result<T> {
    verify_calendar_pin(pin)?;
    let coverage_start = date(&pin.legal_release.valid_from)?;
    let coverage_end = date(&pin.legal_release.valid_until)?;
    let anchor_date = local_date(from_ms, pinned_offset_at(pin, from_ms)?)?;
    ensure!(
        coverage_start <= anchor_date && anchor_date < coverage_end,
        "working timer anchor is outside pinned legal coverage"
    );
    let closures = pin
        .calendar
        .manual_days_off
        .iter()
        .map(|closure| date(&closure.date))
        .collect::<Result<HashSet<_>>>()?;
    let mut visited_dates = 0;
    let mut intersections = 0;
    let mut segment_start = pin.timezone_data.horizon_start_ms;
    let mut offset = pin.timezone_data.initial_offset_seconds;
    for index in 0..=pin.timezone_data.transitions.len() {
        let segment_end = pin
            .timezone_data
            .transitions
            .get(index)
            .map_or(pin.timezone_data.horizon_end_ms, |transition| {
                transition.at_utc_ms
            });
        let start = segment_start.max(from_ms);
        if start < segment_end {
            let mut day = local_date(start, offset)?;
            let last_day = local_date(segment_end - 1, offset)?;
            while day <= last_day && day < coverage_end {
                visited_dates += 1;
                ensure!(
                    visited_dates <= MAX_DATES,
                    "working calendar date-visit budget exceeded"
                );
                if day >= coverage_start
                    && !closures.contains(&day)
                    && (pin.calendar.holiday_policy == HolidayPolicy::None
                        || !statutory_closed(&pin.legal_release, day)?)
                {
                    for window in pin.calendar.weekly_windows.iter().filter(|window| {
                        u32::from(window.weekday) == day.weekday().number_from_monday()
                    }) {
                        intersections += 1;
                        ensure!(
                            intersections <= MAX_INTERSECTIONS,
                            "working calendar intersection budget exceeded"
                        );
                        if let Some((from, until)) =
                            window_intersection(start, segment_end, offset, day, window)?
                        {
                            if let ControlFlow::Break(answer) = visit(from, until)? {
                                return Ok(answer);
                            }
                        }
                    }
                }
                day = day
                    .checked_add_days(Days::new(1))
                    .context("working calendar date overflow")?;
            }
        }
        segment_start = segment_end;
        if let Some(transition) = pin.timezone_data.transitions.get(index) {
            offset = transition.offset_seconds;
        }
    }
    bail!("working duration exhausts the pinned legal/timezone horizon")
}

pub fn working_due(pin: &ProcessCalendarPin, anchor_at_ms: i64, seconds: u32) -> Result<i64> {
    ensure!(
        (1..=31_536_000).contains(&seconds),
        "WorkingDuration seconds must be 1..31536000"
    );
    let mut remaining = i64::from(seconds) * 1000;
    walk_working_time(pin, anchor_at_ms, |from, until| {
        let available = until - from;
        if remaining <= available {
            return Ok(ControlFlow::Break(from + remaining));
        }
        remaining -= available;
        Ok(ControlFlow::Continue(()))
    })
}

/// When working time runs again: `at_ms` itself while work is open, else the
/// next opening. The closing minute is not working time any more.
pub(crate) fn next_opening(pin: &ProcessCalendarPin, at_ms: i64) -> Result<i64> {
    walk_working_time(pin, at_ms, |from, _| Ok(ControlFlow::Break(from)))
}

/// Milliseconds of working time between two instants; 0 when they are not in order.
pub(crate) fn working_between(
    pin: &ProcessCalendarPin,
    from_ms: i64,
    until_ms: i64,
) -> Result<i64> {
    if until_ms <= from_ms {
        return Ok(0);
    }
    let mut total = 0;
    walk_working_time(pin, from_ms, |from, until| {
        total += (until.min(until_ms) - from).max(0);
        Ok(if until >= until_ms {
            ControlFlow::Break(total)
        } else {
            ControlFlow::Continue(())
        })
    })
}

/// The same local time `days` calendar days later.
pub(crate) fn calendar_days_later(
    pin: &ProcessCalendarPin,
    at_ms: i64,
    days: u32,
) -> Result<i64> {
    let offset = pinned_offset_at(pin, at_ms)?;
    let day = local_date(at_ms, offset)?
        .checked_add_days(Days::new(u64::from(days)))
        .context("calendar date overflow")?;
    let local_ms = (at_ms + i64::from(offset) * 1000).rem_euclid(DAY_MS);
    instant_of(pin, day, local_ms)
}

/// When the local day of `at_ms` ends.
pub(crate) fn end_of_day(pin: &ProcessCalendarPin, at_ms: i64) -> Result<i64> {
    let tomorrow = local_date(at_ms, pinned_offset_at(pin, at_ms)?)?
        .checked_add_days(Days::new(1))
        .context("calendar date overflow")?;
    instant_of(pin, tomorrow, 0)
}

/// The local dates from the day of `from_ms` to the day of `until_ms` on which
/// nobody works.
pub(crate) fn days_off_between(
    pin: &ProcessCalendarPin,
    from_ms: i64,
    until_ms: i64,
) -> Result<Vec<NaiveDate>> {
    let mut day = local_date(from_ms, pinned_offset_at(pin, from_ms)?)?;
    let last = local_date(until_ms, pinned_offset_at(pin, until_ms)?)?;
    let mut off = Vec::new();
    while day <= last {
        ensure!(off.len() <= MAX_DATES, "working calendar date-visit budget exceeded");
        if !works_on(pin, day)? {
            off.push(day);
        }
        day = day.checked_add_days(Days::new(1)).context("working calendar date overflow")?;
    }
    Ok(off)
}

/// Whether the calendar has working time on this local date.
pub(crate) fn works_on(pin: &ProcessCalendarPin, day: NaiveDate) -> Result<bool> {
    Ok(pin
        .calendar
        .weekly_windows
        .iter()
        .any(|window| u32::from(window.weekday) == day.weekday().number_from_monday())
        && !pin
            .calendar
            .manual_days_off
            .iter()
            .any(|closure| closure.date == day.format("%Y-%m-%d").to_string())
        && (pin.calendar.holiday_policy == HolidayPolicy::None
            || !statutory_closed(&pin.legal_release, day)?))
}

/// What one working day of the calendar holds on average. A calendar with
/// uneven days has no single answer, and a deadline of "two working days" must
/// not depend on which weekday the case arrived.
pub(crate) fn working_day_seconds(calendar: &ProcessWorkCalendar) -> u32 {
    let minutes: u32 = calendar
        .weekly_windows
        .iter()
        .map(|window| u32::from(window.end_minute.saturating_sub(window.start_minute)))
        .sum();
    let days: HashSet<u8> = calendar.weekly_windows.iter().map(|window| window.weekday).collect();
    minutes * 60 / u32::try_from(days.len()).unwrap_or(1).max(1)
}

/// The working day `days` working days before `day`; 0 is `day` itself or, when
/// nobody works on it, the nearest working day before it.
fn working_day_before(pin: &ProcessCalendarPin, day: NaiveDate, days: u32) -> Result<NaiveDate> {
    let coverage_start = date(&pin.legal_release.valid_from)?;
    let coverage_end = date(&pin.legal_release.valid_until)?;
    let mut day = day;
    let mut left = days;
    let mut first = true;
    loop {
        ensure!(
            coverage_start <= day && day < coverage_end,
            "working day is outside pinned legal coverage"
        );
        let open = works_on(pin, day)?;
        // The day the count starts from is not one of the days before it.
        if open && (!first || days == 0) {
            left = left.saturating_sub(1);
            if left == 0 {
                return Ok(day);
            }
        }
        first = false;
        day = day.checked_sub_days(Days::new(1)).context("working calendar date overflow")?;
    }
}

/// The instant of a local wall-clock time of the pinned zone.
fn instant_of(pin: &ProcessCalendarPin, day: NaiveDate, local_ms: i64) -> Result<i64> {
    let local = day
        .and_hms_opt(0, 0, 0)
        .context("invalid local calendar midnight")?
        .and_utc()
        .timestamp_millis()
        + local_ms;
    let guess = local - i64::from(pinned_offset_at(pin, local)?) * 1000;
    Ok(local - i64::from(pinned_offset_at(pin, guess)?) * 1000)
}

/// When work ends on the working day `days` working days before `day`.
pub(super) fn close_of_working_day_before(
    pin: &ProcessCalendarPin,
    day: NaiveDate,
    days: u32,
) -> Result<i64> {
    let day = working_day_before(pin, day, days)?;
    let end = pin
        .calendar
        .weekly_windows
        .iter()
        .filter(|window| u32::from(window.weekday) == day.weekday().number_from_monday())
        .map(|window| window.end_minute)
        .max()
        .context("working day has no working window")?;
    instant_of(pin, day, i64::from(end) * 60_000)
}

/// The same local time `days` working days before `at_ms`.
pub(super) fn working_days_before(pin: &ProcessCalendarPin, at_ms: i64, days: u32) -> Result<i64> {
    let offset = pinned_offset_at(pin, at_ms)?;
    let day = local_date(at_ms, offset)?;
    let local_ms = (at_ms + i64::from(offset) * 1000).rem_euclid(DAY_MS);
    instant_of(pin, working_day_before(pin, day, days)?, local_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(value)
            .unwrap()
            .timestamp_millis()
    }

    fn calendar(weekday: u8, start_minute: u16, end_minute: u16) -> ProcessWorkCalendar {
        ProcessWorkCalendar {
            name: "Private working calendar".into(),
            weekly_windows: vec![WorkWindow {
                weekday,
                start_minute,
                end_minute,
            }],
            manual_days_off: Vec::new(),
            holiday_policy: HolidayPolicy::None,
        }
    }

    fn office() -> ProcessCalendarPin {
        let calendar = crate::processes::human_tasks::office_hours();
        mint_calendar_pin(&calendar, "Europe/Warsaw").unwrap()
    }

    #[test]
    fn canonical_digest_is_deterministic_and_full_retained_provenance_cannot_be_forged() {
        let pin = mint_calendar_pin(&calendar(1, 540, 1020), "Europe/Warsaw").unwrap();
        assert_eq!(
            pin.sha256,
            "72d3b30270ba4619d6dbc098b488e52242d68fa13feb44f70be7f5d3b1d54f65"
        );
        assert_eq!(
            pin,
            mint_calendar_pin(&pin.calendar, "Europe/Warsaw").unwrap()
        );
        let mut mutants = Vec::new();
        let mut altered = pin.clone();
        altered.timezone_data.transitions.pop();
        mutants.push(altered);
        let mut altered = pin.clone();
        altered.timezone_data.initial_offset_seconds += 1;
        mutants.push(altered);
        let mut altered = pin.clone();
        altered.timezone_data.horizon_end_ms -= 1000;
        mutants.push(altered);
        let mut altered = pin.clone();
        altered.timezone_data.source_url.push_str("?forged");
        mutants.push(altered);
        let mut altered = pin.clone();
        altered.timezone_data.source_sha256 = "0".repeat(64);
        mutants.push(altered);
        let mut altered = pin.clone();
        altered.timezone_data.release_id = "2027a".into();
        mutants.push(altered);
        let mut altered = pin.clone();
        altered.legal_release.rules.pop();
        mutants.push(altered);
        let mut altered = pin.clone();
        altered.legal_release.as_of_date = "2026-10-03".into();
        mutants.push(altered);
        let mut altered = pin.clone();
        altered.legal_release.sources[0].sha256 = "0".repeat(64);
        mutants.push(altered);
        for mut altered in mutants {
            altered.sha256 = pin_digest(&altered).unwrap();
            assert!(verify_calendar_pin(&altered).is_err());
        }
        let mut changed_digest = pin.clone();
        changed_digest.sha256 = "A".repeat(64);
        assert!(verify_calendar_pin(&changed_digest).is_err());
        assert_eq!(pin.legal_release.sources.len(), 3);
        assert_eq!(pin.legal_release.rules.len(), 15);
        assert_eq!(
            pin.legal_release.audit_manifest_sha256,
            digest(data::LEGAL_AUDIT_JSON)
        );
    }

    #[test]
    fn warsaw_and_lord_howe_gap_fold_count_utc_seconds_and_policy_none_is_explicit() {
        let warsaw = mint_calendar_pin(&calendar(7, 60, 240), "Europe/Warsaw").unwrap();
        assert_eq!(
            working_due(&warsaw, at("2026-03-29T00:00:00Z"), 7200).unwrap(),
            at("2026-03-29T02:00:00Z")
        );
        let fold = mint_calendar_pin(&calendar(7, 135, 150), "Europe/Warsaw").unwrap();
        assert_eq!(
            working_due(&fold, at("2026-10-25T00:15:00Z"), 1200).unwrap(),
            at("2026-10-25T01:20:00Z")
        );
        let howe = mint_calendar_pin(&calendar(7, 105, 135), "Australia/Lord_Howe").unwrap();
        assert_eq!(
            working_due(&howe, at("2026-04-04T14:45:00Z"), 2700).unwrap(),
            at("2026-04-04T15:45:00Z")
        );
        assert_eq!(
            working_due(&howe, at("2026-10-03T15:15:00Z"), 1800).unwrap(),
            at("2026-10-10T15:00:00Z")
        );
        let mut statutory = warsaw.calendar.clone();
        statutory.holiday_policy = HolidayPolicy::PolandStatutory;
        let statutory = mint_calendar_pin(&statutory, "Europe/Warsaw").unwrap();
        assert!(working_due(&statutory, at("2026-03-29T00:00:00Z"), 1)
            .unwrap_err()
            .to_string()
            .contains("horizon"));
    }

    #[test]
    fn work_that_arrives_after_closing_time_is_counted_from_the_next_opening() {
        let pin = office();
        for (arrived, counted_from) in [
            // Friday, a minute before closing and at closing.
            ("2026-12-18T15:59:00+01:00", "2026-12-18T15:59:00+01:00"),
            ("2026-12-18T16:00:00+01:00", "2026-12-21T08:00:00+01:00"),
            ("2026-12-19T14:20:00+01:00", "2026-12-21T08:00:00+01:00"),
            // Christmas and the weekend after it.
            ("2026-12-23T17:00:00+01:00", "2026-12-28T08:00:00+01:00"),
            // New Year is a Friday.
            ("2026-12-31T16:00:00+01:00", "2027-01-04T08:00:00+01:00"),
            ("2026-12-21T06:15:00+01:00", "2026-12-21T08:00:00+01:00"),
        ] {
            assert_eq!(next_opening(&pin, at(arrived)).unwrap(), at(counted_from), "{arrived}");
        }
    }

    #[test]
    fn working_time_between_two_moments_leaves_out_nights_and_days_off() {
        let pin = office();
        let hours = |from: &str, until: &str| {
            working_between(&pin, at(from), at(until)).unwrap() / 3_600_000
        };
        assert_eq!(hours("2026-12-23T11:00:00+01:00", "2027-01-04T12:00:00+01:00"), 41);
        assert_eq!(hours("2026-12-19T09:00:00+01:00", "2026-12-20T18:00:00+01:00"), 0);
        assert_eq!(hours("2026-12-22T12:00:00+01:00", "2026-12-22T09:00:00+01:00"), 0);
        assert_eq!(
            days_off_between(
                &pin,
                at("2026-12-23T11:00:00+01:00"),
                at("2026-12-28T09:00:00+01:00")
            )
            .unwrap()
            .len(),
            4
        );
        // The clock goes forward on 28 March 2027; the local hour stays.
        assert_eq!(
            calendar_days_later(&pin, at("2027-03-26T09:30:00+01:00"), 3).unwrap(),
            at("2027-03-29T09:30:00+02:00")
        );
    }
}
