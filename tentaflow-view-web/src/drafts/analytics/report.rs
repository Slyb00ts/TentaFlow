// =============================================================================
// File: tentaflow-view-web/src/drafts/analytics/report.rs
// Purpose: What a measurement found. First in words, then in time, then each
//          part of the server. Two of them are compared in a table and on one
//          flame chart. A part that was not measured has no tab.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::cards::{figures, Figure};
use tentaflow_view::chart::flame::{Flame, FlameMsg, Frame};
use tentaflow_view::chart::heat::{Heat, HeatMsg};
use tentaflow_view::chart::spans::{Span, Spans, SpansMsg};
use tentaflow_view::chart::{Chart, ChartMsg, Plot, Shape};
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::frame::Family;
use tentaflow_view::grid::{self, Column, Grid, Look, Options, Role, View};
use tentaflow_view::head::{page, tabs, trail, Head, Tab};
use tentaflow_view::node::{boxed, text, On};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{menu, question};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use super::numbers::{chance, number, HOUR};

const TABS: [(&str, &str); 6] = [("sum", "Podsumowanie"), ("time", "Oś czasu"), ("cpu", "Procesor"), ("cards", "Karty graficzne"), ("memory", "Pamięć i dyski"), ("power", "Prąd")];
/// One point a second.
const SECONDS: usize = 60;

#[derive(Clone, Debug)]
pub enum ReportMsg {
    Go(Str),
    Back,
    Chart(usize, ChartMsg),
    Flame(FlameMsg),
    Heat(usize, HeatMsg),
    Spans(SpansMsg),
    Grid(usize, grid::Msg),
    Menu,
    Again,
    Save,
    Remove,
    Yes,
    Close,
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Nothing,
    Menu,
    Remove,
}

pub struct Report {
    locale: Locale,
    now: i64,
    /// Two measurements, the earlier one first.
    two: bool,
    tab: Str,
    open: Open,
    charts: Vec<Nested<Chart>>,
    flame: Nested<Flame>,
    heats: Vec<Nested<Heat>>,
    spans: Nested<Spans>,
    grids: Vec<Nested<Grid>>,
}

const KINDS: [&str; 4] = ["TentaFlow", "vLLM", "Biblioteki", "Jądro systemu"];

/// The stacks of the server, `now` after the change and before it.
fn stacks(after: bool) -> Vec<(Vec<Frame>, f64)> {
    let all: [(&str, f64, f64); 22] = [
        ("0:tentaflow>0:tokio::runtime::worker>0:chat::stream>0:cbor::encode>0:serde::ser::Serializer>2:memcpy", 620.0, 900.0),
        ("0:tentaflow>0:tokio::runtime::worker>0:chat::stream>0:cbor::encode>0:utf8::check", 380.0, 420.0),
        ("0:tentaflow>0:tokio::runtime::worker>0:chat::stream>0:pii::scan>0:regex::exec", 720.0, 710.0),
        ("0:tentaflow>0:tokio::runtime::worker>0:http::poll>2:rustls::decrypt>2:aes_gcm", 410.0, 430.0),
        ("0:tentaflow>0:tokio::runtime::worker>0:http::poll>3:tcp_recvmsg>3:copy_to_user", 260.0, 270.0),
        ("0:tentaflow>0:sqlite::step>2:btreeNext>2:pread64>3:ext4_read", 340.0, 330.0),
        ("0:tentaflow>0:sqlite::step>2:walWrite>3:fsync", 180.0, 240.0),
        ("0:tentaflow>0:sqlite::step", 120.0, 130.0),
        ("1:python3>1:EngineCore.step>1:Scheduler.schedule>1:BlockPool.allocate", 860.0, 900.0),
        ("1:python3>1:EngineCore.step>1:Scheduler.schedule", 540.0, 560.0),
        ("1:python3>1:EngineCore.step>1:ModelRunner.execute>2:torch::autograd::backward", 210.0, 200.0),
        ("1:python3>1:EngineCore.step>1:ModelRunner.execute>2:libcuda.so>3:ioctl", 1240.0, 1980.0),
        ("1:python3>1:EngineCore.step>1:ModelRunner.execute>1:Sampler.sample>2:multinomial", 460.0, 470.0),
        ("1:python3>1:EngineCore.step>1:json.loads>2:scanstring", 980.0, 300.0),
        ("1:python3>1:Detokenizer.decode>2:tokenizers::decode", 640.0, 650.0),
        ("1:python3>1:Detokenizer.decode>2:tokenizers::decode>2:hashbrown::find", 330.0, 320.0),
        ("1:python3>1:uvicorn.run>1:Request.body>2:uvloop::read", 290.0, 310.0),
        ("1:python3>1:gc_collect_main", 370.0, 380.0),
        ("3:swapper>3:schedule>3:pick_next_task", 230.0, 240.0),
        ("3:kworker>3:process_one_work>3:nvme_queue_rq", 150.0, 160.0),
        ("2:postgres>2:ExecScan>2:heap_getnext", 260.0, 250.0),
        ("2:postgres>2:XLogWrite>3:fdatasync", 90.0, 110.0),
    ];
    all.iter()
        .map(|(path, now, before)| {
            let frames: Vec<Frame> = path
                .split('>')
                .map(|one| {
                    let (kind, name) = one.split_once(':').unwrap_or(("2", one));
                    let kind: usize = kind.parse().unwrap_or(2);
                    let from = match (kind, name) { (3, _) => "jądro systemu", (0, _) => "tentaflow", (1, _) => "python3.13", (_, "libcuda.so") => "libcuda.so.1", _ => "libc.so.6" };
                    Frame { name: name.into(), from: from.into(), kind }
                })
                .collect();
            (frames, if after { *now } else { *before })
        })
        .collect()
}

