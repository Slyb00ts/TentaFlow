// =============================================================================
// File: tentaflow-view-web/src/drafts/account/away.rs
// Purpose: The days a person is away, who stands in for them and what of their
//          open work goes to whom, in one window; and whom they stand in for.
// =============================================================================

use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::{boxed, text, Str};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::people::{People, PeopleMsg, Who};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{question, Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say};

use super::picked;

const PEOPLE: [(&str, &str, &str); 5] = [
    ("marek", "Marek Nowak", "Zastępca kierownika pracowni"),
    ("ewa", "Ewa Lis", "Starszy technik"),
    ("tomasz", "Tomasz Zieliński", "Kierownik zakładu"),
    ("jan", "Jan Wójcik", "Lekarz opisujący"),
    ("olga", "Olga Mazur", "Koordynator badań"),
];
const WORK: [(&str, &str, &str); 3] = [("protocol", "Nowy protokół badań płuc", "Projekt „Badania przesiewowe”"), ("orders", "Zamówienie kontrastu na styczeń", "Projekt „Zaopatrzenie”"), ("grid", "Grafik dyżurów na luty", "Projekt „Pracownia TK”")];
const KINDS: [(&str, &str); 3] = [("leave", "Urlop"), ("training", "Szkolenie"), ("other", "Inna")];
const SCOPES: [(&str, &str); 3] = [("all", "Wszystko"), ("approvals", "Zatwierdzenia"), ("escalations", "Eskalacje")];
const STAYS: &str = "stays";

fn name_of(list: &[(&'static str, &'static str)], id: &str) -> &'static str {
    list.iter().find(|(own, _)| *own == id).map_or("", |(_, name)| name)
}

fn person(id: &str) -> &'static str {
    PEOPLE.iter().find(|(own, ..)| *own == id).map_or("", |(_, name, _)| name)
}

/// Days away, or days somebody stands in; both ends count.
#[derive(Clone)]
struct Time {
    first: i64,
    /// Without it, until somebody changes it.
    last: Option<i64>,
    kind: Str,
    deputy: Option<Str>,
    scope: Str,
    outlook: bool,
    /// Which work goes to whom.
    given: Vec<(usize, Str)>,
    note: Str,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Of {
    Away,
    Deputy,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    Nothing,
    One(Of, usize),
    /// A new one, or a change of one that is there.
    Edit(Of, Option<usize>),
    Leave(Of, usize),
}

#[derive(Clone, Debug)]
pub enum AwayMsg {
    One(bool, usize),
    New(bool),
    Edit(bool, usize),
    Leave(bool, usize),
    Left(bool, usize),
    Back(bool, usize),
    Past,
    Work,
    Close,
    Save,
    Days(FormMsg),
    Cover(FormMsg),
    Given(FormMsg),
    Who(PeopleMsg),
}

pub struct Away {
    locale: Locale,
    today: i64,
    away: Vec<Time>,
    deputies: Vec<Time>,
    /// Whom the person stands in for.
    covers: Vec<(&'static str, Time)>,
    past: Vec<Time>,
    past_open: bool,
    open: Open,
    days: Form,
    cover: Form,
    given: Form,
    work_open: bool,
    who: Nested<People>,
    /// What was taken away last, for putting it back.
    gone: Option<Time>,
}

fn of(is_away: bool) -> Of {
    if is_away { Of::Away } else { Of::Deputy }
}

fn choices(list: &[(&str, &str)]) -> FieldKind {
    FieldKind::Choice(list.iter().map(|(id, name)| Choice::new(id, name, Tone::Plain)).collect())
}

impl Away {
    pub fn new(locale: Locale, now: i64, full: bool) -> Away {
        let today = locale.day_of(now);
        let time = |first: i64, last: Option<i64>, kind: &str, deputy: Option<&str>, scope: &str| Time { first: today + first, last: last.map(|day| today + day), kind: kind.into(), deputy: deputy.map(Str::from), scope: scope.into(), outlook: false, given: Vec::new(), note: "".into() };
        let none = |name| Form::new(name, Vec::new().into(), locale.clone());
        Away {
            today,
            away: if full {
                vec![
                    Time { outlook: true, given: vec![(0, "marek".into()), (1, "olga".into())], note: "Kontrast zamawiamy do 4 stycznia.".into(), ..time(4, Some(12), "leave", Some("marek"), "all") },
                    time(20, Some(21), "training", None, "all"),
                ]
            } else {
                Vec::new()
            },
            deputies: if full { vec![time(-54, None, "", Some("ewa"), "approvals")] } else { Vec::new() },
            covers: if full { vec![("Tomasz Zieliński", time(-3, Some(6), "", None, "all"))] } else { Vec::new() },
            past: if full { vec![time(-144, Some(-131), "leave", Some("marek"), "all"), time(-62, Some(-61), "training", Some("ewa"), "all")] } else { Vec::new() },
            past_open: false,
            open: Open::Nothing,
            days: none("days"),
            cover: none("cover"),
            given: none("given"),
            work_open: false,
            who: Nested::new("who", People::new("Kto zastępuje", Vec::new(), locale.clone())),
            gone: None,
            locale,
        }
    }

