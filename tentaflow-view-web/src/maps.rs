// =============================================================================
// File: tentaflow-view-web/src/maps.rs
// Purpose: The page of the catalogue with the map of relations and the chart of
//          an organisation, both with a hospital nobody works in.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::Value;
use tentaflow_view::node::{boxed, Kind};
use tentaflow_view::org::{Org, OrgMsg, Post};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::relations::{Relations, RelationsMsg, Sort, Thing, Tie};
use tentaflow_view::{Cx, Locale, Nested, Node, Place, Say, Tone};

/// Name, kind, sentence.
const THINGS: [(&str, &str, &str); 46] = [
    ("Wdrożenie oceny biopsji", "note", "Ustalenia ze spotkania 18 grudnia: kto przygotowuje opisy, kiedy próba na dyżurze."),
    ("Spotkanie z pracownią", "note", "Pracownia chce widzieć wynik obok preparatu, nie w osobnym oknie."),
    ("Kopie i odtwarzanie", "note", "Próba odtworzenia trwała 41 minut, plan zakłada 60."),
    ("Dyżury w święta", "note", "Rozpiska na 24-26 grudnia razem z numerami."),
    ("Rozmowa o danych osobowych", "note", "Co wolno wysłać na zewnątrz, a co zostaje w szpitalu."),
    ("Lista braków w sprzęcie", "note", "Dwa monitory w opisowni i czytnik kodów na bloku."),
    ("Szkolenie z dyktowania", "note", "Pytania, które padły, i odpowiedzi."),
    ("Uwagi do formularza zgody", "note", "Zdanie o wycofaniu zgody jest niejasne."),
    ("Wyniki próby na 200 opisach", "note", "Zgodność z lekarzem 94%, reszta do obejrzenia razem."),
    ("Plan na styczeń", "note", "Trzy rzeczy, nie dziesięć."),
    ("Anna Kowalska", "person", "Kieruje Zakładem Patomorfologii."),
    ("Marek Zieliński", "person", "Radiolog, prowadzi próbę na dyżurach."),
    ("Ewa Wójcik", "person", "Ochrona danych."),
    ("Tomasz Lis", "person", "Sieć i serwery."),
    ("Katarzyna Mazur", "person", "Pielęgniarka oddziałowa, SOR."),
    ("Piotr Nowicki", "person", "Zakupy."),
    ("Julia Sowa", "person", "Rezydentka, opisuje preparaty."),
    ("Adam Górski", "person", "Dyrektor do spraw medycznych."),
    ("Zofia Baran", "person", "Rejestracja."),
    ("Ocena biopsji", "project", "Model zaznacza miejsca, na które warto spojrzeć."),
    ("Dyktowanie opisów", "project", "Opis mówiony zamiast pisanego."),
    ("Nowa serwerownia", "project", "Przeprowadzka w lutym."),
    ("Zgody pacjentów", "project", "Jedno miejsce na wszystkie zgody."),
    ("Kopie zapasowe", "project", "Codziennie, w dwóch miejscach."),
    ("Kolejka na SOR", "project", "Pacjent widzi, ile jeszcze czeka."),
    ("Pracownia preparatów", "place", "Budynek B, parter."),
    ("Opisownia", "place", "Budynek A, pierwsze piętro."),
    ("SOR", "place", "Wejście od ulicy Szpitalnej."),
    ("Serwerownia", "place", "Piwnica budynku C."),
    ("Rejestracja główna", "place", "Hol budynku A."),
    ("Blok operacyjny", "place", "Budynek B, drugie piętro."),
    ("Skaner preparatów", "thing", "Do 400 szkiełek dziennie."),
    ("Serwer z kartami", "thing", "Dwie karty, jedna wolna."),
    ("Mikrofony", "thing", "Dwanaście, trzy w zapasie."),
    ("Archiwum obrazów", "thing", "Osiem lat badań."),
    ("Czytnik kodów", "thing", "Czeka na wymianę."),
    ("Biblioteka taśmowa", "thing", "Drugie miejsce na kopie."),
    ("Regulamin przetwarzania", "note", "Wersja z listopada, z poprawkami."),
    ("Umowa na serwis skanera", "note", "Kończy się w marcu."),
    ("Pytania do dostawcy", "note", "Czas naprawy i części na miejscu."),
    ("Rozmowa z rejestracją", "note", "Najczęściej pytają o godziny i dokumenty."),
    ("Zespół do spraw próby", "note", "Kto z kim i w które dni."),
    ("Błędy w opisach", "note", "Siedem powtarza się co tydzień."),
    ("Przeprowadzka krok po kroku", "note", "Kolejność wyłączania."),
    ("Zmiany w grafiku", "note", "Zamiana 28 grudnia."),
    ("Marcin Wrona", "person", "Technik w pracowni preparatów."),
];

