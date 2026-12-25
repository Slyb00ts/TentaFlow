// =============================================================================
// File: tentaflow-view-web/src/drafts/events/data.rs
// Purpose: What the program did, made up: talks, flows, processes and calls from
//          outside, each with its steps and every function they called, what they
//          were given and what came out.
// =============================================================================

use tentaflow_view::data::Tone;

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
pub const KINDS: [(&str, &str, &str, u8); 7] = [
    ("ask", "Pytanie", "message", 5),
    ("again", "Wykonanie", "refresh", 5),
    ("block", "Blok przepływu", "workflow", 3),
    ("model", "Odpowiedź modelu", "sparkle", 4),
    ("tool", "Narzędzie", "terminal", 2),
    ("call", "Funkcja", "code", 2),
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
    /// With what it was called, in a few words.
    pub with: &'static str,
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
    Step { id, under, kind, name, with: "", state: "ok", at, took, model: None, given: "", came: "", fault: "", read: &[] }
}

/// A function that something above it called.
const fn call(id: u64, under: u64, name: &'static str, with: &'static str, at: f64, took: f64) -> Step {
    let mut own = step(id, under, "call", name, at, took);
    own.with = with;
    own
}

const fn model(id: u64, under: u64, at: f64, took: f64, first: f64, (asked, served): (&'static str, &'static str), given: u32, came: u32) -> Step {
    let mut own = step(id, under, "model", "Odpowiedź modelu", at, took);
    own.model = Some((asked, served, given, came, first));
    own
}

impl Step {
    const fn is(mut self, state: &'static str) -> Step {
        self.state = state;
        self
    }