    fn list(&mut self, of: Of) -> &mut Vec<Time> {
        if of == Of::Away { &mut self.away } else { &mut self.deputies }
    }

    fn at(&self, of: Of, at: usize) -> &Time {
        if of == Of::Away { &self.away[at] } else { &self.deputies[at] }
    }

    fn range(&self, time: &Time) -> String {
        match time.last {
            Some(last) if last == time.first => self.locale.short_day(last),
            Some(last) => self.locale.days_short(time.first, last),
            None => format!("od {}, do odwołania", self.locale.short_day(time.first)),
        }
    }

    fn state<M: 'static>(&self, time: &Time) -> Node<M> {
        if time.first > self.today { parts::state(Tone::Info, "zaplanowane".into()) } else { parts::state(Tone::Good, "trwa".into()) }
    }

    /// Fills the window in with what there is.
    fn edits(&mut self, of: Of, at: Option<usize>) {
        let l = self.locale.clone();
        let had = at.map(|at| self.at(of, at).clone());
        let day = |day: Option<i64>| day.map_or(Value::Missing, |day| Value::Time(l.midnight(day)));
        let mut fields = vec![
            Field::new("first", "Od dnia", FieldKind::Time { clock: false }).required(),
            Field::new("last", "Ostatni dzień", FieldKind::Time { clock: false }).about("Puste: do odwołania."),
        ];
        if of == Of::Away {
            fields.insert(0, Field::new("kind", "Rodzaj", choices(&KINDS)).required());
        }
        self.days = Form::new("days", fields.into(), l.clone())
            .with("kind", Value::Text(had.as_ref().map_or("leave".into(), |had| had.kind.clone())))
            .with("first", day(Some(had.as_ref().map_or(self.today, |had| had.first))))
            .with("last", day(had.as_ref().and_then(|had| had.last)));
        let mut cover = vec![Field::new("scope", "W czym zastępuje", choices(&SCOPES)).required()];
        if of == Of::Away {
            cover.push(Field::new("outlook", "Wpisz też do kalendarza Outlook", FieldKind::Bool));
        }
        self.cover = Form::new("cover", cover.into(), l.clone())
            .with("scope", Value::Text(had.as_ref().map_or("all".into(), |had| had.scope.clone())))
            .with("outlook", Value::Bool(had.as_ref().is_none_or(|had| had.outlook)));
        let all = PEOPLE.map(|(id, name, about)| {
            let who = Who::new(id, name, about);
            // Nobody is asked to stand in while away.
            if id == "tomasz" { who.away(l.midnight(self.today + 6)) } else { who }
        });
        let deputy: Vec<&str> = had.as_ref().and_then(|had| had.deputy.as_deref()).into_iter().collect();
        self.who = Nested::new("who", People::new("Kto zastępuje", all.to_vec(), l.clone()).with(&deputy));
        self.gives(had.as_ref());
        self.work_open = had.as_ref().is_some_and(|had| !had.given.is_empty());
        self.open = Open::Edit(of, at);
    }