/// Two numbers of things, what ties them, and how: `!` leads one way, `?` nobody said so.
const TIES: [(usize, usize, &str); 84] = [
    (0, 19, "dotyczy"),
    (0, 10, "wspomina"),
    (0, 11, "wspomina"),
    (0, 25, "wspomina"),
    (0, 8, "?"),
    (0, 1, "?"),
    (1, 25, "dotyczy"),
    (1, 45, "wspomina"),
    (1, 31, "wspomina"),
    (1, 10, "wspomina"),
    (2, 23, "dotyczy"),
    (2, 13, "wspomina"),
    (2, 36, "wspomina"),
    (2, 28, "wspomina"),
    (3, 11, "wspomina"),
    (3, 14, "wspomina"),
    (3, 27, "dotyczy"),
    (3, 44, "?"),
    (4, 12, "wspomina"),
    (4, 22, "dotyczy"),
    (4, 37, "?"),
    (4, 19, "wspomina"),
    (5, 15, "wspomina"),
    (5, 26, "dotyczy"),
    (5, 35, "wspomina"),
    (5, 30, "wspomina"),
    (6, 20, "dotyczy"),
    (6, 33, "wspomina"),
    (6, 16, "wspomina"),
    (6, 42, "?"),
    (7, 22, "dotyczy"),
    (7, 12, "wspomina"),
    (7, 18, "wspomina"),
    (8, 19, "dotyczy"),
    (8, 16, "wspomina"),
    (8, 10, "wspomina"),
    (8, 42, "?"),
    (9, 17, "wspomina"),
    (9, 19, "dotyczy"),
    (9, 21, "dotyczy"),
    (9, 24, "dotyczy"),
    (10, 19, "!prowadzi"),
    (10, 25, "!kieruje"),
    (11, 20, "!prowadzi"),
    (11, 26, "pracuje w"),
    (12, 22, "!prowadzi"),
    (13, 21, "!prowadzi"),
    (13, 23, "!prowadzi"),
    (13, 28, "pracuje w"),
    (14, 27, "pracuje w"),
    (14, 24, "!prowadzi"),
    (15, 31, "!kupuje"),
    (16, 25, "pracuje w"),
    (17, 10, "przełożony"),
    (17, 11, "przełożony"),
    (17, 14, "przełożony"),
    (18, 29, "pracuje w"),
    (19, 31, "używa"),
    (19, 32, "używa"),
    (19, 34, "używa"),
    (20, 33, "używa"),
    (20, 32, "używa"),
    (21, 28, "dotyczy"),
    (21, 32, "używa"),
    (23, 36, "używa"),
    (23, 34, "dotyczy"),
    (24, 29, "dotyczy"),
    (24, 27, "dotyczy"),
    (31, 25, "stoi w"),
    (32, 28, "stoi w"),
    (35, 29, "stoi w"),
    (37, 12, "wspomina"),
    (38, 31, "dotyczy"),
    (38, 15, "wspomina"),
    (38, 39, "?"),
    (39, 15, "wspomina"),
    (40, 18, "wspomina"),
    (40, 29, "dotyczy"),
    (41, 19, "dotyczy"),
    (41, 11, "wspomina"),
    (42, 20, "dotyczy"),
    (43, 21, "dotyczy"),
    (43, 13, "wspomina"),
    (45, 31, "obsługuje"),
];

fn sorts() -> Vec<Sort> {
    [("note", "Notatki", "Notatka", "file-text"), ("person", "Osoby", "Osoba", "person"), ("project", "Projekty", "Projekt", "flag"), ("place", "Miejsca", "Miejsce", "building"), ("thing", "Sprzęt", "Sprzęt", "host")].map(|(id, name, one, glyph)| Sort::new(id, name, one, glyph)).into()
}

