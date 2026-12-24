// =============================================================================
// File: tentaflow-view-web/src/quantum.rs
// Purpose: The page of the catalogue with a circuit and everything that is read
//          from its state. A small simulator works the state out step by step, so
//          nothing on the page is made up.
// =============================================================================

use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::rc::Rc;

use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::quantum::balls::Part;
use tentaflow_view::quantum::{shares, state, ties, wheel, Balls, BallsMsg, Circuit, Cloud, CloudMsg, Density, DensityMsg, Does, Gate, Op, Share, Shares, Tied, Wires, WiresMsg};
use tentaflow_view::{Cx, Locale, Nested, Node};

type C = [f64; 2];

fn mul(a: C, b: C) -> C {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}

fn add(a: C, b: C) -> C {
    [a[0] + b[0], a[1] + b[1]]
}

fn turn(phase: f64) -> C {
    [phase.cos(), phase.sin()]
}

fn size(a: C) -> f64 {
    a[0] * a[0] + a[1] * a[1]
}

/// The same numbers every time, so a step back shows what was there before.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn matrix(gate: &Gate, angles: &[f64]) -> [C; 4] {
    let angle = |nth: usize| angles.get(nth).copied().unwrap_or(0.0);
    let phase = |phase: f64| [[1.0, 0.0], [0.0, 0.0], [0.0, 0.0], turn(phase)];
    let any = |theta: f64, phi: f64, lambda: f64| {
        let (sin, cos) = (theta / 2.0).sin_cos();
        [[cos, 0.0], mul([-sin, 0.0], turn(lambda)), mul([sin, 0.0], turn(phi)), mul([cos, 0.0], turn(phi + lambda))]
    };
    let h = FRAC_1_SQRT_2;
    match gate.id.trim_start_matches('C').to_ascii_lowercase().as_str() {
        "h" => [[h, 0.0], [h, 0.0], [h, 0.0], [-h, 0.0]],
        "x" => [[0.0, 0.0], [1.0, 0.0], [1.0, 0.0], [0.0, 0.0]],
        "y" => [[0.0, 0.0], [0.0, -1.0], [0.0, 1.0], [0.0, 0.0]],
        "z" => phase(PI),
        "s" => phase(PI / 2.0),
        "sdg" => phase(-PI / 2.0),
        "t" => phase(PI / 4.0),
        "tdg" => phase(-PI / 4.0),
        "sx" => [[0.5, 0.5], [0.5, -0.5], [0.5, -0.5], [0.5, 0.5]],
        "sxdg" => [[0.5, -0.5], [0.5, 0.5], [0.5, 0.5], [0.5, -0.5]],
        "rx" => any(angle(0), -PI / 2.0, PI / 2.0),
        "ry" => any(angle(0), 0.0, 0.0),
        "rz" => [turn(-angle(0) / 2.0), [0.0, 0.0], [0.0, 0.0], turn(angle(0) / 2.0)],
        "p" => phase(angle(0)),
        "u" => any(angle(0), angle(1), angle(2)).map(|own| mul(own, turn(angle(3)))),
        _ => [[1.0, 0.0], [0.0, 0.0], [0.0, 0.0], [1.0, 0.0]],
    }
}

struct State {
    wires: usize,
    all: Vec<C>,
    bits: Vec<bool>,
}

impl State {
    fn new(circuit: &Circuit) -> State {
        let mut all = vec![[0.0, 0.0]; 1 << circuit.wires];
        all[0] = [1.0, 0.0];
        State { wires: circuit.wires, all, bits: vec![false; circuit.bits] }
    }

    fn does(&mut self, own: &[C; 4], on: usize, when: Option<usize>) {
        for at in (0..self.all.len()).filter(|at| at >> on & 1 == 0 && when.is_none_or(|wire| at >> wire & 1 == 1)) {
            let (zero, one) = (self.all[at], self.all[at | 1 << on]);
            self.all[at] = add(mul(own[0], zero), mul(own[1], one));
            self.all[at | 1 << on] = add(mul(own[2], zero), mul(own[3], one));
        }
    }

