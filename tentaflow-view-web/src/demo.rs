// =============================================================================
// File: tentaflow-view-web/src/demo.rs
// Purpose: Made-up data for the control catalogue: a long table, a tree of what
//          the program did, a short list, and the long table behind a slow line.
// =============================================================================

use std::cell::RefCell;
use std::rc::Rc;

use js_sys::{Date, Function};
use tentaflow_view::data::{Answer, Can, Change, Choice, Facets, Field, FieldKind, Id, Memory, Page, Query, Record, Reply, Source, Ticket, Tone, Value};
use tentaflow_view::grid::{Action, Column, Grid, Look, Msg, Options, Role, Select, View};
use tentaflow_view::{Locale, Str};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::Element;

use crate::gallery::{self, Gallery};
use crate::host::{mount, Mounted};
use crate::program::Program;
use crate::remote::Remote;
use crate::shelf::{self, Shelf};
use crate::stage::stage;

fn minutes(ms: i64) -> i32 {
    -(Date::new(&JsValue::from_f64(ms as f64)).get_timezone_offset() as i32)
}

/// The same numbers every time, so two pictures of the page can be compared.
struct Dice(u32);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        f64::from(self.0) / f64::from(u32::MAX)
    }

    fn of(&mut self, below: usize) -> usize {
        ((self.roll() * below as f64) as usize).min(below - 1)
    }

    /// Most of the time near the middle.
    fn bell(&mut self, middle: f64, wide: f64) -> f64 {
        let sum: f64 = (0..6).map(|_| self.roll()).sum::<f64>() / 6.0 - 0.5;
        middle + sum * wide * 4.0
    }
}

const NOW: i64 = 1_798_117_080_000;

fn number(decimals: u8, unit: &str) -> FieldKind {
    FieldKind::Number { decimals, unit: unit.into() }
}

fn scan_kinds() -> [Choice; 5] {
    [Choice::new("TK", "TK", Tone::Data(1)), Choice::new("MR", "MR", Tone::Data(2)), Choice::new("RTG", "RTG", Tone::Data(3)), Choice::new("USG", "USG", Tone::Data(4)), Choice::new("PET", "PET", Tone::Data(5))]
}

fn scan_states() -> [Choice; 4] {
    [Choice::new("ok", "opisane", Tone::Good), Choice::new("wait", "czeka", Tone::Info), Choice::new("fix", "do poprawy", Tone::Warn), Choice::new("high", "za duża dawka", Tone::Bad)]
}

fn scan_fields() -> Vec<Field> {
    vec![
        Field::new("when", "Data", FieldKind::Time { clock: true }).required(),
        Field::new("patient", "Pacjent", FieldKind::Text).required(),
        Field::new("kind", "Rodzaj", FieldKind::Choice(Rc::from(scan_kinds()))).required(),
        Field::new("dose", "Dawka", number(1, "mGy")),
        Field::new("minutes", "Czas", number(0, "min")),
        Field::new("doctor", "Lekarz", FieldKind::Person),
        Field::new("ward", "Oddział", FieldKind::Text),
        Field::new("state", "Stan", FieldKind::Choice(Rc::from(scan_states()))),
        Field::new("urgent", "Pilne", FieldKind::Bool),
    ]
}

fn scans(rows: usize) -> Memory {
    let (kinds, states) = (scan_kinds(), scan_states());
    let doctors: Vec<Str> = ["dr Marta Zielińska", "dr Tomasz Wrona", "dr Krystyna Wójcik", "dr Łukasz Ćwik", "dr Ewa Śliwa", "dr Adam Żak"].map(Str::from).into();
    let wards: Vec<Str> = ["Onkologia", "Kardiologia", "Ortopedia", "Neurologia", "Pediatria"].map(Str::from).into();
    let mut memory = Memory::new(scan_fields()).clock(minutes);
    let mut dice = Dice(2_463_534_242);
    let mut when = NOW;
    for id in 0..rows {
        // The older, the fewer: the archive grows.
        when -= ((dice.roll() * 7.0 + 0.4) * 60_000.0 * (1.0 + 3.5 * (id as f64 / rows as f64).powi(2))) as i64;
        let kind = [0, 0, 0, 1, 1, 2, 2, 3, 4][dice.of(9)];
        // Magnets and sound leave no dose.
        let dose = match kind {
            1 | 3 => Value::Missing,
            _ => Value::Number((dice.bell(11.0, 9.0).abs().max(0.4) * 10.0).round() / 10.0),
        };
        let state = if matches!(dose, Value::Number(n) if n > 24.0) { 3 } else { [0, 0, 0, 0, 1, 1, 2][dice.of(7)] };
        memory.push(Id::Number(id as u64 + 1), vec![
            Value::Time(when / 60_000 * 60_000),
            Value::Text(format!("P-{:05}", 1000 + dice.of(18_000)).into()),
            Value::Text(kinds[kind].value.clone()),
            dose,
            Value::Number(dice.bell(24.0, 14.0).abs().round().max(4.0)),
            Value::Text(doctors[dice.of(doctors.len())].clone()),
            Value::Text(wards[[0, 0, 1, 2, 3, 4][dice.of(6)]].clone()),
            Value::Text(states[state].value.clone()),
            Value::Bool(dice.roll() > 0.9),
        ]);
    }
    memory
}

