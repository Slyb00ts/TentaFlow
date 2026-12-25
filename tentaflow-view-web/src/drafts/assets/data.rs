// =============================================================================
// File: tentaflow-view-web/src/drafts/assets/data.rs
// Purpose: The data the organisation has, made up: where it is kept, what is in
//          it, and what the program and people said about every version of it.
// =============================================================================

use tentaflow_view::data::Tone;
use tentaflow_view::Str;

const HOUR: i64 = 60;
const DAY: i64 = 24 * HOUR;

/// What the program or a person said about a version: its id, its word, its
/// colour, and whether personal data is there when that is known.
pub const STATES: [(&str, &str, Tone, Option<bool>); 9] = [
    ("detected", "wykryto", Tone::Info, Some(true)),
    ("confirmed", "potwierdzone", Tone::Info, Some(true)),
    ("not_detected", "nie wykryto", Tone::Good, Some(false)),
    ("excluded", "wykluczone", Tone::Good, Some(false)),
    ("uncertain", "do sprawdzenia", Tone::Warn, None),
    ("partial", "odczyt częściowy", Tone::Warn, None),
    ("unreadable", "nie odczytano", Tone::Warn, None),
    ("failed", "błąd odczytu", Tone::Bad, None),
    ("pending", "czeka na odczyt", Tone::Plain, None),
];

pub fn state_of(id: &str) -> (&'static str, Tone, Option<bool>) {
    STATES.iter().find(|own| own.0 == id).map_or(("bez oceny", Tone::Plain, None), |own| (own.1, own.2, own.3))
}

/// What a row is: its id, its name and its picture. The first ones are places.
pub const KINDS: [(&str, &str, &str); 25] = [
    ("projects", "Projekty", "briefcase"),
    ("storage", "Magazyn danych", "database"),
    ("studio", "ML Studio", "flask"),
    ("talks", "Chat i API", "chat"),
    ("bus", "TentaBus", "bus"),
    ("outside", "Usługi z zewnątrz", "globe"),
    ("project", "Projekt", "briefcase"),
    ("bucket", "Bucket", "database"),
    ("folder", "Folder", "folder"),
    ("learning", "Projekt ML Studio", "flask"),
    ("topic", "Topik", "bus"),
    ("project_file", "Plik projektu", "file-text"),
    ("project_attachment", "Załącznik", "paperclip"),
    ("project_url", "Strona internetowa", "globe"),
    ("s3_object", "Plik w Magazynie danych", "file"),
    ("ml_dataset", "Zbiór do nauki", "table"),
    ("speech_sample", "Nagranie mowy", "mic"),
    ("chat_file", "Plik z rozmowy", "paperclip"),
    ("direct_text", "Teksty podane modelowi", "list"),
    ("direct_answer", "Wyniki narzędzi podane modelowi", "terminal"),
    ("direct_image", "Obrazy podane modelowi", "image"),
    ("direct_audio", "Nagrania podane modelowi", "mic"),
    ("direct_page", "Strony dokumentów podane modelowi", "file"),
    ("bus_records", "Wiadomości z TentaBus", "bus"),
    ("external_service_input", "Treść wysłana do usługi", "globe"),
];

/// How many of the kinds are places and not data.
pub const PLACES: usize = 11;

pub fn kind_of(id: &str) -> (&'static str, &'static str) {
    KINDS.iter().find(|own| own.0 == id).map_or(("", "file"), |own| (own.1, own.2))
}

pub const PROGRAM: &str = "Program";

/// One thing said about one version.
#[derive(Clone, Debug)]
pub struct Said {
    pub state: &'static str,
    pub found: Vec<&'static str>,
    /// The id of a reason of the program, or the words of a person.
    pub reason: Str,
    pub who: &'static str,
    /// Minutes ago.
    pub ago: i64,
}

pub struct Version {
    pub ago: i64,
    /// What it holds, when the name does not say it.
    pub holds: &'static str,
    /// The one that counts is the first.
    pub said: Vec<Said>,
}

pub struct Place {
    pub id: u64,
    pub under: u64,
    pub kind: &'static str,
    pub name: &'static str,
    pub owner: &'static str,
}

pub struct File {
    pub id: u64,
    pub place: u64,
    pub kind: &'static str,
    pub name: Str,
    pub owner: &'static str,
    /// The newest is the first.
    pub versions: Vec<Version>,
    /// This person may not open it where it is kept.
    pub closed: bool,
    pub gone: Option<i64>,
}

