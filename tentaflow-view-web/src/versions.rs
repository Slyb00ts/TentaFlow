// =============================================================================
// File: tentaflow-view-web/src/versions.rs
// Purpose: The page of the catalogue with two versions: changes to take one by one,
//          a place two people wrote in, a document people read, a list of files.
//          Saving is played here, in the place of the real owner.
// =============================================================================

use tentaflow_view::changes::{Changes, ChangesMsg};
use tentaflow_view::node::{boxed, text, Node, Place};
use tentaflow_view::parts;
use tentaflow_view::{Cx, Locale, Nested};

const SAVE_MS: u32 = 700;
const BEFORE: &str = include_str!("versions/before.py");
const AFTER: &str = include_str!("versions/after.py");
const BASE: &str = "cel: Przegląd dawek
godziny: 6:00-14:00
osoba: fizyk dyżurny
próg: 20 mGy
odbiorcy:
  - fizyk-medyczny
  - kierownik
uwagi: brak
";
const MINE: &str = "cel: Przegląd dawek
godziny: 6:00-18:00
osoba: fizyk dyżurny
próg: 18 mGy
odbiorcy:
  - fizyk-medyczny
  - kierownik
uwagi: brak
";
const THEIRS: &str = "cel: Przegląd dawek
godziny: 6:00-14:00
osoba: fizyk dyżurny
próg: 22 mGy, dla dzieci 12 mGy
odbiorcy:
  - fizyk-medyczny
  - kierownik
  - inspektor
uwagi: brak
";
const RULES_BEFORE: &str = "Regulamin pracowni

Badanie wykonuje się na podstawie skierowania. Pacjent zgłasza się dwadzieścia minut przed umówioną godziną i okazuje dowód osobisty.

Osoby towarzyszące czekają na korytarzu.

Wynik jest dostępny po siedmiu dniach w rejestracji. O dacie odbioru pracownia nie zawiadamia.";
const RULES_AFTER: &str = "Regulamin pracowni

Badanie wykonuje się na podstawie e-skierowania. Pacjent zgłasza się piętnaście minut przed umówioną godziną i okazuje dowód osobisty lub mObywatela.

Osoby towarzyszące czekają na korytarzu.

Jedna osoba może wejść z dzieckiem do przebieralni.

Wynik jest dostępny po trzech dniach w rejestracji i w portalu pacjenta. O dacie odbioru pracownia zawiadamia SMS-em.";

pub struct Versions {
    review: Nested<Changes>,
    rules: Nested<Changes>,
    clash: Nested<Changes>,
    files: [Nested<Changes>; 3],
}

#[derive(Clone, Debug)]
pub enum VersionsMsg {
    Review(ChangesMsg),
    Rules(ChangesMsg),
    Clash(ChangesMsg),
    File(usize, ChangesMsg),
}

impl Versions {
    pub fn new(locale: Locale) -> Versions {
        let own = |language: &str, before: &str, after: &str| Changes::new(locale.clone(), language, before, after);
        Versions {
            review: Nested::new("review", own("python", BEFORE, AFTER).named("raport_dawek.py").reviewed()),
            rules: Nested::new("rules", own("text", RULES_BEFORE, RULES_AFTER).named("Regulamin pracowni, wersja 4").prose()),
            clash: Nested::new("clash", Changes::merge(locale.clone(), "yaml", BASE, MINE, THEIRS).named("przeglad.yaml")),
            files: [
                Nested::new("one", own("sql", "select id\nfrom badania\nlimit 10;", "select id, dawka\nfrom badania\nwhere dawka > 20\nlimit 10;").named("zapytania/dawki.sql").renamed("zapytania/test.sql").one_of_many(false)),
                Nested::new("two", own("json", "", "{\n  \"prog\": 20,\n  \"jednostka\": \"mGy\"\n}").named("ustawienia/progi.json").one_of_many(true)),
                Nested::new("three", own("text", "stara lista\nnieużywana", "").named("ustawienia/lista.txt").one_of_many(true)),
            ],
        }
    }

    pub fn view(&self) -> Node<VersionsMsg> {
        let high = |high: f64, node: Node<VersionsMsg>| boxed("").place(Place::H(high)).child(node);
        parts::stack([
            high(560.0, self.review.view(VersionsMsg::Review)),
            parts::split(true, high(430.0, self.rules.view(VersionsMsg::Rules)), high(430.0, self.clash.view(VersionsMsg::Clash))),
            parts::card("Pliki w jednej zmianie".into(), Some(text("tv-quiet", "3 pliki"))).child(parts::stack(self.files.iter().enumerate().map(|(nth, own)| own.view(move |message| VersionsMsg::File(nth, message))))),
        ])
    }

    pub fn update(&mut self, message: VersionsMsg, cx: &mut Cx<VersionsMsg>) {
        let told = match message {
            VersionsMsg::Review(message) => self.review.update(message, cx, VersionsMsg::Review),
            VersionsMsg::Rules(message) => self.rules.update(message, cx, VersionsMsg::Rules),
            VersionsMsg::Clash(message) => {
                let told = self.clash.update(message, cx, VersionsMsg::Clash);
                if told.iter().any(|(name, _)| *name == "save") {
                    cx.after(SAVE_MS, VersionsMsg::Clash(ChangesMsg::Saved(Ok(()))));
                }
                return;
            }
            VersionsMsg::File(nth, message) => self.files[nth].update(message, cx, move |message| VersionsMsg::File(nth, message)),
        };
        if told.iter().any(|(name, _)| *name == "save") {
            cx.after(SAVE_MS, VersionsMsg::Review(ChangesMsg::Saved(Ok(()))));
        }
    }
}