fn scan_columns() -> Vec<Column> {
    vec![
        Column::new("when", 158.0),
        Column::new("patient", 124.0).grow(0.5).role(Role::Title),
        Column::new("kind", 96.0),
        Column::new("dose", 124.0),
        Column::new("minutes", 104.0),
        Column::new("doctor", 188.0).grow(1.0).role(Role::Note),
        Column::new("ward", 130.0).grow(0.6),
        Column::new("state", 142.0).role(Role::State),
        Column::new("urgent", 84.0).hidden().role(Role::Extra),
    ]
}

fn scan_options(count: usize) -> Options {
    Options {
        label: format!("Badania, {count} wierszy").into(),
        views: vec![View::Table, View::List, View::Tiles],
        on_phone: Some(View::List),
        search: true,
        sort: true,
        filter: true,
        resize: true,
        reorder: true,
        choose: true,
        select: Select::Many,
        add: true,
        edit: true,
        remove: true,
        pictures: true,
        noun: Some("badanie|badania|badań".into()),
        add_says: Some("Nowe badanie".into()),
        actions: vec![Action { id: "show".into(), label: "Otwórz badanie".into(), icon: "eye", danger: false }],
        ..Options::default()
    }
}

fn events() -> Memory {
    let kinds = [
        Choice::new("talk", "Rozmowa", Tone::Data(1)).icon("chat"),
        Choice::new("ask", "Pytanie", Tone::Data(5)).icon("message"),
        Choice::new("model", "Model", Tone::Data(4)).icon("sparkle"),
        Choice::new("tool", "Narzędzie", Tone::Data(2)).icon("terminal"),
        Choice::new("flow", "Przepływ", Tone::Data(3)).icon("workflow"),
    ];
    let states = [Choice::new("ok", "gotowe", Tone::Good), Choice::new("run", "trwa", Tone::Info), Choice::new("warn", "z uwagą", Tone::Warn), Choice::new("bad", "błąd", Tone::Bad)];
    let mut memory = Memory::new(vec![
        Field::new("name", "Co się działo", FieldKind::Text),
        Field::new("info", "Szczegóły", FieldKind::Text),
        Field::new("state", "Stan", FieldKind::Choice(Rc::from(states.clone()))),
        Field::new("began", "Początek", FieldKind::Time { clock: true }),
        Field::new("took", "Czas trwania", FieldKind::Length),
        Field::new("who", "Kto", FieldKind::Person),
        Field::new("kind", "Rodzaj", FieldKind::Choice(Rc::from(kinds.clone()))),
    ])
    .tree()
    .read_only()
    .clock(minutes);
    let titles = ["Dawki w grudniu", "Raport dla radiologii", "Porównanie oddziałów", "Kolejka do opisu", "Braki w skierowaniach", "Zużycie kontrastu", "Plan dyżurów", "Powtórzone badania"];
    let asks = ["Ile badań TK zrobiliśmy w grudniu?", "Która pracownia zrobiła najwięcej?", "Pokaż badania z dawką powyżej normy", "Porównaj z listopadem", "Przygotuj tabelę do raportu"];
    let tools = [("Zapytanie do tabeli", "badania, 1 284 wiersze"), ("Odczyt pliku", "normy-dawek.pdf, 3 strony"), ("Szukanie w dokumentach", "7 trafień"), ("Wysłanie wiadomości", "2 odbiorców")];
    let people = ["Anna Kowalska", "Marek Nowak", "Ewa Wiśniewska", "Paweł Zieliński"];
    let mut dice = Dice(88_172_645);
    let mut next = 1u64;
    let mut when = NOW - 90_000;
    for talk in 0..1200usize {
        let who = people[dice.of(people.len())];
        let questions = 1 + dice.of(4);
        let id = Id::Number(next);
        next += 1;
        let mut inner = Vec::new();
        let mut at = when;
        let mut bad = 0;
        for question in 0..questions {
            let ask = Id::Number(next);
            next += 1;
            let mut steps = Vec::new();
            let begin = at;
            for step in 0..2 + dice.of(5) {
                let took = 220 + (dice.roll() * dice.roll() * 9000.0) as i64;
                let model = step % 2 == 0;
                let tool = tools[dice.of(tools.len())];
                let state = if dice.roll() > 0.965 { 3 } else { 0 };
                bad += usize::from(state == 3);
                steps.push((Id::Number(next), vec![
                    Value::Text(if model { "Odpowiedź modelu".into() } else { tool.0.into() }),
                    Value::Text(if model { format!("Qwen3 32B, {} tokenów", 80 + dice.of(1900)).into() } else { tool.1.into() }),
                    Value::Text(states[state].value.clone()),
                    Value::Time(at),
                    Value::Number(took as f64),
                    Value::Missing,
                    Value::Text(if model { "model".into() } else { "tool".into() }),
                ]));
                next += 1;
                at += took + 40;
            }
            let state = if steps.iter().any(|(_, values)| values[2] == Value::Text("bad".into())) { 2 } else { 0 };
            inner.push((ask, vec![
                Value::Text(asks[(talk + question) % asks.len()].into()),
                Value::Text(format!("{} kroków", steps.len()).into()),
                Value::Text(states[state].value.clone()),
                Value::Time(begin),
                Value::Number((at - begin) as f64),
                Value::Text(who.into()),
                Value::Text("ask".into()),
            ], steps));
            at += 4_000 + (dice.roll() * 30_000.0) as i64;
        }
        let state = if talk == 0 { 1 } else if bad > 0 { 2 } else { 0 };
        memory.push(id.clone(), vec![
            Value::Text(titles[dice.of(titles.len())].into()),
            Value::Text(if questions == 1 { "1 pytanie".into() } else { format!("{questions} pytania").into() }),
            Value::Text(states[state].value.clone()),
            Value::Time(when),
            Value::Number((at - when) as f64),
            Value::Text(who.into()),
            Value::Text(if dice.roll() > 0.85 { "flow".into() } else { "talk".into() }),
        ]);
        for (ask, values, steps) in inner {
            memory.push_under(&id, ask.clone(), values);
            for (step, values) in steps {
                memory.push_under(&ask, step, values);
            }
        }
        when -= 300_000 + (dice.roll() * 5_400_000.0) as i64;
    }
    memory
}