/// Who used it: the picture, what it was, and who and when.
pub type Use = (&'static str, &'static str, &'static str);

impl File {
    pub fn now(&self) -> Option<&Said> {
        self.versions.first()?.said.first()
    }

    pub fn state(&self) -> &'static str {
        self.now().map_or("pending", |said| said.state)
    }

    /// A person has to look at it; what waits for the program does not count.
    pub fn asks(&self) -> bool {
        let Some(said) = self.now() else { return false };
        self.gone.is_none() && (matches!(said.state, "uncertain" | "partial" | "unreadable" | "failed") || (said.state == "detected" && &*said.reason != "full_text"))
    }

    /// What was found in the present version, unless a person ruled it out.
    pub fn found(&self) -> Vec<&'static str> {
        let Some(now) = self.now().filter(|said| said.state != "excluded") else { return Vec::new() };
        self.versions[0].said.iter().find(|said| !said.found.is_empty()).unwrap_or(now).found.clone()
    }

    pub fn personal(&self) -> bool {
        state_of(self.state()).2 == Some(true)
    }

    pub fn uses(&self) -> &'static [Use] {
        match self.id {
            101 => &[("rules", "Umowy i zamówienia", "Czynność w rejestrze"), ("brain", "Odpowiedź na pytanie", "Marek Nowak, dziś 13:40"), ("brain", "Streszczenie dokumentu", "Anna Kowalska, wczoraj 09:12")],
            103 => &[("rules", "Umowy i zamówienia", "Czynność w rejestrze")],
            2000 => &[("alert", "Wyniki wysłane pod zły adres", "Naruszenie, zgłoszone"), ("rules", "Opisywanie badań obrazowych", "Czynność w rejestrze"), ("brain", "Opis badania", "Ewa Lis, dziś 08:55")],
            301 => &[("brain", "Trening: przydział do kolejki", "Tomasz Zieliński, 21 grudnia"), ("rules", "Triaż na oddziale ratunkowym", "Czynność w rejestrze")],
            _ if self.kind.starts_with("direct_") || self.kind == "chat_file" => &[("brain", "Odpowiedź na pytanie", "Marek Nowak, dziś 12:58")],
            _ => &[],
        }
    }
}

const fn place(id: u64, under: u64, kind: &'static str, name: &'static str, owner: &'static str) -> Place {
    Place { id, under, kind, name, owner }
}

pub const PLACES_ALL: [Place; 20] = [
    place(1, 0, "projects", "Projekty", ""),
    place(11, 1, "project", "Umowy z dostawcami", "Marek Nowak"),
    place(12, 1, "project", "Dyżury 2027", "Ewa Lis"),
    place(13, 1, "project", "Badanie kliniczne ABM-12", "Olga Mazur"),
    place(2, 0, "storage", "Magazyn danych", ""),
    place(21, 2, "bucket", "radiologia", "Tomasz Zieliński"),
    place(22, 21, "folder", "opisy", ""),
    place(23, 21, "folder", "zdjęcia", ""),
    place(24, 2, "bucket", "szablony", "Anna Kowalska"),
    place(3, 0, "studio", "ML Studio", ""),
    place(31, 3, "learning", "Triaż SOR", "Tomasz Zieliński"),
    place(32, 3, "learning", "Dyktowanie radiologii", "Olga Mazur"),
    place(4, 0, "talks", "Chat i API", ""),
    place(41, 4, "talks", "Pliki z rozmów", ""),
    place(42, 4, "talks", "Podane modelowi bez pliku", ""),
    place(5, 0, "bus", "TentaBus", ""),
    place(51, 5, "topic", "przyjecia.hl7", "Ewa Lis"),
    place(52, 5, "topic", "wyniki.laboratorium", "Ewa Lis"),
    place(6, 0, "outside", "Usługi z zewnątrz", ""),
    place(61, 6, "outside", "Laboratorium Alfa", ""),
];

fn said(state: &'static str, ago: i64, reason: &str, found: &[&'static str]) -> Said {
    Said { state, found: found.to_vec(), reason: reason.into(), who: PROGRAM, ago }
}