    const fn on(mut self, with: &'static str) -> Step {
        self.with = with;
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

type Served = (&'static str, &'static str);
const QWEN: Served = ("qwen3-32b", "Qwen3-32B-AWQ");
const CODER: Served = ("qwen3-coder", "Qwen3-Coder-30B");
const SQL: &str = "SELECT pracownia, count(*) AS badania\nFROM badania\nWHERE rodzaj = 'TK' AND data >= '2026-12-01'\nGROUP BY pracownia\nORDER BY badania DESC";
const CLEAN: &str = "Nie znaleziono danych osobowych.";

const TALK: [Step; 30] = [
    step(1, 0, "ask", "Ile badań TK zrobiliśmy w grudniu?", 0.0, 6_420.0),
    step(2, 1, "check", "Ochrona danych", 20.0, 46.0).with("Ile badań TK zrobiliśmy w grudniu?", CLEAN),
    call(3, 2, "privacy.scan", "34 znaki", 22.0, 41.0),
    step(4, 1, "block", "Asystent", 80.0, 6_300.0),
    model(5, 4, 90.0, 2_150.0, 410.0, QWEN, 1_284, 96).with("Pytanie: Ile badań TK zrobiliśmy w grudniu?\nNarzędzia: zapytanie do tabeli, szukanie w dokumentach", "Sprawdzę to w tabeli badań."),
    step(6, 4, "tool", "Zapytanie do tabeli", 2_280.0, 640.0).on("badania, grudzień 2026").with(SQL, "Pracownia TK 1\t742\nPracownia TK 2\t511\nTK SOR\t388").reads(&[("Badania 2026", "tabela, wersja 14"), ("Pracownie", "tabela, wersja 3")]),
    call(7, 6, "tables.check_access", "badania, pracownie", 2_284.0, 38.0),
    call(8, 6, "tables.query", "badania", 2_330.0, 560.0),
    call(9, 8, "sql.execute", "postgres, 3 wiersze", 2_350.0, 510.0),
    model(10, 4, 2_960.0, 3_380.0, 380.0, QWEN, 1_512, 214).with("Wynik zapytania: 3 wiersze", "W grudniu zrobiliśmy 1641 badań TK. Najwięcej w Pracowni TK 1 (742), potem w Pracowni TK 2 (511) i na SOR (388)."),
    step(11, 0, "ask", "Która pracownia zrobiła najwięcej?", 21_000.0, 8_900.0),
    step(12, 11, "again", "Pierwsze wykonanie", 21_000.0, 2_300.0).is("off"),
    model(13, 12, 21_080.0, 2_200.0, 420.0, QWEN, 1_790, 31).is("off").with("Pytanie: Która pracownia zrobiła najwięcej?", "Najwięcej badań wykonała"),
    step(14, 11, "again", "Ponowienie 1", 26_100.0, 3_800.0),
    model(15, 14, 26_180.0, 3_700.0, 400.0, QWEN, 1_790, 118).with("Pytanie: Która pracownia zrobiła najwięcej?", "Najwięcej badań TK w grudniu zrobiła Pracownia TK 1: 742, czyli 45% wszystkich."),
    step(16, 0, "ask", "Porównaj z listopadem", 64_000.0, 3_100.0).is("bad"),
    step(17, 16, "check", "Ochrona danych", 64_020.0, 41.0).with("Porównaj z listopadem", CLEAN),
    call(18, 17, "privacy.scan", "21 znaków", 64_022.0, 36.0),
    step(19, 16, "block", "Asystent", 64_070.0, 3_000.0).is("bad"),
    model(20, 19, 64_090.0, 1_900.0, 390.0, QWEN, 2_034, 88).with("Pytanie: Porównaj z listopadem", "Pobiorę liczby z listopada."),
    step(21, 19, "tool", "Zapytanie do tabeli", 66_010.0, 1_020.0).is("bad").on("badania_listopad").with("SELECT count(*) FROM badania_listopad\nWHERE rodzaj = 'TK'", ""),
    call(22, 21, "tables.check_access", "badania_listopad", 66_014.0, 34.0),
    call(23, 21, "tables.query", "badania_listopad", 66_060.0, 960.0).fails("Nie ma tabeli „badania_listopad”. Najbliższa nazwa to „badania”.").with("SELECT count(*) FROM badania_listopad\nWHERE rodzaj = 'TK'", ""),
    step(24, 0, "ask", "Przygotuj tabelę do raportu", 118_000.0, 5_200.0),
    step(25, 24, "check", "Ochrona danych", 118_020.0, 44.0).with("Przygotuj tabelę do raportu", CLEAN),
    call(26, 25, "privacy.scan", "27 znaków", 118_022.0, 39.0),
    model(27, 24, 118_080.0, 4_300.0, 430.0, QWEN, 2_310, 402).with("Pytanie: Przygotuj tabelę do raportu", "| Pracownia | Badania TK |\n|---|---|\n| Pracownia TK 1 | 742 |\n| Pracownia TK 2 | 511 |\n| TK SOR | 388 |"),
    step(28, 24, "tool", "Zapis pliku", 122_420.0, 700.0).on("raport-grudzien.xlsx").with("raport-grudzien.xlsx, 3 wiersze", "Zapisano, 11 KB"),
    call(29, 28, "files.render", "xlsx", 122_430.0, 410.0),
    call(30, 28, "storage.write", "raport-grudzien.xlsx", 122_850.0, 260.0),
];

const GOES: [Step; 8] = [
    step(1, 0, "ask", "Zestawienie zużycia kontrastu za grudzień", 0.0, 9_000.0).is("run"),
    step(2, 1, "check", "Ochrona danych", 20.0, 44.0).with("Zestawienie zużycia kontrastu za grudzień", CLEAN),
    call(3, 2, "privacy.scan", "41 znaków", 22.0, 40.0),
    step(4, 1, "tool", "Szukanie w dokumentach", 90.0, 1_300.0).on("zużycie kontrastu").with("zużycie kontrastu grudzień 2026", "Trafienia: 7, najlepsze w pliku „Kontrasty 2026.xlsx”").reads(&[("Dokumenty radiologii", "zbiór plików, wersja 21")]),
    call(5, 4, "embeddings.create", "1 tekst", 95.0, 180.0),
    call(6, 4, "vectors.search", "dokumenty_radiologii, 20", 280.0, 640.0),
    call(7, 4, "rerank.score", "20 fragmentów", 930.0, 450.0),
    model(8, 1, 1_450.0, 7_550.0, 520.0, ("qwen3-32b", ""), 3_120, 210).is("run"),
];

const FLOW: [Step; 7] = [
    step(1, 0, "block", "Wczytaj plik", 0.0, 34.0).on("skierowania/2026-12-25").with("Folder: skierowania/2026-12-25", "Plik „skierowanie-1184.json”, 6,1 KB"),
    call(2, 1, "storage.read", "skierowanie-1184.json", 4.0, 28.0),
    step(3, 0, "block", "Rozpoznaj pola", 40.0, 2_900.0).with("skierowanie-1184.json", "{\n  \"pacjent\": \"MRN 10-4471\",\n  \"badanie\": \"TK głowy\",\n  \"pilne\": true\n}"),
    model(4, 3, 60.0, 2_800.0, 260.0, ("mistral-small", "Mistral-Small-3.2"), 912, 74).with("Wypisz pola skierowania jako JSON.", "{\"badanie\": \"TK głowy\", \"pilne\": true}"),
    step(5, 0, "block", "Zamień na XML", 2_960.0, 12.0).is("bad").with("{ \"badanie\": \"TK głowy\" }", ""),
    call(6, 5, "xml.validate", "skierowanie.xsd", 2_962.0, 9.0).fails("Brakuje pola „lekarz”. Schemat dokumentu go wymaga.").with("{ \"badanie\": \"TK głowy\" }", ""),
    step(7, 0, "block", "Wyślij do HIS", 2_972.0, 0.0).is("skip"),
];

const BUS: [Step; 7] = [
    step(1, 0, "block", "Odczytaj wynik", 0.0, 8.0).with("1,8 KB", "2,4 KB"),
    step(2, 0, "block", "Znajdź pacjenta", 10.0, 96.0).with("0,3 KB", "0,6 KB"),
    call(3, 2, "sql.execute", "pacjenci, 1 wiersz", 14.0, 88.0).with("0,2 KB", "0,6 KB"),
    step(4, 0, "block", "Sprawdź normy", 110.0, 22.0).with("2,4 KB", "0,2 KB"),
    step(5, 0, "block", "Zapisz w tabeli", 140.0, 61.0).with("0,9 KB", "0,1 KB").reads(&[("Wyniki laboratorium", "tabela, wersja 208")]),
    call(6, 5, "tables.check_access", "wyniki", 143.0, 9.0).with("0,1 KB", "0,1 KB"),
    call(7, 5, "sql.execute", "wyniki, 1 wiersz", 154.0, 44.0).with("0,9 KB", "0,1 KB"),
];

const API: [Step; 4] = [
    step(1, 0, "check", "Ochrona danych", 0.0, 63.0).with("Pacjent [IMIĘ I NAZWISKO], lat 61, przyjęty z powodu bólu w klatce piersiowej…", "Zasłonięto: imię i nazwisko, PESEL."),
    call(2, 1, "privacy.scan", "18 204 znaki", 2.0, 48.0),
    call(3, 1, "privacy.mask", "2 miejsca", 51.0, 10.0),
    model(4, 0, 80.0, 4_900.0, 610.0, ("streszczenia", "Qwen3-32B-AWQ"), 5_410, 380).with("Streść wypis w pięciu zdaniach.\n\nPacjent [IMIĘ I NAZWISKO], lat 61, przyjęty z powodu bólu w klatce piersiowej…", "Pacjent, lat 61, przyjęty z bólem w klatce piersiowej. W badaniach wykluczono zawał serca. Rozpoznano zapalenie osierdzia. Zalecono leczenie w domu i kontrolę za dwa tygodnie."),
];

const PROCESS: [Step; 8] = [
    step(1, 0, "block", "Skierowanie przyjęte", 0.0, 12.0).with("Skierowanie 2026/1184", "Badanie: TK głowy, pilne"),
    step(2, 0, "block", "Dobierz termin", 20.0, 1_400.0).with("TK głowy, pilne", "25 grudnia 2026, 20:30, Pracownia TK 1"),
    step(3, 2, "tool", "Zapytanie do tabeli", 60.0, 310.0).on("terminy").with("SELECT termin FROM terminy WHERE wolny ORDER BY termin LIMIT 1", "2026-12-25 20:30").reads(&[("Terminy pracowni", "tabela, wersja 77")]),
    call(4, 3, "sql.execute", "terminy, 1 wiersz", 72.0, 290.0),
    call(5, 2, "http.post", "ris.szpital/terminy", 380.0, 1_030.0),
    step(6, 0, "block", "Zatwierdzenie lekarza", 1_440.0, 540_000.0).on("lekarz opisujący").with("Do: lekarz opisujący", "Zatwierdził: Jan Wójcik"),
    step(7, 0, "block", "Powiadom pacjenta", 541_500.0, 420.0).on("SMS").with("SMS, wzór „Termin badania”", "Wysłano"),
    call(8, 7, "sms.send", "1 wiadomość", 541_510.0, 400.0),
];

/// An agent with two helpers that worked at the same time.
const CODE: [Step; 30] = [
    step(1, 0, "ask", "Popraw import skierowań bez numeru lekarza", 0.0, 221_000.0),
    step(2, 1, "check", "Ochrona danych", 20.0, 44.0).with("Popraw import skierowań bez numeru lekarza", CLEAN),
    step(3, 1, "block", "Programista", 100.0, 220_800.0),
    model(4, 3, 200.0, 18_400.0, 2_900.0, CODER, 6_120, 812).with("Zadanie i lista plików projektu", "Zacznę od miejsca, w którym import czyta pole „lekarz”."),
    step(5, 3, "tool", "core.fs_grep", 18_700.0, 2_900.0).on("„lekarz”, 14 trafień").with("wzór: lekarz\nfolder: src", "Trafienia: 14, pliki: 3"),
    step(6, 3, "tool", "core.fs_read", 21_700.0, 2_100.0).on("src/import.rs").with("src/import.rs", "412 linii"),
    model(7, 3, 23_900.0, 14_900.0, 3_100.0, CODER, 9_840, 640).with("Treść src/import.rs", "Rozdzielę pracę: testy i opis zmian."),
    step(8, 3, "block", "Pomocnik: testy", 39_000.0, 74_000.0).is("bad"),
    model(9, 8, 39_200.0, 14_600.0, 2_600.0, CODER, 4_410, 720).with("Napisz test importu bez numeru lekarza.", "Dodam trzy przypadki."),
    step(10, 8, "tool", "core.fs_write", 54_000.0, 1_700.0).on("tests/import_test.rs").with("tests/import_test.rs", "Zapisano 61 linii"),
    step(11, 8, "tool", "core.exec", 55_900.0, 41_000.0).is("bad").on("cargo test import").with("cargo test import", "2 passed; 1 failed"),
    call(12, 11, "sandbox.start", "projekt import", 55_950.0, 3_400.0),
    call(13, 11, "process.run", "cargo test import", 59_500.0, 37_200.0).fails("Program zakończył się kodem 101: test „brak_lekarza” nie przeszedł.").with("cargo test import", "test brak_lekarza ... FAILED"),
    model(14, 8, 97_100.0, 15_700.0, 2_700.0, CODER, 6_020, 588).with("Wynik testów: 1 nieudany", "Test pokazuje błąd w imporcie, tak jak miał."),
    step(15, 3, "block", "Pomocnik: opis zmian", 39_100.0, 46_900.0),
    model(16, 15, 39_300.0, 21_000.0, 2_800.0, CODER, 3_980, 910).with("Opisz zmianę w docs/import.md.", "Przygotowałem opis."),
    step(17, 15, "tool", "core.fs_write", 60_500.0, 1_900.0).on("docs/import.md").with("docs/import.md", "Zapisano 38 linii"),
    model(18, 15, 62_600.0, 23_200.0, 2_500.0, CODER, 4_700, 402).with("Sprawdź opis.", "Opis jest zgodny z kodem."),
    model(19, 3, 113_300.0, 21_800.0, 3_000.0, CODER, 12_300, 930).with("Wyniki pomocników", "Pole „lekarz” może być puste. Zmieniam import."),
    step(20, 3, "tool", "core.fs_edit", 135_300.0, 2_400.0).on("src/import.rs").with("src/import.rs", "Zmieniono 9 linii"),
    call(21, 20, "files.write", "src/import.rs", 135_900.0, 1_500.0),
    step(22, 3, "tool", "core.exec", 138_000.0, 61_000.0).on("cargo test").with("cargo test", "48 passed; 0 failed"),
    call(23, 22, "sandbox.start", "projekt import", 138_100.0, 3_100.0),
    call(24, 22, "process.run", "cargo test", 141_300.0, 57_500.0).with("cargo test", "48 passed; 0 failed"),
    model(25, 3, 199_300.0, 21_300.0, 2_900.0, CODER, 14_010, 760).with("Wynik testów: wszystkie przeszły", "Import przyjmuje teraz skierowania bez numeru lekarza. Testy: 48, wszystkie przeszły."),
    call(26, 2, "privacy.scan", "42 znaki", 22.0, 40.0),
    call(27, 5, "files.search", "src, 212 plików", 18_900.0, 2_500.0),
    call(28, 6, "files.read", "src/import.rs", 21_900.0, 1_700.0),
    call(29, 10, "files.write", "tests/import_test.rs", 54_300.0, 1_200.0),
    call(30, 17, "files.write", "docs/import.md", 60_800.0, 1_400.0),
];

/// Two helpers one after the other, and the second was cut in the middle.
fn night() -> Vec<Step> {
    let mut all = vec![
        step(1, 0, "block", "Agent streszczeń", 0.0, 612_000.0).is("cut"),
        step(2, 1, "tool", "Lista opisów z nocy", 80.0, 900.0).on("22:00 do 6:00").with("od 22:00 do 6:00", "Opisy: 41"),
        step(3, 1, "block", "Pomocnik: radiologia", 1_100.0, 300_000.0).with("Opisy 1 do 20", "Gotowe: 20"),
        step(4, 1, "block", "Pomocnik: neurologia", 302_000.0, 310_000.0).is("cut").with("Opisy 21 do 41", "Gotowe: 13"),
    ];
    for nth in 0..34u64 {
        let (under, at) = if nth < 20 { (3, 1_200.0 + nth as f64 * 14_900.0) } else { (4, 302_100.0 + (nth - 20) as f64 * 21_600.0) };
        let long = 9_000.0 + (nth * 7919 % 41) as f64 * 100.0;
        all.push(call(10 + nth * 2, under, "documents.read", "opis badania", at, 900.0));
        let own = model(11 + nth * 2, under, at + 950.0, long, 700.0, QWEN, 5_400 + (nth as u32 * 271) % 900, 430 + (nth as u32 * 37) % 120).with("Streść opis badania.", "Bez zmian ogniskowych. Obraz stabilny w porównaniu z poprzednim badaniem.");
        all.push(if nth == 33 { own.is("cut") } else { own });
    }
    all
}

fn first() -> Vec<Run> {
    let person = From::Person;
    vec![
        Run { id: 1, name: "Zużycie kontrastu", about: "1 pytanie", source: "chat", who: "Marek Nowak", flow: "Default Chat", state: "run", ago: 9_000, took: 9_000.0, from: person, closed: false, steps: &GOES },
        Run { id: 2, name: "Dawki w grudniu", about: "4 pytania", source: "chat", who: "Anna Kowalska", flow: "Default Chat", state: "bad", ago: 6 * MINUTE, took: 123_200.0, from: person, closed: false, steps: &TALK },
        Run { id: 3, name: "Skierowania z folderu na XML", about: "4 z 5 kroków", source: "dashboard", who: "Tomasz Lis", flow: "Skierowania z folderu na XML", state: "bad", ago: 14 * MINUTE, took: 2_972.0, from: person, closed: false, steps: &FLOW },
        Run { id: 4, name: "Wyniki z laboratorium", about: "topik lab.wyniki", source: "bus", who: "Konto laboratorium", flow: "Wyniki z laboratorium", state: "ok", ago: 17 * MINUTE, took: 201.0, from: From::Bus { topic: "lab.wyniki", part: 3, number: 18_442 }, closed: true, steps: &BUS },
        Run { id: 10, name: "Import skierowań", about: "agent z 2 pomocnikami", source: "code_studio", who: "Paweł Sroka", flow: "Programista", state: "ok", ago: 24 * MINUTE, took: 221_000.0, from: person, closed: false, steps: &CODE },
        Run { id: 5, name: "Skierowanie 2026/1184", about: "proces Rejestracja badania", source: "process", who: "Ewa Lis", flow: "Rejestracja badania", state: "ok", ago: 36 * MINUTE, took: 541_920.0, from: person, closed: false, steps: &PROCESS },
        Run { id: 6, name: "Streszczenie wypisu", about: "model streszczenia", source: "api", who: "Stary system RIS", flow: "", state: "ok", ago: 41 * MINUTE, took: 4_980.0, from: From::Key(""), closed: false, steps: &API },
        Run { id: 7, name: "Streszczenie wypisu", about: "model streszczenia", source: "api", who: "System kadrowy", flow: "", state: "ok", ago: 58 * MINUTE, took: 4_980.0, from: From::Key("Tomasz Lis"), closed: false, steps: &API },
        Run { id: 8, name: "Nocne streszczenia opisów", about: "agent, 41 opisów", source: "scheduler", who: "Scheduler", flow: "Nocne streszczenia", state: "cut", ago: 15 * HOUR, took: 612_000.0, from: person, closed: false, steps: night().leak() },
        Run { id: 9, name: "Odprawa radiologii", about: "bot spotkań, 38 minut", source: "meeting", who: "Tomasz Zieliński", flow: "Streszczenie spotkania", state: "ok", ago: 11 * HOUR, took: 4_980.0, from: person, closed: false, steps: &API },
    ]
}

/// The same steps on another day: faster or slower, and with or without a fault.
fn like(run: &Run, pace: f64, state: &'static str, asks: usize) -> (Vec<Step>, f64) {
    let kept: Vec<u64> = run.steps.iter().filter(|step| step.under == 0).take(asks).map(|step| step.id).collect();
    let mut steps: Vec<Step> = Vec::new();
    for step in run.steps {
        if !kept.contains(&step.id) && !steps.iter().any(|own| own.id == step.under) {
            continue;
        }
        let mut own = *step;
        (own.at, own.took) = (own.at * pace, own.took * pace);
        if own.state != "off" && own.state != "skip" {
            (own.state, own.fault) = ("ok", "");
        }
        steps.push(own);
    }
    if state != "ok" {
        let last = steps.iter().rposition(|step| step.model.is_some()).unwrap_or(steps.len() - 1);
        steps[last].state = state;
        if state == "bad" {
            steps[last].fault = "Model nie odpowiedział w ciągu 30 s.";
        }
        let mut up = steps[last].under;
        while let Some(own) = steps.iter_mut().find(|step| step.id == up) {
            (own.state, up) = (state, own.under);
        }
    }
    let end = steps.iter().map(|step| step.at + step.took).fold(1.0, f64::max);
    (steps, end)
}

/// Everything of the last days: the runs above and older ones like them.
pub fn everything(now: i64) -> Vec<(u64, Run, i64)> {
    let names = ["Kolejka do opisu", "Plan dyżurów", "Powtórzone badania", "Raport dla radiologii", "Braki w skierowaniach", "Porównanie oddziałów", "Normy dawek"];
    let people = ["Anna Kowalska", "Marek Nowak", "Ewa Lis", "Paweł Sroka", "Tomasz Zieliński", "Olga Mazur"];
    let first = first();
    let mut all: Vec<(u64, Run, i64)> = first.iter().map(|run| (run.id, *run, now - run.ago)).collect();
    let mut when = now - 66 * MINUTE;
    for nth in 0..240usize {
        let mut run = first[[1, 3, 5, 1, 6, 1, 2, 7, 1, 4][(nth * 7 + nth / 9) % 10]];
        let dice = (nth * 7919 + 13) % 100;
        run.state = if dice < 7 { "bad" } else if dice < 12 { "off" } else { "ok" };
        let asks = if run.source == "chat" { nth % 3 + 1 } else { usize::MAX };
        if run.source == "chat" {
            (run.name, run.about) = (names[(nth * 5 + nth / 7) % names.len()], ["1 pytanie", "2 pytania", "3 pytania"][nth % 3]);
            run.who = people[(nth * 3 + nth / 5) % people.len()];
        }
        let (steps, took) = like(&run, 0.4 + dice as f64 / 90.0, run.state, asks);
        (run.steps, run.took, run.id) = (steps.leak(), took, 100 + nth as u64);
        when -= (4 + (dice as i64 * 13) % 47) * MINUTE;
        all.push((run.id, run, when));
    }
    all.sort_by_key(|(_, _, when)| -when);
    all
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