fn event_grid(locale: Locale) -> Grid {
    let columns = vec![
        Column::new("name", 320.0).grow(1.0).role(Role::Title),
        Column::new("info", 190.0).role(Role::Note),
        Column::new("state", 104.0).role(Role::State),
        Column::new("began", 150.0),
        Column::new("took", 210.0).look(Look::Span { from: "began".into() }),
        Column::new("who", 168.0),
        Column::new("kind", 120.0).hidden().role(Role::Extra),
    ];
    let options = Options {
        label: "Zdarzenia".into(),
        views: vec![View::Table, View::Tree, View::List],
        on_phone: Some(View::Tree),
        search: true,
        sort: true,
        filter: true,
        resize: true,
        reorder: true,
        choose: true,
        icon: Some("kind".into()),
        noun: Some("rozmowa|rozmowy|rozmów".into()),
        ..Options::default()
    };
    let mut grid = Grid::new(Rc::new(events()), columns, options, locale);
    grid.feed().open_at_first([1, 2].map(Id::Number));
    grid
}

fn buckets() -> Memory {
    let kinds = [
        Choice::new("scan", "Obrazy", Tone::Data(1)).icon("image"),
        Choice::new("report", "Raporty", Tone::Data(5)).icon("file-text"),
        Choice::new("table", "Tabele", Tone::Data(2)).icon("table"),
        Choice::new("old", "Archiwum", Tone::Data(3)).icon("package"),
    ];
    let states = [Choice::new("ok", "działa", Tone::Good), Choice::new("read", "tylko odczyt", Tone::Info), Choice::new("full", "kończy się miejsce", Tone::Warn)];
    let mut memory = Memory::new(vec![
        Field::new("name", "Nazwa", FieldKind::Text).required(),
        Field::new("about", "Opis", FieldKind::Text),
        Field::new("kind", "Rodzaj", FieldKind::Choice(Rc::from(kinds.clone()))).required(),
        Field::new("size", "Zajęte miejsce", FieldKind::Bytes).fixed(),
        Field::new("files", "Pliki", number(0, "plik|pliki|plików")).fixed(),
        Field::new("owner", "Właściciel", FieldKind::Person),
        Field::new("saved", "Ostatni zapis", FieldKind::Time { clock: true }).fixed(),
        Field::new("state", "Stan", FieldKind::Choice(Rc::from(states.clone()))).fixed(),
    ])
    .clock(minutes);
    let rows = [
        ("badania-tk", "Obrazy z tomografu, ostatnie trzy lata", 0, 7.1e12, 41_200.0, "Anna Kowalska", 3, 2),
        ("badania-mr", "Obrazy z rezonansu", 0, 4.4e12, 28_900.0, "Anna Kowalska", 12, 0),
        ("raporty", "Raporty dla oddziałów w PDF", 1, 12.4e9, 2_140.0, "Marek Nowak", 1_460, 0),
        ("hurtownia", "Tabele do zapytań i wykresów", 2, 318.0e9, 9_310.0, "Ewa Wiśniewska", 25, 0),
        ("archiwum-2024", "Zamknięte, zostaje do 2034 roku", 3, 3.4e12, 88_020.0, "Paweł Zieliński", 412_000, 1),
        ("skierowania", "Skany skierowań z rejestracji", 1, 96.0e9, 120_455.0, "Ewa Wiśniewska", 2, 0),
        ("wyniki-lab", "Wyniki z laboratorium", 2, 41.0e9, 640_100.0, "Marek Nowak", 1, 0),
        ("badania-rtg", "Zdjęcia rentgenowskie", 0, 1.9e12, 210_770.0, "Anna Kowalska", 7, 0),
        ("kopie-baz", "Kopie robione co noc", 3, 760.0e9, 92.0, "Paweł Zieliński", 610, 0),
        ("szkolenia", "Nagrania i materiały", 1, 210.0e9, 348.0, "Marek Nowak", 52_000, 0),
        ("badania-usg", "Obrazy z ultrasonografu", 0, 880.0e9, 54_300.0, "Anna Kowalska", 18, 0),
        ("ankiety", "Odpowiedzi pacjentów", 2, 1.2e9, 15_208.0, "Ewa Wiśniewska", 240, 0),
    ];
    for (at, (name, about, kind, size, files, owner, ago, state)) in rows.into_iter().enumerate() {
        memory.push(Id::Number(at as u64 + 1), vec![
            Value::Text(name.into()),
            Value::Text(about.into()),
            Value::Text(kinds[kind].value.clone()),
            Value::Number(size),
            Value::Number(files),
            Value::Text(owner.into()),
            Value::Time(NOW - ago * 60_000),
            Value::Text(states[state].value.clone()),
        ]);
    }
    memory
}

