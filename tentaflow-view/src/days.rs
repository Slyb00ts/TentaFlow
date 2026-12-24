// =============================================================================
// File: tentaflow-view/src/days.rs
// Purpose: One month to choose a day from. It keeps nothing: which month is shown
//          and which day is chosen belong to whoever draws it.
// =============================================================================

use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On};

pub struct Days<'a> {
    pub locale: &'a Locale,
    /// Months since the year 0.
    pub month: i64,
    /// First and last chosen day, as days since 1970.
    pub chosen: Option<(i64, i64)>,
}

impl Days<'_> {
    /// `turn` gets the way to another month, `pick` the pressed day.
    pub fn node<M: 'static>(&self, turn: impl Fn(i64) -> M + Clone + 'static, pick: impl Fn(i64) -> M + Clone + 'static) -> Node<M> {
        let locale = self.locale;
        let today = locale.present().map(|now| locale.day_of(now));
        let arrow = |by: i64, glyph, says| {
            let turn = turn.clone();
            Node::new(Kind::Button, "tv-btn tv-btn--quiet is-bare is-small").attr("aria-label", locale.t(says)).child(icon(glyph)).on(On::Press, move |_| Some(turn(by)))
        };
        let days = locale.weeks(self.month).into_iter().map(|(day, inside)| {
            let (date, whole) = locale.date(day);
            let (first, last) = self.chosen.map_or((false, false), |(from, to)| (day == from, day == to));
            let between = self.chosen.is_some_and(|(from, to)| day > from && day < to);
            let mut class = String::from("tv-day");
            for (on, name) in [(!inside, " is-out"), (first || last, " is-on"), (between, " is-between"), (Some(day) == today, " is-today")] {
                if on {
                    class.push_str(name);
                }
            }
            let pick = pick.clone();
            Node::new(Kind::Button, class).attr("aria-label", whole).attr_if(first || last, "aria-pressed", "true").says(date.to_string()).on(On::Press, move |_| Some(pick(day)))
        });
        boxed("tv-days")
            .child(
                boxed("tv-days__head")
                    .child(arrow(-1, "chevron-left", "month.before"))
                    .child(text("tv-days__month", locale.month_name(self.month)).attr("aria-live", "polite"))
                    .child(arrow(1, "chevron-right", "month.after")),
            )
            .child(boxed("tv-days__week").attr("aria-hidden", "true").all(locale.t("weekdays").split('|').map(|name| text("", name))))
            .child(boxed("tv-days__grid").all(days))
    }
}
