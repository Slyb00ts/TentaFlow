// =============================================================================
// File: tentaflow-view-web/src/outcomes.rs
// Purpose: The page of the catalogue with a notebook: a few cells and what came out
//          of each. The outcomes stand here as a kernel sends them.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::code;
use tentaflow_view::data::json::Json;
use tentaflow_view::node::{boxed, text};
use tentaflow_view::outcome::{Outcome, OutcomeMsg, CHANCES, CIRCUIT, COUNTS, FAILURE, STATE};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::{Cx, Locale, Nested, Node, Tone};

const TABLE: &str = r#"<div><style scoped>.dataframe tbody tr th { vertical-align: top; }</style>
<table border="1" class="dataframe">
  <thead><tr style="text-align: right;"><th></th><th>oddział</th><th>opisy</th><th>średni czas [min]</th><th>zgodność</th></tr></thead>
  <tbody>
    <tr><th>0</th><td>Patomorfologia</td><td>1284</td><td>11.4</td><td>0.962</td></tr>
    <tr><th>1</th><td>Radiologia</td><td>3907</td><td>6.8</td><td>0.948</td></tr>
    <tr><th>2</th><td>Kardiologia</td><td>712</td><td>9.1</td><td>0.971</td></tr>
    <tr><th>3</th><td>SOR</td><td>2215</td><td>4.2</td><td>0.933</td></tr>
    <tr><th>4</th><td>Ginekologia</td><td>406</td><td>12.0</td><td>NaN</td></tr>
  </tbody>
</table><p>5 rows &times; 4 columns</p></div><script>alert("this never runs")</script>"#;

const TABLE_PLAIN: &str = "          oddział  opisy  średni czas [min]  zgodność\n0  Patomorfologia   1284               11.4     0.962\n1      Radiologia   3907                6.8     0.948\n2     Kardiologia    712                9.1     0.971\n3             SOR   2215                4.2     0.933\n4     Ginekologia    406               12.0       NaN";