fn bucket_grid(locale: Locale) -> Grid {
    let columns = vec![
        Column::new("name", 200.0).grow(1.0).role(Role::Title),
        Column::new("about", 260.0).grow(1.0).role(Role::Note),
        Column::new("kind", 112.0).role(Role::Extra),
        Column::new("size", 170.0).look(Look::Bar),
        Column::new("files", 96.0),
        Column::new("owner", 172.0),
        Column::new("saved", 150.0),
        Column::new("state", 150.0).role(Role::State),
    ];
    let options = Options {
        label: "Buckety".into(),
        views: vec![View::List, View::Tiles, View::Table],
        search: true,
        sort: true,
        filter: true,
        resize: true,
        select: Select::Many,
        add: true,
        edit: true,
        remove: true,
        icon: Some("kind".into()),
        noun: Some("bucket|buckety|bucketów".into()),
        add_says: Some("Nowy bucket".into()),
        actions: vec![Action { id: "share".into(), label: "Udostępnij".into(), icon: "share", danger: false }],
        ..Options::default()
    };
    Grid::new(Rc::new(buckets()), columns, options, locale)
}

/// The same rows as if they came from a server: every answer takes a moment, and
/// one change is refused.
struct Slow {
    inner: Memory,
    ms: i32,
    deliver: Rc<RefCell<Option<Box<dyn Fn(Ticket, Answer)>>>>,
}