fn notes() -> (Vec<Thing>, Vec<Tie>) {
    let id = |nth: usize| format!("r{nth}");
    let things = THINGS.iter().enumerate().map(|(nth, (name, sort, about))| Thing::new(id(nth), *name, *sort).about(*about)).collect();
    let ties = TIES
        .iter()
        .enumerate()
        .map(|(nth, (from, to, says))| {
            let tie = Tie::new(id(*from), id(*to), says.trim_start_matches(['!', '?'])).weight((nth * 37 % 10) as f64 / 10.0);
            if says.starts_with('!') {
                tie.leads()
            } else if says.starts_with('?') {
                tie.guessed()
            } else {
                tie
            }
        })
        .collect();
    (things, ties)
}

/// Many of them, in groups: each new one is tied with one or two that are there.
fn many(count: usize) -> (Vec<Thing>, Vec<Tie>) {
    let mut turn = 7u32;
    let mut any = |most: usize| {
        turn = turn.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (turn >> 8) as usize % most.max(1)
    };
    let kinds = ["note", "note", "note", "person", "project", "place", "thing"];
    let things: Vec<Thing> = (0..count).map(|nth| Thing::new(format!("m{nth}"), format!("{} {}", ["Badanie", "Opis", "Zlecenie", "Osoba", "Projekt", "Oddział", "Urządzenie"][nth % 7], nth + 1), kinds[nth % 7])).collect();
    let mut ties = Vec::new();
    for nth in 1..count {
        let group = nth % 9;
        let to = if nth < 9 { 0 } else { any(nth / 9 + 1) * 9 + group };
        ties.push(Tie::new(format!("m{nth}"), format!("m{}", to.min(nth - 1)), "").weight(0.2));
        if any(5) == 0 {
            ties.push(Tie::new(format!("m{nth}"), format!("m{}", any(nth)), "").guessed());
        }
    }
    (things, ties)
}

