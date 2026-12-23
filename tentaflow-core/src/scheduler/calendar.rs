// ===== File: scheduler/calendar.rs - the rule of a schedule and the instants it gives =====
//
// A rule is stored as a kind and an expression:
//   once      an RFC 3339 instant
//   interval  `90s`, `15m`, `2h`, `1d`
//   cron      `minute hour day * weekdays`, where the day of the month or the
//             days of the week are a `*`; weekdays are a list, 0 and 7 = Sunday
//
// The hour of a `cron` rule is the one on the clock in the zone of the
// schedule, so it stays the same when the clocks change (`local_to_utc`).
// Unlike in cron, a day the month does not have means its last day.

use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, Datelike, Days as CalendarDays, Duration, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;

use crate::project_studio::schedules::{local_to_utc, parse_timezone};

const LONGEST_INTERVAL_SECONDS: i64 = 365 * 86_400;
/// Two months in a row hold every day of the month a rule may name.
const DAYS_TO_LOOK_AT: u64 = 62;

#[derive(Debug, Clone, PartialEq)]
pub enum Rule {
    Once(DateTime<Utc>),
    Every(Duration),
    At {
        days: Days,
        time: NaiveTime,
        zone: Tz,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Days {
    All,
    /// Bit 0 is Monday.
    OfWeek(u8),
    OfMonth(u32),
}

impl Days {
    fn contains(self, date: NaiveDate) -> bool {
        match self {
            Self::All => true,
            Self::OfWeek(days) => days >> date.weekday().num_days_from_monday() & 1 == 1,
            Self::OfMonth(day) => {
                let last = date
                    .succ_opt()
                    .is_none_or(|next| next.month() != date.month());
                date.day() == day || (last && date.day() < day)
            }
        }
    }
}

impl Rule {
    pub fn parse(kind: &str, expression: &str, timezone: &str) -> Result<Self> {
        let expression = expression.trim();
        match kind {
            "once" => {
                let at = DateTime::parse_from_rfc3339(expression)
                    .context("a one-time schedule needs an RFC 3339 instant")?;
                Ok(Self::Once(at.with_timezone(&Utc)))
            }
            "interval" => Ok(Self::Every(parse_interval(expression)?)),
            "cron" => {
                let (days, time) = parse_cron(expression)?;
                Ok(Self::At {
                    days,
                    time,
                    zone: parse_timezone(timezone)?,
                })
            }
            other => bail!("unknown kind of schedule '{other}'"),
        }
    }

    /// The first start of a schedule that has none planned.
    pub fn first(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Once(at) => Some(*at),
            Self::Every(step) => now.checked_add_signed(*step),
            Self::At { .. } => self.next_day(now),
        }
    }

    /// The start that follows the one planned for `planned`. The ones that
    /// passed since are left out: a server that was off makes up for one start,
    /// not for all of them.
    pub fn after(&self, planned: DateTime<Utc>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Once(_) => None,
            Self::Every(step) => {
                let passed = (now - planned).num_seconds().max(0) / step.num_seconds();
                let ahead = step.num_seconds().checked_mul(passed + 1)?;
                planned.checked_add_signed(Duration::seconds(ahead))
            }
            Self::At { .. } => self.next_day(now.max(planned)),
        }
    }

    /// The next `count` starts, for the screen: only the server knows how it
    /// reads the rule around a change of the clocks.
    pub fn preview(&self, now: DateTime<Utc>, count: usize) -> Vec<DateTime<Utc>> {
        std::iter::successors(self.first(now), |last| self.after(*last, *last))
            .take(count)
            .collect()
    }

    fn next_day(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let Self::At { days, time, zone } = self else {
            return None;
        };
        let today = after.with_timezone(zone).date_naive();
        (0..=DAYS_TO_LOOK_AT)
            .filter_map(|ahead| today.checked_add_days(CalendarDays::new(ahead)))
            .filter(|date| days.contains(*date))
            .filter_map(|date| local_to_utc(*zone, date, *time))
            .find(|at| *at > after)
    }
}

fn parse_interval(expression: &str) -> Result<Duration> {
    let digits = expression.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &expression[digits.len()..] {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        other => bail!("unknown unit of time '{other}'"),
    };
    let seconds = digits
        .trim()
        .parse::<i64>()
        .ok()
        .and_then(|count| count.checked_mul(unit))
        .context("an interval is a number with s, m, h or d")?;
    ensure!(
        (1..=LONGEST_INTERVAL_SECONDS).contains(&seconds),
        "an interval lies between a second and 365 days"
    );
    Ok(Duration::seconds(seconds))
}