    /// Every piece of open work, and to whom it goes: as it was, or to the deputy.
    fn gives(&mut self, had: Option<&Time>) {
        let people: Vec<(&str, &str)> = [(STAYS, "Zostaje u mnie")].into_iter().chain(PEOPLE.iter().map(|(id, name, _)| (*id, *name))).collect();
        let fields = WORK.iter().map(|(id, name, _)| Field::new(id, name, choices(&people)).required()).chain([Field::new("note", "Notatka dla przejmujących", FieldKind::Long)]);
        let mut form = Form::new("given", fields.collect(), self.locale.clone()).with("note", Value::Text(had.map_or("".into(), |had| had.note.clone())));
        let deputy = self.who.chosen().first().map_or(Str::from(STAYS), |who| who.id.clone());
        for (at, (id, ..)) in WORK.iter().enumerate() {
            let taker = match had {
                Some(had) => had.given.iter().find(|(own, _)| *own == at).map_or(Str::from(STAYS), |(_, taker)| taker.clone()),
                None => deputy.clone(),
            };
            form = form.with(id, Value::Text(taker));
        }
        self.given = form;
    }

    fn save(&mut self, cx: &mut Cx<AwayMsg>) {
        let Open::Edit(of, at) = self.open else { return };
        let Some(days) = self.days.read(None, cx) else { return };
        let day = |id: &str| days.iter().find(|(own, _)| &**own == id).and_then(|(_, value)| if let Value::Time(ms) = value { Some(self.locale.day_of(*ms)) } else { None });
        let (first, last) = (day("first").unwrap_or(self.today), day("last"));
        if last.is_some_and(|last| last < first) {
            self.days.refuse("last", "Ostatni dzień nie może być przed pierwszym".into());
            return;
        }
        let deputy = self.who.chosen().first().map(|who| who.id.clone());
        if of == Of::Deputy && deputy.is_none() {
            cx.say(Say::bad("Wybierz, kto Cię zastąpi"));
            return;
        }
        let given = if deputy.is_some() && of == Of::Away {
            WORK.iter().enumerate().filter_map(|(at, (id, ..))| picked(&self.given, id).filter(|taker| **taker != *STAYS).map(|taker| (at, taker))).collect()
        } else {
            Vec::new()
        };
        let time = Time {
            first,
            last,
            kind: picked(&self.days, "kind").unwrap_or_else(|| "".into()),
            deputy,
            scope: picked(&self.cover, "scope").unwrap_or_else(|| "all".into()),
            outlook: self.cover.field("outlook").is_some_and(|field| self.cover.value(field) == Ok(Value::Bool(true))),
            given,
            note: picked(&self.given, "note").unwrap_or_else(|| "".into()),
        };
        let says = format!("{}: {}", if of == Of::Away { "Nieobecność" } else { "Zastępstwo" }, self.range(&time));
        let list = self.list(of);
        match at {
            Some(at) => list[at] = time,
            None => list.push(time),
        }
        list.sort_by_key(|time| time.first);
        self.open = Open::Nothing;
        cx.say(Say::good(says));
    }

    // ---- view -----------------------------------------------------------------

    fn line(&self, own: Of, at: usize) -> Thing<AwayMsg> {
        let time = self.at(own, at);
        let who = time.deputy.as_deref().map(person);
        match own {
            Of::Away => {
                let mut says = who.map_or("Bez zastępcy".to_owned(), |who| format!("Zastępuje {who}"));
                if !time.given.is_empty() {
                    says += &format!(", {}", self.locale.count_of("przekazane zadanie|przekazane zadania|przekazanych zadań", time.given.len()));
                }
                Thing::new(format!("away-{at}"), parts::tile("calendar", Tone::Accent, ""), format!("{} · {}", self.range(time), name_of(&KINDS, &time.kind)), says)
            }
            Of::Deputy => Thing::new(format!("deputy-{at}"), parts::sized(parts::face(who.unwrap_or("")), 30), who.unwrap_or(""), format!("{} · {}", name_of(&SCOPES, &time.scope), self.range(time))),
        }
        .state(self.state(time))
        .opens(AwayMsg::One(own == Of::Away, at))
    }