impl Slow {
    fn later(&self, ticket: Ticket, answer: Answer) {
        let deliver = self.deliver.clone();
        let late = Closure::once_into_js(move || {
            if let Some(deliver) = &*deliver.borrow() {
                deliver(ticket, answer);
            }
        });
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(late.unchecked_ref(), self.ms);
        }
    }
}

impl Source for Slow {
    fn fields(&self) -> Rc<[Field]> {
        self.inner.fields()
    }

    fn can(&self) -> Can {
        Can { near: false, ..self.inner.can() }
    }

    fn load(&self, query: &Query, ticket: Ticket) -> Reply<Page> {
        if let Reply::Now(page) = self.inner.load(query, ticket) {
            self.later(ticket, Answer::Page(page));
        }
        Reply::Later
    }

    fn facets(&self, field: &str, query: &Query, ticket: Ticket) -> Reply<Option<Facets>> {
        if let Reply::Now(Some(facets)) = self.inner.facets(field, query, ticket) {
            self.later(ticket, Answer::Facets(Some(facets)));
        }
        Reply::Later
    }

    fn apply(&self, change: &Change, ticket: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>> {
        let refused = matches!(change, Change::Set { field, value: Value::Number(n), .. } if &**field == "dose" && *n > 50.0);
        let answer = if refused {
            Answer::Refused("Dawka powyżej 50 mGy wymaga zgody kierownika pracowni".into())
        } else {
            match self.inner.apply(change, ticket) {
                Reply::Now(Ok(rows)) => Answer::Saved(rows),
                Reply::Now(Err(says)) => Answer::Refused(says),
                Reply::Later => return Reply::Later,
            }
        };
        self.later(ticket, answer);
        Reply::Later
    }
}

#[wasm_bindgen]
pub struct Shown {
    grid: Mounted<Grid>,
}

#[wasm_bindgen]
impl Shown {
    #[wasm_bindgen(js_name = onTell)]
    pub fn on_tell(&self, tell: Option<Function>) {
        self.grid.on_tell(tell);
    }

    #[wasm_bindgen(js_name = onHost)]
    pub fn on_host(&self, fill: Option<Function>) {
        self.grid.on_host(fill);
    }

