// =============================================================================
// File: tentaflow-view/src/board.rs
// Purpose: The rows of a source as cards in columns, one column for each value
//          of a choice. A card is carried by the mouse, a finger or the keyboard
//          to another place, and the source is told where it was put. The card is
//          there at once; when the source refuses, it goes back.
// =============================================================================

use std::collections::HashMap;
use std::rc::Rc;

use crate::busy::{self, bones, Bones};
use crate::cards::rolling;
use crate::data::{Answer, Change, Field, FieldKind, Filter, Id, Page, Query, Record, Reply, Source, Test, Ticket, Tone, Value};
use crate::grid::Action;
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Event, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx, Effect};
use crate::toasts::Say;

/// Cards read at once; the button at the end of a column reads as many more.
const READ: usize = 60;

struct Lane {
    value: Str,
    name: Str,
    tone: Tone,
    /// More cards than this are too many.
    most: Option<usize>,
    /// One more than is shown, when there is one: a card put at the end has to
    /// stand before it.
    rows: Vec<Rc<Record>>,
    total: usize,
    sum: f64,
    shown: usize,
    ready: bool,
    /// Why its cards could not be read.
    wrong: Option<Str>,
}

impl Lane {
    fn seen(&self) -> usize {
        self.rows.len().min(self.shown)
    }
}

enum Asked {
    /// All cards of the column again, or the ones after those that are there.
    Page { lane: usize, start: usize },
    Moved { id: Id, from: (usize, usize) },
    Added { lane: usize },
}

/// A card somebody holds.
struct Hand {
    record: Rc<Record>,
    from: (usize, usize),
    /// The column, and how many of its other cards stand before it.
    to: (usize, usize),
    /// Held by the keyboard; there is no pointer it hangs on.
    keys: bool,
    x: f64,
    y: f64,
    /// Where on the card the pointer took it.
    grip: (f64, f64),
    width: f64,
    height: f64,
}

struct Menu {
    id: Id,
    /// Where the pointer was; without it the menu hangs on the button.
    at: Option<(f64, f64)>,
}

#[derive(Clone, Debug)]
pub enum BoardMsg {
    Data(Ticket, Answer),
    /// Asks once more for the cards that could not be read.
    Retry,
    /// Of the card, with what the pointer does.
    Drag { id: Id, event: Rc<Event> },
    Over { lane: usize, nth: usize },
    /// Over the head of a column, or under its last card.
    OverEnd { lane: usize, first: bool },
    Nowhere,
    Key { id: Id, name: Str },
    Here(Id),
    Open(Id),
    Menu { id: Id, at: Option<(f64, f64)> },
    MenuOff,
    /// To the beginning of a column.
    Send { id: Id, lane: usize },
    Act { id: Id, action: Str },
    More(usize),
    Write(usize),
    Written(String),
    WriteDone,
    WriteOff,
}

pub struct Board {
    source: Rc<dyn Source>,
    locale: Locale,
    fields: Rc<[Field]>,
    label: Str,
    /// The choice whose values are the columns.
    by: Str,
    title: Str,
    marks: Vec<Str>,
    facts: Vec<Str>,
    who: Option<Str>,
    sum: Option<Str>,
    actions: Vec<Action>,
    filters: Vec<Filter>,
    search: Str,
    lanes: Vec<Lane>,
    asked: HashMap<Ticket, Asked>,
    next: u64,
    hand: Option<Hand>,
    menu: Option<Menu>,
    /// The card the arrows go from.
    here: Option<Id>,
    /// The column a new card is being written in, and its title so far.
    writes: Option<(usize, String)>,
    aloud: String,
}

impl Board {
    /// `by` is a choice, `title` the name of a card.
    pub fn new(source: Rc<dyn Source>, locale: Locale, label: &str, by: &str, title: &str) -> Board {
        let fields = source.fields();
        let lanes = match fields.iter().find(|field| &*field.id == by).map(|field| &field.kind) {
            Some(FieldKind::Choice(choices)) => choices
                .iter()
                .map(|one| Lane { value: one.value.clone(), name: one.label.clone(), tone: one.tone, most: None, rows: Vec::new(), total: 0, sum: 0.0, shown: READ, ready: false, wrong: None })
                .collect(),
            _ => Vec::new(),
        };
        let mut board = Board {
            source,
            locale,
            fields,
            label: label.into(),
            by: by.into(),
            title: title.into(),
            marks: Vec::new(),
            facts: Vec::new(),
            who: None,
            sum: None,
            actions: Vec::new(),
            filters: Vec::new(),
            search: "".into(),
            lanes,
            asked: HashMap::new(),
            next: 0,
            hand: None,
            menu: None,
            here: None,
            writes: None,
            aloud: String::new(),
        };
        board.again();
        board
    }