/// Id, whom it answers to, name, what it does, unit. No name: nobody is there yet.
const POSTS: [(&str, &str, &str, &str, &str); 47] = [
    ("dyr", "", "Halina Wrzos", "Dyrektor szpitala", "Dyrekcja"),
    ("sek", "dyr", "Renata Pióro", "Sekretariat dyrekcji", "Dyrekcja"),
    ("iod", "dyr", "Ewa Wójcik", "Inspektor ochrony danych", "Dyrekcja"),
    ("med", "dyr", "Adam Górski", "Zastępca dyrektora do spraw medycznych", "Pion medyczny"),
    ("pie", "dyr", "Bożena Klon", "Naczelna pielęgniarka", "Pielęgniarstwo"),
    ("adm", "dyr", "Paweł Jawor", "Zastępca dyrektora do spraw administracji", "Administracja"),
    ("pat", "med", "Anna Kowalska", "Kierownik Zakładu Patomorfologii", "Pion medyczny"),
    ("pat1", "pat", "Julia Sowa", "Rezydentka", "Pion medyczny"),
    ("pat2", "pat", "Marcin Wrona", "Technik", "Pion medyczny"),
    ("pat3", "pat", "Olga Bielik", "Patomorfolog", "Pion medyczny"),
    ("pat4", "pat", "", "Patomorfolog", "Pion medyczny"),
    ("rad", "med", "Marek Zieliński", "Kierownik Zakładu Radiologii", "Pion medyczny"),
    ("rad1", "rad", "Iwona Dudek", "Radiolog", "Pion medyczny"),
    ("rad2", "rad", "Szymon Kos", "Radiolog", "Pion medyczny"),
    ("rad3", "rad", "Lena Czapla", "Technik elektroradiologii", "Pion medyczny"),
    ("rad4", "rad", "Igor Szpak", "Technik elektroradiologii", "Pion medyczny"),
    ("rad5", "rad", "Maja Gil", "Rejestracja badań", "Pion medyczny"),
    ("sor", "med", "Jan Dzięcioł", "Lekarz kierujący oddziałem ratunkowym", "Pion medyczny"),
    ("sor1", "sor", "Nina Zięba", "Lekarz dyżurny", "Pion medyczny"),
    ("sor2", "sor", "Kamil Sójka", "Lekarz dyżurny", "Pion medyczny"),
    ("sor3", "sor", "", "Lekarz dyżurny", "Pion medyczny"),
    ("sor4", "sor", "Filip Rudzik", "Ratownik medyczny", "Pion medyczny"),
    ("sor5", "sor", "Ada Kania", "Ratowniczka medyczna", "Pion medyczny"),
    ("chi", "med", "Dorota Jarząb", "Ordynator chirurgii", "Pion medyczny"),
    ("chi1", "chi", "Wiktor Buk", "Chirurg", "Pion medyczny"),
    ("chi2", "chi", "Eliza Lipa", "Chirurżka", "Pion medyczny"),
    ("pie1", "pie", "Katarzyna Mazur", "Pielęgniarka oddziałowa, SOR", "Pielęgniarstwo"),
    ("pie2", "pie", "Teresa Głóg", "Pielęgniarka oddziałowa, chirurgia", "Pielęgniarstwo"),
    ("pie3", "pie", "", "Pielęgniarka oddziałowa, interna", "Pielęgniarstwo"),
    ("pie11", "pie1", "Zespół ratunkowy", "Pielęgniarki i pielęgniarze", "Pielęgniarstwo"),
    ("pie21", "pie2", "Zespół chirurgii", "Pielęgniarki i pielęgniarze", "Pielęgniarstwo"),
    ("inf", "adm", "Tomasz Lis", "Kierownik działu informatyki", "Informatyka"),
    ("inf1", "inf", "Hubert Sęk", "Administrator sieci", "Informatyka"),
    ("inf2", "inf", "Gabriela Wierzba", "Administratorka systemów", "Informatyka"),
    ("inf3", "inf", "Oskar Topola", "Pomoc użytkownikom", "Informatyka"),
    ("inf4", "inf", "", "Bezpieczeństwo informacji", "Informatyka"),
    ("zak", "adm", "Piotr Nowicki", "Kierownik zakupów", "Administracja"),
    ("zak1", "zak", "Monika Cis", "Specjalistka do spraw przetargów", "Administracja"),
    ("zak2", "zak", "Leon Świerk", "Magazyn", "Administracja"),
    ("rej", "adm", "Zofia Baran", "Kierownik rejestracji", "Administracja"),
    ("rej1", "rej", "Rejestracja główna", "Budynek A", "Administracja"),
    ("rej2", "rej", "Rejestracja poradni", "Budynek B", "Administracja"),
    ("kad", "adm", "Irena Modrzew", "Kadry i płace", "Administracja"),
    ("kad1", "kad", "Alicja Brzoza", "Specjalistka do spraw kadr", "Administracja"),
    ("tec", "adm", "Robert Dąb", "Kierownik działu technicznego", "Administracja"),
    ("tec1", "tec", "Bruno Grab", "Elektryk", "Administracja"),
    ("tec2", "tec", "Cezary Olcha", "Aparatura medyczna", "Administracja"),
];

fn posts() -> Vec<Post> {
    POSTS
        .iter()
        .map(|(id, under, name, role, unit)| {
            let post = Post::new(*id, (!under.is_empty()).then_some(*under), *name, *role, *unit);
            match *id {
                "sek" | "iod" => post.helps(),
                "rad1" => post.mark(Tone::Warn, "urlop do 2 stycznia"),
                "rad2" => post.mark(Tone::Info, "zastępuje"),
                "sor1" => post.mark(Tone::Good, "na dyżurze"),
                "pie11" => post.people(18),
                "pie21" => post.people(14),
                "rej1" => post.people(9),
                "rej2" => post.people(6),
                _ => post,
            }
        })
        .collect()
}

/// A large one: every seventh of them leads the next seven.
fn many_posts(count: usize) -> Vec<Post> {
    let first = ["Anna", "Jan", "Ewa", "Piotr", "Maria", "Adam", "Zofia", "Leon", "Olga", "Igor"];
    let last = ["Sowa", "Kos", "Lipa", "Dąb", "Czapla", "Buk", "Wrona", "Klon", "Zięba", "Szpak", "Jawor"];
    let over = |nth: usize| (nth > 0).then(|| format!("c{}", (nth - 1) / 7));
    (0..count).map(|nth| Post::new(format!("c{nth}"), over(nth).as_deref(), format!("{} {}", first[nth % 10], last[nth % 11]), format!("Stanowisko {}", nth + 1), format!("Pion {}", if nth < 8 { nth } else { nth % 5 }))).collect()
}

pub struct Maps {
    began: bool,
    web: Nested<Relations>,
    size: usize,
    org: Nested<Org>,
    crowd: bool,
}

