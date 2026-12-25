// =============================================================================
// File: tentaflow-view-web/src/drafts/events/data.rs
// Purpose: What the program did, made up: talks, flows, processes and calls from
//          outside, each with its steps, what they were given and what came out.
// =============================================================================

use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};

pub const MINUTE: i64 = 60_000;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;

/// Where a run comes from: its id, its name, the picture and the colour.
pub const SOURCES: [(&str, &str, &str, u8); 14] = [
    ("chat", "Chat", "chat", 1),
    ("dashboard", "Panel", "workflow", 3),
    ("project", "Projekt", "briefcase", 2),
    ("code_studio", "Code Studio", "code", 2),
    ("api", "API z zewnątrz", "key", 4),
    ("addon", "Dodatek", "puzzle", 5),
    ("camera", "Kamera", "eye", 4),
    ("meeting", "Spotkanie", "video", 1),
    ("scheduler", "Scheduler", "clock", 3),
    ("mesh", "Mesh", "network", 5),
    ("agent", "Agent", "bot", 2),
    ("system", "Program", "settings", 5),
    ("bus", "TentaBus", "bus", 4),
    ("process", "Proces", "sitemap", 3),
];

pub const STATES: [(&str, &str, Tone); 6] = [("ok", "gotowe", Tone::Good), ("run", "trwa", Tone::Info), ("bad", "błąd", Tone::Bad), ("off", "anulowane", Tone::Plain), ("cut", "urwane", Tone::Warn), ("skip", "pominięte", Tone::Plain)];

/// What a step is.
pub const KINDS: [(&str, &str, &str, u8); 6] = [
    ("ask", "Pytanie", "message", 5),
    ("again", "Wykonanie", "refresh", 5),
    ("block", "Blok przepływu", "workflow", 3),
    ("model", "Odpowiedź modelu", "sparkle", 4),
    ("tool", "Narzędzie", "terminal", 2),
    ("check", "Ochrona danych", "shield", 1),
];

/// Of a call of a model: what was asked for, what answered, tokens in and out, and
/// how long until the first word.
pub type Model = (&'static str, &'static str, u32, u32, f64);

#[derive(Clone, Copy)]
pub struct Step {
    pub id: u64,
    /// The step it belongs to; 0 stands at the top.
    pub under: u64,
    pub kind: &'static str,
    pub name: &'static str,
    pub state: &'static str,
    /// Milliseconds from the beginning, and how long it took.
    pub at: f64,
    pub took: f64,
    pub model: Option<Model>,
    pub given: &'static str,
    pub came: &'static str,
    pub fault: &'static str,
    /// The data it read, with what each is.
    pub read: &'static [(&'static str, &'static str)],
}

const fn step(id: u64, under: u64, kind: &'static str, name: &'static str, at: f64, took: f64) -> Step {
    Step { id, under, kind, name, state: "ok", at, took, model: None, given: "", came: "", fault: "", read: &[] }
}

impl Step {
    const fn is(mut self, state: &'static str) -> Step {
        self.state = state;
        self
    }

    const fn by(mut self, model: Model) -> Step {
        self.model = Some(model);
        self
    }

    const fn with(mut self, given: &'static str, came: &'static str) -> Step {
        (self.given, self.came) = (given, came);
        self
    }

    const fn fails(mut self, fault: &'static str) -> Step {
        (self.state, self.fault) = ("bad", fault);
        self
    }

    const fn reads(mut self, read: &'static [(&'static str, &'static str)]) -> Step {
        self.read = read;
        self
    }
}