    /// Choices and labels under the title.
    pub fn marks(mut self, fields: &[&str]) -> Board {
        self.marks = fields.iter().map(|name| Str::from(*name)).collect();
        self
    }

    /// Small facts at the bottom of a card.
    pub fn facts(mut self, fields: &[&str]) -> Board {
        self.facts = fields.iter().map(|name| Str::from(*name)).collect();
        self
    }

    pub fn who(mut self, field: &str) -> Board {
        self.who = Some(field.into());
        self
    }

    /// The sum of the field stands in the head of every column.
    pub fn sum(mut self, field: &str) -> Board {
        self.sum = Some(field.into());
        self.again();
        self
    }

    pub fn most(mut self, value: &str, cards: usize) -> Board {
        if let Some(lane) = self.lanes.iter_mut().find(|lane| &*lane.value == value) {
            lane.most = Some(cards);
        }
        self
    }

    pub fn actions(mut self, actions: Vec<Action>) -> Board {
        self.actions = actions;
        self
    }

    /// Only the cards that fit. The ones that stay go to their new places.
    pub fn only(&mut self, search: &str, filters: Vec<Filter>) {
        self.search = search.into();
        self.filters = filters;
        self.again();
    }

    pub fn lanes(&self) -> impl Iterator<Item = (&Str, usize)> {
        self.lanes.iter().map(|lane| (&lane.value, lane.total))
    }

    // ---- data -----------------------------------------------------------------

    fn ticket(&mut self) -> Ticket {
        self.next += 1;
        Ticket(self.next)
    }

    fn again(&mut self) {
        self.asked.retain(|_, asked| !matches!(asked, Asked::Page { .. }));
        for lane in 0..self.lanes.len() {
            self.read(lane, 0);
        }
    }

    fn read(&mut self, lane: usize, start: usize) {
        let own = &mut self.lanes[lane];
        own.wrong = None;
        let mut filters = self.filters.clone();
        filters.push(Filter { field: self.by.clone(), test: Test::Same(Value::Text(own.value.clone())) });
        let query = Query {
            parent: None,
            start,
            count: (own.shown + 1).saturating_sub(start),
            sort: Rc::new([]),
            filters: filters.into(),
            search: self.search.clone(),
            sums: self.sum.iter().cloned().collect(),
        };
        let ticket = self.ticket();
        match self.source.clone().load(&query, ticket) {
            Reply::Now(page) => self.keep(lane, start, page),
            Reply::Later => {
                self.asked.insert(ticket, Asked::Page { lane, start });
            }
        }
    }

    fn keep(&mut self, lane: usize, start: usize, page: Page) {
        let own = &mut self.lanes[lane];
        own.rows.truncate(start);
        own.rows.extend(page.rows);
        own.total = page.total;
        own.sum = page.sums.first().copied().unwrap_or(0.0);
        own.ready = true;
    }

    fn answered(&mut self, ticket: Ticket, answer: Answer, cx: &mut Cx<BoardMsg>) {
        if let Answer::Changed = answer {
            self.again();
            return;
        }
        match (self.asked.remove(&ticket), answer) {
            (Some(Asked::Page { lane, start }), Answer::Page(page)) => self.keep(lane, start, page),
            (Some(Asked::Page { lane, .. }), Answer::Refused(why)) => {
                // Said once, however many columns were asked for.
                if self.lanes[lane].ready && self.lanes.iter().all(|own| own.wrong.is_none()) {
                    cx.say(busy::lost_says(&self.locale, why.clone(), BoardMsg::Retry));
                }
                self.lanes[lane].wrong = Some(why);
            }
            (Some(Asked::Moved { id, .. }), Answer::Saved(records)) => self.moved(&id, records, cx),
            (Some(Asked::Moved { id, from }), Answer::Refused(why)) => self.back(&id, from, &why, cx),
            (Some(Asked::Added { lane }), Answer::Saved(records)) => self.added(lane, records, cx),
            (Some(Asked::Added { .. }), Answer::Refused(why)) => self.says_why(&why, cx),
            _ => {}
        }
    }

