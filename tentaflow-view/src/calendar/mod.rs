// =============================================================================
// File: tentaflow-view/src/calendar/mod.rs
// Purpose: The rows of a source as events: a day, a week, a month or a list. An
//          event is carried to another hour or day, pulled by its end, or drawn
//          on an empty place. This file keeps the state and answers messages;
//          hours.rs and month.rs describe how it looks.
// =============================================================================

mod hours;
mod month;

use std::collections::HashMap;
use std::rc::Rc;

use crate::busy;
use crate::data::{Answer, Change, Field, FieldKind, Filter, Id, Query, Record, Reply, Sort, Source, Test, Ticket, Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Event, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx, Effect};
use crate::toasts::Say;

#[cfg(test)]
pub(crate) use hours::{pack, stack, Beside};

/// Under this width the calendar is on a phone, or in a panel as narrow as one.
const NARROW: f64 = 640.0;
/// Events of one question; a month with more of them needs a filter.
const MOST: usize = 4000;
/// What is carried goes from quarter to quarter.
const STEP: i64 = 15;
const HOUR: i64 = 60;
const DAY: i64 = 24 * HOUR;
/// The first hour in sight when a day is opened.
const MORNING: f64 = 7.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Day,
    /// Seven days; three on a phone.
    Week,
    Month,
    List,
}

impl View {
    fn name(self) -> &'static str {
        match self {
            View::Day => "day",
            View::Week => "week",
            View::Month => "month",
            View::List => "list",
        }
    }
}

/// A row as the calendar understands it.
#[derive(Clone, Debug)]
struct Happens {
    id: Id,
    title: Str,
    note: Str,
    tone: Tone,
    from: i64,
    to: i64,
    /// It has no hours: it begins and ends at midnight.
    whole: bool,
    fixed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    All,
    End,
}

/// What is carried, pulled or drawn, as it would be if it were let go now.
#[derive(Clone, Debug)]
struct Hand {
    /// Nothing for an event that is only being drawn.
    id: Option<Id>,
    part: Part,
    now: Happens,
    was: (i64, i64),
    keys: bool,
    /// Minutes, or days, from its beginning to where it was taken.
    grip: i64,
    grip_day: Option<i64>,
    /// It is over whole days, so it hangs on the pointer and the days light up.
    days: bool,
    x: f64,
    y: f64,
    hold: (f64, f64),
    width: f64,
}

/// An event being written.
#[derive(Clone, Debug)]
struct Draft {
    from: i64,
    to: i64,
    whole: bool,
    title: String,
    kind: Option<Str>,
    saving: bool,
}

enum Asked {
    Rows,
    Moved(Rc<Record>),
    Added,
    Removed(Rc<Record>),
    Back,
}

#[derive(Clone, Debug)]
pub enum CalendarMsg {
    Data(Ticket, Answer),
    /// Asks once more for what could not be read.
    Retry,
    Sized { width: f64, height: f64 },
    Look(View),
    /// To the next days, or the ones before.
    Turn(i64),
    Today,
    Tick,
    /// One day, chosen from a week or a month.
    Day { day: i64, open: bool },
    Drag { id: Id, part: Part, event: Rc<Event> },
    Draw { day: i64, event: Rc<Event> },
    OverHours { day: i64, minute: i64 },
    OverDay(i64),
    Nowhere,
    /// An empty place was pressed.
    Empty { day: i64, minute: i64 },
    New,
    Name(String),
    Sort(Str),
    Save,
    Drop,
    Open { id: Id, key: Str },
    Close,
    Go(Id),
    Remove(Id),
    Restore(Id),
    Key { id: Id, name: Str, shift: bool, key: Str },
}

pub struct Calendar {
    source: Rc<dyn Source>,
    locale: Locale,
    fields: Rc<[Field]>,
    label: Str,
    title: Str,
    from: Str,
    to: Str,
    kind: Option<Str>,
    note: Option<Str>,
    facts: Vec<Str>,
    views: Vec<View>,
    view: View,
    /// The day everything is shown around.
    day: i64,
    width: f64,
    height: f64,
    rows: Vec<Rc<Record>>,
    ready: bool,
    /// Why the days on the screen could not be read.
    wrong: Option<Str>,
    asked: HashMap<Ticket, Asked>,
    next: u64,
    /// Which way the days went last.
    way: i64,
    hand: Option<Hand>,
    open: Option<(Id, Str)>,
    draft: Option<Draft>,
    /// A window was shut by this very press; it does not begin anything.
    shut: bool,
    ticks: bool,
    aloud: String,
}

impl Calendar {
    /// `title`, `from` and `to` are fields: what happens, its beginning and end.
    pub fn new(source: Rc<dyn Source>, locale: Locale, label: &str, title: &str, from: &str, to: &str) -> Calendar {
        let day = locale.day_of(locale.present().unwrap_or(0));
        let fields = source.fields();
        let mut calendar = Calendar {
            source,
            locale,
            fields,
            label: label.into(),
            title: title.into(),
            from: from.into(),
            to: to.into(),
            kind: None,
            note: None,
            facts: Vec::new(),
            views: vec![View::Day, View::Week, View::Month, View::List],
            view: View::Week,
            day,
            width: 1000.0,
            height: 0.0,
            rows: Vec::new(),
            ready: false,
            wrong: None,
            asked: HashMap::new(),
            next: 0,
            way: 0,
            hand: None,
            open: None,
            draft: None,
            shut: false,
            ticks: false,
            aloud: String::new(),
        };
        calendar.read();
        calendar
    }