    pub fn end(&self) {
        self.grid.end();
    }
}

/// `what`: `scans`, `slow`, `events`, `buckets`, `detail` or `plain`.
#[wasm_bindgen(js_name = showGrid)]
pub fn show_grid(host: Element, what: &str, language: &str, rows: usize) -> Result<Shown, JsValue> {
    let root = stage(&host)?;
    let locale = Locale::new(language).clock(minutes).now(|| NOW);
    let mut grid = match what {
        "events" => event_grid(locale),
        "buckets" => bucket_grid(locale),
        "slow" => {
            let deliver: Rc<RefCell<Option<Box<dyn Fn(Ticket, Answer)>>>> = Rc::default();
            let source = Slow { inner: scans(rows), ms: 650, deliver: deliver.clone() };
            let grid = mount(Grid::new(Rc::new(source), scan_columns(), scan_options(rows), locale), root);
            let target = grid.clone();
            *deliver.borrow_mut() = Some(Box::new(move |ticket, answer| target.send(Msg::Data(ticket, answer))));
            return Ok(Shown { grid });
        }
        "detail" => {
            let mut options = scan_options(rows);
            options.views = vec![View::Table];
            options.on_phone = None;
            options.detail = true;
            options.pictures = false;
            options.select = Select::None;
            options.edit = false;
            options.dense = true;
            Grid::new(Rc::new(scans(rows)), scan_columns(), options, locale)
        }
        "plain" => {
            let options = Options { label: "Badania".into(), sort: true, dense: true, ..Options::default() };
            Grid::new(Rc::new(scans(rows).read_only()), scan_columns().into_iter().take(5).collect(), options, locale)
        }
        _ => Grid::new(Rc::new(scans(rows)), scan_columns(), scan_options(rows), locale),
    };
    if let Some(view) = host.get_attribute("data-view").and_then(|name| view_of(&name)) {
        grid.start_with(view);
    }
    Ok(Shown { grid: mount(grid, root) })
}

/// The same table over rows that are on a server: `send` takes a question in CBOR
/// to it and gives a promise of the answer. The page of the catalogue uses it with
/// `tentaflow-rows/examples/million.rs`.
#[wasm_bindgen(js_name = showRemote)]
pub fn show_remote(host: Element, language: &str, send: Function) -> Result<Shown, JsValue> {
    let root = stage(&host)?;
    let source = Remote::new(scan_fields(), Can { set: true, remove: true, ..Can::default() }, send);
    let locale = Locale::new(language).clock(minutes).now(|| NOW);
    let options = Options { label: "Badania na serwerze".into(), add: false, ..scan_options(0) };
    let grid = mount(Grid::new(source.clone(), scan_columns(), options, locale), root);
    let target = grid.clone();
    source.tells(move |ticket, answer| target.send(Msg::Data(ticket, answer)));
    Ok(Shown { grid })
}

fn view_of(name: &str) -> Option<View> {
    match name {
        "table" => Some(View::Table),
        "list" => Some(View::List),
        "tiles" => Some(View::Tiles),
        "tree" => Some(View::Tree),
        _ => None,
    }
}

#[wasm_bindgen]
pub struct ShownShelf {
    shelf: Mounted<Shelf>,
}

#[wasm_bindgen]
impl ShownShelf {
    #[wasm_bindgen(js_name = onTell)]
    pub fn on_tell(&self, tell: Option<Function>) {
        self.shelf.on_tell(tell);
    }
}

#[wasm_bindgen]
pub struct ShownProgram {
    program: Mounted<Program>,
}

#[wasm_bindgen]
impl ShownProgram {
    #[wasm_bindgen(js_name = onTell)]
    pub fn on_tell(&self, tell: Option<Function>) {
        self.program.on_tell(tell);
    }
}

/// The menu and the screens in it; `here` is the screen to begin with.
#[wasm_bindgen(js_name = showProgram)]
pub fn show_program(host: Element, logo: &str, here: &str, language: &str) -> Result<ShownProgram, JsValue> {
    let root = stage(&host)?;
    let locale = Locale::new(language).clock(minutes).now(|| NOW);
    let program = Program::new(logo, here, language, bucket_grid(locale.clone()), event_grid(locale.clone()), locale);
    Ok(ShownProgram { program: mount(program, root) })
}

#[wasm_bindgen]
pub struct ShownGallery {
    gallery: Mounted<Gallery>,
}

#[wasm_bindgen]
impl ShownGallery {
    #[wasm_bindgen(js_name = onTell)]
    pub fn on_tell(&self, tell: Option<Function>) {
        self.gallery.on_tell(tell);
    }
}

/// `what`: `files`, `voice`, `news` or `heads`. The clock is the real one here,
/// because the speed of sending is worked out with it.
#[wasm_bindgen(js_name = showGallery)]
pub fn show_gallery(host: Element, what: &str, language: &str) -> Result<ShownGallery, JsValue> {
    let page = gallery::Page::named(what).ok_or("no such page")?;
    let root = stage(&host)?;
    let locale = Locale::new(language).clock(minutes).now(|| js_sys::Date::now() as i64);
    let gallery = mount(Gallery::new(page, locale), root);
    gallery.send(gallery::GalleryMsg::Tick);
    Ok(ShownGallery { gallery })
}

/// `what`: `buttons`, `fields`, `windows`, `steps` or `rights`.
#[wasm_bindgen(js_name = showControls)]
pub fn show_controls(host: Element, what: &str, language: &str) -> Result<ShownShelf, JsValue> {
    let page = shelf::Page::named(what).ok_or("no such page")?;
    let root = stage(&host)?;
    let locale = Locale::new(language).clock(minutes).now(|| NOW);
    Ok(ShownShelf { shelf: mount(Shelf::new(page, bucket_grid(locale.clone()), locale, NOW), root) })
}