    fn reads(&mut self, wire: usize, dice: &mut Dice) -> bool {
        let one: f64 = self.all.iter().enumerate().filter(|(at, _)| at >> wire & 1 == 1).map(|(_, own)| size(*own)).sum();
        let is = dice.next() < one;
        let left = if is { one } else { 1.0 - one }.sqrt();
        for (at, own) in self.all.iter_mut().enumerate() {
            *own = if (at >> wire & 1 == 1) == is { own.map(|own| own / left) } else { [0.0, 0.0] };
        }
        is
    }

    fn step(&mut self, op: &Op, dice: &mut Dice) {
        if op.when.as_ref().is_some_and(|(bits, _)| !bits.iter().all(|bit| self.bits.get(*bit).copied().unwrap_or(false))) {
            return;
        }
        let x = Gate::of("X").expect("is a gate");
        match op.does {
            Does::Gate(gate) if gate.decides() => self.does(&matrix(gate, &op.angles), op.on[1], Some(op.on[0])),
            Does::Gate(gate) if gate.wires == 2 => {
                let (a, b) = (op.on[0], op.on[1]);
                for at in (0..self.all.len()).filter(|at| at >> a & 1 == 1 && at >> b & 1 == 0) {
                    self.all.swap(at, at ^ (1 << a | 1 << b));
                }
            }
            Does::Gate(gate) => self.does(&matrix(gate, &op.angles), op.on[0], None),
            Does::Measure => {
                let is = self.reads(op.on[0], dice);
                if let Some(bit) = op.bit.and_then(|bit| self.bits.get_mut(bit)) {
                    *bit = is;
                }
            }
            Does::Reset => {
                if self.reads(op.on[0], dice) {
                    self.does(&matrix(x, &[]), op.on[0], None);
                }
            }
            Does::Phase => self.all.iter_mut().for_each(|own| *own = mul(*own, turn(op.angles[0]))),
            Does::Barrier => {}
        }
    }

    /// The matrix of only these qubits, the first of them the lowest.
    fn only(&self, on: &[usize]) -> Vec<C> {
        let many = 1 << on.len();
        let mut all = vec![[0.0, 0.0]; many * many];
        let rest = on.iter().fold(self.all.len() - 1, |all, wire| all & !(1 << wire));
        let wide = |own: usize| on.iter().enumerate().fold(0, |all, (nth, wire)| all | (own >> nth & 1) << wire);
        for base in (0..self.all.len()).filter(|at| at & !rest == 0) {
            for row in 0..many {
                for column in 0..many {
                    let (a, b) = (self.all[base | wide(row)], self.all[base | wide(column)]);
                    all[row * many + column] = add(all[row * many + column], mul(a, [b[0], -b[1]]));
                }
            }
        }
        all
    }

    fn balls(&self) -> Vec<[f64; 3]> {
        (0..self.wires)
            .map(|wire| {
                let own = self.only(&[wire]);
                [2.0 * own[2][0], 2.0 * own[2][1], own[0][0] - own[3][0]]
            })
            .collect()
    }

    fn ties(&self) -> Vec<Tied> {
        let one: Vec<f64> = (0..self.wires).map(|wire| entropy(&self.only(&[wire]))).collect();
        let mut all = Vec::new();
        for a in 0..self.wires {
            for b in a + 1..self.wires {
                let own = self.only(&[a, b]);
                // Turned over in one of the two only; what is below nothing then is
                // what cannot be told without entanglement.
                let mut over = own.clone();
                for row in 0..4 {
                    for column in 0..4 {
                        over[(row & 2 | column & 1) * 4 + (column & 2 | row & 1)] = own[row * 4 + column];
                    }
                }
                let less: f64 = own_values(&over).into_iter().filter(|own| *own < 0.0).sum();
                all.push(Tied { one: a, two: b, knows: (one[a] + one[b] - entropy(&own)).max(0.0), tied: (-2.0 * less).clamp(0.0, 1.0) });
            }
        }
        all
    }
}