    /// The choice that gives an event its colour.
    pub fn kind(mut self, field: &str) -> Calendar {
        self.kind = Some(field.into());
        self
    }

    /// What stands under the title: a place, a person.
    pub fn note(mut self, field: &str) -> Calendar {
        self.note = Some(field.into());
        self
    }

    /// What is said about an event that was pressed.
    pub fn facts(mut self, fields: &[&str]) -> Calendar {
        self.facts = fields.iter().map(|name| Str::from(*name)).collect();
        self
    }

    /// The views to choose from; the first one is shown.
    pub fn views(mut self, views: &[View]) -> Calendar {
        self.views = views.to_vec();
        self.view = views.first().copied().unwrap_or(View::Week);
        self.read();
        self
    }

    // ---- days -----------------------------------------------------------------

    fn narrow(&self) -> bool {
        self.width < NARROW
    }

    fn monday(&self) -> i64 {
        self.day - self.locale.weekday(self.day) as i64
    }

    fn month(&self) -> i64 {
        self.locale.month(self.locale.midnight(self.day))
    }

    /// The first day in sight and the one after the last.
    fn span(&self) -> (i64, i64) {
        match self.view {
            View::Day => (self.day, self.day + 1),
            View::Week if self.narrow() => (self.day, self.day + 3),
            View::Week => (self.monday(), self.monday() + 7),
            View::Month => {
                let weeks = self.locale.weeks(self.month());
                (weeks[0].0, weeks[41].0 + 1)
            }
            View::List => (self.locale.first_of(self.month()), self.locale.first_of(self.month() + 1)),
        }
    }

    fn today(&self) -> Option<i64> {
        self.locale.present().map(|now| self.locale.day_of(now))
    }

    fn heading(&self) -> String {
        let (first, end) = self.span();
        match self.view {
            // There the strip above says which day of the week it is.
            View::Day if self.narrow() => self.locale.day_and_month(self.day),
            View::Day => format!("{} {}", self.locale.long_day(self.day), self.locale.year_of(self.day)),
            View::Week if self.narrow() => self.locale.days_short(first, end - 1),
            View::Week => self.locale.days(first, end - 1),
            _ => self.locale.month_name(self.month()).to_string(),
        }
    }

    // ---- data -----------------------------------------------------------------

    fn ticket(&mut self) -> Ticket {
        self.next += 1;
        Ticket(self.next)
    }

    fn read(&mut self) {
        // The strip of a phone shows which days of the whole week have something.
        let (first, end) = match self.view {
            View::Day | View::Week => (self.monday().min(self.span().0), (self.monday() + 7).max(self.span().1)),
            _ => self.span(),
        };
        let (from, to) = (self.locale.midnight(first) as f64, self.locale.midnight(end) as f64);
        let query = Query {
            parent: None,
            start: 0,
            count: MOST,
            sort: Rc::new([Sort { field: self.from.clone(), down: false }]),
            filters: Rc::new([Filter { field: self.from.clone(), test: Test::Below(to) }, Filter { field: self.to.clone(), test: Test::Above(from) }]),
            search: "".into(),
            sums: Rc::new([]),
        };
        self.asked.retain(|_, asked| !matches!(asked, Asked::Rows));
        self.wrong = None;
        let ticket = self.ticket();
        match self.source.clone().load(&query, ticket) {
            Reply::Now(page) => {
                self.rows = page.rows;
                self.ready = true;
            }
            Reply::Later => {
                self.asked.insert(ticket, Asked::Rows);
            }
        }
    }

    fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|field| &*field.id == name)
    }

    fn place_of(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|field| &*field.id == name)
    }

    fn value(&self, record: &Record, name: &str) -> Value {
        self.place_of(name).and_then(|at| record.values.get(at).cloned()).unwrap_or_default()
    }

    fn shown(&self, record: &Record, name: &Option<Str>) -> Str {
        name.as_ref().and_then(|name| self.field(name)).map_or_else(|| "".into(), |field| self.locale.show(field, &self.value(record, &field.id)))
    }

    fn tone_of(&self, kind: Option<&str>) -> Tone {
        let choices = self.kind.as_ref().and_then(|name| self.field(name)).map(|field| &field.kind);
        match (choices, kind) {
            (Some(FieldKind::Choice(choices)), Some(kind)) => choices.iter().find(|one| &*one.value == kind).map_or(Tone::Accent, |one| one.tone),
            _ => Tone::Accent,
        }
    }

    fn is_whole(&self, from: i64, to: i64) -> bool {
        to > from && self.locale.minute_of(from) == 0 && self.locale.minute_of(to) == 0
    }

    fn happens(&self, record: &Record) -> Option<Happens> {
        let (from, to) = (self.value(record, &self.from).number()? as i64, self.value(record, &self.to).number()? as i64);
        let kind = self.kind.as_ref().map(|name| self.value(record, name));
        Some(Happens {
            id: record.id.clone(),
            title: self.shown(record, &Some(self.title.clone())),
            note: self.shown(record, &self.note),
            tone: self.tone_of(kind.as_ref().and_then(Value::text)),
            from,
            to: to.max(from),
            whole: self.is_whole(from, to),
            fixed: record.fixed,
        })
    }

    fn all(&self) -> Vec<Happens> {
        self.rows.iter().filter_map(|record| self.happens(record)).collect()
    }

    /// The days it takes, the last one too.
    fn days_of(&self, own: &Happens) -> (i64, i64) {
        let first = self.locale.day_of(own.from);
        (first, self.locale.day_of((own.to - 1).max(own.from)))
    }

    fn can_move(&self, own: &Happens) -> bool {
        let free = |name: &str| self.field(name).is_some_and(|field| field.editable);
        self.source.can().set && !own.fixed && free(&self.from) && free(&self.to)
    }

    /// Belongs to the row of whole days, not to the hours.
    fn is_long(&self, own: &Happens) -> bool {
        own.whole || own.to - own.from >= DAY * 60_000
    }

    fn time(&self, ms: i64) -> String {
        self.locale.day_and_clock(ms).1.trim_start_matches('0').to_owned().replacen(':', "0:", usize::from(self.locale.minute_of(ms) < HOUR))
    }

    fn hours_of(&self, own: &Happens) -> String {
        if own.whole {
            return self.locale.t("cal.whole").to_owned();
        }
        if own.to == own.from { self.time(own.from) } else { format!("{}–{}", self.time(own.from), self.time(own.to)) }
    }

    /// `czwartek, 24 grudnia, 10:00–11:30`.
    fn when(&self, own: &Happens) -> String {
        let (first, last) = self.days_of(own);
        let days = if first == last { self.locale.long_day(first) } else { format!("{} – {}", self.locale.long_day(first), self.locale.long_day(last)) };
        format!("{days}, {}", self.hours_of(own))
    }

    fn change(&mut self, change: Change, asked: Asked, cx: &mut Cx<CalendarMsg>) {
        let ticket = self.ticket();
        match self.source.clone().apply(&change, ticket) {
            Reply::Now(result) => self.done(asked, result, cx),
            Reply::Later => {
                self.asked.insert(ticket, asked);
            }
        }
    }

    fn done(&mut self, asked: Asked, result: Result<Vec<Rc<Record>>, Str>, cx: &mut Cx<CalendarMsg>) {
        let kind = match &asked {
            Asked::Rows => return,
            Asked::Moved(_) => "edit",
            Asked::Added => "add",
            Asked::Removed(_) => "remove",
            Asked::Back => "restore",
        };
        match (asked, result) {
            (Asked::Removed(record), Ok(_)) => {
                let title = self.shown(&record, &Some(self.title.clone()));
                cx.say(Say::new(Tone::Good, self.locale.with("removed", &[&title])).does(self.locale.t("undo"), CalendarMsg::Restore(record.id.clone())));
            }
            (Asked::Moved(_), Ok(records)) => records.into_iter().for_each(|record| self.keep(record)),
            (Asked::Added, Ok(records)) => {
                self.draft = None;
                self.rows.extend(records);
            }
            (Asked::Back, Ok(records)) => {
                self.rows.extend(records);
                self.read();
            }
            // What was changed goes back to how it was.
            (Asked::Moved(old), Err(why)) => {
                self.keep(old);
                self.says_why("cal.refused", &why, cx);
            }
            (Asked::Removed(old), Err(why)) => {
                self.rows.push(old);
                self.says_why("cal.failed", &why, cx);
            }
            (_, Err(why)) => {
                if let Some(draft) = &mut self.draft {
                    draft.saving = false;
                }
                self.says_why("cal.failed", &why, cx);
            }
            (Asked::Rows, _) => {}
        }
        cx.emit("changed", vec![("kind".into(), Value::Text(kind.into()))]);
    }

    fn says_why(&self, title: &'static str, why: &str, cx: &mut Cx<CalendarMsg>) {
        cx.say(Say::bad(self.locale.t(title)).says(self.locale.refused(None, why)));
    }

    fn keep(&mut self, record: Rc<Record>) {
        if let Some(own) = self.rows.iter_mut().find(|own| own.id == record.id) {
            *own = record;
        }
    }

    /// The event is there at once; the source is asked, and may refuse.
    fn put(&mut self, id: &Id, from: i64, to: i64, cx: &mut Cx<CalendarMsg>) {
        let (Some(at), Some(a), Some(b)) = (self.rows.iter().position(|own| own.id == *id), self.place_of(&self.from), self.place_of(&self.to)) else { return };
        let old = self.rows[at].clone();
        let mut new = (*old).clone();
        new.values[a] = Value::Time(from);
        new.values[b] = Value::Time(to);
        self.rows[at] = Rc::new(new);
        let values = vec![(self.from.clone(), Value::Time(from)), (self.to.clone(), Value::Time(to))];
        self.change(Change::Edit { id: id.clone(), values }, Asked::Moved(old), cx);
    }

    // ---- the hand ---------------------------------------------------------------

    fn dragged(&mut self, id: &Id, part: Part, event: &Event, cx: &mut Cx<CalendarMsg>) {
        match event.phase {
            Phase::Start => {
                let Some(now) = self.rows.iter().find(|own| own.id == *id).and_then(|record| self.happens(record)) else { return };
                let days = self.view == View::Month || self.is_long(&now);
                self.open = None;
                self.draft = None;
                self.hand = Some(Hand {
                    id: Some(id.clone()),
                    part,
                    was: (now.from, now.to),
                    grip: if days { 0 } else { ((event.in_y - event.dy) / self.hour() * HOUR as f64) as i64 },
                    grip_day: None,
                    days,
                    keys: false,
                    x: event.x - event.in_x,
                    y: event.y - event.in_y,
                    hold: (event.in_x, event.in_y),
                    width: event.width,
                    now,
                });
            }
            Phase::Move => match &mut self.hand {
                Some(hand) if hand.days => (hand.x, hand.y) = (event.x - hand.hold.0, event.y - hand.hold.1),
                Some(hand) => {
                    (hand.x, hand.y) = (event.x - hand.hold.0, event.y - hand.hold.1);
                    cx.draw = false;
                }
                None => cx.draw = false,
            },
            Phase::End => self.put_down(cx),
            Phase::Cancel => self.hand = None,
        }
    }

    /// Hours drawn on an empty place.
    fn drawn(&mut self, day: i64, event: &Event, cx: &mut Cx<CalendarMsg>) {
        match event.phase {
            Phase::Start if self.source.can().add => {
                let minute = self.step_at(event.in_y - event.dy, event.height).min(DAY - STEP);
                let from = self.locale.moment(day, minute);
                let now = Happens { id: Id::Number(0), title: "".into(), note: "".into(), tone: Tone::Accent, from, to: self.locale.moment(day, minute + 2 * STEP), whole: false, fixed: false };
                self.open = None;
                self.draft = None;
                self.hand = Some(Hand { id: None, part: Part::End, was: (from, from), now, keys: false, grip: 0, grip_day: None, days: false, x: 0.0, y: 0.0, hold: (0.0, 0.0), width: 0.0 });
            }
            Phase::End => self.put_down(cx),
            Phase::Cancel => self.hand = None,
            _ => cx.draw = false,
        }
    }

    fn step_at(&self, y: f64, height: f64) -> i64 {
        ((y / height.max(1.0) * DAY as f64) as i64).clamp(0, DAY).div_euclid(STEP) * STEP
    }

    fn put_down(&mut self, cx: &mut Cx<CalendarMsg>) {
        let Some(hand) = self.hand.take() else { return };
        let (from, to) = (hand.now.from, hand.now.to);
        match hand.id {
            None => self.write(from, to, cx),
            Some(id) if (from, to) != hand.was => {
                self.aloud = format!("{}: {}", hand.now.title, self.when(&hand.now));
                self.put(&id, from, to, cx);
                if hand.keys {
                    cx.focus(self.key_of(&id, self.locale.day_of(from)));
                }
            }
            Some(_) => {}
        }
    }

    /// The name of an event on its day, for the keyboard and for its window.
    fn key_of(&self, id: &Id, day: i64) -> Str {
        format!("event/{id}/{day}").into()
    }

    /// Carried over the hours of a day.
    fn over_hours(&mut self, day: i64, minute: i64, cx: &mut Cx<CalendarMsg>) {
        let locale = &self.locale;
        let Some(hand) = self.hand.as_mut().filter(|hand| !hand.keys) else {
            cx.draw = false;
            return;
        };
        let had = (hand.now.from, hand.now.to, hand.days);
        let round = |minute: i64| (minute + STEP / 2).div_euclid(STEP) * STEP;
        match hand.part {
            Part::All => {
                // What lasted for days takes an hour of the one it is put into.
                let long = hand.was.1 - hand.was.0 >= DAY * 60_000;
                let length = if long { HOUR * 60_000 } else { hand.was.1 - hand.was.0 };
                let from = round(minute - if long { HOUR / 2 } else { hand.grip }).clamp(0, DAY - STEP);
                hand.now.from = locale.moment(day, from);
                hand.now.to = hand.now.from + length;
                hand.now.whole = false;
                hand.days = false;
            }
            Part::End => {
                let own = locale.day_of(hand.was.0);
                let from = locale.minute_of(hand.was.0);
                let at = round(minute).clamp(0, DAY);
                // Drawn upwards, the beginning is what follows the pointer.
                let (a, b) = if hand.id.is_none() && at < from { (at, from) } else { (from, at.max(from + STEP)) };
                hand.now.from = locale.moment(own, a);
                hand.now.to = locale.moment(own, b);
            }
        }
        cx.draw = had != (hand.now.from, hand.now.to, hand.days);
    }

    /// Carried over a whole day: in a month, or in the row above the hours.
    fn over_day(&mut self, day: i64, cx: &mut Cx<CalendarMsg>) {
        let month = self.view == View::Month;
        let locale = &self.locale;
        let Some(hand) = self.hand.as_mut().filter(|hand| !hand.keys && hand.part == Part::All) else {
            cx.draw = false;
            return;
        };
        let had = (hand.now.from, hand.now.to, hand.days);
        let first = locale.day_of(hand.was.0);
        let long = hand.was.1 - hand.was.0 >= DAY * 60_000;
        if month || long {
            let by = day - *hand.grip_day.get_or_insert(day);
            // A day may be an hour longer; the clock counts, not the hours.
            let moved = |ms: i64| locale.moment(locale.day_of(ms) + by, locale.minute_of(ms));
            (hand.now.from, hand.now.to) = (moved(hand.was.0), moved(hand.was.1));
            hand.now.whole = locale.minute_of(hand.was.0) == 0 && locale.minute_of(hand.was.1) == 0 && first != locale.day_of(hand.was.1);
        } else {
            // Hours put among whole days take the whole day.
            (hand.now.from, hand.now.to) = (locale.midnight(day), locale.midnight(day + 1));
            hand.now.whole = true;
        }
        hand.days = true;
        cx.draw = had != (hand.now.from, hand.now.to, hand.days);
    }

    fn key(&mut self, id: &Id, name: &str, shift: bool, key: Str, cx: &mut Cx<CalendarMsg>) {
        let Some(own) = self.rows.iter().find(|own| own.id == *id).and_then(|record| self.happens(record)) else { return };
        let (first, end) = self.span();
        let Some(hand) = self.hand.as_mut().filter(|hand| hand.keys) else {
            match name {
                "Enter" => self.open = Some((id.clone(), key)),
                "Delete" | "Backspace" if self.source.can().remove && !own.fixed => self.remove(id, cx),
                " " if self.can_move(&own) => {
                    self.open = None;
                    self.aloud = self.locale.with("cal.taken", &[&own.title, &self.when(&own)]);
                    let was = (own.from, own.to);
                    self.hand = Some(Hand { id: Some(id.clone()), part: Part::All, now: own, was, keys: true, grip: 0, grip_day: None, days: false, x: 0.0, y: 0.0, hold: (0.0, 0.0), width: 0.0 });
                }
                _ => cx.draw = false,
            }
            return;
        };
        let locale = &self.locale;
        let hours = self.view != View::Month && !hand.now.whole;
        let by = match name {
            "ArrowDown" => if hours { (0, STEP) } else { (7, 0) },
            "ArrowUp" => if hours { (0, -STEP) } else { (-7, 0) },
            "ArrowRight" => (1, 0),
            "ArrowLeft" => (-1, 0),
            " " | "Enter" => return self.put_down(cx),
            "Escape" => {
                self.hand = None;
                self.aloud = format!("{}: {}", own.title, self.when(&own));
                return;
            }
            _ => return,
        };
        let moved = |ms: i64| locale.moment(locale.day_of(ms) + by.0, locale.minute_of(ms)) + by.1 * 60_000;
        let (from, to) = (if shift { hand.now.from } else { moved(hand.now.from) }, moved(hand.now.to));
        if to > hand.now.from.min(from) + (STEP - 1) * 60_000 && (first..end).contains(&locale.day_of(from)) {
            (hand.now.from, hand.now.to) = (from, to);
        }
        let now = hand.now.clone();
        self.aloud = format!("{}: {}", now.title, self.when(&now));
        cx.effects.push(Effect::Reveal("hand".into()));
    }

    // ---- writing ----------------------------------------------------------------

    fn write(&mut self, from: i64, to: i64, cx: &mut Cx<CalendarMsg>) {
        self.open = None;
        self.draft = Some(Draft { from, to, whole: self.is_whole(from, to), title: String::new(), kind: None, saving: false });
        cx.focus("name");
    }

    fn save(&mut self, cx: &mut Cx<CalendarMsg>) {
        let Some(draft) = self.draft.as_mut().filter(|draft| !draft.saving && !draft.title.trim().is_empty()) else { return };
        draft.saving = true;
        let mut values = vec![(self.title.clone(), Value::Text(draft.title.trim().into())), (self.from.clone(), Value::Time(draft.from)), (self.to.clone(), Value::Time(draft.to))];
        if let (Some(field), Some(kind)) = (&self.kind, &draft.kind) {
            values.push((field.clone(), Value::Text(kind.clone())));
        }
        self.change(Change::Add { parent: None, values }, Asked::Added, cx);
    }

    fn remove(&mut self, id: &Id, cx: &mut Cx<CalendarMsg>) {
        self.open = None;
        if let Some(at) = self.rows.iter().position(|own| own.id == *id) {
            let record = self.rows.remove(at);
            self.change(Change::Remove { ids: vec![id.clone()] }, Asked::Removed(record), cx);
        }
    }

    /// Where a person begins to look: the morning, and in a list today.
    fn to_morning(&self, cx: &mut Cx<CalendarMsg>) {
        if self.view == View::List {
            let next = self.today().and_then(|today| self.all().iter().map(|own| self.days_of(own)).filter(|(_, last)| *last >= today).map(|(first, _)| first.max(today)).min());
            if let Some(next) = next {
                cx.effects.push(Effect::Begin { list: "list".into(), with: format!("list/{next}").into() });
            }
        } else if matches!(self.view, View::Day | View::Week) {
            let (first, end) = self.span();
            // Late in the day the morning is not what anybody looks for.
            let now = self.locale.present().filter(|now| (first..end).contains(&self.locale.day_of(*now))).map(|now| self.locale.minute_of(now) as f64 / 60.0);
            let hour = now.map_or(MORNING, |now| MORNING.max(now - (self.height - 160.0).max(200.0) / self.hour() + 1.5));
            cx.effects.push(Effect::Scroll { key: "hours".into(), x: None, y: Some((hour.floor() * self.hour() - 8.0).round()) });
        }
    }

    // ---- how it looks -----------------------------------------------------------

    fn head(&self) -> Node<CalendarMsg> {
        let t = |key| self.locale.t(key);
        let arrow = |by: i64, glyph, says| Button::new(t(says)).icon(glyph).bare().weight(Weight::Quiet).sends(CalendarMsg::Turn(by));
        let views = parts::switcher(
            t("cal.view").into(),
            self.views.iter().map(|view| {
                let says = match view {
                    View::Day => "cal.day",
                    View::Week if self.narrow() => "cal.three",
                    View::Week => "cal.week",
                    View::Month => "cal.month",
                    View::List => "cal.list",
                };
                (None, Str::from(t(says)), *view == self.view, CalendarMsg::Look(*view))
            }),
        );
        let views = if self.narrow() { Node { class: "tv-switcher is-wide".into(), ..views } } else { views };
        let week = (!self.narrow() && matches!(self.view, View::Day | View::Week)).then(|| text("tv-cal__week", self.locale.with("cal.week_no", &[&self.locale.week_of(self.span().0).to_string()])));
        let add = self.source.can().add.then(|| Button::new(t("cal.new")).icon("plus").bare().weight(Weight::Main).sends(CalendarMsg::New));
        boxed("tv-cal__head")
            .child(boxed("tv-cal__title").key("title").attr("aria-live", "polite").child(text("tv-cal__name", self.heading()).key(self.heading())).maybe(week))
            .child(
                boxed("tv-cal__go")
                    .key("go")
                    .child(arrow(-1, "chevron-left", "cal.back"))
                    .child(Button::new(t("day.today")).sends(CalendarMsg::Today))
                    .child(arrow(1, "chevron-right", "cal.on")),
            )
            .maybe((self.views.len() > 1).then(|| views.key("views")))
            .maybe(add.map(|add| boxed("tv-cal__add").key("add").child(add)))
    }

    /// The parts of an event that are the same everywhere: what it answers to.
    fn acts(&self, node: Node<CalendarMsg>, own: &Happens, day: i64) -> Node<CalendarMsg> {
        let key = self.key_of(&own.id, day);
        let (id, open) = (own.id.clone(), key.clone());
        let (pressed, named) = (own.id.clone(), key.clone());
        let node = node
            .key(key)
            .attr("tabindex", "0")
            .attr("role", "button")
            .attr("aria-label", format!("{}, {}", own.title, self.when(own)))
            .attr("data-tone", own.tone.name())
            .on(On::Press, move |_| Some(CalendarMsg::Open { id: pressed.clone(), key: open.clone() }))
            .on(On::Key, move |event| {
                let known = matches!(event.text.as_str(), " " | "Enter" | "Escape" | "Delete" | "Backspace" | "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight");
                (known && !event.command).then(|| CalendarMsg::Key { id: id.clone(), name: event.text.as_str().into(), shift: event.shift, key: named.clone() })
            });
        if !self.can_move(own) {
            return node;
        }
        let id = own.id.clone();
        node.attr("lifts", "").on(On::Drag, move |event| Some(CalendarMsg::Drag { id: id.clone(), part: Part::All, event: Rc::new(event.clone()) }))
    }

    /// What is seen of a carried event, and the place it goes to when let go.
    fn settles(&self, id: &Id, nth: i64) -> String {
        format!("{}/{id}/{nth}", self.view.name())
    }

    fn is_held(&self, id: &Id) -> bool {
        self.hand.as_ref().is_some_and(|hand| hand.id.as_ref() == Some(id))
    }

    fn line(&self, own: &Happens, day: i64) -> Node<CalendarMsg> {
        let (first, last) = self.days_of(own);
        let hours = if own.whole || first < day && last > day { self.locale.t("cal.whole").to_owned() } else { self.hours_of(own) };
        let node = boxed("tv-cal__line")
            .child(text("tv-cal__hours", hours))
            .child(boxed("tv-dot").attr("data-tone", own.tone.name()))
            .child(boxed("tv-words").child(text("tv-cal__what", own.title.clone())).maybe((!own.note.is_empty()).then(|| text("tv-note", own.note.clone()))));
        let mut node = self.acts(node, own, day);
        // A list has no places to carry anything to.
        node.on.retain(|(on, _)| *on != On::Drag);
        node.attrs.retain(|(name, _)| *name != "lifts");
        node
    }

    /// Everything of a day, one under another.
    fn day_list(&self, all: &[Happens], day: i64) -> Vec<Node<CalendarMsg>> {
        let mut own: Vec<&Happens> = all.iter().filter(|own| { let (first, last) = self.days_of(own); (first..=last).contains(&day) }).collect();
        own.sort_by_key(|own| (!self.is_long(own), own.from));
        own.into_iter().map(|own| self.line(own, day)).collect()
    }

    fn list(&self) -> Node<CalendarMsg> {
        let (first, end) = self.span();
        let (all, today) = (self.all(), self.today());
        let days: Vec<_> = (first..end)
            .filter_map(|day| {
                let lines = self.day_list(&all, day);
                (!lines.is_empty()).then(|| {
                    boxed(if today == Some(day) { "tv-cal__day is-today" } else { "tv-cal__day" })
                        .key(format!("list/{day}"))
                        .child(boxed("tv-cal__date").child(text("", self.locale.long_day(day))).maybe((today == Some(day)).then(|| parts::tag(Tone::Accent, self.locale.t("today").into()))))
                        .all(lines)
                })
            })
            .collect();
        let empty = self.ready && days.is_empty();
        boxed("tv-cal__list").key("list").attr("role", "list").child(boxed(self.turned("tv-cal__pages")).key(format!("list{first}")).all(days).maybe(empty.then(|| parts::nothing("calendar", self.locale.t("cal.none").into(), "".into(), None))))
    }

    /// The class of what comes in from the side the days went to.
    fn turned(&self, class: &str) -> String {
        match self.way {
            0 => class.to_owned(),
            way if way > 0 => format!("{class} is-next"),
            _ => format!("{class} is-back"),
        }
    }

    fn window(&self) -> Option<Node<CalendarMsg>> {
        let t = |key| self.locale.t(key);
        if let Some(draft) = &self.draft {
            let own = Happens { id: Id::Number(0), title: "".into(), note: "".into(), tone: Tone::Accent, from: draft.from, to: draft.to, whole: draft.whole, fixed: false };
            let kinds = self.kind.as_ref().and_then(|name| self.field(name)).and_then(|field| if let FieldKind::Choice(all) = &field.kind { Some(all.clone()) } else { None });
            let kinds = kinds.map(|all| {
                boxed("tv-cal__kinds").attr("role", "group").attr("aria-label", t("cal.kind")).all(all.iter().map(|one| {
                    let on = draft.kind.as_ref() == Some(&one.value);
                    Node::new(Kind::Button, if on { "tv-cal__kind is-on" } else { "tv-cal__kind" })
                        .attr("data-tone", one.tone.name())
                        .attr("aria-pressed", if on { "true" } else { "false" })
                        .child(boxed("tv-dot"))
                        .child(text("", one.label.clone()))
                        .sends(On::Press, CalendarMsg::Sort(one.value.clone()))
                }))
            });
            let name = Node::new(Kind::Field, "tv-cal__field")
                .key("name")
                .attr("aria-label", t("cal.name"))
                .attr("placeholder", t("cal.name"))
                .attr("value", draft.title.as_str())
                .on(On::Input, |event| Some(CalendarMsg::Name(event.text.clone())))
                .on(On::Key, |event| (event.text == "Enter").then_some(CalendarMsg::Save));
            return Some(
                self.pop(&self.draft_anchor(draft))
                    .child(name)
                    .child(text("tv-cal__when", self.when(&own)))
                    .maybe(kinds)
                    .child(boxed("tv-cal__does").child(boxed("tv-space")).child(Button::new(t("cancel")).weight(Weight::Quiet).sends(CalendarMsg::Drop)).child(
                        Button::new(t("save")).weight(Weight::Main).busy(draft.saving).off(draft.title.trim().is_empty()).sends(CalendarMsg::Save),
                    )),
            );
        }
        let (id, key) = self.open.as_ref()?;
        let record = self.rows.iter().find(|own| own.id == *id)?;
        let own = self.happens(record)?;
        let facts: Vec<_> = self.facts.iter().filter_map(|name| {
            let (field, value) = (self.field(name)?, self.value(record, name));
            (!value.is_missing()).then(|| (field.label.clone(), text("", self.locale.show(field, &value))))
        }).collect();
        let removes = (self.source.can().remove && !own.fixed).then(|| Button::new(t("remove")).icon("trash").bare().weight(Weight::Quiet).sends(CalendarMsg::Remove(id.clone())));
        Some(
            self.pop(key)
                .child(boxed("tv-cal__about").child(boxed("tv-dot").attr("data-tone", own.tone.name())).child(boxed("tv-words").child(text("tv-cal__called", own.title.clone())).child(text("tv-cal__when", self.when(&own)))))
                .maybe((!facts.is_empty()).then(|| parts::facts(facts)))
                .child(boxed("tv-cal__does").maybe(removes).child(boxed("tv-space")).child(Button::new(t("cal.open")).sends(CalendarMsg::Go(id.clone())))),
        )
    }

    fn pop(&self, anchor: &str) -> Node<CalendarMsg> {
        Node::new(Kind::Overlay, "tv-pop tv-cal__pop").key(format!("pop/{anchor}")).attr("anchor", anchor).attr("role", "dialog").leaves(120).sends(On::Dismiss, CalendarMsg::Close)
    }

    /// The window of a new event stands beside its place, when that is in sight.
    fn draft_anchor(&self, draft: &Draft) -> String {
        let ((first, end), day) = (self.span(), self.locale.day_of(draft.from));
        match self.view {
            _ if !(first..end).contains(&day) => "add".to_owned(),
            View::Day | View::Week if !draft.whole => "draft".to_owned(),
            View::Month => format!("cell/{day}"),
            _ => "add".to_owned(),
        }
    }
}