#[derive(Clone, Debug)]
pub enum MapsMsg {
    Web(RelationsMsg),
    Size(usize),
    /// A new note comes while somebody looks.
    Comes,
    Org(OrgMsg),
    Crowd(bool),
}

impl Maps {
    pub fn new(locale: Locale) -> Maps {
        let web = Relations::new(locale.clone(), "Notatki i to, co z nich wynika", sorts());
        let org = Org::new(locale, "Kto komu podlega").changes().rule(|_, to| if to.people.is_some() { Err("Zespół nie może mieć podwładnych".into()) } else { Ok(()) });
        Maps { began: false, web: Nested::new("web", web), size: 0, org: Nested::new("org", org), crowd: false }
    }

    pub fn begin(&mut self, cx: &mut Cx<MapsMsg>) {
        if std::mem::replace(&mut self.began, true) {
            cx.draw = false;
            return;
        }
        self.web.update(RelationsMsg::Set(Rc::new(notes())), cx, MapsMsg::Web);
        self.org.update(OrgMsg::Set(Rc::new(posts())), cx, MapsMsg::Org);
    }

    pub fn view(&self) -> Node<MapsMsg> {
        let size = |says: &'static str, size: usize| (None, says.into(), self.size == size, MapsMsg::Size(size));
        parts::stack([
            Node::new(Kind::Box, "").place(Place::H(620.0)).child(self.web.view(MapsMsg::Web)),
            parts::line([
                parts::switcher("Ile rzeczy".into(), [size("Notatki", 0), size("600 rzeczy", 600), size("2 000 rzeczy", 2000)]),
                Button::new("Dopisz notatkę").icon("add").off(self.size > 0).sends(MapsMsg::Comes),
            ]),
            Node::new(Kind::Box, "").place(Place::H(620.0)).child(self.org.view(MapsMsg::Org)),
            parts::line([parts::switcher("Ile osób".into(), [(None, "Szpital".into(), !self.crowd, MapsMsg::Crowd(false)), (None, "2 000 osób".into(), self.crowd, MapsMsg::Crowd(true))])]),
            boxed(""),
        ])
    }

    pub fn update(&mut self, message: MapsMsg, cx: &mut Cx<MapsMsg>) {
        match message {
            MapsMsg::Web(message) => {
                for (name, data) in self.web.update(message, cx, MapsMsg::Web) {
                    match name {
                        "open" => cx.say(Say::good("Tu otworzy się wybrana rzecz")),
                        "tie" => drop(data),
                        _ => {}
                    }
                }
            }
            MapsMsg::Size(size) => {
                self.size = size;
                let all = if size == 0 { notes() } else { many(size) };
                self.web.update(RelationsMsg::Set(Rc::new(all)), cx, MapsMsg::Web);
            }
            MapsMsg::Org(message) => {
                for (name, data) in self.org.update(message, cx, MapsMsg::Org) {
                    match name {
                        "open" => cx.say(Say::good("Tu otworzy się wybrana osoba")),
                        // The one behind the program has the last word.
                        "move" if data.iter().any(|(_, value)| matches!(value, Value::Text(id) if &**id == "iod")) => {
                            self.org.update(OrgMsg::Back("Inspektor podlega wprost dyrekcji, więc nic się nie zmieniło".into()), cx, MapsMsg::Org);
                        }
                        "move" => cx.say(Say::good("Zmiana zapisana")),
                        _ => {}
                    }
                }
            }
            MapsMsg::Crowd(crowd) => {
                self.crowd = crowd;
                self.org.update(OrgMsg::Set(Rc::new(if crowd { many_posts(2000) } else { posts() })), cx, MapsMsg::Org);
            }
            MapsMsg::Comes => {
                let (mut things, mut ties) = notes();
                things.push(Thing::new("new", "Notatka z dyżuru", "note").about("Dopisana przed chwilą.").tone(Tone::Good));
                ties.extend([Tie::new("new", "r3", "").guessed(), Tie::new("new", "r14", "wspomina"), Tie::new("new", "r27", "dotyczy")]);
                self.web.update(RelationsMsg::Set(Rc::new((things, ties))), cx, MapsMsg::Web);
                self.web.update(RelationsMsg::Choose("new".into()), cx, MapsMsg::Web);
            }
        }
    }
}