fn entropy(own: &[C]) -> f64 {
    own_values(own).into_iter().filter(|own| *own > 1e-12).map(|own| -own * own.log2()).sum()
}

/// The own values of a matrix that is its own mirror: as a real one twice as large
/// every one of them comes twice.
fn own_values(own: &[C]) -> Vec<f64> {
    let half = (own.len() as f64).sqrt() as usize;
    let many = half * 2;
    let mut all = vec![vec![0.0f64; many]; many];
    for row in 0..half {
        for column in 0..half {
            let [re, im] = own[row * half + column];
            (all[row][column], all[row + half][column + half]) = (re, re);
            (all[row][column + half], all[row + half][column]) = (-im, im);
        }
    }
    for _ in 0..24 {
        for p in 0..many {
            for q in p + 1..many {
                if all[p][q].abs() < 1e-14 {
                    continue;
                }
                let angle = 0.5 * (2.0 * all[p][q]).atan2(all[q][q] - all[p][p]);
                let (s, c) = angle.sin_cos();
                for row in all.iter_mut() {
                    (row[p], row[q]) = (c * row[p] - s * row[q], s * row[p] + c * row[q]);
                }
                for at in 0..many {
                    (all[p][at], all[q][at]) = (c * all[p][at] - s * all[q][at], s * all[p][at] + c * all[q][at]);
                }
            }
        }
    }
    let mut values: Vec<f64> = (0..many).map(|at| all[at][at]).collect();
    values.sort_by(f64::total_cmp);
    values.into_iter().step_by(2).collect()
}

fn op(id: &str, on: &[usize]) -> Op {
    Op::new(Does::of(id).expect("is in the list"), on)
}

const NAMES: [&str; 5] = ["Para Bella", "Trzy naraz", "Teleportacja", "Szukanie Grovera", "Transformata"];

fn example(nth: usize) -> Circuit {
    match nth {
        0 => Circuit::new(2, 2).with([op("H", &[0]), op("Cx", &[0, 1]), op("Measure", &[0]).bit(0), op("Measure", &[1]).bit(1)]),
        1 => Circuit::new(3, 0).with([op("H", &[0]), op("Cx", &[0, 1]), op("Cx", &[1, 2]), op("P", &[2]).angles([PI / 3.0])]),
        2 => Circuit::new(3, 2).with([
            op("Ry", &[0]).angles([PI / 3.0]),
            op("T", &[0]),
            op("Barrier", &[0, 1, 2]),
            op("H", &[1]),
            op("Cx", &[1, 2]),
            op("Cx", &[0, 1]),
            op("H", &[0]),
            op("Measure", &[0]).bit(0),
            op("Measure", &[1]).bit(1),
            op("X", &[2]).when([1], "c1"),
            op("Z", &[2]).when([0], "c0"),
        ]),
        // Looks for 101: the sign of it is turned, then everything is mirrored.
        3 => {
            let all = |id: &str| (0..3).map(|wire| op(id, &[wire])).collect::<Vec<_>>();
            let ccz = || [op("Cp", &[1, 2]).angles([PI / 2.0]), op("Cx", &[0, 1]), op("Cp", &[1, 2]).angles([-PI / 2.0]), op("Cx", &[0, 1]), op("Cp", &[0, 2]).angles([PI / 2.0])];
            let mut ops = all("H");
            for _ in 0..2 {
                ops.push(op("X", &[1]));
                ops.extend(ccz());
                ops.push(op("X", &[1]));
                ops.push(op("Barrier", &[0, 1, 2]));
                ops.extend(all("H"));
                ops.extend(all("X"));
                ops.extend(ccz());
                ops.extend(all("X"));
                ops.extend(all("H"));
            }
            Circuit::new(3, 0).with(ops)
        }
        _ => {
            let mut ops = vec![op("X", &[0]), op("X", &[2]), op("Barrier", &[0, 1, 2, 3])];
            for wire in (0..4).rev() {
                ops.push(op("H", &[wire]));
                ops.extend((0..wire).rev().map(|own| op("Cp", &[own, wire]).angles([PI / f64::from(1 << (wire - own))])));
            }
            ops.extend([op("Swap", &[0, 3]), op("Swap", &[1, 2])]);
            Circuit::new(4, 0).with(ops)
        }
    }
}

