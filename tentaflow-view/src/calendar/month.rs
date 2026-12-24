// =============================================================================
// File: tentaflow-view/src/calendar/month.rs
// Purpose: A month: six weeks with bars over the days they take. On a phone the
//          days have dots, and what happens on the chosen one stands below.
// =============================================================================

use crate::node::{boxed, text, Kind, Node, On, Phase, Place};

use super::hours::stack;
use super::{Calendar, CalendarMsg, Happens, HOUR};

/// Head of the calendar with the names of the days.
const ABOVE: f64 = 82.0;
const DATE: f64 = 27.0;
const LINE: f64 = 22.0;
/// Dots of a day on a phone.
const DOTS: usize = 3;

impl Calendar {
    pub(super) fn weeks(&self) -> Node<CalendarMsg> {
        let days = self.locale.weeks(self.month());
        let all = self.all();
        let names = boxed("tv-month__names").key("names").attr("aria-hidden", "true").all(self.locale.t("weekdays").split('|').map(|name| text("", name)));
        let narrow = self.narrow();
        let pages = boxed(self.turned("tv-month__weeks")).key(format!("month{}", self.month())).all(days.chunks(7).map(|week| if narrow { self.dots(&all, week) } else { self.week(&all, week) }));
        let below = narrow.then(|| {
            let lines = self.day_list(&all, self.day);
            let empty = lines.is_empty();
            boxed("tv-month__day").key("below").attr("aria-live", "polite").child(
                boxed("tv-month__lines")
                    .key(format!("below{}", self.day))
                    .child(boxed("tv-cal__date").child(text("", self.locale.long_day(self.day))))
                    .all(lines)
                    .maybe(empty.then(|| text("tv-quiet", self.locale.t("cal.none")))),
            )
        });
        boxed("tv-month").key("month").child(names).child(pages).maybe(below)
    }

    fn class_of(&self, day: i64, inside: bool) -> String {
        let mut class = String::from("tv-month__cell");
        for (on, name) in [(!inside, " is-out"), (self.today() == Some(day), " is-today"), (self.locale.weekday(day) > 4, " is-free"), (self.is_target(day), " is-over"), (self.narrow() && day == self.day, " is-on")] {
            if on {
                class.push_str(name);
            }
        }
        class
    }

    fn week(&self, all: &[Happens], week: &[(i64, bool)]) -> Node<CalendarMsg> {
        let (first, last) = (week[0].0, week[6].0);
        let mut own: Vec<(&Happens, i64, i64)> = all.iter().map(|own| { let (from, to) = self.days_of(own); (own, from.max(first), if self.is_long(own) { to } else { from }.min(last)) }).filter(|(own, from, to)| from <= to && self.locale.day_of(own.from) <= last).collect();
        // Long ones first, so they stand in one line over all their days.
        own.sort_by_key(|(own, from, to)| (*from, !self.is_long(own), from - to, own.from));
        let lines = stack(&own.iter().map(|(_, from, to)| (*from, *to)).collect::<Vec<_>>());
        let room = (((self.height - ABOVE) / 6.0 - DATE) / LINE).floor().clamp(1.0, 8.0) as usize;
        let room = if lines.iter().any(|line| *line >= room) { room - 1 } else { room };
        let cells = week.iter().map(|(day, inside)| {
            let day = *day;
            boxed(self.class_of(day, *inside))
                .key(format!("cell/{day}"))
                .place(Place::Var("--col", (day - first + 1).to_string()))
                .on(On::Over, move |event| Some(if event.phase == Phase::Move { CalendarMsg::OverDay(day) } else { CalendarMsg::Nowhere }))
                .on(On::Press, move |event| event.own.then_some(CalendarMsg::Empty { day, minute: 9 * HOUR }))
                .child(
                    Node::new(Kind::Button, "tv-month__date")
                        .attr("aria-label", self.locale.long_day(day))
                        .says(self.locale.date(day).0.to_string())
                        .sends(On::Press, CalendarMsg::Day { day, open: true }),
                )
        });
        let more = week.iter().filter_map(|(day, _)| {
            let left = own.iter().zip(&lines).filter(|((_, from, to), line)| **line >= room && (*from..=*to).contains(day)).count();
            (left > 0).then(|| {
                Node::new(Kind::Button, "tv-month__more")
                    .key(format!("more/{day}"))
                    .place(Place::Var("--col", (day - first + 1).to_string()))
                    .place(Place::Var("--line", (room + 1).to_string()))
                    .attr("aria-label", self.locale.with("cal.more_long", &[&left.to_string()]))
                    .says(self.locale.with("cal.more", &[&left.to_string()]))
                    .sends(On::Press, CalendarMsg::Day { day: *day, open: true })
            })
        });
        let bars = own.iter().zip(&lines).filter(|(_, line)| **line < room).map(|((own, from, to), line)| self.bar(own, first, *from, *to, line + 1));
        boxed("tv-month__week").key(format!("week{first}")).all(cells).all(bars).all(more)
    }

    /// A week of a phone.
    fn dots(&self, all: &[Happens], week: &[(i64, bool)]) -> Node<CalendarMsg> {
        boxed("tv-month__week is-dots").key(format!("week{}", week[0].0)).all(week.iter().map(|(day, inside)| {
            let day = *day;
            let own = all.iter().filter(|own| { let (first, last) = self.days_of(own); (first..=last).contains(&day) }).take(DOTS);
            Node::new(Kind::Button, self.class_of(day, *inside))
                .key(format!("cell/{day}"))
                .attr("aria-label", self.locale.long_day(day))
                .attr("aria-pressed", if day == self.day { "true" } else { "false" })
                .child(text("tv-month__date", self.locale.date(day).0.to_string()))
                .child(boxed("tv-month__dots").all(own.map(|own| boxed("tv-dot").attr("data-tone", own.tone.name()))))
                .sends(On::Press, CalendarMsg::Day { day, open: false })
        }))
    }
}
