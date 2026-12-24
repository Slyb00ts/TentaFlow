// =============================================================================
// File: tentaflow-view-web/src/cards.rs
// Purpose: The cards and the waiting places of the catalogue. What is counted,
//          what happens and what fails is made up and moved by the clock.
// =============================================================================

use tentaflow_view::busy::{bones, dots, failed, ring, steps, Bones, Doing, Load};
use tentaflow_view::cards::{alarms, figures, history, Alarm, Figure, Past, Way};
use tentaflow_view::data::{Field, FieldKind, Tone, Value};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::people::{People, PeopleMsg, Sort, Who};
use tentaflow_view::{Cx, Locale, Nested, Node, Str};

const MINUTE: i64 = 60_000;
const DAY: i64 = 1440 * MINUTE;
const BEAT_MS: u32 = 2200;
/// How long one loading takes here.
const LOADS_MS: u32 = 1500;

#[derive(Clone, Debug)]
pub enum CardsMsg {
    Tick,
    Open(&'static str),
    Turn,
    More,
    Wake,
    Alarm(Str),
    Seen(Str),
    Tag(usize),
    Owner(PeopleMsg),
    Team(PeopleMsg),
    Flat(PeopleMsg),
    Load(bool),
    Came(bool),
    Step(usize),
}

pub struct Cards {
    locale: Locale,
    now: i64,
    beat: u32,
    live: bool,
    past: Vec<Past>,
    alarms: Vec<Alarm>,
    tags: Vec<&'static str>,
    owner: Nested<People>,
    team: Nested<People>,
    flat: Nested<People>,
    loaded: Load<()>,
    step: usize,
}

fn people(now: i64) -> Vec<Who> {
    vec![
        Who::new("ak", "Anna Kowalska", "Zespół danych").load(0.7),
        Who::new("mn", "Marek Nowak", "Radiologia").load(0.95),
        Who::new("ew", "Ewa Wiśniewska", "Onkologia").load(1.3).away(now + 9 * DAY),
        Who::new("pz", "Paweł Zieliński", "Informatyka").load(0.4),
        Who::new("jl", "Joanna Lis", "Laboratorium").load(0.55),
        Who::new("tomo", "Pracownia tomografii", "12 osób").sort(Sort::Group),
        Who::new("dyz", "Dyżur informatyków", "4 osoby").sort(Sort::Group),
        Who::new("opisy", "Agent opisów", "model na naszym serwerze").sort(Sort::Agent),
        Who::new("kod", "Agent kodowania", "model na naszym serwerze").sort(Sort::Agent),
    ]
}

fn wrong(now: i64) -> Vec<Alarm> {
    vec![
        Alarm::new("pacs", Tone::Bad, "Brak połączenia z PACS", "serwer-2", now - 6 * MINUTE).many(4),
        Alarm::new("slow", Tone::Warn, "Zapis trwa dłużej niż zwykle", "zbiór onkologia", now - 52 * MINUTE),
        Alarm::new("cert", Tone::Info, "Nowy certyfikat działa", "serwer-1", now - 264 * MINUTE),
    ]
}

impl Cards {
    pub fn new(locale: Locale, now: i64) -> Cards {
        let past = vec![
            Past::new("1", Tone::Good, "Dodanie wierszy z pliku", now - 14 * MINUTE, "Anna Kowalska").says("badania-2026-12.csv, 1284 wiersze"),
            Past::new("2", Tone::Accent, "Nowa kolumna: dawka", now - DAY, "Marek Nowak").says("Liczba, może być pusta"),
            Past::new("3", Tone::Plain, "Utworzenie tabeli", now - 22 * DAY, "Anna Kowalska"),
        ];
        let who = |label: &str| People::new(label.to_owned(), people(now), locale.clone());
        Cards {
            past,
            alarms: wrong(now),
            tags: vec!["tomografia", "onkologia", "2026"],
            owner: Nested::new("owner", who("Właściciel").with(&["ak"])),
            team: Nested::new("team", who("Zespół").many().with(&["mn", "tomo"])),
            flat: Nested::new("flat", who("Kto to zrobi").flat().with(&["mn"])),
            loaded: Load::Here(()),
            step: 1,
            live: true,
            beat: 0,
            now,
            locale,
        }
    }