fn parse_cron(expression: &str) -> Result<(Days, NaiveTime)> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let [minute, hour, day, "*", weekdays] = fields[..] else {
        bail!("a daily schedule is written as 'minute hour day * weekdays'");
    };
    let number = |text: &str| text.parse::<u32>().context("not a number");
    let time = NaiveTime::from_hms_opt(number(hour)?, number(minute)?, 0)
        .context("there is no such hour")?;
    let days = match (day, weekdays) {
        ("*", "*") => Days::All,
        ("*", list) => {
            let mut days = 0;
            for weekday in list.split(',') {
                let weekday = number(weekday)?;
                ensure!(weekday <= 7, "there is no such day of the week");
                days |= 1 << ((weekday + 6) % 7);
            }
            Days::OfWeek(days)
        }
        (day, "*") => {
            let day = number(day)?;
            ensure!((1..=31).contains(&day), "there is no such day of the month");
            Days::OfMonth(day)
        }
        _ => bail!("a schedule names a day of the month or days of the week, not both"),
    };
    Ok((days, time))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().to_utc()
    }

    /// The next starts after `now`, on the clock in Warsaw.
    fn starts(expression: &str, now: &str, count: usize) -> Vec<String> {
        let zone = chrono_tz::Europe::Warsaw;
        Rule::parse("cron", expression, "Europe/Warsaw")
            .unwrap()
            .preview(at(now), count)
            .iter()
            .map(|at| {
                at.with_timezone(&zone)
                    .format("%a %d.%m %H:%M %z")
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn the_hour_stays_the_same_when_the_clocks_change() {
        // Clocks go forward on 28.03.2027 at 2:00 and back on 31.10.2027 at 3:00.
        assert_eq!(
            starts("0 7 * * *", "2027-03-27T12:00:00Z", 2),
            ["Sun 28.03 07:00 +0200", "Mon 29.03 07:00 +0200"]
        );
        // 2:30 does not exist that day, and twice exists in the autumn.
        assert_eq!(
            starts("30 2 * * *", "2027-03-27T12:00:00Z", 2),
            ["Sun 28.03 03:30 +0200", "Mon 29.03 02:30 +0200"]
        );
        assert_eq!(
            starts("30 2 * * *", "2027-10-30T12:00:00Z", 2),
            ["Sun 31.10 02:30 +0200", "Mon 01.11 02:30 +0100"]
        );
    }

    #[test]
    fn a_day_the_month_does_not_have_is_its_last_day() {
        assert_eq!(
            starts("0 6 31 * *", "2027-01-31T12:00:00Z", 4),
            [
                "Sun 28.02 06:00 +0100",
                "Wed 31.03 06:00 +0200",
                "Fri 30.04 06:00 +0200",
                "Mon 31.05 06:00 +0200"
            ]
        );
        assert_eq!(
            starts("0 6 29 * *", "2028-02-01T12:00:00Z", 2),
            ["Tue 29.02 06:00 +0100", "Wed 29.03 06:00 +0200"]
        );
    }

    #[test]
    fn chosen_days_of_the_week() {
        // 23.12.2026 is a Wednesday, 7:00 in Warsaw has already passed.
        let expected = [
            "Fri 25.12 07:00 +0100",
            "Sun 27.12 07:00 +0100",
            "Wed 30.12 07:00 +0100",
        ];
        for days in ["3,5,0", "3,5,7"] {
            let rule = format!("0 7 * * {days}");
            assert_eq!(starts(&rule, "2026-12-23T08:00:00Z", 3), expected);
        }
    }

    #[test]
    fn a_server_that_was_off_makes_up_for_one_start() {
        let every = Rule::parse("interval", "15m", "").unwrap();
        // Planned for 3:00, back at 7:12: the rhythm of the minutes is kept.
        assert_eq!(
            every.after(at("2027-01-04T03:00:00Z"), at("2027-01-04T07:12:00Z")),
            Some(at("2027-01-04T07:15:00Z"))
        );
        let daily = Rule::parse("cron", "0 3 * * *", "UTC").unwrap();
        assert_eq!(
            daily.after(at("2027-01-04T03:00:00Z"), at("2027-01-09T07:12:00Z")),
            Some(at("2027-01-10T03:00:00Z"))
        );
        let once = Rule::parse("once", "2027-01-04T03:00:00Z", "").unwrap();
        assert_eq!(
            once.first(at("2027-01-09T07:12:00Z")),
            Some(at("2027-01-04T03:00:00Z"))
        );
        assert_eq!(
            once.after(at("2027-01-04T03:00:00Z"), at("2027-01-09T07:12:00Z")),
            None
        );
    }

    #[test]
    fn a_rule_that_never_fits_is_refused() {
        for (kind, expression) in [
            ("cron", "0 25 * * *"),
            ("cron", "0 7 32 * *"),
            ("cron", "0 7 * * 8"),
            ("cron", "0 7 1 * 1"),
            ("cron", "0 7 * 2 *"),
            ("cron", "0 7 * *"),
            ("interval", "0m"),
            ("interval", "366d"),
            ("interval", "9223372036854775807d"),
            ("interval", "15 minut"),
            ("interval", "ż"),
            ("once", "jutro"),
            ("weekly", "1"),
        ] {
            assert!(
                Rule::parse(kind, expression, "UTC").is_err(),
                "{kind} {expression}"
            );
        }
        assert!(Rule::parse("cron", "0 7 * * *", "Mars/Olympus").is_err());
    }
}