pub struct Quantum {
    locale: Locale,
    began: bool,
    example: usize,
    wires: Nested<Wires>,
    balls: Nested<Balls>,
    cloud: Nested<Cloud>,
    density: Nested<Density>,
    shares: Shares,
    ties: Vec<Tied>,
    counts: Shares,
    many: usize,
    turn: u64,
}

#[derive(Clone, Debug)]
pub enum QuantumMsg {
    Wires(WiresMsg),
    Balls(BallsMsg),
    Cloud(CloudMsg),
    Density(DensityMsg),
    Example(usize),
    Measure,
}

const SHOTS: usize = 1024;
/// How often a qubit is read wrong, as on a real machine.
const WRONG: f64 = 0.03;

impl Quantum {
    pub fn new(locale: Locale) -> Quantum {
        let none = || Shares { all: Vec::new(), left: 0 };
        Quantum {
            began: false,
            example: 0,
            wires: Nested::new("wires", Wires::new(locale.clone(), "Obwód").changes().walks()),
            balls: Nested::new("balls", Balls::new(locale.clone())),
            cloud: Nested::new("cloud", Cloud::new(locale.clone())),
            density: Nested::new("density", Density::new(locale.clone())),
            shares: none(),
            ties: Vec::new(),
            counts: none(),
            many: 0,
            turn: 1,
            locale,
        }
    }

    pub fn begin(&mut self, cx: &mut Cx<QuantumMsg>) {
        if std::mem::replace(&mut self.began, true) {
            cx.draw = false;
            return;
        }
        self.example(0, cx);
    }

    fn example(&mut self, nth: usize, cx: &mut Cx<QuantumMsg>) {
        self.example = nth;
        self.wires.update(WiresMsg::Set(Rc::new(example(nth))), cx, QuantumMsg::Wires);
        let columns = self.wires.control.circuit().seats().1;
        // A measurement ends what is worth looking at; it is one step further.
        self.wires.update(WiresMsg::Step(if nth == 0 { 2 } else { columns }), cx, QuantumMsg::Wires);
        self.reckon(cx);
        self.measure();
    }

    /// The state after the steps that are done, and all that is read from it.
    fn reckon(&mut self, cx: &mut Cx<QuantumMsg>) {
        let circuit = self.wires.control.circuit();
        let (mut now, mut dice) = (State::new(circuit), Dice(0x5eed_1224));
        for op in self.wires.control.done() {
            now.step(op, &mut dice);
        }
        let wires = now.wires;
        self.many = wires;
        let parts: Vec<Part> = now.all.iter().enumerate().map(|(at, own)| Part { at, re: own[0], im: own[1] }).collect();
        let all = parts.iter().filter(|own| wires <= 4 || own.share() > 1e-6).map(|own| Share { phase: Some(own.phase()), ..Share::new(own.at, state(own.at, wires), own.share()) }).collect();
        self.shares = Shares::of(all, 32);
        self.ties = now.ties();
        let few: Vec<usize> = (0..wires.min(3)).collect();
        self.density.update(DensityMsg::Set(Rc::new(now.only(&few))), cx, QuantumMsg::Density);
        self.balls.update(BallsMsg::Set(Rc::new(now.balls())), cx, QuantumMsg::Balls);
        self.cloud.update(CloudMsg::Set { wires, parts: Rc::new(parts) }, cx, QuantumMsg::Cloud);
        cx.draw = true;
    }