    fn details(&self, own: Of, at: usize) -> Node<AwayMsg> {
        let time = self.at(own, at);
        let is_away = own == Of::Away;
        let who = time.deputy.as_deref().map(person);
        let mut rows = vec![("Dni", self.range(time))];
        if is_away {
            rows.push(("Zastępuje", who.unwrap_or("nikt").into()));
        }
        if who.is_some() {
            rows.push(("W czym", name_of(&SCOPES, &time.scope).to_lowercase()));
        }
        if is_away {
            rows.push(("Kalendarz Outlook", if time.outlook { "wpisane" } else { "nie wpisane" }.into()));
        }
        let title = if is_away { name_of(&KINDS, &time.kind).to_owned() } else { format!("Zastępuje Cię {}", who.unwrap_or("")) };
        let mut window = Window::new("one", title).icon(if is_away { "calendar" } else { "users" }).size(if time.given.is_empty() { Size::Small } else { Size::Plain }).child(parts::facts(rows.into_iter().map(|(name, says)| (name.into(), text("", says)))));
        if !time.given.is_empty() {
            let back = time.last.map(|last| format!("wróci {}", self.locale.short_day(last + 1)));
            let work = things("Przekazana praca", time.given.iter().map(|(work, taker)| {
                Thing::new(WORK[*work].0, parts::sized(parts::face(person(taker)), 30), WORK[*work].1, person(taker)).state(parts::state(Tone::Plain, back.clone().unwrap_or_else(|| "bez końca".into()).into()))
            }));
            window = window.child(parts::part("Przekazana praca", time.note.clone(), work));
        }
        window
            .apart({
                let out = if is_away { Button::new("Usuń").icon("trash") } else { Button::new("Zakończ") };
                out.weight(Weight::Quiet).sends(AwayMsg::Leave(is_away, at))
            })
            .foot([Button::new("Zmień").icon("edit").sends(AwayMsg::Edit(is_away, at))])
            .node(&self.locale, AwayMsg::Close)
    }

    fn edit(&self, own: Of, at: Option<usize>) -> Node<AwayMsg> {
        let is_away = own == Of::Away;
        let title = match (is_away, at.is_some()) {
            (true, false) => "Nowa nieobecność",
            (true, true) => "Zmień nieobecność",
            (false, false) => "Nowe zastępstwo",
            (false, true) => "Zmień zastępstwo",
        };
        let deputy = self.who.chosen().first();
        let who = boxed("tv-form").child(parts::labelled("Kto Cię zastępuje", if is_away && deputy.is_none() { "Bez zastępcy zatwierdzenia czekają na Twój powrót." } else { "" }, self.who.view(AwayMsg::Who)));
        let cover: &[Str] = &if deputy.is_some() || !is_away { vec!["scope".into(), "outlook".into()] } else { vec!["outlook".into()] };
        let mut window = Window::new("edit", title).icon(if is_away { "calendar" } else { "users" });
        if is_away {
            window = window.child(self.days.view(None).map(AwayMsg::Days)).child(who).child(self.cover.view(Some(cover)).map(AwayMsg::Cover));
            if deputy.is_some() {
                let goes = WORK.iter().filter(|(id, ..)| picked(&self.given, id).is_some_and(|taker| *taker != *STAYS)).count();
                window = window.child(parts::fold("Przekaż otwartą pracę".into(), format!("{goes} z {}", WORK.len()).into(), self.work_open, AwayMsg::Work, self.given.view(None).map(AwayMsg::Given)));
            }
        } else {
            window = window.child(who).child(self.cover.view(Some(cover)).map(AwayMsg::Cover)).child(self.days.view(None).map(AwayMsg::Days));
        }
        window
            .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(AwayMsg::Close), Button::new(if at.is_some() { "Zapisz" } else { "Dodaj" }).weight(Weight::Main).sends(AwayMsg::Save)])
            .keeps(self.days.touched() || self.cover.touched() || self.given.touched())
            .node(&self.locale, AwayMsg::Close)
    }

    fn absences(&self) -> Node<AwayMsg> {
        let add = Button::new("Dodaj nieobecność").icon("plus").small().sends(AwayMsg::New(true));
        let body = if self.away.is_empty() { parts::nothing("calendar", "Nie masz zaplanowanych nieobecności".into(), "".into(), None) } else { things("Nieobecności", (0..self.away.len()).map(|at| self.line(Of::Away, at))) };
        let past = (!self.past.is_empty()).then(|| {
            let all = self.past.iter().enumerate().map(|(at, time)| {
                let who = time.deputy.as_deref().map(person).unwrap_or("");
                Thing::new(at.to_string(), parts::tile("calendar", Tone::Plain, ""), format!("{} · {}", self.range(time), name_of(&KINDS, &time.kind)), format!("Zastępuje {who}"))
            });
            parts::fold("Zakończone".into(), self.past.len().to_string().into(), self.past_open, AwayMsg::Past, things("Zakończone", all))
        });
        parts::card("Nieobecności".into(), Some(add)).child(body).maybe(past).child(text("tv-hint", "Daty widzą Twoi przełożeni i administrator. Pozostali widzą tylko, że Cię nie ma."))
    }
}

