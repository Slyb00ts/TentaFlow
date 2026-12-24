// =============================================================================
// File: tentaflow-view/src/calendar/hours.rs
// Purpose: Days side by side with their hours: whole days in a row on top, the
//          rest as blocks as long as they last, beside each other when they meet.
// =============================================================================

use crate::cards::rolling;
use crate::node::{boxed, text, Kind, Node, On, Phase, Place, Str};

use super::{Calendar, CalendarMsg, Happens, Part, DAY, HOUR};

/// Heads of the days, and one line of the row of whole days.
const HEADS: f64 = 44.0;
const BAR: f64 = 24.0;
/// Shorter ones are drawn this long, or nobody could read or press them.
const LEAST: i64 = 26;

/// A place among the ones it meets: which part of the width, and how many parts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Beside {
    pub at: usize,
    pub of: usize,
    pub wide: usize,
}

/// Blocks (beginning, end), sorted by the beginning, stand beside each other
/// where they meet. The last one of a group takes the room nobody needs.
pub(crate) fn pack(blocks: &[(i64, i64)]) -> Vec<Beside> {
    let mut places = vec![Beside { at: 0, of: 1, wide: 1 }; blocks.len()];
    let mut start = 0;
    while start < blocks.len() {
        // The group goes on while the next one begins before all have ended.
        let mut until = blocks[start].1;
        let mut end = start + 1;
        while end < blocks.len() && blocks[end].0 < until {
            until = until.max(blocks[end].1);
            end += 1;
        }
        let mut ends: Vec<i64> = Vec::new();
        for nth in start..end {
            let at = ends.iter().position(|own| *own <= blocks[nth].0).unwrap_or(ends.len());
            if at == ends.len() {
                ends.push(0);
            }
            ends[at] = blocks[nth].1;
            places[nth].at = at;
        }
        let of = ends.len();
        for nth in start..end {
            let meets = |other: usize| other != nth && blocks[other].0 < blocks[nth].1 && blocks[other].1 > blocks[nth].0;
            let next = (start..end).filter(|other| meets(*other) && places[*other].at > places[nth].at).map(|other| places[other].at).min().unwrap_or(of);
            places[nth] = Beside { of, wide: next - places[nth].at, ..places[nth] };
        }
        start = end;
    }
    places
}

/// Lines for bars over days (first, last), sorted by the first day.
pub(crate) fn stack(bars: &[(i64, i64)]) -> Vec<usize> {
    let mut ends: Vec<i64> = Vec::new();
    bars.iter()
        .map(|(first, last)| {
            let at = ends.iter().position(|end| end < first).unwrap_or(ends.len());
            if at == ends.len() {
                ends.push(0);
            }
            ends[at] = *last;
            at
        })
        .collect()
}

impl Calendar {
    /// Pixels of one hour.
    pub(super) fn hour(&self) -> f64 {
        if self.narrow() { 54.0 } else { 46.0 }
    }

    fn y_of(&self, minute: i64) -> f64 {
        (minute as f64 / HOUR as f64 * self.hour()).round()
    }

    pub(super) fn hours(&self) -> Node<CalendarMsg> {
        let (first, end) = self.span();
        let all = self.all();
        let many = (end - first) as usize;
        let (whole, lines) = self.whole_days(&all, first, end);
        let one = many == 1;
        let heads = (!one).then(|| boxed("tv-hours__heads").child(boxed("tv-hours__gutter")).child(boxed(self.turned("tv-hours__row")).key(format!("heads{first}")).all((first..end).map(|day| self.day_head(day)))));
        let top = boxed("tv-hours__top").key("top").maybe(heads).child(boxed("tv-hours__heads").child(text("tv-hours__gutter is-words", self.locale.t("cal.whole"))).child(whole));
        let room = if one { 0.0 } else { HEADS } + (lines.clamp(1, 4) as f64 * BAR + 6.0).max(35.0);

        let now = self.locale.present().filter(|now| (first..end).contains(&self.locale.day_of(*now)));
        // The hour that would be under the present one gives way to it.
        let free = |hour: i64| now.is_none_or(|now| (self.y_of(hour * HOUR) - self.y_of(self.locale.minute_of(now))).abs() > 15.0);
        let labels = (1..24).filter(|hour| free(*hour)).map(|hour| text("tv-hours__label", format!("{hour}:00")).place(Place::Var("--top", format!("{}px", hour as f64 * self.hour()))));
        let gutter = boxed("tv-hours__gutter").key("gutter").attr("aria-hidden", "true").all(labels).maybe(now.map(|now| {
            let y = self.y_of(self.locale.minute_of(now));
            text("tv-hours__now", self.time(now)).key("now").place(Place::Var("--top", format!("{y}px")))
        }));
        let cols = boxed(self.turned("tv-hours__cols"))
            .key(format!("days{first}/{many}"))
            .all((first..end).map(|day| self.column(&all, day)))
            .maybe(self.held(first, many))
            .maybe(self.written(first, many));
        boxed("tv-hours")
            .key("days")
            .place(Place::Var("--hour", format!("{}px", self.hour())))
            .place(Place::Var("--many", many.to_string()))
            .place(Place::Var("--room", format!("{room}px")))
            .maybe((one && self.narrow()).then(|| self.strip(&all)))
            .child(boxed("tv-hours__scroll").key("hours").child(top).child(boxed("tv-hours__body").key("body").child(gutter).child(cols)))
    }

