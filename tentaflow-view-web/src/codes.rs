// =============================================================================
// File: tentaflow-view-web/src/codes.rs
// Purpose: The page of the catalogue with code: a query with something wrong in
//          it, a long file, one only to read, a field that grows. Saving is played
//          here, in the place of the real owner.
// =============================================================================

use tentaflow_view::editor::{Editor, EditorMsg, Problem};
use tentaflow_view::node::{boxed, text, Node, Place};
use tentaflow_view::parts;
use tentaflow_view::{Cx, Locale, Nested, Tone};

const SAVE_MS: u32 = 700;
const QUERY: &str = "-- Średnia dawka na oddział z ostatniego miesiąca
with badania as (
    select b.id, b.oddzial, b.dawka_mgy, b.data
    from onkologia.badania b
    where b.data >= date '2026-12-01'
      and b.status in ('opisane', 'zatwierdzone')
      and (b.dawka_mgy > 0 or b.powtorka = true)
)
select o.nazwa,
       count(*) as ile,
       avg(b.dawka_mgy) as srednia,
       max(b.dawak_mgy) as najwieksza
from badania b
join onkologia.oddzialy o on o.id = b.oddzial
group by o.nazwa
having count(*) > 20
order by srednia desc
limit 50;
";
const FLOW: &str = "id: przeglad-dawek
nazwa: Przegląd dawek
uruchamianie:
  harmonogram: \"0 6 * * 1-5\"
  strefa: Europe/Warsaw
kroki:
  - id: dane
    typ: sql
    zapytanie: srednia-dawka
  - id: ocena
    typ: warunek
    jezeli: \"dane.srednia > 20\"
    wtedy:
      - wyslij: fizyk-medyczny
      - zapisz: dziennik
";
const RULE: &str = "sprawa.wiek >= 65 and wynik.kreatynina > 1.3";

/// A file nobody would write by hand, to show that its length does not matter.
fn long() -> String {
    let mut says = String::from("import tentaflow as tf\n\n");
    for nth in 1..=1500 {
        says.push_str(&format!("\ndef pracownia_{nth}(badania):\n    \"\"\"Badania z pracowni nr {nth}, od najnowszych.\"\"\"\n    wynik = []\n    for badanie in badania:\n        if badanie.pracownia == {nth} and badanie.dawka > 20:\n            wynik.append({{\"id\": badanie.id, \"dawka\": badanie.dawka}})  # do przejrzenia\n    return sorted(wynik, key=lambda own: -own[\"dawka\"])\n\n"));
    }
    says
}

pub struct Codes {
    query: Nested<Editor>,
    long: Nested<Editor>,
    flow: Nested<Editor>,
    rule: Nested<Editor>,
}

#[derive(Clone, Debug)]
pub enum CodesMsg {
    Query(EditorMsg),
    Long(EditorMsg),
    Flow(EditorMsg),
    Rule(EditorMsg),
}

impl Codes {
    pub fn new(locale: Locale) -> Codes {
        let problems = vec![
            Problem { line: 11, from: 11, to: 22, tone: Tone::Bad, says: "Nie ma kolumny „dawak_mgy”. Podobna: „dawka_mgy”.".into() },
            Problem { line: 17, from: 0, to: 0, tone: Tone::Warn, says: "Wynik zostanie obcięty do 50 wierszy.".into() },
        ];
        Codes {
            query: Nested::new("query", Editor::new(locale.clone(), "sql", QUERY).named("dawki-na-oddzial.sql").problems(problems)),
            long: Nested::new("long", Editor::new(locale.clone(), "python", &long()).named("pracownie.py")),
            flow: Nested::new("flow", Editor::new(locale.clone(), "yaml", FLOW).named("przeglad-dawek.yaml").read_only()),
            rule: Nested::new("rule", Editor::new(locale, "python", RULE).wrapped().grows(2, 8)),
        }
    }

    pub fn view(&self) -> Node<CodesMsg> {
        let high = |high: f64, node: Node<CodesMsg>| boxed("").place(Place::H(high)).child(node);
        parts::stack([
            high(480.0, self.query.view(CodesMsg::Query)),
            parts::split(true, high(420.0, self.long.view(CodesMsg::Long)), high(420.0, self.flow.view(CodesMsg::Flow))),
            parts::card("Warunek w formularzu".into(), Some(text("tv-quiet", "Rośnie razem z treścią"))).child(self.rule.view(CodesMsg::Rule)),
        ])
    }

    pub fn update(&mut self, message: CodesMsg, cx: &mut Cx<CodesMsg>) {
        let (own, message, wrap): (_, _, fn(EditorMsg) -> CodesMsg) = match message {
            CodesMsg::Query(message) => (&mut self.query, message, CodesMsg::Query),
            CodesMsg::Long(message) => (&mut self.long, message, CodesMsg::Long),
            CodesMsg::Flow(message) => (&mut self.flow, message, CodesMsg::Flow),
            CodesMsg::Rule(message) => (&mut self.rule, message, CodesMsg::Rule),
        };
        for (name, _) in own.update(message, cx, wrap) {
            if name == "save" {
                cx.after(SAVE_MS, wrap(EditorMsg::Saved(Ok(()))));
            }
        }
    }
}
