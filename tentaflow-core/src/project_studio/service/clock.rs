// ============ File: project_studio/service/clock.rs - the deadlines of a service report ============

use anyhow::{Context, Result};
use chrono::Datelike;
use tentaflow_protocol::processes::ProcessCalendarPin;
use tentaflow_protocol::project_studio::service::{
    ServiceCategory, ServiceClockWire, ServiceSettings, ServiceTarget, ServiceTerms,
    ServiceTimeUnit,
};

use crate::processes::calendar;

const MINUTE_MS: i64 = 60_000;
const CALENDAR_DAY_MINUTES: u32 = 24 * 60;

/// The times of the contract and the calendar they are counted in.
pub struct Clock {
    settings: ServiceSettings,
    pin: ProcessCalendarPin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadline {
    pub from_ms: i64,
    /// A quarter of the time is left from here on.
    pub warn_ms: i64,
    pub due_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadlines {
    pub counted_from_ms: i64,
    pub reaction: Deadline,
    pub workaround_due_ms: i64,
    pub repair: Deadline,
    pub repair_due_before_workaround_ms: Option<i64>,
}

impl Clock {
    pub fn new(settings: ServiceSettings, timezone: &str) -> Result<Self> {
        let pin = calendar::mint_calendar_pin(&settings.calendar, timezone)?;
        Ok(Self { settings, pin })
    }

    /// A report nobody has judged yet is watched as if it were critical.
    pub fn terms(&self, category: Option<ServiceCategory>) -> &ServiceTerms {
        match category {
            None | Some(ServiceCategory::Critical) => &self.settings.critical,
            Some(ServiceCategory::Serious) => &self.settings.serious,
            Some(ServiceCategory::Low) => &self.settings.low,
        }
    }

    /// From when a report that came at `arrived_ms` is counted.
    pub fn counted_from(&self, arrived_ms: i64) -> Result<i64> {
        calendar::next_opening(&self.pin, arrived_ms)
    }

    pub fn deadlines(
        &self,
        category: Option<ServiceCategory>,
        arrived_ms: i64,
        workaround_ms: Option<i64>,
    ) -> Result<Deadlines> {
        let terms = self.terms(category);
        let from = self.counted_from(arrived_ms)?;
        let first = self.deadline(from, terms.repair, terms.unit)?;
        // A workaround given in time buys the repair the time it may stand in
        // for it, and never takes any away.
        let extended = match workaround_ms.filter(|at| *at <= first.due_ms) {
            Some(at) => Some(self.deadline(at, terms.workaround_lasts, terms.unit)?)
                .filter(|extended| extended.due_ms > first.due_ms),
            None => None,
        };
        Ok(Deadlines {
            counted_from_ms: from,
            reaction: self.deadline(from, terms.reaction, terms.unit)?,
            workaround_due_ms: self.deadline(from, terms.workaround, terms.unit)?.due_ms,
            repair: extended.unwrap_or(first),
            repair_due_before_workaround_ms: extended.map(|_| first.due_ms),
        })
    }

    fn deadline(&self, from_ms: i64, amount: u32, unit: ServiceTimeUnit) -> Result<Deadline> {
        let hour_seconds = 60 * 60;
        let seconds = match unit {
            ServiceTimeUnit::WorkingHours => amount.checked_mul(hour_seconds),
            ServiceTimeUnit::WorkingDays => {
                amount.checked_mul(calendar::working_day_seconds(&self.pin.calendar))
            }
            ServiceTimeUnit::CalendarDays => {
                let due_ms = calendar::calendar_days_later(&self.pin, from_ms, amount)?;
                let warn_ms = from_ms + (due_ms - from_ms) / 4 * 3;
                return Ok(Deadline {
                    from_ms,
                    warn_ms,
                    due_ms,
                });
            }
        }
        .context("the time of a service report is too long")?;
        Ok(Deadline {
            from_ms,
            warn_ms: calendar::working_due(&self.pin, from_ms, seconds / 4 * 3)?,
            due_ms: calendar::working_due(&self.pin, from_ms, seconds)?,
        })
    }

    /// Whole minutes between two instants, of the time this unit counts.
    pub fn minutes_between(
        &self,
        unit: ServiceTimeUnit,
        from_ms: i64,
        until_ms: i64,
    ) -> Result<i64> {
        Ok(self.counted_ms(unit, from_ms, until_ms)? / MINUTE_MS)
    }

    /// Minutes past a deadline, the begun one included: the contract counts
    /// every begun hour of an overrun, and a second after a full hour begins
    /// the next one.
    pub fn minutes_late(&self, unit: ServiceTimeUnit, due_ms: i64, until_ms: i64) -> Result<i64> {
        Ok((self.counted_ms(unit, due_ms, until_ms)? + MINUTE_MS - 1) / MINUTE_MS)
    }

    fn counted_ms(&self, unit: ServiceTimeUnit, from_ms: i64, until_ms: i64) -> Result<i64> {
        match unit {
            ServiceTimeUnit::CalendarDays => Ok((until_ms - from_ms).max(0)),
            _ => calendar::working_between(&self.pin, from_ms, until_ms),
        }
    }

    pub fn day_minutes(&self, unit: ServiceTimeUnit) -> u32 {
        match unit {
            ServiceTimeUnit::CalendarDays => CALENDAR_DAY_MINUTES,
            _ => calendar::working_day_seconds(&self.pin.calendar) / 60,
        }
    }

    /// The days of the next two weeks on which nobody works although the
    /// weekday is a working one.
    pub fn coming_days_off(&self, now_ms: i64) -> Result<Vec<String>> {
        let until_ms = calendar::calendar_days_later(&self.pin, now_ms, 14)?;
        let windows = &self.pin.calendar.weekly_windows;
        Ok(calendar::days_off_between(&self.pin, now_ms, until_ms)?
            .into_iter()
            .filter(|day| {
                let weekday = day.weekday().number_from_monday();
                windows
                    .iter()
                    .any(|window| u32::from(window.weekday) == weekday)
            })
            .map(|day| day.format("%Y-%m-%d").to_string())
            .collect())
    }

    /// When today ends for the people who work by this calendar.
    pub fn midnight(&self, now_ms: i64) -> Result<i64> {
        calendar::end_of_day(&self.pin, now_ms)
    }

    /// What the running deadline says at `now_ms`.
    pub fn reading(
        &self,
        category: Option<ServiceCategory>,
        target: ServiceTarget,
        deadline: Deadline,
        now_ms: i64,
    ) -> Result<ServiceClockWire> {
        let unit = self.terms(category).unit;
        let Deadline {
            from_ms, due_ms, ..
        } = deadline;
        let left_minutes = if due_ms >= now_ms {
            self.minutes_between(unit, now_ms, due_ms)?
        } else {
            -self.minutes_between(unit, due_ms, now_ms)?
        };
        let over_days_off = unit != ServiceTimeUnit::CalendarDays
            && due_ms > now_ms
            && !calendar::days_off_between(&self.pin, now_ms, due_ms)?.is_empty();
        Ok(ServiceClockWire {
            target,
            due_ms,
            left_minutes,
            total_minutes: self.minutes_between(unit, from_ms, due_ms)?,
            day_minutes: self.day_minutes(unit),
            unit,
            over_days_off,
        })
    }
}