    fn day_head(&self, day: i64) -> Node<CalendarMsg> {
        let today = self.today() == Some(day);
        let weekend = self.locale.weekday(day) > 4;
        let class = match (today, weekend) {
            (true, _) => "tv-hours__day is-today",
            (_, true) => "tv-hours__day is-free",
            _ => "tv-hours__day",
        };
        Node::new(Kind::Button, class)
            .key(format!("head/{day}"))
            .attr("aria-label", self.locale.long_day(day))
            .child(text("", self.locale.weekday_name(day)))
            .child(text("tv-hours__date", self.locale.date(day).0.to_string()))
            .sends(On::Press, CalendarMsg::Day { day, open: true })
    }

    /// The week of a phone: one press goes to the day.
    fn strip(&self, all: &[Happens]) -> Node<CalendarMsg> {
        let monday = self.monday();
        boxed("tv-strip").key("strip").child(boxed(self.turned("tv-strip__days")).key(format!("strip{monday}")).all((monday..monday + 7).map(|day| {
            let (on, today) = (day == self.day, self.today() == Some(day));
            let busy = all.iter().any(|own| { let (first, last) = self.days_of(own); (first..=last).contains(&day) });
            let class = match (on, today) {
                (true, true) => "tv-strip__day is-today is-on",
                (true, _) => "tv-strip__day is-on",
                (_, true) => "tv-strip__day is-today",
                _ => "tv-strip__day",
            };
            Node::new(Kind::Button, class)
                .key(format!("strip/{day}"))
                .attr("aria-label", self.locale.long_day(day))
                .attr("aria-pressed", if on { "true" } else { "false" })
                .child(text("", self.locale.weekday_name(day)))
                .child(text("tv-strip__date", self.locale.date(day).0.to_string()))
                .child(boxed(if busy { "tv-strip__dot is-busy" } else { "tv-strip__dot" }))
                .sends(On::Press, CalendarMsg::Day { day, open: false })
        })))
    }

    /// The row of whole days, and how many lines it takes.
    fn whole_days(&self, all: &[Happens], first: i64, end: i64) -> (Node<CalendarMsg>, usize) {
        let mut own: Vec<(&Happens, i64, i64)> = all.iter().filter(|own| self.is_long(own)).map(|own| { let (from, to) = self.days_of(own); (own, from.max(first), to.min(end - 1)) }).filter(|(_, from, to)| from <= to).collect();
        own.sort_by_key(|(_, from, to)| (*from, from - to));
        let lines = stack(&own.iter().map(|(_, from, to)| (*from, *to)).collect::<Vec<_>>());
        let many = lines.iter().max().map_or(0, |most| most + 1);
        let bars = own.iter().zip(&lines).map(|((own, from, to), line)| self.bar(own, first, *from, *to, line + 1));
        let row = boxed("tv-hours__row is-whole")
            .key(format!("whole{first}"))
            .place(Place::Var("--lines", many.max(1).to_string()))
            .all((first..end).map(|day| {
                boxed(if self.is_target(day) { "tv-hours__free is-over" } else { "tv-hours__free" })
                    .key(format!("whole/{day}"))
                    .place(Place::Var("--col", (day - first + 1).to_string()))
                    .on(On::Over, move |event| Some(if event.phase == Phase::Move { CalendarMsg::OverDay(day) } else { CalendarMsg::Nowhere }))
            }))
            .all(bars);
        (row, many)
    }