/// Whose key it was, or where the record that began it lies.
#[derive(Clone, Copy, PartialEq)]
pub enum From {
    Person,
    /// A key with the person it belongs to.
    Key(&'static str),
    Bus { topic: &'static str, part: u32, number: u32 },
}

#[derive(Clone, Copy)]
pub struct Run {
    pub id: u64,
    pub name: &'static str,
    /// The line under the name.
    pub about: &'static str,
    pub source: &'static str,
    pub who: &'static str,
    pub flow: &'static str,
    pub state: &'static str,
    pub ago: i64,
    pub took: f64,
    pub from: From,
    /// Only sizes were kept.
    pub closed: bool,
    pub steps: &'static [Step],
}

const QWEN: &str = "qwen3-32b";
const SQL: &str = "SELECT pracownia, count(*) AS badania\nFROM badania\nWHERE rodzaj = 'TK' AND data >= '2026-12-01'\nGROUP BY pracownia\nORDER BY badania DESC";

const TALK: [Step; 19] = [
    step(1, 0, "ask", "Ile badań TK zrobiliśmy w grudniu?", 0.0, 6_420.0),
    step(2, 1, "check", "Ochrona danych", 20.0, 46.0).with("Ile badań TK zrobiliśmy w grudniu?", "Nie znaleziono danych osobowych."),
    step(3, 1, "block", "Asystent", 80.0, 6_300.0),
    step(4, 3, "model", "Odpowiedź modelu", 90.0, 2_150.0).by((QWEN, "Qwen3-32B-AWQ", 1_284, 96, 410.0)).with("Pytanie: Ile badań TK zrobiliśmy w grudniu?\nNarzędzia: zapytanie do tabeli, szukanie w dokumentach", "Sprawdzę to w tabeli badań."),
    step(5, 3, "tool", "Zapytanie do tabeli", 2_280.0, 640.0).with(SQL, "Pracownia TK 1\t742\nPracownia TK 2\t511\nTK SOR\t388").reads(&[("Badania 2026", "tabela, wersja 14"), ("Pracownie", "tabela, wersja 3")]),
    step(6, 3, "model", "Odpowiedź modelu", 2_960.0, 3_380.0).by((QWEN, "Qwen3-32B-AWQ", 1_512, 214, 380.0)).with("Wynik zapytania: 3 wiersze", "W grudniu zrobiliśmy 1641 badań TK. Najwięcej w Pracowni TK 1 (742), potem w Pracowni TK 2 (511) i na SOR (388)."),
    step(7, 0, "ask", "Która pracownia zrobiła najwięcej?", 21_000.0, 8_900.0),
    step(8, 7, "again", "Pierwsze wykonanie", 21_000.0, 2_300.0).is("off"),
    step(9, 8, "model", "Odpowiedź modelu", 21_080.0, 2_200.0).is("off").by((QWEN, "Qwen3-32B-AWQ", 1_790, 31, 420.0)).with("Pytanie: Która pracownia zrobiła najwięcej?", "Najwięcej badań wykonała"),
    step(10, 7, "again", "Ponowienie 1", 26_100.0, 3_800.0),
    step(11, 10, "model", "Odpowiedź modelu", 26_180.0, 3_700.0).by((QWEN, "Qwen3-32B-AWQ", 1_790, 118, 400.0)).with("Pytanie: Która pracownia zrobiła najwięcej?", "Najwięcej badań TK w grudniu zrobiła Pracownia TK 1: 742, czyli 45% wszystkich."),
    step(12, 0, "ask", "Porównaj z listopadem", 64_000.0, 3_100.0).is("bad"),
    step(13, 12, "check", "Ochrona danych", 64_020.0, 41.0).with("Porównaj z listopadem", "Nie znaleziono danych osobowych."),
    step(14, 12, "block", "Asystent", 64_070.0, 3_000.0).is("bad"),
    step(15, 14, "model", "Odpowiedź modelu", 64_090.0, 1_900.0).by((QWEN, "Qwen3-32B-AWQ", 2_034, 88, 390.0)).with("Pytanie: Porównaj z listopadem", "Pobiorę liczby z listopada."),
    step(16, 14, "tool", "Zapytanie do tabeli", 66_010.0, 1_020.0).with("SELECT count(*) FROM badania_listopad\nWHERE rodzaj = 'TK'", "").fails("Nie ma tabeli „badania_listopad”. Najbliższa nazwa to „badania”."),
    step(17, 0, "ask", "Przygotuj tabelę do raportu", 118_000.0, 5_200.0),
    step(18, 17, "check", "Ochrona danych", 118_020.0, 44.0).with("Przygotuj tabelę do raportu", "Nie znaleziono danych osobowych."),
    step(19, 17, "model", "Odpowiedź modelu", 118_080.0, 5_100.0).by((QWEN, "Qwen3-32B-AWQ", 2_310, 402, 430.0)).with("Pytanie: Przygotuj tabelę do raportu", "| Pracownia | Badania TK |\n|---|---|\n| Pracownia TK 1 | 742 |\n| Pracownia TK 2 | 511 |\n| TK SOR | 388 |"),
];

const GOES: [Step; 4] = [
    step(1, 0, "ask", "Zestawienie zużycia kontrastu za grudzień", 0.0, 9_000.0).is("run"),
    step(2, 1, "check", "Ochrona danych", 20.0, 44.0).with("Zestawienie zużycia kontrastu za grudzień", "Nie znaleziono danych osobowych."),
    step(3, 1, "tool", "Szukanie w dokumentach", 90.0, 1_300.0).with("zużycie kontrastu grudzień 2026", "Trafienia: 7, najlepsze w pliku „Kontrasty 2026.xlsx”").reads(&[("Dokumenty radiologii", "zbiór plików, wersja 21")]),
    step(4, 1, "model", "Odpowiedź modelu", 1_450.0, 7_550.0).is("run").by((QWEN, "", 3_120, 210, 520.0)),
];

const FLOW: [Step; 5] = [
    step(1, 0, "block", "Wczytaj plik", 0.0, 34.0).with("Folder: skierowania/2026-12-25", "Plik „skierowanie-1184.json”, 6,1 KB"),
    step(2, 0, "block", "Rozpoznaj pola", 40.0, 2_900.0).with("skierowanie-1184.json", "{\n  \"pacjent\": \"MRN 10-4471\",\n  \"badanie\": \"TK głowy\",\n  \"pilne\": true\n}"),
    step(3, 2, "model", "Odpowiedź modelu", 60.0, 2_800.0).by(("mistral-small", "Mistral-Small-3.2", 912, 74, 260.0)).with("Wypisz pola skierowania jako JSON.", "{\"badanie\": \"TK głowy\", \"pilne\": true}"),
    step(4, 0, "block", "Zamień na XML", 2_960.0, 12.0).with("{ \"badanie\": \"TK głowy\" }", "").fails("Brakuje pola „lekarz”. Schemat dokumentu go wymaga."),
    step(5, 0, "block", "Wyślij do HIS", 2_972.0, 0.0).is("skip"),
];

const BUS: [Step; 4] = [
    step(1, 0, "block", "Odczytaj wynik", 0.0, 8.0).with("1,8 KB", "2,4 KB"),
    step(2, 0, "block", "Znajdź pacjenta", 10.0, 96.0).with("0,3 KB", "0,6 KB"),
    step(3, 0, "block", "Sprawdź normy", 110.0, 22.0).with("2,4 KB", "0,2 KB"),
    step(4, 0, "block", "Zapisz w tabeli", 140.0, 61.0).with("0,9 KB", "0,1 KB").reads(&[("Wyniki laboratorium", "tabela, wersja 208")]),
];

const API: [Step; 2] = [
    step(1, 0, "check", "Ochrona danych", 0.0, 63.0).with("Pacjent [IMIĘ I NAZWISKO], lat 61, przyjęty z powodu bólu w klatce piersiowej…", "Zasłonięto: imię i nazwisko, PESEL."),
    step(2, 0, "model", "Odpowiedź modelu", 80.0, 4_900.0).by(("streszczenia", "Qwen3-32B-AWQ", 5_410, 380, 610.0)).with("Streść wypis w pięciu zdaniach.\n\nPacjent [IMIĘ I NAZWISKO], lat 61, przyjęty z powodu bólu w klatce piersiowej…", "Pacjent, lat 61, przyjęty z bólem w klatce piersiowej. W badaniach wykluczono zawał serca. Rozpoznano zapalenie osierdzia. Zalecono leczenie w domu i kontrolę za dwa tygodnie."),
];

const PROCESS: [Step; 5] = [
    step(1, 0, "block", "Skierowanie przyjęte", 0.0, 12.0).with("Skierowanie 2026/1184", "Badanie: TK głowy, pilne"),
    step(2, 0, "block", "Dobierz termin", 20.0, 1_400.0).with("TK głowy, pilne", "25 grudnia 2026, 20:30, Pracownia TK 1"),
    step(3, 2, "tool", "Zapytanie do tabeli", 60.0, 310.0).with("SELECT termin FROM terminy WHERE wolny ORDER BY termin LIMIT 1", "2026-12-25 20:30").reads(&[("Terminy pracowni", "tabela, wersja 77")]),
    step(4, 0, "block", "Zatwierdzenie lekarza", 1_440.0, 540_000.0).with("Do: lekarz opisujący", "Zatwierdził: Jan Wójcik"),
    step(5, 0, "block", "Powiadom pacjenta", 541_500.0, 420.0).with("SMS, wzór „Termin badania”", "Wysłano"),
];

const NIGHT: [Step; 7] = [
    step(1, 0, "block", "Agent streszczeń", 0.0, 612_000.0).is("cut"),
    step(2, 1, "tool", "Lista opisów z nocy", 80.0, 900.0).with("od 22:00 do 6:00", "Opisy: 41"),
    step(3, 1, "block", "Pomocnik: radiologia", 1_100.0, 300_000.0).with("Opisy 1 do 20", "Gotowe: 20"),
    step(4, 3, "model", "Odpowiedź modelu", 1_200.0, 12_400.0).by((QWEN, "Qwen3-32B-AWQ", 6_020, 512, 700.0)).with("Streść opis nr 1", "Bez zmian ogniskowych."),
    step(5, 1, "block", "Pomocnik: neurologia", 302_000.0, 310_000.0).is("cut").with("Opisy 21 do 41", "Gotowe: 13"),
    step(6, 5, "model", "Odpowiedź modelu", 302_100.0, 11_000.0).by((QWEN, "Qwen3-32B-AWQ", 5_880, 498, 690.0)).with("Streść opis nr 21", "Stan po udarze, bez nowych zmian."),
    step(7, 5, "model", "Odpowiedź modelu", 560_000.0, 52_000.0).is("cut").by((QWEN, "", 6_101, 0, 0.0)),
];

pub const RUNS: [Run; 9] = [
    Run { id: 1, name: "Zużycie kontrastu", about: "1 pytanie", source: "chat", who: "Marek Nowak", flow: "Default Chat", state: "run", ago: 9_000, took: 9_000.0, from: From::Person, closed: false, steps: &GOES },
    Run { id: 2, name: "Dawki w grudniu", about: "4 pytania", source: "chat", who: "Anna Kowalska", flow: "Default Chat", state: "bad", ago: 6 * MINUTE, took: 123_200.0, from: From::Person, closed: false, steps: &TALK },
    Run { id: 3, name: "Skierowania z folderu na XML", about: "4 z 5 kroków", source: "dashboard", who: "Tomasz Lis", flow: "Skierowania z folderu na XML", state: "bad", ago: 14 * MINUTE, took: 2_972.0, from: From::Person, closed: false, steps: &FLOW },
    Run { id: 4, name: "Wyniki z laboratorium", about: "topik lab.wyniki", source: "bus", who: "Konto laboratorium", flow: "Wyniki z laboratorium", state: "ok", ago: 17 * MINUTE, took: 201.0, from: From::Bus { topic: "lab.wyniki", part: 3, number: 18_442 }, closed: true, steps: &BUS },
    Run { id: 5, name: "Skierowanie 2026/1184", about: "proces Rejestracja badania", source: "process", who: "Ewa Lis", flow: "Rejestracja badania", state: "ok", ago: 32 * MINUTE, took: 541_920.0, from: From::Person, closed: false, steps: &PROCESS },
    Run { id: 6, name: "Streszczenie wypisu", about: "model streszczenia", source: "api", who: "Stary system RIS", flow: "", state: "ok", ago: 41 * MINUTE, took: 4_980.0, from: From::Key(""), closed: false, steps: &API },
    Run { id: 7, name: "Streszczenie wypisu", about: "model streszczenia", source: "api", who: "System kadrowy", flow: "", state: "ok", ago: 58 * MINUTE, took: 4_120.0, from: From::Key("Tomasz Lis"), closed: false, steps: &API },
    Run { id: 8, name: "Nocne streszczenia opisów", about: "agent Streszczenia, 41 opisów", source: "scheduler", who: "Scheduler", flow: "Nocne streszczenia", state: "cut", ago: 15 * HOUR, took: 612_000.0, from: From::Person, closed: false, steps: &NIGHT },
    Run { id: 9, name: "Odprawa radiologii", about: "bot spotkań, 38 minut", source: "meeting", who: "Tomasz Zieliński", flow: "Streszczenie spotkania", state: "ok", ago: 11 * HOUR, took: 21_400.0, from: From::Person, closed: false, steps: &API },
];

/// Everything of the last days: the runs above and older ones like them.
pub fn everything(now: i64) -> Vec<(u64, Run, i64)> {
    let names = ["Kolejka do opisu", "Plan dyżurów", "Powtórzone badania", "Raport dla radiologii", "Braki w skierowaniach", "Porównanie oddziałów", "Normy dawek"];
    let people = ["Anna Kowalska", "Marek Nowak", "Ewa Lis", "Paweł Sroka", "Tomasz Zieliński", "Olga Mazur"];
    let mut all: Vec<(u64, Run, i64)> = RUNS.iter().map(|run| (run.id, *run, now - run.ago)).collect();
    let mut when = now - 63 * MINUTE;
    for nth in 0..240usize {
        let mut run = RUNS[[1, 3, 4, 1, 5, 1, 2, 6, 1, 3][(nth * 7 + nth / 9) % 10]];
        let dice = (nth * 7919 + 13) % 100;
        run.state = if dice < 7 { "bad" } else if dice < 12 { "off" } else { "ok" };
        run.took = run.took * (0.4 + dice as f64 / 90.0);
        if run.source == "chat" {
            (run.name, run.about) = (names[(nth * 5 + nth / 7) % names.len()], ["1 pytanie", "2 pytania", "3 pytania", "6 pytań"][nth % 4]);
            run.who = people[(nth * 3 + nth / 5) % people.len()];
        }
        when -= (4 + (dice as i64 * 13) % 47) * MINUTE;
        all.push((100 + nth as u64, run, when));
    }
    all.sort_by_key(|(_, _, when)| -when);
    all
}

/// The steps of a run, one under another as they belong to each other.
pub fn tree(run: &Run, began: i64) -> Memory {
    let states = STATES.map(|(id, name, tone)| Choice::new(id, name, tone));
    let kinds = KINDS.map(|(id, name, icon, tone)| Choice::new(id, name, Tone::Data(tone)).icon(icon));
    let mut memory = Memory::new(vec![
        Field::new("name", "Krok", FieldKind::Text),
        Field::new("info", "Szczegóły", FieldKind::Text),
        Field::new("state", "Stan", FieldKind::Choice(states.to_vec().into())),
        Field::new("began", "Początek", FieldKind::Time { clock: true }),
        Field::new("took", "Kiedy i jak długo", FieldKind::Length),
        Field::new("kind", "Rodzaj", FieldKind::Choice(kinds.to_vec().into())),
        Field::new("at", "Od początku", FieldKind::Length),
    ])
    .tree()
    .read_only();
    for step in run.steps {
        let info = match step.model {
            Some((asked, ..)) => asked,
            None if step.name == kind_of(step.kind).1 => "",
            None if step.kind == "ask" || step.kind == "again" => "",
            None => kind_of(step.kind).1,
        };
        let row = vec![
            Value::Text(step.name.into()),
            Value::Text(info.into()),
            // What went well needs no word.
            if step.state == "ok" { Value::Missing } else { Value::Text(step.state.into()) },
            Value::Time(began + step.at as i64),
            if step.state == "skip" { Value::Missing } else { Value::Number(step.took) },
            Value::Text(step.kind.into()),
            Value::Number(step.at),
        ];
        match step.under {
            0 => memory.push(Id::Number(step.id), row),
            above => memory.push_under(&Id::Number(above), Id::Number(step.id), row),
        }
    }
    memory
}

pub fn kind_of(id: &str) -> (&'static str, &'static str, &'static str, u8) {
    KINDS.into_iter().find(|own| own.0 == id).unwrap_or(KINDS[2])
}

pub fn source_of(id: &str) -> (&'static str, &'static str, &'static str, u8) {
    SOURCES.into_iter().find(|own| own.0 == id).unwrap_or(SOURCES[0])
}

pub fn state_of(id: &str) -> (&'static str, Tone) {
    STATES.into_iter().find(|own| own.0 == id).map_or(("", Tone::Plain), |own| (own.1, own.2))
}