impl Control for Calendar {
    type Msg = CalendarMsg;

    fn view(&self) -> Node<CalendarMsg> {
        let body = match self.view {
            View::Day | View::Week => self.hours(),
            View::Month => self.weeks(),
            View::List => self.list(),
        };
        let carried = self.hand.as_ref().filter(|hand| hand.days && !hand.keys).and_then(|hand| {
            let id = hand.id.as_ref()?;
            Some(
                Node::new(Kind::Float, "tv-carried")
                    .key("carried")
                    .attr("settles", self.settles(id, 0))
                    .place(Place::X(hand.x))
                    .place(Place::Y(hand.y))
                    .place(Place::W(hand.width))
                    .child(boxed("tv-event is-carried").attr("data-tone", hand.now.tone.name()).child(text("tv-event__name", hand.now.title.clone()))),
            )
        });
        boxed(if self.narrow() { "tv-cal is-narrow" } else { "tv-cal" })
            .key("calendar")
            .attr("role", "group")
            .attr("aria-label", self.label.clone())
            .attr_if(!self.ready && self.wrong.is_none(), "aria-busy", "true")
            .on(On::Resize, |event| event.own.then_some(CalendarMsg::Sized { width: event.width, height: event.height }))
            .on(On::Over, |event| (event.phase == Phase::Cancel).then_some(CalendarMsg::Nowhere))
            .child(self.head())
            .child(body)
            .maybe(carried)
            .maybe(self.wrong.as_ref().map(|why| busy::lost(&self.locale, why.clone(), CalendarMsg::Retry)))
            .maybe(self.window())
            .child(boxed("tv-aloud").key("aloud").attr("aria-live", "assertive").says(self.aloud.clone()))
    }