    pub fn begin(&self, cx: &mut Cx<CardsMsg>) {
        cx.after(BEAT_MS, CardsMsg::Tick);
    }

    fn numbers(&self) -> Node<CardsMsg> {
        let l = &self.locale;
        let beat = f64::from(self.beat);
        let added = 1284.0 + (beat * beat * 7.0 + beat * 31.0) % 900.0;
        let count = Field::new("rows", "Wiersze", FieldKind::Number { decimals: 0, unit: "wiersz|wiersze|wierszy".into() });
        let free = Field::new("size", "Zajęte miejsce", FieldKind::Bytes);
        let time = Field::new("time", "Średni czas opisu", FieldKind::Length);
        let line = |from: f64, by: f64, wave: f64| (0..20).map(|at| Some(from + by * f64::from(at) + wave * (f64::from(at) * 1.7).sin())).collect();
        let errors = 3.0 + f64::from(self.beat / 3 % 4);
        figures([
            Figure::of(l, &count, &Value::Number(41_208.0 + added)).icon("table").went(Way::Up, Tone::Good, format!("{} dziś", l.number(added, 0))).line(line(4.0, 0.5, 0.7)).sends(CardsMsg::Open("Wiersze")),
            Figure::of(l, &free, &Value::Number(7.1e12 + beat * 0.1e12 % 2e12)).icon("database").says("starczy na 41 dni").line(line(2.0, 0.3, 0.2)).sends(CardsMsg::Open("Miejsce")),
            Figure::new("Błędy z 24 godzin", &l.number(errors, 0)).icon("warning").went(Way::Up, Tone::Bad, format!("{} więcej niż wczoraj", errors - 1.0)).alarm(true).sends(CardsMsg::Open("Błędy")),
            Figure::of(l, &time, &Value::Number((74.0 + f64::from(self.beat % 5)) * MINUTE as f64)).icon("clock").went(Way::Down, Tone::Good, "6 min krócej niż w listopadzie").line(line(9.0, -0.2, 0.5)).sends(CardsMsg::Open("Czas")),
        ])
    }

    fn signs(&self) -> Node<CardsMsg> {
        let faces = parts::line([18, 22, 28, 36, 48].map(|size| parts::sized(parts::face("Ewa Wiśniewska"), size)));
        let sorts = parts::line([Sort::Person, Sort::Group, Sort::Agent].map(|sort| parts::sized(Who::new("x", "Anna Kowalska", "").sort(sort).face(), 28)));
        let tags = parts::line([
            parts::label(None, Tone::Info, "wersja 3".into(), None),
            parts::label(None, Tone::Accent, "nowe".into(), None),
            parts::label(Some("lock"), Tone::Warn, "dane osobowe".into(), None),
            parts::label(Some("branch"), Tone::Plain, "main".into(), None),
            parts::label(None, Tone::Good, "na bieżąco".into(), None),
            parts::label(None, Tone::Bad, "wstrzymane".into(), None),
        ]);
        let own = parts::line(self.tags.iter().enumerate().map(|(at, name)| parts::label(None, Tone::Accent, (*name).into(), Some((format!("Usuń: {name}").into(), CardsMsg::Tag(at)))).key(*name)));
        let counts = parts::line([parts::count("7", Tone::Plain), parts::count("12", Tone::Accent), parts::count("95%", Tone::Warn), parts::count("130%", Tone::Bad), parts::count("OK", Tone::Good)]);
        parts::card("Oznaczenia, liczniki i osoby".into(), None).child(tags).child(own).child(counts).child(parts::line([faces])).child(sorts)
    }