    fn says_why(&self, why: &str, cx: &mut Cx<BoardMsg>) {
        let says = self.locale.refused(self.field(&self.by), why);
        cx.say(Say::bad(self.locale.t("board.refused")).says(says));
    }

    fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|field| &*field.id == name)
    }

    fn value(&self, record: &Record, name: &str) -> Value {
        self.fields.iter().position(|field| &*field.id == name).and_then(|at| record.values.get(at).cloned()).unwrap_or_default()
    }

    fn named(&self, record: &Record) -> Str {
        self.field(&self.title).map_or_else(|| "".into(), |field| self.locale.show(field, &self.value(record, &self.title)))
    }

    fn find(&self, id: &Id) -> Option<(usize, usize)> {
        self.lanes.iter().enumerate().find_map(|(lane, own)| Some((lane, own.rows.iter().position(|row| row.id == *id)?)))
    }

    fn can_move(&self, record: &Record) -> bool {
        self.source.can().set && !record.fixed && self.field(&self.by).is_some_and(|field| field.editable)
    }

    /// Takes the card out of one column and puts it into another, here only.
    fn carry(&mut self, id: &Id, to: (usize, usize)) -> Option<(usize, usize)> {
        let from = self.find(id)?;
        let record = self.lanes[from.0].rows.remove(from.1);
        let sum = self.sum.as_ref().and_then(|name| self.value(&record, name).number()).unwrap_or(0.0);
        for (lane, by, more) in [(from.0, -sum, false), (to.0, sum, true)] {
            let own = &mut self.lanes[lane];
            own.total = if more { own.total + 1 } else { own.total.saturating_sub(1) };
            own.sum += by;
        }
        let rows = &mut self.lanes[to.0].rows;
        let at = to.1.min(rows.len());
        rows.insert(at, record);
        Some(from)
    }

    /// The card is put down: it stands there at once, and the source is asked.
    fn put(&mut self, id: &Id, to: (usize, usize), cx: &mut Cx<BoardMsg>) {
        if self.find(id).is_none_or(|from| from == to) {
            return;
        }
        let Some(from) = self.carry(id, to) else { return };
        let lane = &self.lanes[to.0];
        let before = lane.rows.get(to.1 + 1).map(|row| row.id.clone());
        let value = Value::Text(lane.value.clone());
        let change = Change::Put { id: id.clone(), field: self.by.clone(), value, before };
        let ticket = self.ticket();
        match self.source.clone().apply(&change, ticket) {
            Reply::Now(Ok(records)) => self.moved(id, records, cx),
            Reply::Now(Err(why)) => self.back(id, from, &why, cx),
            Reply::Later => {
                self.asked.insert(ticket, Asked::Moved { id: id.clone(), from });
            }
        }
    }

    fn moved(&mut self, id: &Id, records: Vec<Rc<Record>>, cx: &mut Cx<BoardMsg>) {
        for record in records {
            if let Some((lane, at)) = self.find(&record.id) {
                self.lanes[lane].rows[at] = record;
            }
        }
        let Some((lane, at)) = self.find(id) else { return };
        let before = self.lanes[lane].rows.get(at + 1).map_or(Value::Missing, |row| Value::Text(row.id.to_string().into()));
        cx.emit("moved", vec![("id".into(), Value::Text(id.to_string().into())), (self.by.clone(), Value::Text(self.lanes[lane].value.clone())), ("before".into(), before)]);
    }

    /// The source did not agree: the card goes back to where it was.
    fn back(&mut self, id: &Id, from: (usize, usize), why: &str, cx: &mut Cx<BoardMsg>) {
        self.carry(id, from);
        self.says_why(why, cx);
        cx.emit("refused", vec![("says".into(), Value::Text(why.into()))]);
    }

    fn add(&mut self, cx: &mut Cx<BoardMsg>) {
        let Some((lane, title)) = self.writes.take_if(|(_, title)| !title.trim().is_empty()) else { return };
        // The next one can be written right away.
        self.writes = Some((lane, String::new()));
        let values = vec![(self.by.clone(), Value::Text(self.lanes[lane].value.clone())), (self.title.clone(), Value::Text(title.trim().into()))];
        let ticket = self.ticket();
        match self.source.clone().apply(&Change::Add { parent: None, values }, ticket) {
            Reply::Now(Ok(records)) => self.added(lane, records, cx),
            Reply::Now(Err(why)) => self.says_why(&why, cx),
            Reply::Later => {
                self.asked.insert(ticket, Asked::Added { lane });
            }
        }
    }

    fn added(&mut self, lane: usize, records: Vec<Rc<Record>>, cx: &mut Cx<BoardMsg>) {
        let own = &mut self.lanes[lane];
        own.total += records.len();
        for record in records {
            // Behind cards that are not read yet it is not in sight.
            if own.rows.len() + 1 == own.total {
                own.shown = own.shown.max(own.total);
                own.rows.push(record);
            }
        }
        cx.effects.push(Effect::Scroll { key: format!("list/{}", own.value).into(), x: None, y: Some(1e6) });
        cx.emit("changed", vec![("kind".into(), Value::Text("add".into()))]);
    }

    // ---- the hand ---------------------------------------------------------------

    fn dragged(&mut self, id: &Id, event: &Event, cx: &mut Cx<BoardMsg>) {
        match event.phase {
            Phase::Start => {
                let Some(from) = self.find(id) else { return };
                let record = self.lanes[from.0].rows[from.1].clone();
                self.menu = None;
                self.here = Some(id.clone());
                self.hand = Some(Hand { record, from, to: from, keys: false, x: event.x - event.in_x, y: event.y - event.in_y, grip: (event.in_x, event.in_y), width: event.width, height: event.height });
            }
            Phase::Move => match &mut self.hand {
                Some(hand) if !hand.keys => {
                    hand.x = event.x - hand.grip.0;
                    hand.y = event.y - hand.grip.1;
                }
                _ => cx.draw = false,
            },
            Phase::End => self.put_down(cx),
            Phase::Cancel => self.hand = None,
        }
    }

    fn put_down(&mut self, cx: &mut Cx<BoardMsg>) {
        if let Some(hand) = self.hand.take() {
            let id = hand.record.id.clone();
            self.put(&id, hand.to, cx);
            self.tell(&id, "board.put");
            if hand.keys {
                cx.focus(format!("card/{id}"));
            }
        }
    }

    /// Read out: which card, which column, which place.
    fn tell(&mut self, id: &Id, how: &'static str) {
        let place = match &self.hand {
            Some(hand) => Some((hand.to, hand.record.clone())),
            None => self.find(id).map(|at| (at, self.lanes[at.0].rows[at.1].clone())),
        };
        if let Some(((lane, at), record)) = place {
            let own = &self.lanes[lane];
            let of = own.total + usize::from(self.hand.as_ref().is_some_and(|hand| hand.from.0 != lane));
            self.aloud = self.locale.with(how, &[&self.named(&record), &own.name, &(at + 1).to_string(), &of.max(at + 1).to_string()]);
        }
    }

    /// How many cards of the column stand on the screen beside the held one.
    fn others(&self, lane: usize) -> usize {
        let own = &self.lanes[lane];
        own.seen() - usize::from(self.hand.as_ref().is_some_and(|hand| hand.from.0 == lane && hand.from.1 < own.seen()))
    }

    fn over(&mut self, lane: usize, nth: usize, cx: &mut Cx<BoardMsg>) {
        let nth = nth.min(self.others(lane));
        match &mut self.hand {
            Some(hand) if hand.to != (lane, nth) => hand.to = (lane, nth),
            _ => cx.draw = false,
        }
    }

    fn key(&mut self, id: &Id, name: &str, cx: &mut Cx<BoardMsg>) {
        let Some((lane, at)) = self.find(id) else { return };
        if self.hand.as_ref().is_some_and(|hand| hand.keys) {
            return self.key_in_hand(id, name, cx);
        }
        let record = self.lanes[lane].rows[at].clone();
        match name {
            " " if self.can_move(&record) => {
                self.hand = Some(Hand { record, from: (lane, at), to: (lane, at), keys: true, x: 0.0, y: 0.0, grip: (0.0, 0.0), width: 0.0, height: 0.0 });
                self.tell(id, "board.taken");
            }
            "Enter" => cx.emit("open", vec![("id".into(), Value::Text(id.to_string().into()))]),
            "ContextMenu" => self.menu = Some(Menu { id: id.clone(), at: None }),
            _ => {
                let near = |lane: usize| (self.lanes[lane].seen() > 0).then(|| (lane, at.min(self.lanes[lane].seen() - 1)));
                let next = match name {
                    "ArrowDown" => (at + 1 < self.lanes[lane].seen()).then_some((lane, at + 1)),
                    "ArrowUp" => at.checked_sub(1).map(|at| (lane, at)),
                    "ArrowRight" => (lane + 1..self.lanes.len()).find_map(near),
                    "ArrowLeft" => (0..lane).rev().find_map(near),
                    "Home" => Some((lane, 0)),
                    _ => Some((lane, self.lanes[lane].seen() - 1)),
                };
                if let Some((lane, at)) = next {
                    let id = self.lanes[lane].rows[at].id.clone();
                    self.here = Some(id.clone());
                    cx.focus(format!("card/{id}"));
                    cx.effects.push(Effect::Reveal(format!("card/{id}").into()));
                }
            }
        }
    }

    fn key_in_hand(&mut self, id: &Id, name: &str, cx: &mut Cx<BoardMsg>) {
        let Some(hand) = &self.hand else { return };
        let (lane, at) = hand.to;
        let to = match name {
            " " | "Enter" => return self.put_down(cx),
            "Escape" => {
                self.hand = None;
                self.tell(id, "board.back");
                cx.focus(format!("card/{id}"));
                return;
            }
            "ArrowDown" => (lane, (at + 1).min(self.others(lane))),
            "ArrowUp" => (lane, at.saturating_sub(1)),
            "ArrowRight" => ((lane + 1).min(self.lanes.len() - 1), at),
            "ArrowLeft" => (lane.saturating_sub(1), at),
            "Home" => (lane, 0),
            _ => (lane, self.others(lane)),
        };
        let to = (to.0, to.1.min(self.others(to.0)));
        if let Some(hand) = &mut self.hand {
            hand.to = to;
        }
        self.tell(id, "board.over");
        cx.focus(format!("card/{id}"));
        cx.effects.push(Effect::Reveal(format!("card/{id}").into()));
    }

    // ---- how it looks -----------------------------------------------------------

    fn slip(&self, record: &Record) -> Node<BoardMsg> {
        let marks: Vec<Node<BoardMsg>> = self
            .marks
            .iter()
            .filter_map(|name| {
                let (field, value) = (self.field(name)?, self.value(record, name));
                Some(match (&field.kind, value.real()) {
                    _ if value.is_missing() => return None,
                    (FieldKind::Choice(choices), Value::Text(own)) => {
                        let one = choices.iter().find(|one| one.value == *own)?;
                        vec![parts::label(one.icon, one.tone, one.label.clone(), None)]
                    }
                    (_, Value::Many(all)) => all.iter().map(|one| parts::tag(Tone::Plain, one.clone())).collect(),
                    _ => vec![parts::tag(Tone::Plain, self.locale.show(field, &value))],
                })
            })
            .flatten()
            .collect();
        let now = self.locale.present();
        let done = self.lanes.last().is_some_and(|lane| self.value(record, &self.by).text() == Some(&lane.value));
        let facts: Vec<Node<BoardMsg>> = self
            .facts
            .iter()
            .filter_map(|name| {
                let (field, value) = (self.field(name)?, self.value(record, name));
                if value.is_missing() {
                    return None;
                }
                Some(match (&field.kind, &value) {
                    (FieldKind::Time { clock }, Value::Time(at)) => {
                        let late = !done && now.is_some_and(|now| if *clock { *at < now } else { self.locale.day_of(*at) < self.locale.day_of(now) });
                        let fact = boxed(if late { "tv-slip__fact is-late" } else { "tv-slip__fact" }).attr("title", field.label.clone()).child(icon("clock"));
                        fact.child(text("", self.locale.when(*at, *clock)))
                    }
                    _ => boxed("tv-slip__fact").attr("title", field.label.clone()).child(text("", self.locale.show(field, &value))),
                })
            })
            .collect();
        let who = self.who.as_ref().and_then(|name| self.value(record, name).text().filter(|name| !name.is_empty()).map(|name| parts::face(name).attr("title", name)));
        let foot = !facts.is_empty() || who.is_some();
        boxed("tv-slip__in")
            .child(text("tv-slip__title", self.named(record)))
            .maybe((!marks.is_empty()).then(|| boxed("tv-slip__marks").all(marks)))
            .maybe(foot.then(|| boxed("tv-slip__foot").all(facts).child(boxed("tv-space")).maybe(who)))
    }

    fn placed(&self, record: &Rc<Record>, held: bool) -> Node<BoardMsg> {
        let id = &record.id;
        let away = !held && self.hand.as_ref().is_some_and(|hand| hand.record.id == *id);
        let (moves, menu) = (self.can_move(record), self.has_menu(record));
        let first = self.here.is_none() && self.lanes.iter().find_map(|lane| lane.rows.first()).is_some_and(|row| row.id == *id);
        let (key, press, right, more, here) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
        let slip = boxed(if held { "tv-slip is-held" } else { "tv-slip" })
            .key(format!("card/{id}"))
            .attr("tabindex", if first || self.here.as_ref() == Some(id) { "0" } else { "-1" })
            .attr("role", "group")
            .attr("aria-label", self.named(record))
            .child(self.slip(record))
            .maybe(menu.then(|| {
                Node::new(Kind::Button, "tv-more")
                    .key(format!("more/{id}"))
                    .attr("tabindex", "-1")
                    .attr("aria-label", self.locale.t("row.menu"))
                    .attr("aria-haspopup", "menu")
                    .child(icon("more"))
                    .sends(On::Press, BoardMsg::Menu { id: more, at: None })
            }))
            .on(On::Key, move |event| {
                let known = matches!(event.text.as_str(), " " | "Enter" | "Escape" | "ContextMenu" | "ArrowDown" | "ArrowUp" | "ArrowLeft" | "ArrowRight" | "Home" | "End");
                (event.own && known && !event.command).then(|| BoardMsg::Key { id: key.clone(), name: event.text.as_str().into() })
            })
            .on(On::Focus, move |event| event.own.then(|| BoardMsg::Here(here.clone())))
            .sends(On::Press, BoardMsg::Open(press));
        let slip = if menu { slip.on(On::Menu, move |event| Some(BoardMsg::Menu { id: right.clone(), at: Some((event.x, event.y)) })) } else { slip };
        let place = boxed(if away { "tv-place is-away" } else { "tv-place" }).key(format!("at/{id}")).attr("role", "listitem");
        let place = if away { place.attr("aria-hidden", "true") } else { place.attr("settles", format!("card/{id}")) };
        let place = place.child(slip);
        if !moves {
            return place;
        }
        let id = id.clone();
        place.attr("lifts", "").on(On::Drag, move |event| Some(BoardMsg::Drag { id: id.clone(), event: Rc::new(event.clone()) }))
    }

    fn has_menu(&self, record: &Record) -> bool {
        !self.actions.is_empty() || self.can_move(record)
    }

    fn lane(&self, nth: usize) -> Node<BoardMsg> {
        let own = &self.lanes[nth];
        let hand = self.hand.as_ref();
        let comes = hand.is_some_and(|hand| hand.to.0 == nth);
        // The count says how it will be when the card is let go.
        let total = own.total + usize::from(comes) - usize::from(hand.is_some_and(|hand| hand.from.0 == nth));
        let full = own.most.is_some_and(|most| total > most);
        let says = own.most.map_or_else(|| total.to_string(), |most| format!("{total}/{most}"));
        let count = boxed("tv-count").attr("data-tone", if full { "bad" } else { "plain" }).attr_if(full, "title", self.locale.t("board.full")).child(rolling(&says));
        let sum = self.sum.as_ref().and_then(|name| self.field(name)).filter(|_| own.ready).map(|field| text("tv-lane__sum", self.locale.show(field, &Value::Number(own.sum))));
        let add = (self.source.can().add).then(|| {
            Button::new(self.locale.with("board.add_to", &[&own.name])).icon("plus").bare().small().weight(Weight::Quiet).sends(BoardMsg::Write(nth))
        });
        let head = boxed("tv-lane__head").child(boxed("tv-dot").attr("data-tone", own.tone.name())).child(text("tv-lane__name", own.name.clone())).child(count).child(boxed("tv-space")).maybe(sum).maybe(add);

        let mut cards: Vec<Node<BoardMsg>> = Vec::new();
        let slot = |hand: &Hand| {
            if hand.keys { self.placed(&hand.record, true) } else { boxed("tv-place__slot").key("slot").attr("aria-hidden", "true").place(Place::H(hand.height)) }
        };
        let mut passed = 0;
        for row in own.rows.iter().take(own.shown) {
            let held = hand.is_some_and(|hand| hand.record.id == row.id);
            if let Some(hand) = hand.filter(|hand| !held && hand.to == (nth, passed)) {
                cards.push(slot(hand));
            }
            if !held {
                passed += 1;
                cards.push(self.placed(row, false));
            } else if hand.is_some_and(|hand| !hand.keys) {
                // It listens to the pointer until it is let go.
                cards.push(self.placed(row, false));
            }
        }
        if let Some(hand) = hand.filter(|hand| hand.to.0 == nth && hand.to.1 >= passed) {
            cards.push(slot(hand));
        }
        let empty = own.ready && cards.is_empty();
        let left = own.total.saturating_sub(own.shown);
        let list = boxed("tv-lane__list")
            .key(format!("list/{}", own.value))
            .attr("role", "list")
            .attr("aria-label", own.name.clone())
            .on(On::Over, move |event| Some(if event.phase == Phase::Move { BoardMsg::Over { lane: nth, nth: event.nth } } else { BoardMsg::Nowhere }))
            .all(cards)
            .maybe((!own.ready).then(|| match &own.wrong {
                Some(why) => busy::failed(&self.locale, self.locale.t("busy.failed").into(), why.clone(), BoardMsg::Retry).key("wrong"),
                None => bones(&self.locale, Bones::Words(4)).key("waits"),
            }))
            .maybe(empty.then(|| text("tv-lane__none", self.locale.t("board.none")).key("none").attr("aria-hidden", "true")))
            .maybe((own.total > own.shown).then(|| {
                boxed("tv-lane__more").key("more").child(Button::new(self.locale.with("board.more", &[&left.min(READ).to_string()])).small().weight(Weight::Quiet).sends(BoardMsg::More(nth)))
            }));
        let write = self.writes.as_ref().filter(|(lane, _)| *lane == nth).map(|(_, title)| self.new_card(title));
        boxed(if comes && hand.is_some_and(|hand| !hand.keys) { "tv-lane is-over" } else { "tv-lane" })
            .key(format!("lane/{}", own.value))
            .attr("data-tone", own.tone.name())
            .attr_if(!own.ready && own.wrong.is_none(), "aria-busy", "true")
            .on(On::Over, move |event| Some(if event.phase == Phase::Move { BoardMsg::OverEnd { lane: nth, first: event.in_y < event.height / 2.0 } } else { BoardMsg::Nowhere }))
            .child(head)
            .child(list)
            .maybe(write)
    }

    fn new_card(&self, title: &str) -> Node<BoardMsg> {
        let field = Node::new(Kind::Area, "tv-lane__write")
            .key("write")
            .attr("rows", "2")
            .attr("enter", "sends")
            .attr("aria-label", self.locale.t("board.write"))
            .attr("placeholder", self.locale.t("board.write"))
            .attr("value", title)
            .on(On::Input, |event| Some(BoardMsg::Written(event.text.clone())))
            .on(On::Key, |event| match event.text.as_str() {
                "Enter" if !event.shift => Some(BoardMsg::WriteDone),
                "Escape" => Some(BoardMsg::WriteOff),
                _ => None,
            });
        boxed("tv-lane__new").key("new").leaves(200).child(
            boxed("tv-lane__sheet").child(field).child(
                boxed("tv-lane__does")
                    .child(Button::new(self.locale.t("board.add")).small().weight(Weight::Main).off(title.trim().is_empty()).sends(BoardMsg::WriteDone))
                    .child(Button::new(self.locale.t("cancel")).small().weight(Weight::Quiet).sends(BoardMsg::WriteOff)),
            ),
        )
    }

    fn card_menu(&self, menu: &Menu) -> Option<Node<BoardMsg>> {
        let (lane, at) = self.find(&menu.id)?;
        let (own, id) = (&self.lanes[lane], &menu.id);
        let record = &own.rows[at];
        let over = Node::new(Kind::Overlay, "tv-pop tv-pop--menu").key("menu").attr("role", "menu").leaves(120).sends(On::Dismiss, BoardMsg::MenuOff);
        let over = match menu.at {
            Some((x, y)) => over.attr("at", format!("{x},{y}")),
            None => over.attr("anchor", format!("more/{id}")).attr("side", "end"),
        };
        let mut nodes = vec![parts::item(Some("arrow-right"), self.locale.t("board.open"), "").sends(On::Press, BoardMsg::Open(id.clone()))];
        if self.can_move(record) {
            if at > 0 {
                nodes.push(parts::item(Some("arrow-up"), self.locale.t("board.first"), "").sends(On::Press, BoardMsg::Send { id: id.clone(), lane }));
            }
            nodes.push(boxed("tv-pop__line"));
            nodes.push(text("tv-pop__label", self.locale.t("board.move")));
            nodes.extend(self.lanes.iter().enumerate().map(|(nth, other)| {
                let here = nth == lane;
                let one = parts::item(None, other.name.clone(), if here { "is-on" } else { "" });
                let does = if here { BoardMsg::MenuOff } else { BoardMsg::Send { id: id.clone(), lane: nth } };
                let mut one = one.maybe(here.then(|| icon("check"))).sends(On::Press, does);
                one.children.insert(0, boxed("tv-dot").attr("data-tone", other.tone.name()));
                one
            }));
        }
        if !self.actions.is_empty() {
            nodes.push(boxed("tv-pop__line"));
        }
        nodes.extend(self.actions.iter().map(|action| {
            parts::item(Some(action.icon), action.label.clone(), if action.danger { "is-danger" } else { "" }).sends(On::Press, BoardMsg::Act { id: id.clone(), action: action.id.clone() })
        }));
        Some(over.all(nodes))
    }
}