    fn update(&mut self, message: CalendarMsg, cx: &mut Cx<CalendarMsg>) {
        let shut = std::mem::replace(&mut self.shut, matches!(message, CalendarMsg::Close));
        match message {
            CalendarMsg::Data(_, Answer::Changed) | CalendarMsg::Retry => self.read(),
            CalendarMsg::Data(ticket, answer) => match (self.asked.remove(&ticket), answer) {
                (Some(Asked::Rows), Answer::Page(page)) => {
                    self.rows = page.rows;
                    self.ready = true;
                }
                (Some(Asked::Rows), Answer::Refused(why)) => self.wrong = Some(why),
                (Some(asked), Answer::Saved(records)) => self.done(asked, Ok(records), cx),
                (Some(asked), Answer::Refused(why)) => self.done(asked, Err(why), cx),
                _ => cx.draw = false,
            },
            CalendarMsg::Sized { width, height } => {
                let (first, narrow) = (self.height == 0.0, self.narrow());
                cx.draw = (self.width, self.height) != (width, height);
                (self.width, self.height) = (width, height);
                if first && self.narrow() && self.view == View::Week {
                    // Three thin columns are not what a phone begins with.
                    self.view = View::Day;
                }
                if narrow != self.narrow() || first {
                    self.read();
                }
                if first {
                    self.to_morning(cx);
                }
                if !self.ticks {
                    self.ticks = true;
                    cx.after(60_000, CalendarMsg::Tick);
                }
            }
            CalendarMsg::Tick => cx.after(60_000, CalendarMsg::Tick),
            CalendarMsg::Look(view) => {
                self.way = 0;
                self.view = view;
                self.leave();
                self.read();
                self.to_morning(cx);
            }
            CalendarMsg::Turn(by) => {
                self.way = by;
                self.leave();
                self.day = match self.view {
                    View::Day => self.day + by,
                    View::Week => self.day + by * if self.narrow() { 3 } else { 7 },
                    // The first, unless it is the month today is in.
                    _ => {
                        let month = self.month() + by;
                        self.today().filter(|day| self.locale.month(self.locale.midnight(*day)) == month).unwrap_or(self.locale.first_of(month))
                    }
                };
                self.read();
            }
            CalendarMsg::Today => {
                if let Some(today) = self.today() {
                    self.way = (today - self.day).signum();
                    self.day = today;
                    self.leave();
                    self.read();
                    self.to_morning(cx);
                }
            }
            CalendarMsg::Day { day, open } => {
                self.way = if open { 0 } else { (day - self.day).signum() };
                self.day = day;
                self.leave();
                if open {
                    self.view = View::Day;
                    self.to_morning(cx);
                }
                self.read();
            }
            CalendarMsg::Drag { id, part, event } => self.dragged(&id, part, &event, cx),
            CalendarMsg::Draw { day, event } => self.drawn(day, &event, cx),
            CalendarMsg::OverHours { day, minute } => self.over_hours(day, minute, cx),
            CalendarMsg::OverDay(day) => self.over_day(day, cx),
            CalendarMsg::Nowhere => match self.hand.as_mut().filter(|hand| !hand.keys && hand.id.is_some()) {
                Some(hand) => (hand.now.from, hand.now.to) = hand.was,
                None => cx.draw = false,
            },
            CalendarMsg::Empty { .. } if shut || self.draft.is_some() || !self.source.can().add => cx.draw = false,
            CalendarMsg::Empty { day, minute } => {
                let from = (minute / (2 * STEP) * 2 * STEP).min(DAY - HOUR);
                self.write(self.locale.moment(day, from), self.locale.moment(day, from + HOUR), cx);
            }
            CalendarMsg::New => {
                let now = self.locale.present().filter(|now| self.locale.day_of(*now) == self.day);
                let from = now.map_or(9 * HOUR, |now| ((self.locale.minute_of(now) / HOUR + 1) * HOUR).min(DAY - HOUR));
                self.write(self.locale.moment(self.day, from), self.locale.moment(self.day, from + HOUR), cx);
            }
            CalendarMsg::Name(name) => {
                if let Some(draft) = &mut self.draft {
                    draft.title = name;
                }
            }
            CalendarMsg::Sort(kind) => {
                if let Some(draft) = &mut self.draft {
                    draft.kind = if draft.kind.as_ref() == Some(&kind) { None } else { Some(kind) };
                }
            }
            CalendarMsg::Save => self.save(cx),
            CalendarMsg::Drop | CalendarMsg::Close => {
                self.draft = None;
                self.open = None;
            }
            CalendarMsg::Open { id, key } => {
                self.draft = None;
                self.open = if self.open.as_ref().is_some_and(|(_, own)| *own == key) { None } else { Some((id, key)) };
            }
            CalendarMsg::Go(id) => {
                self.open = None;
                cx.emit("open", vec![("id".into(), Value::Text(id.to_string().into()))]);
            }
            CalendarMsg::Remove(id) => self.remove(&id, cx),
            CalendarMsg::Restore(id) => self.change(Change::Restore { ids: vec![id] }, Asked::Back, cx),
            CalendarMsg::Key { id, name, shift, key } => self.key(&id, &name, shift, key, cx),
        }
    }
}

impl Calendar {
    fn leave(&mut self) {
        self.open = None;
        self.draft = None;
        self.hand = None;
    }

    fn icon_of(own: &Happens) -> Option<Node<CalendarMsg>> {
        own.fixed.then(|| icon("lock"))
    }
}