    pub fn cards(&self) -> Node<CardsMsg> {
        let l = &self.locale;
        let quiet = |label: &str, glyph: &'static str, message| Button::new(label.to_owned()).icon(glyph).small().weight(Weight::Quiet).sends(message);
        let about = parts::facts([
            ("Zbiór".into(), text("", "onkologia")),
            ("Właściciel".into(), parts::line([parts::face("Anna Kowalska"), text("", "Anna Kowalska")])),
            ("Dane osobowe".into(), parts::line([text("", "pacjent, lekarz"), parts::label(Some("lock"), Tone::Warn, "chronione".into(), None)])),
            ("Ostatni zapis".into(), parts::line([text("", l.when(self.now - 14 * MINUTE, true)), parts::label(None, Tone::Good, "na bieżąco".into(), None)])),
            ("Kopia".into(), parts::state(Tone::Good, "co noc o 2:00".into())),
        ]);
        parts::stack([
            parts::card("Liczby".into(), Some(Button::new("Na żywo").icon("activity").small().on(self.live).sends(CardsMsg::Turn))).child(self.numbers()),
            parts::split(
                true,
                parts::named_card("info", "O tabeli".into(), Some(quiet("Zmień", "edit", CardsMsg::Open("Zmień")))).child(about),
                parts::card("Historia".into(), Some(quiet("Dodaj wpis", "plus", CardsMsg::More))).child(history(l, &self.past)),
            ),
            parts::split(
                true,
                parts::stack([
                    parts::card("Alarmy".into(), Some(quiet("Przywróć", "undo", CardsMsg::Wake))).child(alarms(l, &self.alarms, CardsMsg::Alarm, CardsMsg::Seen)),
                    self.signs(),
                ]),
                parts::stack([
                    parts::card("Wybór osoby w polu".into(), None).child(parts::beside(200, [
                        parts::stack([text("tv-window__says", "Właściciel, jedna osoba"), self.owner.view(CardsMsg::Owner)]),
                        parts::stack([text("tv-window__says", "Zespół, kilka osób"), self.team.view(CardsMsg::Team)]),
                    ])),
                    parts::card("Wybór osoby na ekranie".into(), None).child(self.flat.view(CardsMsg::Flat)),
                ]),
            ),
        ])
    }

    pub fn states(&self) -> Node<CardsMsg> {
        let l = &self.locale;
        let waits = self.loaded == Load::Waits;
        let again = parts::line([
            Button::new("Wczytaj jeszcze raz").icon("refresh").small().busy(waits).sends(CardsMsg::Load(true)),
            Button::new("Wczytaj z błędem").small().weight(Weight::Quiet).off(waits).sends(CardsMsg::Load(false)),
        ]);
        let held = |shape: Bones, here: Node<CardsMsg>| self.loaded.view(l, shape, CardsMsg::Load(true), move |()| here);
        let row = |name: &'static str, about: &'static str| {
            boxed("tv-bones__one").child(parts::sized(parts::face(name), 30)).child(boxed("tv-words").child(text("tv-who__name", name)).child(text("tv-who__about", about)))
        };
        let share = (f64::from(self.beat % 14) / 13.0).min(1.0);
        let left = ((1.0 - share) * 120_000.0 / 10_000.0).ceil() * 10_000.0;
        let copy = Doing::new("Dopisywanie wierszy", Some(share)).says(if share < 1.0 { format!("zostało około {}", l.length(left)) } else { "gotowe".into() }).tone(if share < 1.0 { Tone::Accent } else { Tone::Good });
        let labels = ["System", "Adres", "Dostęp", "Próba"].map(Str::from);
        parts::stack([
            parts::card("Miejsce, które czeka na dane".into(), Some(again)).child(parts::split(
                true,
                held(
                    Bones::People(3),
                    boxed("tv-bones is-people").all([row("Anna Kowalska", "Zespół danych"), row("Marek Nowak", "Radiologia"), row("Ewa Wiśniewska", "Onkologia")]),
                ),
                held(Bones::Words(3), text("tv-window__says", "Kształt czekającego miejsca jest taki sam jak tego, co się w nim pokaże, więc nic nie podskakuje. Szare paski pojawiają się dopiero po chwili: gdy odpowiedź jest szybka, nie widać ich wcale.")),
            )),
            parts::split(
                true,
                parts::card("Kształty czekania".into(), None).child(bones(l, Bones::Figures(3))).child(bones(l, Bones::Rows(4))).child(bones(l, Bones::Chart)),
                parts::stack([
                    parts::card("Postęp".into(), None)
                        .child(copy.node())
                        .child(Doing::new("Miejsce na dysku", Some(0.92)).says("zostało 0,8 TB").tone(Tone::Warn).node())
                        .child(Doing::new("Szukanie uszkodzonych plików", None).says("sprawdzono 41 208").node()),
                    parts::card("Coś się kręci".into(), None).child(
                        boxed("tv-line")
                            .child(ring(16, "Wczytuję"))
                            .child(ring(24, "Wczytuję"))
                            .child(ring(34, "Wczytuję"))
                            .child(boxed("tv-space"))
                            .child(text("tv-window__says", "Agent pisze"))
                            .child(dots("Agent pisze")),
                    ),
                    parts::card("Kroki".into(), None)
                        .child(steps(l, labels, self.step, |at| Some(CardsMsg::Step(at))))
                        .child(text("tv-window__says", "Krok zrobiony można otworzyć jeszcze raz, następny dopiero po wypełnieniu tego."))
                        .child(parts::line([Button::new("Dalej").after("chevron-right").small().off(self.step >= 3).sends(CardsMsg::Step(self.step + 1))])),
                    parts::card("Nie udało się".into(), None).child(failed(l, "Nie udało się wczytać tabeli".into(), "Serwer „serwer-2” nie odpowiada od 13:58.".into(), CardsMsg::Load(true))),
                ]),
            ),
        ])
    }