fn flame(two: bool, locale: &Locale) -> Flame {
    let flame = Flame::new("Cały serwer", &KINDS, number("samples", "Próbki", 0, "próbka|próbki|próbek"), locale.clone()).stacks(stacks(true));
    if two { flame.before(stacks(false)) } else { flame }
}

impl Report {
    pub fn new(two: bool, state: &str, now: i64, locale: Locale) -> Report {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let tab = TABS.iter().map(|(id, _)| *id).find(|id| has(id)).unwrap_or("sum");
        let began = now - 3 * HOUR;
        let axis = || Field::new("at", "Czas", FieldKind::Time { clock: true });
        let at = || (0..SECONDS).map(move |second| Value::Time(began + second as i64 * 1000));
        // Little work, then a wave of questions, then it goes down again.
        let wave = |second: usize| {
            let way = second as f64 / SECONDS as f64;
            (1.0 / (1.0 + (-(way - 0.22) * 26.0).exp())) * (1.0 - 0.55 / (1.0 + (-(way - 0.82) * 30.0).exp()))
        };
        let line = |least: f64, most: f64, salt: usize, noise: f64| (0..SECONDS).map(|second| Some((least + (most - least) * wave(second) * (1.0 - noise + 2.0 * noise * chance(second, salt)) * 100.0 / 100.0).max(0.0))).map(|value| value.map(|value| (value * 10.0).round() / 10.0)).collect::<Vec<_>>();
        let percent = |label: &str| number("share", label, 0, "%");
        let rate = |label: &str| Field::new("rate", label, FieldKind::Bytes);
        let plot = |shape, field: Field| Plot::new(shape, axis(), field).at(at()).high(150.0);
        let charts = vec![
            plot(Shape::Area, percent("Zajęty procesor")).series("cpu", "Procesor", line(6.0, 41.0, 1, 0.12)),
            plot(Shape::Line, percent("Zajęte karty")).series("0", "Karta 0", line(3.0, 88.0, 2, 0.05)).series("1", "Karta 1", line(2.0, 84.0, 3, 0.05)).series("2", "Karta 2", line(2.0, 52.0, 4, 0.2)).series("3", "Karta 3", line(1.0, 8.0, 5, 0.3)),
            plot(Shape::Line, Field::new("bytes", "Zajęta pamięć", FieldKind::Bytes)).limit(256e9, "Cała pamięć").series("ram", "Pamięć serwera", (0..SECONDS).map(|second| Some(58e9 + 6.5e9 * wave(second) + 0.3e9 * chance(second, 6)))),
            plot(Shape::Area, rate("Dyski, na sekundę")).series("read", "Czytanie", line(4e6, 410e6, 7, 0.3)).series("write", "Zapis", line(2e6, 60e6, 8, 0.4)),
            plot(Shape::Area, rate("Sieć, na sekundę")).series("in", "Przychodzi", line(0.2e6, 3.1e6, 9, 0.3)).series("out", "Wychodzi", line(0.4e6, 9.4e6, 10, 0.3)),
            plot(Shape::Area, number("power", "Pobór prądu", 0, "W")).stacked().series("cpu", "Procesor", line(68.0, 142.0, 11, 0.06)).series("0", "Karta 0", line(28.0, 318.0, 12, 0.05)).series("1", "Karta 1", line(27.0, 305.0, 13, 0.05)).series("2", "Karta 2", line(27.0, 210.0, 14, 0.12)).series("3", "Karta 3", line(26.0, 41.0, 15, 0.1)),
            plot(Shape::Line, Field::new("bytes", "Zajęta pamięć kart", FieldKind::Bytes)).limit(24e9, "Pamięć karty").series("0", "Karta 0", (0..SECONDS).map(|second| Some(21.4e9 + 0.6e9 * wave(second)))).series("1", "Karta 1", (0..SECONDS).map(|second| Some(20.9e9 + 0.6e9 * wave(second)))).series("2", "Karta 2", (0..SECONDS).map(|second| Some(12.2e9 + 0.2e9 * wave(second)))).series("3", "Karta 3", (0..SECONDS).map(|_| Some(2.1e9))),
        ];
        let seconds: Vec<Str> = (0..SECONDS / 2).map(|two| Str::from((two * 2).to_string())).collect();
        let cores = Heat::new(
            (0..16).map(|core| Str::from(core.to_string())).collect(),
            seconds.clone(),
            percent("Zajęte w kolejnych sekundach"),
            (0..16).map(|core| (0..SECONDS / 2).map(|two| Some((wave(two * 2) * if core < 3 { 96.0 } else { 22.0 + 30.0 * chance(core, 20) } * (0.8 + 0.2 * chance(two, core))).round())).collect()).collect(),
            locale.clone(),
        );
        let inner = Heat::new(
            ["Rdzenie", "Pamięć karty", "Złącze, do karty", "Złącze, z karty"].map(Str::from).to_vec(),
            seconds,
            percent("Zajęte w kolejnych sekundach"),
            [71.0, 88.0, 34.0, 12.0].iter().enumerate().map(|(row, most)| (0..SECONDS / 2).map(|two| Some((wave(two * 2) * most * (0.85 + 0.15 * chance(two, 30 + row))).round())).collect()).collect(),
            locale.clone(),
        );
        let spans = Spans::new(
            &["Karta 0", "Karta 1", "Karta 2"],
            (0..3)
                .flat_map(|card| (0..14).map(move |step| (card, step)))
                .flat_map(|(card, step)| {
                    let from = 40.0 + f64::from(step) * 71.0 + f64::from(card) * 3.0;
                    let wait = if card == 2 { 27.0 } else { 6.0 };
                    let id = format!("{card}-{step}");
                    [
                        Span::new(&format!("{id}a"), card as usize, "Uwaga (attention)", from + wait, from + 38.0, Tone::Data(1)).waits(wait),
                        Span::new(&format!("{id}b"), card as usize, "Mnożenie macierzy", from + 38.0, from + 61.0, Tone::Data(2)),
                        Span::new(&format!("{id}c"), card as usize, "Kopiowanie wyniku", from + 61.0, from + 65.0, Tone::Data(3)),
                    ]
                })
                .collect(),
            locale.clone(),
        );
        let grids = vec![functions(&locale), programs(&locale), work(&locale), compared(&locale)];
        Report {
            charts: charts.into_iter().zip(["cpu", "cards", "ram", "disk", "net", "power", "vram"]).map(|(plot, name)| Nested::new(name, Chart::new(plot, locale.clone()))).collect(),
            flame: Nested::new("flame", flame(two, &locale)),
            heats: vec![Nested::new("cores", cores), Nested::new("inner", inner)],
            spans: Nested::new("spans", spans),
            grids: grids.into_iter().zip(["functions", "programs", "work", "compared"]).map(|(grid, name)| Nested::new(name, grid)).collect(),
            tab: tab.into(),
            open: Open::Nothing,
            two,
            now,
            locale,
        }
    }