impl Control for Away {
    type Msg = AwayMsg;

    fn view(&self) -> Node<AwayMsg> {
        let add = Button::new("Dodaj zastępcę").icon("plus").small().sends(AwayMsg::New(false));
        let deputies = if self.deputies.is_empty() {
            parts::nothing("users", "Nikt Cię na stałe nie zastępuje".into(), "".into(), None)
        } else {
            things("Kto Cię zastępuje", (0..self.deputies.len()).map(|at| self.line(Of::Deputy, at)))
        };
        let covers = (!self.covers.is_empty()).then(|| {
            let all = self.covers.iter().map(|(who, time)| Thing::new(*who, parts::sized(parts::face(who), 30), *who, format!("{} · {}", name_of(&SCOPES, &time.scope), self.range(time))).state(self.state(time)));
            parts::card("Kogo zastępujesz".into(), None).child(things("Kogo zastępujesz", all))
        });
        let over = match self.open {
            Open::Nothing => None,
            Open::One(of, at) => Some(self.details(of, at)),
            Open::Edit(of, at) => Some(self.edit(of, at)),
            Open::Leave(of, at) => {
                let is_away = of == Of::Away;
                let time = self.at(of, at);
                let (title, says, does) = if is_away {
                    let work = if time.given.is_empty() { "" } else { " Przekazana praca zostanie u Ciebie." };
                    (format!("Usunąć nieobecność {}?", self.range(time)), format!("Zniknie też z kalendarza Outlook.{work}"), "Usuń")
                } else {
                    (format!("Zakończyć zastępstwo: {}?", time.deputy.as_deref().map(person).unwrap_or("")), "Od dziś nikt nie będzie zatwierdzał za Ciebie.".into(), "Zakończ")
                };
                Some(question(&self.locale, title, says, does, true, AwayMsg::Left(is_away, at), AwayMsg::Close))
            }
        };
        parts::stack([self.absences(), parts::card("Kto Cię zastępuje".into(), Some(add)).child(deputies)]).maybe(covers).maybe(over)
    }

    fn update(&mut self, message: AwayMsg, cx: &mut Cx<AwayMsg>) {
        match message {
            AwayMsg::One(is_away, at) => self.open = Open::One(of(is_away), at),
            AwayMsg::New(is_away) => self.edits(of(is_away), None),
            AwayMsg::Edit(is_away, at) => self.edits(of(is_away), Some(at)),
            AwayMsg::Leave(is_away, at) => self.open = Open::Leave(of(is_away), at),
            AwayMsg::Left(is_away, at) => {
                self.open = Open::Nothing;
                self.gone = Some(self.list(of(is_away)).remove(at));
                cx.say(Say::good(if is_away { "Nieobecność usunięta" } else { "Zastępstwo zakończone" }).does("Cofnij", AwayMsg::Back(is_away, at)));
            }
            AwayMsg::Back(is_away, at) => {
                if let Some(time) = self.gone.take() {
                    let list = self.list(of(is_away));
                    list.insert(at.min(list.len()), time);
                }
            }
            AwayMsg::Past => self.past_open = !self.past_open,
            AwayMsg::Work => self.work_open = !self.work_open,
            AwayMsg::Close => self.open = Open::Nothing,
            AwayMsg::Save => self.save(cx),
            AwayMsg::Days(message) => cx.inside(AwayMsg::Days, |cx| self.days.update(message, cx)),
            AwayMsg::Cover(message) => cx.inside(AwayMsg::Cover, |cx| self.cover.update(message, cx)),
            AwayMsg::Given(message) => cx.inside(AwayMsg::Given, |cx| self.given.update(message, cx)),
            AwayMsg::Who(message) => {
                let told = self.who.update(message, cx, AwayMsg::Who);
                if told.iter().any(|(name, _)| *name == "chosen") && !self.given.touched() {
                    self.gives(None);
                }
            }
        }
    }
}
