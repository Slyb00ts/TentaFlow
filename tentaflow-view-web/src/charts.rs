// =============================================================================
// File: tentaflow-view-web/src/charts.rs
// Purpose: The charts of the catalogue. The numbers are made up, always the
//          same ones; the live chart is moved by the clock of the page.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::chart::flame::{Flame, FlameMsg, Frame};
use tentaflow_view::chart::heat::{Heat, HeatMsg};
use tentaflow_view::chart::shares::{Shares, SharesMsg};
use tentaflow_view::chart::small::{gauge, spark};
use tentaflow_view::chart::spans::{Span, Spans, SpansMsg};
use tentaflow_view::chart::{Chart, ChartMsg, Plot, Shape};
use tentaflow_view::data::{Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts;
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
const BEAT_MS: u32 = 1000;
const WINDOW: f64 = 60_000.0;

#[derive(Clone, Debug)]
pub enum ChartsMsg {
    Chart(usize, ChartMsg),
    Shares(SharesMsg),
    Heat(HeatMsg),
    Flame(FlameMsg),
    Spans(SpansMsg),
    Tick,
}

const NAMES: [&str; 6] = ["lines", "area", "bars", "beds", "time", "live"];

pub struct Charts {
    locale: Locale,
    charts: Vec<Nested<Chart>>,
    shares: Nested<Shares>,
    heat: Nested<Heat>,
    flame: Nested<Flame>,
    spans: Nested<Spans>,
    beat: u32,
    now: f64,
}

fn number(id: &str, label: &str, decimals: u8, unit: &str) -> Field {
    Field::new(id, label, FieldKind::Number { decimals, unit: unit.into() })
}

/// A number between 0 and 1 that is always the same for the same place.
fn chance(at: usize, of: usize) -> f64 {
    let mixed = (at as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (of as u64 + 7).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    ((mixed ^ (mixed >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 40) as f64 / f64::from(1u32 << 24)
}

fn all(values: &[f64]) -> Vec<Option<f64>> {
    values.iter().copied().map(Some).collect()
}

fn questions(beat: usize) -> f64 {
    let at = beat as f64;
    (42.0 + 16.0 * (at / 7.0).sin() + 7.0 * (at / 2.3).sin() + 9.0 * chance(beat, 3) + if beat % 97 > 88 { 46.0 } else { 0.0 }).round()
}

/// Work of a day: little at night, most before noon.
fn work(hour: f64) -> f64 {
    let bell = |middle: f64, wide: f64| (-((hour - middle) / wide).powi(2)).exp();
    bell(10.8, 2.6) + 0.45 * bell(15.0, 2.2) + 0.12 * bell(20.0, 2.4) + 0.03
}

impl Charts {
    pub fn new(locale: Locale, now: i64) -> Charts {
        let midnight = locale.midnight(locale.day_of(now));
        let days = Field::new("day", "Dzień", FieldKind::Text);
        let week = ["pon", "wt", "śr", "czw", "pt", "sob", "nd"].map(|day| Value::Text(day.into()));
        let studies = number("count", "Badania", 0, "badanie|badania|badań");
        let lines = Plot::new(Shape::Line, days.clone(), studies.clone()).at(week.clone()).series("ct", "Tomografia", all(&[120.0, 142.0, 138.0, 160.0, 151.0, 60.0, 44.0])).series("mr", "Rezonans", all(&[80.0, 76.0, 90.0, 95.0, 88.0, 30.0, 22.0]));
        let bars = Plot::new(Shape::Bars, days, studies.clone())
            .at(week)
            .stacked()
            .series("ct", "Tomografia", all(&[120.0, 142.0, 138.0, 160.0, 151.0, 60.0, 44.0]))
            .series("mr", "Rezonans", all(&[80.0, 76.0, 90.0, 95.0, 88.0, 30.0, 22.0]))
            .series("xr", "RTG", all(&[64.0, 58.0, 71.0, 66.0, 74.0, 41.0, 38.0]));
        // Two days, a number every half an hour, and a part when nobody measured.
        let half = HOUR / 2;
        let from = midnight - DAY;
        let area = Plot::new(Shape::Area, Field::new("at", "Czas", FieldKind::Time { clock: true }), number("ms", "Średni czas odpowiedzi", 0, "ms"))
            .at((0..=72).map(|at| Value::Time(from + at * half)))
            .limit(400.0, "Cel")
            .series("ms", "Czas odpowiedzi", (0..=72).map(|at| (!(27..31).contains(&at)).then(|| (90.0 + 260.0 * work((at as f64 / 2.0) % 24.0) + 60.0 * chance(at, 1)).round())));
        // The same source a grid would take.
        let mut beds = Memory::new(vec![Field::new("ward", "Oddział", FieldKind::Text), number("taken", "Zajęte", 0, "łóżko|łóżka|łóżek"), number("free", "Wolne", 0, "łóżko|łóżka|łóżek")]);
        for (at, (ward, taken, free)) in [("Kardiologia", 28.0, 4.0), ("Chirurgia", 31.0, 9.0), ("Onkologia", 40.0, 2.0), ("Neurologia", 19.0, 11.0), ("Pediatria", 12.0, 14.0), ("Ortopedia", 24.0, 6.0)].into_iter().enumerate() {
            beds.push(Id::Number(at as u64), vec![Value::Text(ward.into()), Value::Number(taken), Value::Number(free)]);
        }
        let beds = Chart::of(Rc::new(beds), Shape::Bars, "ward", &["taken", "free"], locale.clone());
        let time = Plot::new(Shape::Line, Field::new("at", "Dzień", FieldKind::Time { clock: false }), Field::new("bytes", "Zajęte miejsce", FieldKind::Bytes))
            .at((0..120).map(|at| Value::Time(midnight - (119 - at) * DAY)))
            .limit(10e12, "Miejsce na dysku")
            .series("bytes", "Zajęte miejsce", (0..120).map(|at| Some(6.1e12 + 2.1e10 * at as f64 + if at > 74 { 5.5e11 } else { 0.0 } + 9e10 * chance(at, 5))));
        let present = now as f64;
        let live = Plot::new(Shape::Area, Field::new("at", "Czas", FieldKind::Time { clock: true }), number("rate", "Zapytania na sekundę", 0, ""))
            .live(WINDOW)
            .at((0..62).map(|at| Value::Time((present - (61.0 - f64::from(at)) * f64::from(BEAT_MS)) as i64)))
            .series("rate", "Zapytania na sekundę", (0..62).map(|at| Some(questions(at))));
        let chart = |plot: Plot| Chart::new(plot, locale.clone());
        let charts = vec![chart(lines), chart(area), chart(bars), beds, chart(time), chart(live)];
        let part = |id: &str, name: &str, value: f64| (Str::from(id), Str::from(name), value);
        let hours = (0..24).map(|hour| Str::from(hour.to_string())).collect();
        let rows = ["pon", "wt", "śr", "czw", "pt", "sob", "nd"];
        let heat = Heat::new(
            rows.map(Str::from).to_vec(),
            hours,
            number("count", "Badania w godzinie, średnio z 4 tygodni", 1, ""),
            (0..rows.len()).map(|day| (0..24).map(|hour| Some(((14.0 * work(hour as f64) * if day > 4 { 0.35 } else { 1.0 } * (0.86 + 0.28 * chance(hour, day))) * 10.0).round() / 10.0).map(|value| if value < 0.6 { 0.0 } else { value })).collect()).collect(),
            locale.clone(),
        );
        let stack = |names: &[(&str, usize)], time: f64| (names.iter().map(|(name, kind)| Frame { name: (*name).into(), from: "".into(), kind: *kind }).collect::<Vec<_>>(), time);
        let flame = Flame::new("Cały opis", &["Program", "Model"], number("time", "Czas", 0, "ms"), locale.clone()).stacks([
            stack(&[("opis badania", 0), ("wczytanie zdjęć", 0), ("odczyt z dysku", 0)], 310.0),
            stack(&[("opis badania", 0), ("wczytanie zdjęć", 0), ("zmniejszenie", 0)], 140.0),
            stack(&[("opis badania", 0), ("odpowiedź", 1), ("czytanie zdjęć", 1)], 820.0),
            stack(&[("opis badania", 0), ("odpowiedź", 1), ("pisanie", 1)], 1460.0),
            stack(&[("zapis raportu", 0)], 190.0),
        ]);
        let spans = Spans::new(
            &["Model", "Kroki", "Narzędzia"],
            vec![
                Span::new("1", 0, "Plan odpowiedzi", 0.0, 1400.0, Tone::Data(1)).waits(380.0),
                Span::new("2", 2, "Zapytanie do tabeli badania", 1500.0, 4100.0, Tone::Data(2)),
                Span::new("3", 2, "Słownik procedur", 1700.0, 2600.0, Tone::Data(2)),
                Span::new("4", 1, "Sprawdzenie wyniku", 4120.0, 4300.0, Tone::Data(3)),
                Span::new("5", 0, "Druga próba", 4320.0, 6400.0, Tone::Data(1)).waits(410.0),
                Span::new("6", 2, "Zapis raportu", 6450.0, 6900.0, Tone::Bad),
                Span::new("7", 2, "Zapis raportu, ponownie", 7300.0, 8050.0, Tone::Data(2)),
                Span::new("8", 0, "Odpowiedź", 8080.0, 9600.0, Tone::Data(1)).waits(290.0).goes_on(),
            ],
            locale.clone(),
        )
        .turns(&[(0.0, "Pytanie"), (4320.0, "Poprawka")]);
        Charts {
            charts: charts.into_iter().zip(NAMES).map(|(chart, name)| Nested::new(name, chart)).collect(),
            shares: Nested::new("shares", Shares::new(studies, vec![part("ct", "Tomografia", 815.0), part("mr", "Rezonans", 481.0), part("xr", "RTG", 412.0), part("us", "USG", 264.0)], locale.clone())),
            heat: Nested::new("heat", heat),
            flame: Nested::new("flame", flame),
            spans: Nested::new("spans", spans),
            beat: 62,
            now: present,
            locale,
        }
    }

    pub fn begin(&self, cx: &mut Cx<ChartsMsg>) {
        cx.after(BEAT_MS, ChartsMsg::Tick);
    }

    fn chart(&self, at: usize) -> Node<ChartsMsg> {
        self.charts[at].view(move |message| ChartsMsg::Chart(at, message))
    }

    fn sparks(&self) -> Node<ChartsMsg> {
        let rows = [("badania", Tone::Data(1), 0, "12,4 mln"), ("czas opisu", Tone::Data(1), 1, "14 min"), ("zajęte miejsce", Tone::Data(1), 2, "7,1 TB"), ("błędy", Tone::Bad, 3, "3")];
        boxed("tv-measures").all(rows.map(|(name, tone, kind, says)| {
            let values: Vec<Option<f64>> = (0..24)
                .map(|at| {
                    let (way, noise) = (f64::from(at), chance(at as usize, kind));
                    Some(match kind {
                        0 => 4.0 + way * 0.42 + 2.2 * noise,
                        1 => 21.0 - way * 0.31 + 3.0 * noise,
                        2 => way * 0.3 + 0.7 * noise + if at > 13 { 3.0 } else { 0.0 },
                        _ => if noise > 0.8 { (noise * 4.0).round() } else { 0.0 },
                    })
                })
                .collect();
            boxed("tv-measures__one").child(text("tv-measures__name", name)).child(spark(&values, tone, format!("{name}, ostatnie 24 dni"))).child(text("tv-measures__value", says))
        }))
    }
}

impl Control for Charts {
    type Msg = ChartsMsg;

    fn view(&self) -> Node<ChartsMsg> {
        let card = |title: &str, inside: Node<ChartsMsg>| parts::card(title.into(), None).child(inside);
        let gauges = boxed("tv-gauges").all([
            gauge(0.71, "71%", "zajęte miejsce", &[(0.8, Tone::Warn), (0.95, Tone::Bad)]),
            gauge(0.86, "86%", "pamięć, kończy się", &[(0.8, Tone::Warn), (0.95, Tone::Bad)]),
            gauge(0.98, "98%", "kolejka prawie pełna", &[(0.8, Tone::Warn), (0.95, Tone::Bad)]),
        ]);
        parts::stack([
            text("tv-hint", "Najedź na wykres albo wejdź na niego klawiszem Tab i użyj strzałek. Nazwę w legendzie można wyłączyć. Te same liczby są też w tabeli."),
            parts::beside(420, [
                card("Linie", self.chart(0)),
                card("Czas, przerwa w pomiarze i cel", self.chart(1)),
                card("Słupki, części jednej całości", self.chart(2)),
                card("Słupki obok siebie, z tego samego źródła co grid", self.chart(3)),
                card("Długi czas", self.chart(4)),
                card("Na żywo", self.chart(5)),
                card("Części całości", self.shares.view(ChartsMsg::Shares)),
                card("Wskaźniki", gauges),
                card("Kiedy jest najwięcej pracy", self.heat.view(ChartsMsg::Heat)),
            ]),
            card("Co ile trwało i w czym", self.flame.view(ChartsMsg::Flame)),
            parts::split(false, card("Co kiedy się działo", self.spans.view(ChartsMsg::Spans)), card("Małe wykresy w wierszu", self.sparks())),
        ])
    }

    fn update(&mut self, message: ChartsMsg, cx: &mut Cx<ChartsMsg>) {
        match message {
            ChartsMsg::Chart(at, message) => drop(self.charts[at].update(message, cx, move |message| ChartsMsg::Chart(at, message))),
            ChartsMsg::Shares(message) => drop(self.shares.update(message, cx, ChartsMsg::Shares)),
            ChartsMsg::Heat(message) => drop(self.heat.update(message, cx, ChartsMsg::Heat)),
            ChartsMsg::Flame(message) => drop(self.flame.update(message, cx, ChartsMsg::Flame)),
            ChartsMsg::Spans(message) => {
                for (_, data) in self.spans.update(message, cx, ChartsMsg::Spans) {
                    let id = data.first().and_then(|(_, value)| value.text()).unwrap_or("").to_owned();
                    cx.say(tentaflow_view::Say::new(Tone::Info, format!("Ekran otworzy krok {id}")));
                }
            }
            ChartsMsg::Tick => {
                self.now = self.locale.present().map_or(self.now + f64::from(BEAT_MS), |now| now as f64);
                let message = ChartMsg::Add { at: self.now, values: vec![Some(questions(self.beat as usize))] };
                self.beat += 1;
                self.charts[5].update(message, cx, |message| ChartsMsg::Chart(5, message));
                cx.after(BEAT_MS, ChartsMsg::Tick);
            }
        }
    }
}