    fn card(&self, title: &str, at: usize) -> Node<ReportMsg> {
        parts::card(title.into(), None).child(self.charts[at].view(move |message| ReportMsg::Chart(at, message)))
    }

    fn grid(&self, title: &str, says: &str, at: usize) -> Node<ReportMsg> {
        let card = parts::card(title.into(), None).child(self.grids[at].view(move |message| ReportMsg::Grid(at, message)));
        if says.is_empty() { card } else { card.child(text("tv-hint", says.to_owned())) }
    }

    fn summary(&self) -> Node<ReportMsg> {
        let l = &self.locale;
        let figure = |name: &str, glyph, says: &str, under: &str| Figure::new(name, says).icon(glyph).says(under);
        let go = |tab: &'static str| ReportMsg::Go(tab.into());
        let found = |key: &'static str, tone, glyph, name: &'static str, says: &'static str, tab: &'static str| Thing::new(key, parts::tile(glyph, tone, ""), name, says).opens(go(tab));
        let fact = |name: &'static str, says: String| (Str::from(name), text("", says));
        parts::stack([
            figures([
                figure("Procesor", "cpu", "36%", "najwięcej 44%").sends(go("cpu")),
                figure("Karty", "gpu", "57%", "3 z 4 pracowały").sends(go("cards")),
                figure("Pamięć", "ram", "64 GB z 256", "najwięcej 65 GB").sends(go("memory")),
                figure("Dyski", "disks", "290 MB/s", "głównie czytanie").sends(go("memory")),
                figure("Prąd", "zap", "812 W", "13,5 Wh przez minutę").sends(go("power")),
            ]),
            parts::card("Co zauważyliśmy".into(), None).child(things("Co zauważyliśmy", [
                found("wait", Tone::Warn, "gpu", "Karta 2 przez 38% czasu czekała na dane", "Obliczenia na niej zaczynają się średnio 27 ms za późno.", "cards"),
                found("json", Tone::Warn, "cpu", "10% pracy procesora to czytanie JSON w vLLM", "Funkcja json.loads. W poprzednim pomiarze było to 3%.", "cpu"),
                found("core", Tone::Info, "cpu", "Trzy rdzenie pracują na pełnych obrotach, reszta prawie nic nie robi", "Program vLLM liczy jednym wątkiem.", "cpu"),
                found("idle", Tone::Info, "gpu", "Karta 3 jest prawie nieużywana", "Ma 21,9 GB wolnej pamięci.", "cards"),
            ])),
            parts::split(false,
                parts::card("O pomiarze".into(), None).child(parts::facts([
                    fact("Serwer", "szpital-gpu".into()),
                    fact("Kiedy", l.when(self.now - 3 * HOUR, true)),
                    fact("Jak długo", l.length(60_000.0)),
                    fact("Zakres", "cały serwer".into()),
                    fact("Kto mierzył", "Anna Kowalska".into()),
                    fact("System", "Fedora 43, jądro 7.3.6".into()),
                    fact("Procesor", "AMD EPYC 7282, 16 rdzeni".into()),
                    fact("Karty", "4 × NVIDIA RTX 3090, sterownik 610.44".into()),
                ])),
                parts::card("Z czego powstał".into(), None).child(things("Z czego powstał", [
                    ("base", "activity", "Podstawy", "co sekundę", Tone::Good, "jest"),
                    ("stacks", "flame", "Funkcje w programach", "perf, 9 680 próbek", Tone::Good, "jest"),
                    ("counters", "cpu", "Liczniki procesora", "perf", Tone::Good, "jest"),
                    ("work", "gpu", "Obliczenia na kartach", "nsys, 48 210 obliczeń", Tone::Good, "jest"),
                    ("inner", "chip", "Wnętrze kart", "Karta 3 nie oddała danych", Tone::Warn, "w części"),
                ].map(|(key, glyph, name, says, tone, state)| Thing::new(key, parts::tile(glyph, Tone::Accent, ""), name, says).state(parts::state(tone, state.into()))))),
            ),
        ])
    }

