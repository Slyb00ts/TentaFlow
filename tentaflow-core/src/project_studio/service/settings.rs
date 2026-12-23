// ============ File: project_studio/service/settings.rs - the times of the contract, working hours and days off of a project's service ============

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use tentaflow_protocol::processes::HolidayPolicy;
use tentaflow_protocol::project_studio::service::{ServiceSettings, ServiceTerms, ServiceTimeUnit};

use super::clock::Clock;
use super::Refusal;
use crate::db::DbPool;
use crate::processes::{calendar, human_tasks};

const SETTINGS_KEY: &str = "service_settings";
/// Set in a project that came out of an archive: the original goes on watching
/// the deadlines until the owner of the copy takes them over.
const COPY_KEY: &str = "service_copy";
const MAX_AMOUNT: u32 = 365;
const MAX_REASON_BYTES: usize = 128;

pub struct SettingsChange {
    pub at_ms: i64,
    pub author_id: String,
    pub before: ServiceSettings,
    pub after: ServiceSettings,
}

/// The times of annex 11 of the contract, in office hours.
pub fn contract_settings() -> ServiceSettings {
    use ServiceTimeUnit::{WorkingDays, WorkingHours};
    let terms = |unit, reaction, repair, workaround, workaround_lasts| ServiceTerms {
        unit,
        reaction,
        repair,
        workaround,
        workaround_lasts,
    };
    ServiceSettings {
        critical: terms(WorkingHours, 16, 48, 16, 48),
        serious: terms(WorkingDays, 3, 14, 3, 14),
        low: terms(WorkingDays, 14, 30, 14, 30),
        calendar: human_tasks::office_hours(),
    }
}

pub fn read_on(conn: &Connection) -> Result<ServiceSettings> {
    Ok(match value_on(conn, SETTINGS_KEY)? {
        Some(raw) => serde_json::from_str(&raw)?,
        None => contract_settings(),
    })
}

pub fn read(pool: &DbPool) -> Result<ServiceSettings> {
    read_on(&*pool.read()?)
}

fn value_on(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM settings WHERE key=?1", [key], |row| {
            row.get(0)
        })
        .optional()?)
}

pub fn is_copy(pool: &DbPool) -> Result<bool> {
    is_copy_on(&*pool.read()?)
}

pub fn is_copy_on(conn: &Connection) -> Result<bool> {
    Ok(value_on(conn, COPY_KEY)?.as_deref() == Some("1"))
}

pub fn set_copy(pool: &DbPool, copy: bool) -> Result<()> {
    crate::project_studio::repository::set_setting(pool, COPY_KEY, if copy { "1" } else { "" })
}

/// The timezone the working hours of the organization are in.
pub fn timezone(core_db: &DbPool, org_id: &str) -> Result<String> {
    Ok(crate::services::org_structure::repo::timezone_of(
        &*core_db.read()?,
        org_id,
    )?)
}

pub fn clock(pool: &DbPool, timezone: &str) -> Result<Clock> {
    Clock::new(read(pool)?, timezone)
}

/// The settings as they are stored: days off in order, public holidays always
/// free. Refuses times and hours nothing could be counted with.
pub fn checked(mut settings: ServiceSettings) -> Result<ServiceSettings> {
    for terms in [&settings.critical, &settings.serious, &settings.low] {
        let amounts = [
            terms.reaction,
            terms.repair,
            terms.workaround,
            terms.workaround_lasts,
        ];
        if amounts
            .iter()
            .any(|amount| !(1..=MAX_AMOUNT).contains(amount))
        {
            return Err(Refusal::invalid("service_time_range")
                .with("most", MAX_AMOUNT.to_string())
                .into());
        }
    }
    let office = human_tasks::office_hours();
    settings.calendar.name = office.name;
    settings.calendar.holiday_policy = HolidayPolicy::PolandStatutory;
    settings
        .calendar
        .weekly_windows
        .sort_by_key(|window| (window.weekday, window.start_minute));
    let days_off = &mut settings.calendar.manual_days_off;
    days_off.sort_by(|a, b| a.date.cmp(&b.date));
    days_off.dedup_by(|later, earlier| later.date == earlier.date);
    for day in days_off {
        day.reason = day.reason.trim().to_string();
        if day.reason.is_empty() || day.reason.len() > MAX_REASON_BYTES {
            return Err(Refusal::invalid("service_day_off_reason").into());
        }
    }
    if let Err(error) = calendar::validate_work_calendar(&settings.calendar) {
        tracing::debug!("service hours refused: {error:#}");
        return Err(Refusal::invalid("service_hours").into());
    }
    Ok(settings)
}

pub(super) fn write_on(
    conn: &Connection,
    before: &ServiceSettings,
    after: &ServiceSettings,
    author_id: &str,
    now_ms: i64,
) -> Result<()> {
    let after_json = serde_json::to_string(after)?;
    conn.execute(
        "INSERT INTO settings(key,value) VALUES (?1,?2) \
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![SETTINGS_KEY, after_json],
    )?;
    conn.execute(
        "INSERT INTO service_settings_changes(at_ms,author_id,before_json,after_json) \
         VALUES (?1,?2,?3,?4)",
        params![
            now_ms,
            author_id,
            serde_json::to_string(before)?,
            after_json
        ],
    )?;
    Ok(())
}

/// What was changed in the settings, the latest first.
pub fn changes(pool: &DbPool) -> Result<Vec<SettingsChange>> {
    let rows: Vec<(i64, String, String, String)> = {
        let conn = pool.read()?;
        let mut stmt = conn.prepare(
            "SELECT at_ms,author_id,before_json,after_json FROM service_settings_changes \
             ORDER BY change_id DESC LIMIT 200",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    rows.into_iter()
        .map(|(at_ms, author_id, before, after)| {
            Ok(SettingsChange {
                at_ms,
                author_id,
                before: serde_json::from_str(&before)?,
                after: serde_json::from_str(&after)?,
            })
        })
        .collect()
}
