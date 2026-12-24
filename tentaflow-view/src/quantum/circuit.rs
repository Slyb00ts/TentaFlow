// =============================================================================
// File: tentaflow-view/src/quantum/circuit.rs
// Purpose: A circuit and what can be done to it, and angles as people write them.
//          Columns are worked out, never kept: a gate stands in the first one in
//          which its wires are free.
// =============================================================================

use std::f64::consts::PI;

use crate::data::json::Json;
use crate::node::Str;

/// The family a gate belongs to decides its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Flip,
    Phase,
    Mix,
    Quarter,
    Turn,
    Any,
    Quiet,
}

impl Look {
    pub fn name(self) -> &'static str {
        match self {
            Look::Flip => "flip",
            Look::Phase => "phase",
            Look::Mix => "mix",
            Look::Quarter => "quarter",
            Look::Turn => "turn",
            Look::Any => "any",
            Look::Quiet => "quiet",
        }
    }
}

/// How the second of two wires is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Letter,
    Plus,
    Dot,
    Cross,
}

#[derive(Debug, PartialEq)]
pub struct Gate {
    /// As the program writes it.
    pub id: &'static str,
    pub letter: &'static str,
    pub look: Look,
    pub angles: &'static [&'static str],
    /// 1, or 2 with the first one that decides.
    pub wires: usize,
    pub mark: Mark,
    /// The word that says what it does.
    pub says: &'static str,
}

const fn one(id: &'static str, letter: &'static str, look: Look, angles: &'static [&'static str], says: &'static str) -> Gate {
    Gate { id, letter, look, angles, wires: 1, mark: Mark::Letter, says }
}

const fn two(id: &'static str, letter: &'static str, look: Look, angles: &'static [&'static str], mark: Mark, says: &'static str) -> Gate {
    Gate { id, letter, look, angles, wires: 2, mark, says }
}

pub static GATES: [Gate; 26] = [
    one("H", "H", Look::Mix, &[], "q.does.h"),
    one("X", "X", Look::Flip, &[], "q.does.x"),
    one("Y", "Y", Look::Phase, &[], "q.does.y"),
    one("Z", "Z", Look::Phase, &[], "q.does.z"),
    one("S", "S", Look::Quarter, &[], "q.does.s"),
    one("Sdg", "S†", Look::Quarter, &[], "q.does.sdg"),
    one("T", "T", Look::Quarter, &[], "q.does.t"),
    one("Tdg", "T†", Look::Quarter, &[], "q.does.tdg"),
    one("Sx", "√X", Look::Flip, &[], "q.does.sx"),
    one("SxDg", "√X†", Look::Flip, &[], "q.does.sxdg"),
    one("Id", "I", Look::Quiet, &[], "q.does.id"),
    one("Rx", "RX", Look::Turn, &["θ"], "q.does.rx"),
    one("Ry", "RY", Look::Turn, &["θ"], "q.does.ry"),
    one("Rz", "RZ", Look::Turn, &["θ"], "q.does.rz"),
    one("P", "P", Look::Turn, &["λ"], "q.does.p"),
    one("U", "U", Look::Any, &["θ", "φ", "λ"], "q.does.u"),
    two("Cx", "X", Look::Flip, &[], Mark::Plus, "q.does.cx"),
    two("Cz", "Z", Look::Phase, &[], Mark::Dot, "q.does.c"),
    two("Swap", "SWAP", Look::Quiet, &[], Mark::Cross, "q.does.swap"),
    two("Cy", "Y", Look::Phase, &[], Mark::Letter, "q.does.c"),
    two("Ch", "H", Look::Mix, &[], Mark::Letter, "q.does.c"),
    two("Cp", "P", Look::Turn, &["λ"], Mark::Letter, "q.does.c"),
    two("Crx", "RX", Look::Turn, &["θ"], Mark::Letter, "q.does.c"),
    two("Cry", "RY", Look::Turn, &["θ"], Mark::Letter, "q.does.c"),
    two("Crz", "RZ", Look::Turn, &["θ"], Mark::Letter, "q.does.c"),
    two("Cu", "U", Look::Any, &["θ", "φ", "λ", "γ"], Mark::Letter, "q.does.c"),
];