    fn cards_tab(&self) -> Node<ReportMsg> {
        parts::stack([
            parts::beside(420, [self.card("Jak bardzo były zajęte", 1), self.card("Pamięć kart", 6)]),
            parts::card("Obliczenia po kolei".into(), None).child(self.spans.view(ReportMsg::Spans)).child(text("tv-hint", "Jaśniejszy początek to czekanie na dane. Pokazana jest jedna sekunda, zakres można przesunąć.")),
            parts::card("Wnętrze karty 0".into(), None).child(self.heats[1].view(|message| ReportMsg::Heat(1, message))),
            self.grid("Najdłuższe obliczenia", "", 2),
        ])
    }

    fn body(&self) -> Node<ReportMsg> {
        if self.two {
            return parts::stack([
                self.grid("Co się zmieniło", "", 3),
                parts::card("Funkcje".into(), None).child(self.flame.view(ReportMsg::Flame)).child(text("tv-hint", "Szerokość pokazuje drugi pomiar. Czerwone zajmują większą część czasu niż przedtem, zielone mniejszą.")),
            ]);
        }
        match &*self.tab {
            "time" => parts::stack([self.card("Procesor", 0), self.card("Karty graficzne", 1), self.card("Pamięć", 2), parts::beside(420, [self.card("Dyski", 3), self.card("Sieć", 4)])]),
            "cpu" => parts::stack([
                parts::card("Które funkcje zajmują czas".into(), None).child(self.flame.view(ReportMsg::Flame)).child(text("tv-hint", "Im szerszy pasek, tym więcej czasu zajęła funkcja razem z tym, co wywołała. Naciśnij pasek, żeby go przybliżyć.")),
                self.grid("Funkcje, które same zajęły najwięcej", "", 0),
                parts::split(true, parts::card("Rdzenie".into(), None).child(self.heats[0].view(|message| ReportMsg::Heat(0, message))), self.grid("Programy", "", 1)),
                parts::card("Liczniki procesora".into(), None).child(figures([
                    Figure::new("Rozkazy na takt", "1,42").says("dobrze, gdy ponad 1").node(),
                    Figure::new("Pudła pamięci podręcznej", "7,8%").says("danych trzeba było szukać dalej").node(),
                    Figure::new("Źle zgadnięte skoki", "1,1%").says("mało").node(),
                    Figure::new("Zmiany zadań", "18,4 tys./s").says("jak zwykle").node(),
                ])),
            ]),
            "cards" => self.cards_tab(),
            "memory" => parts::stack([self.card("Pamięć serwera", 2), parts::beside(420, [self.card("Dyski", 3), self.card("Sieć", 4)]), self.grid("Programy", "", 1)]),
            "power" => parts::stack([
                figures([
                    Figure::new("Średnio", "812 W").node(),
                    Figure::new("Najwięcej", "1\u{a0}016 W").node(),
                    Figure::new("Zużyte", "13,5 Wh").says("przez minutę pomiaru").node(),
                    Figure::new("Gdyby tak cały dzień", "19,5 kWh").node(),
                ]),
                self.card("Pobór prądu", 5),
            ]),
            _ => self.summary(),
        }
    }