impl Control for Board {
    type Msg = BoardMsg;

    fn view(&self) -> Node<BoardMsg> {
        let carried = self.hand.as_ref().filter(|hand| !hand.keys);
        let ghost = carried.map(|hand| {
            Node::new(Kind::Float, "tv-carried")
                .key("carried")
                .attr("settles", format!("card/{}", hand.record.id))
                .place(Place::X(hand.x))
                .place(Place::Y(hand.y))
                .place(Place::W(hand.width))
                .child(boxed("tv-slip is-carried").child(self.slip(&hand.record)))
        });
        boxed(if carried.is_some() { "tv-board is-carrying" } else { "tv-board" })
            .attr("role", "group")
            .attr("aria-label", self.label.clone())
            // Between the columns nothing changes; outside of them the card goes home.
            .on(On::Over, |event| (event.phase == Phase::Cancel).then_some(BoardMsg::Nowhere))
            .all((0..self.lanes.len()).map(|nth| self.lane(nth)))
            .maybe(ghost)
            .maybe(self.menu.as_ref().and_then(|menu| self.card_menu(menu)))
            .child(boxed("tv-aloud").key("aloud").attr("aria-live", "assertive").says(self.aloud.clone()))
    }

    fn update(&mut self, message: BoardMsg, cx: &mut Cx<BoardMsg>) {
        match message {
            BoardMsg::Data(ticket, answer) => self.answered(ticket, answer, cx),
            BoardMsg::Retry => {
                for lane in (0..self.lanes.len()).filter(|lane| self.lanes[*lane].wrong.is_some()).collect::<Vec<_>>() {
                    self.read(lane, 0);
                }
            }
            BoardMsg::Drag { id, event } => self.dragged(&id, &event, cx),
            BoardMsg::Over { lane, nth } => self.over(lane, nth, cx),
            BoardMsg::OverEnd { lane, first } => self.over(lane, if first { 0 } else { usize::MAX }, cx),
            BoardMsg::Nowhere => match &mut self.hand {
                Some(hand) if hand.to != hand.from => hand.to = hand.from,
                _ => cx.draw = false,
            },
            BoardMsg::Key { id, name } => self.key(&id, &name, cx),
            BoardMsg::Here(id) => {
                cx.draw = self.here.as_ref() != Some(&id);
                self.here = Some(id);
            }
            BoardMsg::Open(id) => {
                self.menu = None;
                cx.emit("open", vec![("id".into(), Value::Text(id.to_string().into()))]);
            }
            BoardMsg::Menu { id, at } => self.menu = Some(Menu { id, at }),
            BoardMsg::MenuOff => self.menu = None,
            BoardMsg::Send { id, lane } => {
                self.menu = None;
                self.put(&id, (lane, 0), cx);
                self.tell(&id, "board.put");
                cx.focus(format!("card/{id}"));
                cx.effects.push(Effect::Reveal(format!("card/{id}").into()));
            }
            BoardMsg::Act { id, action } => {
                self.menu = None;
                cx.emit("act", vec![("action".into(), Value::Text(action)), ("id".into(), Value::Text(id.to_string().into()))]);
            }
            BoardMsg::More(lane) => {
                self.lanes[lane].shown += READ;
                let start = self.lanes[lane].rows.len();
                self.read(lane, start);
            }
            BoardMsg::Write(lane) => {
                self.writes = Some((lane, String::new()));
                cx.focus("write");
            }
            BoardMsg::Written(title) => {
                if let Some((_, own)) = &mut self.writes {
                    *own = title;
                }
            }
            BoardMsg::WriteDone => {
                self.add(cx);
                cx.focus("write");
            }
            BoardMsg::WriteOff => self.writes = None,
        }
    }
}