    /// One of the days the carried event would take.
    pub(super) fn is_target(&self, day: i64) -> bool {
        self.hand.as_ref().filter(|hand| hand.days || hand.keys && self.is_long(&hand.now)).is_some_and(|hand| { let (first, last) = self.days_of(&hand.now); (first..=last).contains(&day) })
    }

    /// An event as a bar over its days.
    pub(super) fn bar(&self, own: &Happens, first: i64, from: i64, to: i64, line: usize) -> Node<CalendarMsg> {
        let (begins, ends) = self.days_of(own);
        let long = self.is_long(own);
        let mut class = String::from(if long { "tv-event" } else { "tv-event is-timed" });
        for (on, name) in [(from > begins, " is-from-before"), (to < ends, " is-going-on"), (self.is_held(&own.id), " is-away"), (self.is_open(own), " is-open")] {
            if on {
                class.push_str(name);
            }
        }
        let held = self.is_held(&own.id);
        let node = boxed(class)
            .place(Place::Var("--col", (from - first + 1).to_string()))
            .place(Place::Var("--span", (to - from + 1).to_string()))
            .place(Place::Var("--line", line.to_string()))
            .attr_if(!held, "settles", self.settles(&own.id, from))
            .maybe((!long).then(|| boxed("tv-dot")))
            .maybe((!long).then(|| text("tv-event__time", self.time(own.from))))
            .child(text("tv-event__name", own.title.clone()))
            .maybe(Self::icon_of(own));
        self.acts(node, own, from)
    }

    pub(super) fn is_open(&self, own: &Happens) -> bool {
        self.open.as_ref().is_some_and(|(id, _)| *id == own.id)
    }

    /// The part of an event that falls on the day, in minutes.
    fn part_of(&self, own: &Happens, day: i64) -> Option<(i64, i64)> {
        let (from, to) = (self.locale.day_of(own.from), self.locale.day_of(own.to));
        if from > day || to < day || to == day && from < day && self.locale.minute_of(own.to) == 0 {
            return None;
        }
        let begin = if from < day { 0 } else { self.locale.minute_of(own.from) };
        let end = if to > day { DAY } else { self.locale.minute_of(own.to) };
        Some((begin, end.max(begin)))
    }

    fn column(&self, all: &[Happens], day: i64) -> Node<CalendarMsg> {
        let mut own: Vec<(&Happens, i64, i64)> = all.iter().filter(|own| !self.is_long(own)).filter_map(|own| self.part_of(own, day).map(|(from, to)| (own, from, to))).collect();
        own.sort_by_key(|(_, from, to)| (*from, from - to));
        // What is drawn longer than it lasts must not lie on the next one.
        let places = pack(&own.iter().map(|(_, from, to)| (*from, (*to).max(from + LEAST))).collect::<Vec<_>>());
        let today = self.today() == Some(day);
        let class = match (today, self.locale.weekday(day) > 4) {
            (true, _) => "tv-hours__col is-today",
            (_, true) => "tv-hours__col is-free",
            _ => "tv-hours__col",
        };
        let line = today.then(|| self.locale.present()).flatten().map(|now| {
            boxed("tv-hours__line").key("line").attr("aria-hidden", "true").place(Place::Var("--top", format!("{}px", self.y_of(self.locale.minute_of(now)))))
        });
        boxed(class)
            .key(format!("day/{day}"))
            .attr("lifts", "")
            .attr("role", "group")
            .attr("aria-label", self.locale.long_day(day))
            .on(On::Over, move |event| {
                let minute = (event.in_y / event.height.max(1.0) * DAY as f64) as i64;
                Some(if event.phase == Phase::Move { CalendarMsg::OverHours { day, minute } } else { CalendarMsg::Nowhere })
            })
            .on(On::Drag, move |event| Some(CalendarMsg::Draw { day, event: std::rc::Rc::new(event.clone()) }))
            .on(On::Press, move |event| {
                let minute = (event.in_y / event.height.max(1.0) * DAY as f64) as i64;
                event.own.then_some(CalendarMsg::Empty { day, minute })
            })
            .all(own.iter().zip(places).map(|((own, from, to), place)| self.block(own, day, (*from, *to), place)))
            .maybe(line)
    }