    fn window(&self) -> Option<Node<ReportMsg>> {
        let line = |glyph, says: &str, class, message| parts::item(Some(glyph), says, class).sends(On::Press, message);
        Some(match self.open {
            Open::Nothing => return None,
            Open::Menu => menu("more", "Więcej", ReportMsg::Close).child(line("download", "Pobierz", "", ReportMsg::Save)).child(line("trash", "Usuń", "is-danger", ReportMsg::Remove)),
            Open::Remove => question(&self.locale, "Usunąć ten pomiar?", "Zniknie razem z zapisami programów, 41 MB.", "Usuń", true, ReportMsg::Yes, ReportMsg::Close),
        })
    }
}

fn plain_grid(label: &str, memory: Memory, columns: Vec<Column>, locale: &Locale) -> Grid {
    Grid::new(Rc::new(memory.read_only()), columns, Options { label: label.into(), on_phone: Some(View::List), sort: true, bare: true, ..Options::default() }, locale.clone())
}

fn functions(locale: &Locale) -> Grid {
    let mut memory = Memory::new(vec![
        Field::new("name", "Funkcja", FieldKind::Text),
        Field::new("from", "Skąd", FieldKind::Text),
        number("own", "Sama", 1, "%"),
        number("all", "Z wywołanymi", 1, "%"),
    ]);
    let mut own: std::collections::BTreeMap<(Str, Str), (f64, f64)> = Default::default();
    let all = stacks(true);
    let whole: f64 = all.iter().map(|(_, time)| time).sum();
    for (stack, time) in &all {
        for (at, frame) in stack.iter().enumerate() {
            let one = own.entry((frame.name.clone(), frame.from.clone())).or_default();
            one.1 += time;
            if at + 1 == stack.len() {
                one.0 += time;
            }
        }
    }
    let mut rows: Vec<_> = own.into_iter().filter(|(_, (own, _))| *own > 0.0).collect();
    rows.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0));
    for (at, ((name, from), (own, all))) in rows.into_iter().take(10).enumerate() {
        memory.push(Id::Number(at as u64), vec![Value::Text(name), Value::Text(from), Value::Number(own / whole * 100.0), Value::Number(all / whole * 100.0)]);
    }
    let columns = vec![Column::new("name", 260.0).grow(1.4).look(Look::Mono).role(Role::Title), Column::new("from", 150.0).role(Role::Note), Column::new("own", 200.0).grow(1.0).look(Look::Bar), Column::new("all", 160.0)];
    plain_grid("Funkcje", memory, columns, locale)
}