const FAILED: &str = "\u{1b}[31mTraceback (most recent call last):\u{1b}[0m
  File \"<cell 6>\", line 4, in <module>
    wynik = przygotuj(opisy, \"wiek\")
  File \"/home/praca/analiza/przygotowanie.py\", line 27, in przygotuj
    kolumna = ramka[nazwa].astype(float)
  File \"/usr/lib/python3.12/site-packages/pandas/core/frame.py\", line 4102, in __getitem__
    indexer = self.columns.get_loc(key)
  File \"/usr/lib/python3.12/site-packages/pandas/core/indexes/base.py\", line 3812, in get_loc
    raise KeyError(key) from err
\u{1b}[31mKeyError\u{1b}[0m: 'wiek'";

const PROSE: &str = "### Co widać\n\nModel myli się najczęściej w opisach z **SOR**, bo są krótkie i pełne skrótów.\n\n1. Rozwinąć skróty przed oceną.\n2. Sprawdzić jeszcze raz *200 opisów*.\n\n> Zgodność poniżej 0,94 oznacza, że lekarz musi przeczytać całość.";

const DATA: &str = r#"{"model":"ocena-opisow","wersja":"1.4.2","gotowy":true,"progi":{"zgodność":0.94,"czas_ms":850},"klasy":["prawidłowy","do sprawdzenia","pilny"],"zbiory":[{"nazwa":"uczący","liczba":18420,"od":"2024-01-08"},{"nazwa":"próbny","liczba":2300,"od":"2026-09-01"}],"uwagi":null,"wagi":[0.12,0.4,0.033,0.91,0.27,0.18,0.55,0.61]}"#;

const CIRCUIT_JSON: &str = r#"{"qubitRegisters":[{"name":"q","start":0,"size":3}],"clbitRegisters":[{"name":"c","start":0,"size":3}],"numQubits":3,"numClbits":3,"ops":[
{"kind":{"Gate":{"gate":"H","qubits":[0]}},"conditions":[]},
{"kind":{"Gate":{"gate":{"Ry":0.7853981633974483},"qubits":[2]}},"conditions":[]},
{"kind":{"Gate":{"gate":"Cx","qubits":[0,1]}},"conditions":[]},
{"kind":{"Gate":{"gate":{"Cp":1.5707963267948966},"qubits":[1,2]}},"conditions":[]},
{"kind":{"Barrier":{"qubits":[0,1,2]}},"conditions":[]},
{"kind":{"Measure":{"qubit":0,"clbit":0}},"conditions":[]},
{"kind":{"Gate":{"gate":"X","qubits":[2]}},"conditions":[{"Bit":{"clbit":0,"value":true}}]},
{"kind":{"Measure":{"qubit":2,"clbit":2}},"conditions":[]}]}"#;

/// Number, language, time, code.
const CELLS: [(&str, &str, &str, &str); 9] = [
    ("1", "Python", "0,4 s", "opisy = wczytaj(\"opisy-2026.parquet\")\nopisy.groupby(\"oddział\").agg(...)"),
    ("2", "Opis", "", ""),
    ("3", "Python", "3 min 12 s", "historia = ucz(model, opisy, epoki=40)"),
    ("4", "Python", "0,9 s", "rysuj(historia)"),
    ("5", "Python", "12 ms", "model.opis()"),
    ("6", "Python", "31 ms", "opisy = opisy.drop(columns=[\"wiek\"])\n\nz_wiekiem = True\nwynik = przygotuj(opisy, \"wiek\")"),
    ("7", "Obwód", "", ""),
    ("8", "Python · Qiskit", "18 ms", "stan(obwod)"),
    ("9", "Python · Qiskit", "1,4 s", "wynik = maszyna.run(obwod, shots=1024).result()\nwynik.get_counts()"),
];

fn said(says: &str) -> Json {
    Json::Text(says.into())
}

/// What a training writes, with its colours.
fn journal() -> String {
    let mut all = String::from("\u{1b}[1mUczenie na 18 420 opisach, 40 epok\u{1b}[0m\n");
    for epoch in 1..=40 {
        let loss = 0.86 * f64::exp(-f64::from(epoch) / 7.0) + 0.08;
        let same = 0.95 - 0.4 * f64::exp(-f64::from(epoch) / 9.0);
        let best = if epoch % 9 == 0 { "  \u{1b}[32mnajlepszy dotąd, zapisany\u{1b}[0m" } else { "" };
        all.push_str(&format!("epoka \u{1b}[36m{epoch:>2}\u{1b}[0m/40  strata \u{1b}[33m{loss:.4}\u{1b}[0m  zgodność {same:.3}  4,8 s{best}\n"));
        if epoch == 23 {
            all.push_str("\u{1b}[33muwaga:\u{1b}[0m karta zwolniła, temperatura 83 °C\n");
        }
    }
    all.push_str("\u{1b}[32mGotowe.\u{1b}[0m Najlepsza zgodność: 0,948\n");
    all
}

fn outcome(nth: usize, again: u32) -> Json {
    let named = |all: Vec<(&str, Json)>| Json::Named(all.into_iter().map(|own| (own.0.into(), own.1)).collect());
    let read = |says: &str| Json::read(says).expect("is written well");
    match nth {
        0 => named(vec![("text/html", said(TABLE)), ("text/plain", said(TABLE_PLAIN))]),
        1 => named(vec![("text/markdown", said(PROSE))]),
        2 => named(vec![("text/plain", said(&journal()))]),
        3 => named(vec![("image/png", said(include_str!("../samples/curve.b64"))), ("text/plain", said("<Figure size 560x300 with 1 Axes>"))]),
        4 => named(vec![("application/json", read(DATA)), ("text/plain", said("OcenaOpisow(wersja='1.4.2', klasy=3)"))]),
        5 => named(vec![(FAILURE, said(FAILED))]),
        6 => named(vec![(CIRCUIT, read(CIRCUIT_JSON))]),
        7 => {
            let h = std::f64::consts::FRAC_1_SQRT_2;
            let numbers = [h, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, h].map(|own| Json::Number(own.to_string().into()));
            named(vec![(STATE, named(vec![("numQubits", Json::Number("2".into())), ("amplitudes", Json::List(numbers.to_vec()))])), ("text/plain", said("Statevector([0.70710678+0.j, 0.+0.j, 0.+0.j, 0.+0.70710678j], dims=(2, 2))"))])
        }
        _ => {
            let shift = i64::from(again * 37 % 50) - 21;
            let counts = |all: [i64; 4]| Json::Named(["00", "01", "10", "11"].into_iter().zip(all).map(|(name, own)| (name.into(), Json::Number(own.to_string().into()))).collect());
            let own = |name: &str, all: [i64; 4]| named(vec![("name", said(name)), ("counts", counts(all))]);
            let series = Json::List(vec![own("Ideal", [512, 0, 0, 512]), own("Maszyna", [487 + shift, 21, 17, 499 - shift])]);
            named(vec![
                (COUNTS, named(vec![("shots", Json::Number("1024".into())), ("series", series)])),
                (CHANCES, named(vec![("numQubits", Json::Number("2".into())), ("probabilities", read("[0.5,0,0,0.5]"))])),
                ("text/plain", said(&format!("{{'00': {}, '01': 21, '10': 17, '11': {}}}", 487 + shift, 499 - shift))),
            ])
        }
    }
}

pub struct Outcomes {
    began: bool,
    cells: Vec<Nested<Outcome>>,
    runs: Vec<u32>,
}

#[derive(Clone, Debug)]
pub enum OutcomesMsg {
    Cell(usize, OutcomeMsg),
    Run(usize),
}

impl Outcomes {
    pub fn new(locale: Locale) -> Outcomes {
        const NAMES: [&str; 9] = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9"];
        Outcomes { began: false, cells: NAMES.iter().zip(CELLS).map(|(name, cell)| Nested::new(name, Outcome::new(locale.clone(), format!("Wynik komórki {}", cell.0)))).collect(), runs: vec![0; CELLS.len()] }
    }

    pub fn begin(&mut self, cx: &mut Cx<OutcomesMsg>) {
        if std::mem::replace(&mut self.began, true) {
            cx.draw = false;
            return;
        }
        for nth in 0..self.cells.len() {
            self.cells[nth].update(OutcomeMsg::Set(Rc::new(outcome(nth, 0))), cx, move |message| OutcomesMsg::Cell(nth, message));
        }
    }

    pub fn view(&self) -> Node<OutcomesMsg> {
        parts::stack(self.cells.iter().enumerate().map(|(nth, own)| {
            let (number, language, took, code) = CELLS[nth];
            let runs = !code.is_empty();
            boxed(if runs { "tv-cell" } else { "tv-cell is-still" })
                .key(number)
                .child(
                    boxed("tv-cell__side")
                        .maybe(runs.then(|| Button::new("Uruchom komórkę").icon("play").bare().small().sends(OutcomesMsg::Run(nth))))
                        .child(text("tv-cell__number", format!("[{}]", number.parse::<u32>().unwrap_or(0) + self.runs[nth] * 9))),
                )
                .child(
                    boxed("tv-cell__in")
                        .child(boxed("tv-cell__head").child(text("tv-cell__name", language)).child(text("tv-cell__took", took)).maybe((nth == 5).then(|| parts::tag(Tone::Bad, "nie wykonała się".into()))))
                        .maybe(runs.then(|| boxed("tv-cell__code").child(code::block("python", code))))
                        .child(boxed("tv-cell__out").child(own.view(move |message| OutcomesMsg::Cell(nth, message)))),
                )
        }))
    }

    pub fn update(&mut self, message: OutcomesMsg, cx: &mut Cx<OutcomesMsg>) {
        match message {
            OutcomesMsg::Cell(nth, message) => drop(self.cells[nth].update(message, cx, move |message| OutcomesMsg::Cell(nth, message))),
            OutcomesMsg::Run(nth) => {
                self.runs[nth] += 1;
                self.cells[nth].update(OutcomeMsg::Set(Rc::new(outcome(nth, self.runs[nth]))), cx, move |message| OutcomesMsg::Cell(nth, message));
                cx.draw = true;
            }
        }
    }
}