impl Gate {
    pub fn of(id: &str) -> Option<&'static Gate> {
        GATES.iter().find(|own| own.id == id)
    }

    /// On the palette the one that decides is in the name.
    pub fn name(&self) -> Str {
        if self.wires == 2 && self.mark != Mark::Cross { format!("C{}", self.letter).into() } else { self.letter.into() }
    }

    /// The first wire decides whether anything happens to the second.
    pub fn decides(&self) -> bool {
        self.wires == 2 && self.mark != Mark::Cross
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Does {
    Gate(&'static Gate),
    Measure,
    Reset,
    /// Nothing goes past it.
    Barrier,
    /// Of everything at once; it stands above all wires.
    Phase,
}

impl Does {
    pub fn id(self) -> &'static str {
        match self {
            Does::Gate(own) => own.id,
            Does::Measure => "Measure",
            Does::Reset => "Reset",
            Does::Barrier => "Barrier",
            Does::Phase => "GlobalPhase",
        }
    }

    pub fn of(id: &str) -> Option<Does> {
        Some(match id {
            "Measure" => Does::Measure,
            "Reset" => Does::Reset,
            "Barrier" => Does::Barrier,
            "GlobalPhase" => Does::Phase,
            _ => Does::Gate(Gate::of(id)?),
        })
    }

    pub fn says(self) -> &'static str {
        match self {
            Does::Gate(own) => own.says,
            Does::Measure => "q.does.measure",
            Does::Reset => "q.does.reset",
            Does::Barrier => "q.does.barrier",
            Does::Phase => "q.does.phase",
        }
    }

    pub fn angles(self) -> &'static [&'static str] {
        match self {
            Does::Gate(own) => own.angles,
            Does::Phase => &["φ"],
            _ => &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Op {
    pub does: Does,
    pub on: Vec<usize>,
    pub angles: Vec<f64>,
    /// Where a measurement is written.
    pub bit: Option<usize>,
    /// It happens only when these say so; the bits it reads, and the words for it.
    pub when: Option<(Vec<usize>, Str)>,
    /// The same one while it is moved about.
    pub(crate) id: u32,
}

impl Op {
    pub fn new(does: Does, on: impl Into<Vec<usize>>) -> Op {
        Op { does, on: on.into(), angles: vec![PI / 2.0; does.angles().len()], bit: None, when: None, id: 0 }
    }

    pub fn angles(mut self, angles: impl Into<Vec<f64>>) -> Op {
        self.angles = angles.into();
        self
    }

    pub fn bit(mut self, bit: usize) -> Op {
        self.bit = Some(bit);
        self
    }

    pub fn when(mut self, bits: impl Into<Vec<usize>>, says: impl Into<Str>) -> Op {
        self.when = Some((bits.into(), says.into()));
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Circuit {
    pub wires: usize,
    pub bits: usize,
    pub ops: Vec<Op>,
    next: u32,
}

/// Where an operation stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seat {
    pub op: usize,
    pub column: usize,
    pub top: usize,
    pub low: usize,
}

impl Circuit {
    pub fn new(wires: usize, bits: usize) -> Circuit {
        Circuit { wires, bits, ops: Vec::new(), next: 0 }
    }

    pub fn with(mut self, ops: impl IntoIterator<Item = Op>) -> Circuit {
        for op in ops {
            self.push(op);
        }
        self
    }

    /// As the program keeps it. What is not known here is no circuit: a gate that is
    /// left out without a word would show another one.
    pub fn read(own: &Json) -> Option<Circuit> {
        let mut circuit = Circuit::new(own.get("numQubits")?.count()?, own.get("numClbits").and_then(Json::count).unwrap_or(0));
        let whole = |own: &Json| own.list().iter().map(Json::count).collect::<Option<Vec<usize>>>();
        let Json::List(ops) = own.get("ops")? else { return None };
        for op in ops {
            let (name, kind) = op.get("kind")?.named().first()?;
            let mut one = match &**name {
                "Gate" => {
                    let (name, angles) = match kind.get("gate")? {
                        Json::Text(own) => (own.clone(), Vec::new()),
                        own => {
                            let (name, angles) = own.named().first()?;
                            let angles = if let Some(own) = angles.number() { vec![own] } else { angles.list().iter().map(Json::number).collect::<Option<Vec<f64>>>()? };
                            (name.clone(), angles)
                        }
                    };
                    let gate = Gate::of(&name).filter(|own| own.angles.len() == angles.len())?;
                    Op::new(Does::Gate(gate), whole(kind.get("qubits")?).filter(|own| own.len() == gate.wires)?).angles(angles)
                }
                "GlobalPhase" => Op::new(Does::Phase, []).angles([kind.number()?]),
                "Measure" => Op::new(Does::Measure, [kind.get("qubit")?.count()?]).bit(kind.get("clbit")?.count()?),
                "Reset" => Op::new(Does::Reset, [kind.get("qubit")?.count()?]),
                "Barrier" => Op::new(Does::Barrier, whole(kind.get("qubits")?)?),
                _ => return None,
            };
            let (mut bits, mut says) = (Vec::new(), Vec::new());
            for when in op.get("conditions").map(Json::list).unwrap_or_default() {
                let (name, when) = when.named().first()?;
                if &**name == "Bit" {
                    let bit = when.get("clbit")?.count()?;
                    bits.push(bit);
                    says.push(format!("c{bit}={}", u8::from(*when.get("value")? == Json::Is(true))));
                } else {
                    let (register, value) = (when.get("register")?.count()?, when.get("value")?.count()?);
                    let own = own.get("clbitRegisters")?.list().get(register)?;
                    let from = own.get("start")?.count()?;
                    bits.extend(from..from + own.get("size")?.count()?.min(64));
                    says.push(format!("{}{}{value}", own.get("name")?.text()?, if *when.get("equal")? == Json::Is(true) { "=" } else { "≠" }));
                }
            }
            if !bits.is_empty() {
                one = one.when(bits, says.join(", "));
            }
            if !circuit.fits(&one) {
                return None;
            }
            circuit.push(one);
        }
        Some(circuit)
    }

    fn named(&mut self, mut op: Op) -> Op {
        self.next += 1;
        op.id = self.next;
        op
    }

    pub fn push(&mut self, op: Op) {
        let op = self.named(op);
        self.ops.push(op);
    }

    fn rows(&self, op: &Op) -> (usize, usize) {
        if matches!(op.does, Does::Barrier | Does::Phase) && op.on.is_empty() {
            return (0, self.wires.saturating_sub(1));
        }
        (op.on.iter().copied().min().unwrap_or(0), op.on.iter().copied().max().unwrap_or(0))
    }

    /// Every operation in the first column in which all wires it lies over, and the
    /// bits it reads or writes, are free. The way down to the bits lies over all wires
    /// below. Also says how many columns there are.
    pub fn seats(&self) -> (Vec<Seat>, usize) {
        let (mut wires, mut bits) = (vec![0usize; self.wires], vec![0usize; self.bits]);
        let mut last = 0;
        let seats = self
            .ops
            .iter()
            .enumerate()
            .map(|(nth, op)| {
                let (top, low) = self.rows(op);
                let own: Vec<usize> = op.bit.into_iter().chain(op.when.iter().flat_map(|own| own.0.iter().copied())).filter(|bit| *bit < self.bits).collect();
                let deep = if own.is_empty() { low } else { self.wires - 1 };
                let free = wires.iter().take(deep + 1).skip(top).chain(own.iter().map(|bit| &bits[*bit]));
                let column = free.copied().max().unwrap_or(0);
                for wire in wires.iter_mut().take(deep + 1).skip(top) {
                    *wire = column + 1;
                }
                for bit in own {
                    bits[bit] = column + 1;
                }
                last = last.max(column + 1);
                Seat { op: nth, column, top, low }
            })
            .collect();
        (seats, last)
    }

    /// The operations as they are read: column by column, from the top.
    fn in_order(&self) -> Vec<(Seat, Op)> {
        let mut all: Vec<(Seat, Op)> = self.seats().0.into_iter().map(|own| (own, self.ops[own.op].clone())).collect();
        all.sort_by_key(|own| (own.0.column, own.0.top, own.0.op));
        all
    }

    fn fits(&self, op: &Op) -> bool {
        let mut seen = vec![false; self.wires];
        op.on.iter().all(|wire| *wire < self.wires && !std::mem::replace(&mut seen[*wire], true)) && op.bit.is_none_or(|bit| bit < self.bits)
    }

    fn put(&mut self, op: Op, row: usize, column: usize) {
        let all = self.in_order();
        let at = all.iter().take_while(|(own, _)| own.column < column || (own.column == column && own.top < row)).count();
        self.ops = all.into_iter().map(|own| own.1).collect();
        self.ops.insert(at, op);
    }

    /// A new one with its first wire on that row. The second wire is the next one.
    pub fn add(&mut self, does: Does, row: usize, column: usize) -> Option<u32> {
        let on = match does {
            Does::Gate(own) if own.wires == 2 => {
                if self.wires < 2 {
                    return None;
                }
                vec![row, if row + 1 < self.wires { row + 1 } else { row - 1 }]
            }
            Does::Barrier => (0..self.wires).collect(),
            Does::Phase => Vec::new(),
            _ => vec![row],
        };
        let mut op = Op::new(does, on);
        if does == Does::Measure {
            // Its own bit when there is one, or the first that nobody writes to.
            let taken: Vec<usize> = self.ops.iter().filter_map(|own| own.bit).collect();
            let bit = Some(row).into_iter().chain(0..self.bits).find(|bit| *bit < self.bits && !taken.contains(bit)).unwrap_or(self.bits);
            self.bits = self.bits.max(bit + 1);
            op.bit = Some(bit);
        }
        if !self.fits(&op) {
            return None;
        }
        let op = self.named(op);
        let id = op.id;
        let top = self.rows(&op).0;
        self.put(op, top, column);
        Some(id)
    }

    pub fn nth(&self, id: u32) -> Option<usize> {
        self.ops.iter().position(|own| own.id == id)
    }

    pub fn remove(&mut self, ids: &[u32]) {
        self.ops.retain(|own| !ids.contains(&own.id));
    }

    /// The wire that was taken lies on `row` now; the others go the same way.
    pub fn shift(&mut self, id: u32, from: usize, row: usize, column: usize) -> bool {
        let Some(nth) = self.nth(id) else { return false };
        let mut op = self.ops[nth].clone();
        if !matches!(op.does, Does::Barrier | Does::Phase) {
            let by = row as isize - from as isize;
            let Some(on) = op.on.iter().map(|wire| wire.checked_add_signed(by)).collect::<Option<Vec<usize>>>() else { return false };
            op.on = on;
        }
        if !self.fits(&op) {
            return false;
        }
        let had = self.ops.clone();
        self.ops.remove(nth);
        let top = self.rows(&op).0;
        self.put(op, top, column);
        self.ops != had
    }

    /// Other wires, angles, or another bit; what cannot be is not done.
    pub fn change(&mut self, op: Op) -> bool {
        let Some(nth) = self.nth(op.id).filter(|_| self.fits(&op)) else { return false };
        let had = std::mem::replace(&mut self.ops[nth], op);
        had != self.ops[nth]
    }

    pub fn copy(&mut self, id: u32) -> Option<u32> {
        let nth = self.nth(id)?;
        let op = self.ops[nth].clone();
        let op = self.named(op);
        let id = op.id;
        self.ops.insert(nth + 1, op);
        Some(id)
    }

    pub fn grow(&mut self) {
        self.wires += 1;
    }

    /// Whether the last wire can go: nothing but barriers lies on it.
    pub fn shrinks(&self) -> bool {
        self.wires > 1 && self.ops.iter().all(|op| op.does == Does::Barrier || op.on.iter().all(|wire| wire + 1 < self.wires))
    }

    pub fn shrink(&mut self) {
        self.wires -= 1;
        for op in &mut self.ops {
            op.on.retain(|wire| *wire < self.wires);
        }
        self.ops.retain(|op| op.does == Does::Phase || !op.on.is_empty());
    }
}

/// An angle as it is written: a number, or a reckoning with pi.
pub fn angle(says: &str) -> Option<f64> {
    let letters: Vec<char> = says.trim().replace(',', ".").replace("pi", "π").chars().filter(|own| !own.is_whitespace()).collect();
    let mut at = 0;
    let value = sum(&letters, &mut at)?;
    (at == letters.len() && value.is_finite()).then_some(value)
}

fn sum(letters: &[char], at: &mut usize) -> Option<f64> {
    let mut value = product(letters, at)?;
    while let Some(sign) = letters.get(*at).copied().filter(|own| matches!(own, '+' | '-' | '−')) {
        *at += 1;
        let next = product(letters, at)?;
        value += if sign == '+' { next } else { -next };
    }
    Some(value)
}

fn product(letters: &[char], at: &mut usize) -> Option<f64> {
    let mut value = factor(letters, at)?;
    loop {
        match letters.get(*at) {
            Some('*' | '·') => {
                *at += 1;
                value *= factor(letters, at)?;
            }
            Some('/') => {
                *at += 1;
                value /= factor(letters, at)?;
            }
            // `3π` and `2(π/4)` are written without a sign.
            Some('π' | '(') => value *= factor(letters, at)?,
            _ => return Some(value),
        }
    }
}

fn factor(letters: &[char], at: &mut usize) -> Option<f64> {
    match letters.get(*at)? {
        '-' | '−' => {
            *at += 1;
            Some(-factor(letters, at)?)
        }
        'π' => {
            *at += 1;
            Some(PI)
        }
        '(' => {
            *at += 1;
            let value = sum(letters, at)?;
            (letters.get(*at) == Some(&')')).then(|| *at += 1)?;
            Some(value)
        }
        _ => {
            let from = *at;
            while letters.get(*at).is_some_and(|own| own.is_ascii_digit() || *own == '.') {
                *at += 1;
            }
            letters[from..*at].iter().collect::<String>().parse().ok()
        }
    }
}

/// A part of pi when it is one, or three places after the comma.
pub fn angle_says(value: f64) -> String {
    if value.abs() < 1e-9 {
        return "0".into();
    }
    for low in 1..=16 {
        let top = value / PI * f64::from(low);
        if (top - top.round()).abs() < 1e-9 && top.abs() <= 32.0 {
            let (sign, many) = (if top < 0.0 { "−" } else { "" }, top.abs().round());
            let head = if many == 1.0 { "π".to_owned() } else { format!("{many}π") };
            return if low == 1 { format!("{sign}{head}") } else { format!("{sign}{head}/{low}") };
        }
    }
    format!("{value:.3}").trim_end_matches('0').trim_end_matches('.').replace('-', "−")
}