    fn block(&self, own: &Happens, day: i64, (from, to): (i64, i64), place: Beside) -> Node<CalendarMsg> {
        let held = self.is_held(&own.id);
        let share = 100.0 / place.of as f64;
        // Beside others in a narrow day only the beginning can be read.
        let (first, end) = self.span();
        let thin = end - first > 1 && place.wide * 2 < place.of;
        let node = self
            .sheet(own, from, to, if thin { self.time(own.from) } else { self.hours_of(own) })
            .place(Place::Var("--left", format!("{:.3}", place.at as f64 * share)))
            .place(Place::Var("--wide", format!("{:.3}", place.wide as f64 * share)))
            .attr_if(!held, "settles", self.settles(&own.id, if self.locale.day_of(own.from) == day { 0 } else { day }));
        let mut node = self.acts(node, own, day);
        if thin && self.narrow() {
            node.class = format!("{} is-thin", node.class).into();
        }
        if held {
            node.class = format!("{} is-away", node.class).into();
        }
        if self.is_open(own) {
            node.class = format!("{} is-open", node.class).into();
        }
        let ends_here = self.locale.day_of(own.to) == day;
        if self.can_move(own) && ends_here {
            let id = own.id.clone();
            node = node.child(boxed("tv-block__end").attr("lifts", "").attr("title", self.locale.t("cal.end")).attr("aria-hidden", "true").on(On::Drag, move |event| {
                Some(CalendarMsg::Drag { id: id.clone(), part: Part::End, event: std::rc::Rc::new(event.clone()) })
            }));
        }
        node
    }

    /// The look of a block, standing at its hours.
    fn sheet(&self, own: &Happens, from: i64, to: i64, hours: String) -> Node<CalendarMsg> {
        let high = self.y_of(to.max(from + LEAST)) - self.y_of(from) - 2.0;
        // One line, two lines, or room for where it is.
        let class = match high as i64 {
            ..=35 => "tv-block is-low",
            ..=53 => "tv-block",
            ..=71 => "tv-block is-high",
            _ => "tv-block is-tall",
        };
        boxed(class)
            .attr("data-tone", own.tone.name())
            .place(Place::Var("--top", format!("{}px", self.y_of(from))))
            .place(Place::Var("--high", format!("{high}px")))
            .child(text("tv-block__name", own.title.clone()))
            .child(text("tv-block__hours", hours))
            .maybe((!own.note.is_empty()).then(|| text("tv-block__note", own.note.clone())))
    }

    /// What is carried, on the hours it would get.
    fn held(&self, first: i64, many: usize) -> Option<Node<CalendarMsg>> {
        let hand = self.hand.as_ref().filter(|hand| !hand.days && !(hand.keys && self.is_long(&hand.now)))?;
        let sheet = self.over(&hand.now, first, many)?.key("hand");
        Some(match &hand.id {
            Some(id) => sheet.attr("settles", self.settles(id, 0)),
            None => sheet,
        })
    }

    fn written(&self, first: i64, many: usize) -> Option<Node<CalendarMsg>> {
        let draft = self.draft.as_ref().filter(|draft| !draft.whole)?;
        let title: Str = if draft.title.trim().is_empty() { self.locale.t("cal.new").into() } else { draft.title.as_str().into() };
        let own = Happens { id: crate::data::Id::Number(0), title, note: "".into(), tone: self.tone_of(draft.kind.as_deref()), from: draft.from, to: draft.to, whole: false, fixed: false };
        self.over(&own, first, many).map(|sheet| sheet.key("draft"))
    }

    /// A block over the columns, on none of them.
    fn over(&self, own: &Happens, first: i64, many: usize) -> Option<Node<CalendarMsg>> {
        let day = self.locale.day_of(own.from);
        let at = usize::try_from(day - first).ok().filter(|at| *at < many)?;
        let (from, to) = self.part_of(own, day)?;
        let mut sheet = self.sheet(own, from, to, self.hours_of(own)).attr("aria-hidden", "true").place(Place::Var("--left", format!("{:.3}", at as f64 * 100.0 / many as f64))).place(Place::Var("--wide", format!("{:.3}", 100.0 / many as f64)));
        sheet.class = format!("{} is-over", sheet.class).into();
        // The hours turn while it goes.
        if let Some(hours) = sheet.children.get_mut(1) {
            let says = self.hours_of(own);
            *hours = boxed("tv-block__hours").child(rolling(&says));
        }
        Some(sheet)
    }
}