fn programs(locale: &Locale) -> Grid {
    let mut memory = Memory::new(vec![Field::new("name", "Program", FieldKind::Text), Field::new("pid", "PID", FieldKind::Text), number("cpu", "Procesor", 0, "%"), Field::new("ram", "Pamięć", FieldKind::Bytes), Field::new("disk", "Dyski", FieldKind::Bytes)]);
    for (at, (name, pid, cpu, ram, disk)) in [("vLLM, Qwen3 32B", "20114", 214.0, 31.2e9, 220e6), ("tentaflow", "18270", 96.0, 4.8e9, 48e6), ("vLLM, Qwen3-VL 30B", "20391", 88.0, 18.4e9, 12e6), ("postgres", "1422", 12.0, 2.1e9, 9e6), ("whisper", "20677", 4.0, 1.9e9, 0.0)].into_iter().enumerate() {
        memory.push(Id::Number(at as u64), vec![Value::Text(name.into()), Value::Text(pid.into()), Value::Number(cpu), Value::Number(ram), Value::Number(disk)]);
    }
    let columns = vec![Column::new("name", 170.0).grow(1.0).role(Role::Title), Column::new("pid", 75.0).look(Look::Mono).role(Role::Note), Column::new("cpu", 120.0), Column::new("ram", 100.0), Column::new("disk", 95.0)];
    plain_grid("Programy", memory, columns, locale)
}

fn work(locale: &Locale) -> Grid {
    let mut memory = Memory::new(vec![Field::new("name", "Obliczenie", FieldKind::Text), Field::new("card", "Karta", FieldKind::Text), number("many", "Ile razy", 0, ""), Field::new("all", "Razem", FieldKind::Length), Field::new("one", "Średnio", FieldKind::Length), number("share", "Część czasu", 0, "%")]);
    for (at, (name, card, many, all, share)) in [("attention_flash_fwd", "0, 1, 2", 14_208.0, 38_400.0, 41.0), ("gemm_f16", "0, 1, 2", 21_770.0, 27_100.0, 29.0), ("rms_norm", "0, 1, 2", 28_416.0, 9_800.0, 10.0), ("rotary_embed", "0, 1", 9_472.0, 6_300.0, 7.0), ("softmax_topk", "0, 1, 2", 3_110.0, 4_900.0, 5.0), ("conv2d_patch", "2", 640.0, 2_700.0, 3.0)].into_iter().enumerate() {
        memory.push(Id::Number(at as u64), vec![Value::Text(name.into()), Value::Text(card.into()), Value::Number(many), Value::Number(all), Value::Number(all / many), Value::Number(share)]);
    }
    let columns = vec![Column::new("name", 230.0).grow(1.2).look(Look::Mono).role(Role::Title), Column::new("card", 90.0).role(Role::Note), Column::new("share", 200.0).grow(1.0).look(Look::Bar), Column::new("all", 100.0), Column::new("one", 100.0), Column::new("many", 100.0).role(Role::Extra)];
    plain_grid("Najdłuższe obliczenia", memory, columns, locale)
}