    pub fn update(&mut self, message: CardsMsg, cx: &mut Cx<CardsMsg>) {
        match message {
            CardsMsg::Tick => {
                cx.after(BEAT_MS, CardsMsg::Tick);
                self.beat += u32::from(self.live);
                cx.draw = self.live;
            }
            CardsMsg::Open(says) => cx.say(tentaflow_view::Say::new(Tone::Info, format!("Tu otworzy się: {says}"))),
            CardsMsg::Turn => self.live = !self.live,
            CardsMsg::More => {
                let many = self.past.len();
                let past = Past::new(many.to_string() + "+", Tone::Good, "Dodanie wierszy z pliku", self.now + many as i64 * MINUTE, "Joanna Lis").says(format!("badania-{many}.csv, {} wiersze", 1200 + many * 4 + 2));
                self.past.insert(0, past);
                self.past.truncate(6);
            }
            CardsMsg::Wake => self.alarms = wrong(self.now),
            CardsMsg::Alarm(id) => {
                let title = self.alarms.iter().find(|alarm| alarm.id == id).map(|alarm| alarm.title.clone()).unwrap_or_default();
                cx.say(tentaflow_view::Say::new(Tone::Info, format!("Tu otworzy się: {title}")));
            }
            CardsMsg::Seen(id) => self.alarms.retain(|alarm| alarm.id != id),
            CardsMsg::Tag(at) => drop(self.tags.remove(at)),
            CardsMsg::Owner(message) => drop(self.owner.update(message, cx, CardsMsg::Owner)),
            CardsMsg::Team(message) => drop(self.team.update(message, cx, CardsMsg::Team)),
            CardsMsg::Flat(message) => drop(self.flat.update(message, cx, CardsMsg::Flat)),
            CardsMsg::Load(good) => {
                self.loaded = Load::Waits;
                cx.after(LOADS_MS, CardsMsg::Came(good));
            }
            CardsMsg::Came(good) => self.loaded = if good { Load::Here(()) } else { Load::Wrong("Serwer nie odpowiedział w ciągu 30 s.".into()) },
            CardsMsg::Step(at) => self.step = at,
        }
    }
}