    /// Runs what is done again and again and counts, with qubits read wrong at times.
    fn measure(&mut self) {
        self.turn += 1;
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15 ^ self.turn.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let (many, exact) = (1usize << self.many, self.shares.all.iter().map(|own| (own.at, own.share)).collect::<Vec<_>>());
        let mut counts = vec![0u64; many];
        for _ in 0..SHOTS {
            let mut left = dice.next();
            let mut at = exact.last().map_or(0, |own| own.0);
            for (own, share) in &exact {
                left -= share;
                if left < 0.0 {
                    at = *own;
                    break;
                }
            }
            for wire in 0..self.many {
                at ^= usize::from(dice.next() < WRONG) << wire;
            }
            counts[at] += 1;
        }
        let ideal = |at: usize| exact.iter().find(|own| own.0 == at).map_or(0.0, |own| own.1);
        let all = counts
            .iter()
            .enumerate()
            .map(|(at, times)| {
                let share = *times as f64 / SHOTS as f64;
                Share { ideal: Some(ideal(at)), error: Some((share * (1.0 - share) / SHOTS as f64).sqrt()), times: Some(*times), ..Share::new(at, state(at, self.many), share) }
            })
            .collect();
        self.counts = Shares::of(all, 16);
    }

    pub fn view(&self) -> Node<QuantumMsg> {
        let circuit = self.wires.control.circuit();
        parts::stack([
            parts::line([parts::switcher("Przykład".into(), NAMES.iter().enumerate().map(|(nth, says)| (None, (*says).into(), self.example == nth, QuantumMsg::Example(nth))))]),
            self.wires.view(QuantumMsg::Wires),
            parts::beside(
                320,
                [
                    parts::card("Szanse po tym kroku".into(), None).child(shares(&self.locale, "Szanse po tym kroku", &self.shares)).child(wheel(&self.locale)),
                    parts::card("Pojedyncze kubity".into(), None).child(self.balls.view(QuantumMsg::Balls)),
                    parts::card("Wszystkie stany naraz".into(), None).child(self.cloud.view(QuantumMsg::Cloud)),
                    parts::card("Splątanie".into(), None).child(ties(&self.locale, circuit.wires, &self.ties)),
                    parts::card(if circuit.wires > 3 { "Macierz gęstości, kubity q0-q2".into() } else { "Macierz gęstości".into() }, None).child(self.density.view(QuantumMsg::Density)),
                    parts::card("Pomiary".into(), Some(Button::new("Zmierz 1024 razy").icon("refresh").small().sends(QuantumMsg::Measure))).child(shares(&self.locale, "Pomiary", &self.counts)),
                ],
            ),
            text("tv-hint", "Szanse, kule i macierz liczy mały symulator na tej stronie. W pomiarach każdy kubit jest z szansą 3% odczytany źle."),
            boxed(""),
        ])
    }

    pub fn update(&mut self, message: QuantumMsg, cx: &mut Cx<QuantumMsg>) {
        match message {
            QuantumMsg::Wires(message) => {
                for (name, _) in self.wires.update(message, cx, QuantumMsg::Wires) {
                    if name == "change" || name == "step" {
                        self.reckon(cx);
                        self.measure();
                    }
                }
            }
            QuantumMsg::Balls(message) => drop(self.balls.update(message, cx, QuantumMsg::Balls)),
            QuantumMsg::Cloud(message) => drop(self.cloud.update(message, cx, QuantumMsg::Cloud)),
            QuantumMsg::Density(message) => drop(self.density.update(message, cx, QuantumMsg::Density)),
            QuantumMsg::Example(nth) => self.example(nth, cx),
            QuantumMsg::Measure => self.measure(),
        }
    }
}