fn by(who: &'static str, state: &'static str, ago: i64, reason: &str, found: &[&'static str]) -> Said {
    Said { who, ..said(state, ago, reason, found) }
}

fn version(ago: i64, all: Vec<Said>) -> Version {
    Version { ago, holds: "", said: all }
}

fn file(id: u64, place: u64, kind: &'static str, name: &str, versions: Vec<Version>) -> File {
    File { id, place, kind, name: name.into(), owner: "", versions, closed: false, gone: None }
}

impl File {
    fn of(mut self, owner: &'static str) -> File {
        self.owner = owner;
        self
    }

    fn holds(mut self, holds: &'static str) -> File {
        self.versions[0].holds = holds;
        self
    }

    fn closed(mut self) -> File {
        self.closed = true;
        self
    }

    fn gone(mut self, ago: i64) -> File {
        self.gone = Some(ago);
        self
    }
}

const NAME: &str = "Imię i nazwisko";
const ADDRESS: &str = "Adres pocztowy";
const PHONE: &str = "Telefon";
const MAIL: &str = "Adres e-mail";
const HEALTH: &str = "Informacje o zdrowiu";
const NUMBER: &str = "Identyfikator osoby";
const BORN: &str = "Data urodzenia";
const ACCOUNT: &str = "Numer konta bankowego";
const ROLE: &str = "Stanowisko lub tytuł";

pub fn everything() -> Vec<File> {
    let once = |state, ago, reason: &str, found: &[&'static str]| vec![version(ago + 3, vec![said(state, ago, reason, found)])];
    let mut all = vec![
        file(
            101,
            11,
            "project_file",
            "Umowa serwisowa 2026.docx",
            vec![
                version(2 * DAY, vec![said("detected", 2 * DAY - 4, "full_text", &[NAME, ADDRESS, PHONE, ACCOUNT])]),
                version(19 * DAY, vec![by("Anna Kowalska", "confirmed", 18 * DAY, "Umowa z osobami do kontaktu po obu stronach.", &[]), said("detected", 19 * DAY - 6, "full_text", &[NAME, PHONE])]),
                version(41 * DAY, vec![]),
            ],
        )
        .of("Marek Nowak"),
        file(102, 11, "project_file", "Cennik usług.xlsx", once("not_detected", 5 * DAY, "full_text", &[])).of("Marek Nowak"),
        file(103, 11, "project_attachment", "Aneks nr 3 (skan).pdf", once("detected", 3 * HOUR, "ocr_verification", &[NAME, ADDRESS])).of("Marek Nowak"),
        file(104, 11, "project_file", "Protokół odbioru.pdf", vec![version(9 * DAY, vec![by("Anna Kowalska", "confirmed", 8 * DAY, "Podpisy i numery telefonów osób odbierających sprzęt.", &[]), said("uncertain", 9 * DAY - 5, "uncertain_identity_field", &[ROLE])])]).of("Ewa Lis"),
        file(105, 11, "project_url", "Regulamin dostaw, strona dostawcy", once("not_detected", 12 * DAY, "full_text", &[])).of("Marek Nowak"),
        file(106, 11, "project_file", "Lista kontaktów 2024.xlsx", once("detected", 60 * DAY, "full_text", &[NAME, PHONE, MAIL])).of("Marek Nowak").gone(6 * DAY),
        file(111, 12, "project_file", "Grafik dyżurów, styczeń.xlsx", once("detected", 26 * HOUR, "full_text", &[NAME, PHONE])).of("Ewa Lis"),
        file(112, 12, "project_file", "Zasady zamian dyżurów.docx", once("not_detected", 3 * DAY, "full_text", &[])).of("Ewa Lis"),
        file(113, 12, "project_file", "Grafik dyżurów, luty.xlsx", vec![version(4, vec![])]).of("Ewa Lis"),
        file(121, 13, "project_file", "Protokół badania ABM-12.pdf", once("not_detected", 30 * DAY, "full_text", &[])).of("Olga Mazur"),
        file(122, 13, "project_file", "Karta obserwacji, uczestnik 07.pdf", once("detected", 7 * DAY, "full_text", &[HEALTH, BORN, NUMBER])).of("Olga Mazur").closed(),
        file(123, 13, "project_attachment", "Zgody uczestników (skany).pdf", once("partial", 7 * DAY, "pdf_incomplete", &[NAME])).of("Olga Mazur").closed(),
        file(221, 23, "s3_object", "rtg-klatka-8812.dcm", once("unreadable", 5 * HOUR, "unsupported_format", &[])),
        file(222, 23, "s3_object", "tk-glowa-0412.zip", once("unreadable", 2 * DAY, "unsupported_format", &[])),
        file(223, 21, "s3_object", "kolejka-badan.csv", vec![version(50, vec![said("detected", 44, "full_text", &[NAME, NUMBER, BORN])]), version(25 * HOUR, vec![said("detected", 25 * HOUR - 4, "full_text", &[NAME, NUMBER, BORN])]), version(49 * HOUR, vec![said("detected", 49 * HOUR - 6, "full_text", &[NAME, NUMBER, BORN])])]),
        file(241, 24, "s3_object", "Zgoda na zabieg, wzór.docx", vec![version(33 * DAY, vec![by("Anna Kowalska", "excluded", 32 * DAY, "To wzór do wypełnienia. Nazwisko w nagłówku jest zmyślone.", &[NAME]), said("detected", 33 * DAY - 5, "full_text", &[NAME])])]),
        file(242, 24, "s3_object", "Karta informacyjna, wzór.docx", once("not_detected", 33 * DAY, "full_text", &[])),
        file(243, 24, "s3_object", "Papier firmowy.docx", once("failed", 20 * HOUR, "detector_unavailable", &[])),
        file(301, 31, "ml_dataset", "Zgłoszenia SOR 2025", once("detected", 6 * DAY, "full_text", &[NAME, NUMBER, HEALTH, PHONE])).of("Tomasz Zieliński"),
        file(302, 31, "ml_dataset", "Zgłoszenia SOR 2025, kopia bez danych osobowych", once("not_detected", 5 * DAY, "full_text", &[])).of("Tomasz Zieliński"),
        file(401, 41, "chat_file", "Plik CSV z rozmowy", once("detected", 64, "full_text", &[NAME, MAIL])).holds("48,6 kB"),
        file(402, 41, "chat_file", "Plik TXT z rozmowy", once("not_detected", 28 * HOUR, "full_text", &[])).holds("6,1 kB"),
        file(411, 42, "direct_text", "Teksty podane przez API", once("detected", 35, "full_text", &[NAME, HEALTH])).holds("12 tekstów"),
        file(412, 42, "direct_answer", "Wyniki narzędzi z rozmów", once("detected", 18, "full_text", &[NAME, PHONE])).holds("3 wyniki"),
        file(413, 42, "direct_audio", "Nagrania podane w rozmowach", once("unreadable", 95, "material_binary", &[])).holds("1 nagranie"),
        file(501, 51, "bus_records", "Wiadomości odczytane przez „Nowe przyjęcia”", once("detected", 6, "full_text", &[NAME, NUMBER, BORN, ADDRESS])).holds("partycja 0, od 18 204 do 18 260"),
        file(502, 52, "bus_records", "Wiadomości odczytane przez „Wyniki pilne”", once("detected", 11, "full_text", &[NUMBER, HEALTH])).holds("partycja 2, od 7 411 do 7 415"),
        file(601, 61, "external_service_input", "Zlecenia badań", once("not_detected", 3 * HOUR, "full_text", &[])).holds("1 zlecenie"),
    ];
    // The reports of one month: a place with many files looks as it does in a hospital.
    for at in 0..34u64 {
        let ago = 25 + at as i64 * 173;
        let own = if at == 9 { once("not_detected", ago, "full_text", &[]) } else { once("detected", ago, "full_text", &[NAME, NUMBER, HEALTH]) };
        all.push(file(2000 + at, 22, "s3_object", &format!("opis-tk-2026-{:04}.txt", 1438 - at), own));
    }
    for (at, (person, long)) in [("Olga Mazur", "0:42"), ("Olga Mazur", "1:15"), ("Tomasz Zieliński", "0:28")].into_iter().enumerate() {
        let name = format!("Opis badania, {person}, {long}");
        let own = if at == 2 { vec![version(8 * DAY, vec![by("Olga Mazur", "confirmed", 7 * DAY, "Głos lekarza i nazwisko pacjenta.", &[]), said("uncertain", 8 * DAY, "voice_recording", &[])])] } else { once("uncertain", 2 * DAY + at as i64 * 40, "voice_recording", &[]) };
        all.push(file(321 + at as u64, 32, "speech_sample", &name, own).of("Olga Mazur"));
    }
    all
}

/// Why it was judged so: a few words, and what a person can do about it.
pub fn reason(id: &str) -> Option<(&'static str, &'static str)> {
    Some(match id {
        "full_text" => ("Odczytano cały tekst.", ""),
        "ocr_verification" => ("Tekst odczytano ze zdjęcia", "Program mógł źle rozpoznać litery. Otwórz plik i porównaj."),
        "pdf_incomplete" => ("Odczytano tylko część stron", "Na pozostałych też mogą być dane osobowe."),
        "unsupported_format" => ("Program nie czyta takich plików", "Otwórz plik i zapisz, co w nim jest."),
        "uncertain_identity_field" => ("Program nie jest pewien", "Znalazł pole, które może wskazywać osobę."),
        "voice_recording" => ("Nagranie musi ocenić człowiek", "Głos może wskazać osobę. Odsłuchaj i zapisz ocenę."),
        "material_binary" => ("Program nie czyta obrazów ani nagrań", "Zapisz ocenę, jeśli wiesz, co w nich było."),
        "detector_unavailable" => ("Nie było czym sprawdzić", "Wykrywanie danych osobowych na tym serwerze nie działało."),
        _ => return None,
    })
}