fn compared(locale: &Locale) -> Grid {
    let ways = [Choice::new("good", "lepiej", Tone::Good), Choice::new("bad", "gorzej", Tone::Bad), Choice::new("same", "bez zmian", Tone::Plain)];
    let text = |says: &str| Value::Text(says.into());
    let mut memory = Memory::new(vec![Field::new("name", "Miara", FieldKind::Text), Field::new("before", "Przed", FieldKind::Text), Field::new("after", "Po", FieldKind::Text), Field::new("change", "Różnica", FieldKind::Text), Field::new("way", "Wynik", FieldKind::Choice(ways.into()))]);
    for (at, (name, before, after, change, way)) in [
        ("Karty, zajęte", "49%", "57%", "+8 p.p.", "good"),
        ("Karty, czekanie na dane", "41%", "22%", "−19 p.p.", "good"),
        ("Procesor, zajęty", "38%", "36%", "−2 p.p.", "same"),
        ("Procesor, czytanie JSON", "3%", "10%", "+7 p.p.", "bad"),
        ("Pamięć serwera", "63 GB", "64 GB", "+1 GB", "same"),
        ("Dyski, czytanie", "310 MB/s", "290 MB/s", "−20 MB/s", "same"),
        ("Prąd, średnio", "864 W", "812 W", "−52 W", "good"),
    ].into_iter().enumerate() {
        memory.push(Id::Number(at as u64), vec![text(name), text(before), text(after), text(change), text(way)]);
    }
    let columns = vec![Column::new("name", 240.0).grow(1.4).role(Role::Title), Column::new("before", 120.0).grow(0.5), Column::new("after", 120.0).grow(0.5), Column::new("change", 120.0).grow(0.5), Column::new("way", 130.0).role(Role::State)];
    plain_grid("Porównanie", memory, columns, locale)
}

impl Control for Report {
    type Msg = ReportMsg;

    fn view(&self) -> Node<ReportMsg> {
        let above = [("Pomiary".into(), ReportMsg::Back)];
        let head = if self.two {
            Head::new("Przed i po zmianie sterownika kart").icon("columns", Family::Data).about(format!("szpital-gpu, {} i {}", self.locale.when(self.now - 5 * HOUR, true), self.locale.when(self.now - 3 * HOUR, true))).trail(trail("Droga", &above, "Porównanie".into())).wide()
        } else {
            let all = TABS.map(|(id, label)| Tab::new(id, label));
            Head::new("Po zmianie sterownika kart")
                .icon("gauge", Family::Data)
                .trail(trail("Droga", &above, "Po zmianie sterownika kart".into()))
                .does([Button::new("Powtórz").icon("refresh").sends(ReportMsg::Again), Button::new("Więcej").icon("more").bare().sends(ReportMsg::Menu).key("more").attr("aria-haspopup", "menu")])
                .tabs(tabs("Pomiar", &all, &self.tab, ReportMsg::Go))
                .wide()
        };
        boxed("").child(page(head, [self.body().key(self.tab.clone())])).maybe(self.window())
    }

    fn update(&mut self, message: ReportMsg, cx: &mut Cx<ReportMsg>) {
        match message {
            ReportMsg::Go(tab) => self.tab = tab,
            ReportMsg::Back => cx.emit("back", Vec::new()),
            ReportMsg::Chart(at, message) => drop(self.charts[at].update(message, cx, move |message| ReportMsg::Chart(at, message))),
            ReportMsg::Flame(message) => drop(self.flame.update(message, cx, ReportMsg::Flame)),
            ReportMsg::Heat(at, message) => drop(self.heats[at].update(message, cx, move |message| ReportMsg::Heat(at, message))),
            ReportMsg::Spans(message) => drop(self.spans.update(message, cx, ReportMsg::Spans)),
            ReportMsg::Grid(at, message) => drop(self.grids[at].update(message, cx, move |message| ReportMsg::Grid(at, message))),
            ReportMsg::Menu => self.open = Open::Menu,
            ReportMsg::Again => cx.emit("again", Vec::new()),
            ReportMsg::Save => {
                self.open = Open::Nothing;
                cx.say(Say::good("Pobrano pomiar"));
            }
            ReportMsg::Remove => self.open = Open::Remove,
            ReportMsg::Yes => {
                self.open = Open::Nothing;
                cx.say(Say::good("Usunięto pomiar"));
                cx.emit("back", Vec::new());
            }
            ReportMsg::Close => self.open = Open::Nothing,
        }
    }
}
