// =============================================================================
// File: tentaflow-view/src/tests_quantum.rs
// Purpose: Circuits are built by hand, with keys and with a press; what is shown of
//          a state says what it is.
// =============================================================================

use std::f64::consts::PI;
use std::rc::Rc;

use crate::node::{Event, On, Phase};
use crate::paper::Desk;
use crate::quantum::balls::Part;
use crate::quantum::circuit::{angle, angle_says};
use crate::quantum::wires::Held;
use crate::quantum::{hue, shares, state, ties, Balls, BallsMsg, Circuit, Cloud, CloudMsg, Density, DensityMsg, Does, Gate, Op, Share, Shares, Tied, Wires, WiresMsg};
use crate::Locale;

fn gate(id: &str) -> Does {
    Does::Gate(Gate::of(id).expect("is a gate"))
}

fn op(id: &str, on: &[usize]) -> Op {
    Op::new(Does::of(id).expect("is known"), on)
}

fn bell() -> Circuit {
    Circuit::new(2, 2).with([op("H", &[0]), op("Cx", &[0, 1]), op("Measure", &[0]).bit(0), op("Measure", &[1]).bit(1)])
}

/// What stands where: the name, the column and the wires.
fn stands(circuit: &Circuit) -> Vec<(&'static str, usize, Vec<usize>)> {
    circuit.seats().0.iter().map(|own| (circuit.ops[own.op].does.id(), own.column, circuit.ops[own.op].on.clone())).collect()
}

// ---- the circuit ----------------------------------------------------------------

#[test]
fn a_gate_stands_in_the_first_free_column() {
    let circuit = Circuit::new(3, 1).with([op("H", &[0]), op("H", &[1]), op("Cx", &[0, 2]), op("X", &[1]), op("H", &[2])]);
    let columns: Vec<usize> = circuit.seats().0.iter().map(|own| own.column).collect();
    // The line from q0 to q2 lies over q1, so nothing stands under it.
    assert_eq!(columns, [0, 0, 1, 2, 2]);
    assert_eq!(circuit.seats().1, 3);
}

#[test]
fn the_way_down_to_the_bits_crosses_nothing() {
    let circuit = Circuit::new(2, 2).with([op("Measure", &[0]).bit(0), op("Measure", &[1]).bit(1), op("H", &[0])]);
    assert_eq!(circuit.seats().0.iter().map(|own| own.column).collect::<Vec<_>>(), [0, 1, 1]);
}

#[test]
fn what_waits_for_a_bit_stands_after_it_is_written() {
    let circuit = Circuit::new(2, 1).with([op("H", &[0]), op("Measure", &[0]).bit(0), op("X", &[1]).when([0], "c0")]);
    assert_eq!(circuit.seats().0[2].column, 2);
}

#[test]
fn gates_come_and_go_and_move() {
    let mut circuit = Circuit::new(2, 0);
    let h = circuit.add(gate("H"), 1, 0).expect("there is room");
    circuit.add(gate("Cx"), 1, 1).expect("the other wire is above");
    assert_eq!(stands(&circuit), [("H", 0, vec![1]), ("Cx", 1, vec![1, 0])]);
    assert!(circuit.shift(h, 1, 0, 0) && stands(&circuit)[0] == ("H", 0, vec![0]));
    // Behind the other one.
    assert!(circuit.shift(h, 0, 1, 2));
    assert_eq!(stands(&circuit), [("Cx", 0, vec![1, 0]), ("H", 1, vec![1])]);
    assert!(!circuit.shift(h, 1, 2, 0), "there is no third wire");
    assert_eq!(Circuit::new(1, 0).add(gate("Cx"), 0, 0), None, "one wire is not enough");
    circuit.remove(&[h]);
    assert_eq!(circuit.ops.len(), 1);
}

#[test]
fn a_measurement_finds_its_bit() {
    let mut circuit = Circuit::new(2, 0);
    circuit.add(Does::Measure, 0, 0);
    circuit.add(Does::Measure, 1, 0);
    // The bit of its own wire is taken, and so is the next one.
    let again = circuit.add(Does::Measure, 0, 4).and_then(|id| circuit.nth(id)).expect("there is room");
    assert_eq!((again, circuit.ops[again].bit), (2, Some(2)));
    assert_eq!(circuit.bits, 3);
}

#[test]
fn the_last_wire_goes_only_when_it_is_empty() {
    let mut circuit = Circuit::new(2, 0).with([op("H", &[0]), op("Barrier", &[0, 1])]);
    assert!(circuit.shrinks());
    circuit.shrink();
    assert_eq!(circuit.ops[1].on, [0]);
    circuit.grow();
    circuit.push(op("H", &[1]));
    assert!(!circuit.shrinks());
}

#[test]
fn angles_are_written_as_people_write_them() {
    for (says, value) in [("π/2", PI / 2.0), ("pi / 4", PI / 4.0), ("-3π/4", -0.75 * PI), ("−π", -PI), ("0,5", 0.5), ("2(1+3)", 8.0), ("π - 1", PI - 1.0), ("1e", f64::NAN), ("", f64::NAN), ("π/0", f64::NAN), ("2..3", f64::NAN)] {
        match angle(says) {
            Some(own) => assert!((own - value).abs() < 1e-12, "{says}: {own}"),
            None => assert!(value.is_nan(), "{says}"),
        }
    }
    for (value, says) in [(0.0, "0"), (PI, "π"), (-PI / 2.0, "−π/2"), (3.0 * PI / 4.0, "3π/4"), (2.0 * PI, "2π")] {
        assert_eq!(angle_says(value), says);
    }
    // What is said is read back as the same.
    for nth in -32..=32 {
        let value = f64::from(nth) * PI / 16.0;
        assert!((angle(&angle_says(value)).expect("reads its own") - value).abs() < 5e-3, "{}", angle_says(value));
    }
}

// ---- built by hand --------------------------------------------------------------

fn desk() -> Desk<Wires> {
    let mut desk = Desk::new(Wires::new(Locale::default(), "Circuit").changes().walks());
    desk.send(WiresMsg::Set(Rc::new(bell())));
    desk.given.clear();
    desk
}

/// The middle of a place on the sheet.
fn at(row: usize, column: usize) -> Event {
    Event { in_x: 75.0 + column as f64 * 50.0, in_y: 31.0 + row as f64 * 46.0, own: true, phase: Phase::Move, ..Event::default() }
}

fn drag(desk: &mut Desk<Wires>, held: Held, phases: &[Phase]) {
    for phase in phases {
        desk.send(WiresMsg::Drag { held, event: Rc::new(Event { phase: *phase, x: 300.0, y: 200.0, in_x: 10.0, in_y: 12.0, ..Event::default() }) });
    }
}

#[test]
fn a_gate_is_carried_from_the_palette() {
    let mut desk = desk();
    assert_eq!(desk.paper.having("tv-gate").len(), 4);
    drag(&mut desk, Held::New(gate("X")), &[Phase::Start, Phase::Move]);
    assert_eq!(desk.paper.having("tv-carried").len(), 1);
    assert_eq!(desk.paper.having("tv-wires__lands").len(), 0);
    let sheet = desk.paper.having("tv-wires__sheet")[0];
    desk.event(sheet, On::Over, at(1, 0));
    let lands = desk.paper.having("tv-wires__lands")[0];
    assert_eq!((desk.paper.place(lands, "x"), desk.paper.place(lands, "y")), (55.0, 57.0));
    drag(&mut desk, Held::New(gate("X")), &[Phase::End]);
    assert!(desk.paper.having("tv-carried").is_empty() && desk.paper.having("tv-wires__lands").is_empty());
    assert_eq!(stands(desk.control.circuit()), [("H", 0, vec![0]), ("X", 0, vec![1]), ("Cx", 1, vec![0, 1]), ("Measure", 2, vec![0]), ("Measure", 3, vec![1])]);
    assert_eq!(desk.given.iter().map(|own| own.0).collect::<Vec<_>>(), ["change"]);
    desk.send(WiresMsg::Undo);
    assert_eq!(desk.control.circuit().ops.len(), 4);
    desk.send(WiresMsg::Redo);
    assert_eq!(desk.control.circuit().ops.len(), 5);
}

#[test]
fn what_is_let_go_beside_the_circuit_changes_nothing() {
    let mut desk = desk();
    let id = desk.control.circuit().ops[0].id;
    let sheet = desk.paper.having("tv-wires__sheet")[0];
    drag(&mut desk, Held::Old(id), &[Phase::Start, Phase::Move]);
    assert_eq!(desk.paper.having("is-moved").len(), 1);
    desk.event(sheet, On::Over, at(1, 3));
    desk.event(sheet, On::Over, Event { phase: Phase::Cancel, ..Event::default() });
    drag(&mut desk, Held::Old(id), &[Phase::End]);
    assert_eq!(*desk.control.circuit(), bell());
    assert!(desk.given.is_empty() && desk.paper.having("is-moved").is_empty());
}

#[test]
fn a_gate_is_picked_and_put_down_with_a_press() {
    let mut desk = desk();
    let pick = desk.paper.having("tv-gate-pick").into_iter().find(|id| desk.paper.attr(*id, "aria-label").starts_with("RY:")).expect("is on the palette");
    desk.press(pick);
    assert_eq!(desk.paper.attr(pick, "aria-pressed"), "true");
    assert_eq!(desk.paper.having("tv-wires__hint").len(), 1);
    let sheet = desk.paper.having("tv-wires__sheet")[0];
    desk.event(sheet, On::Press, at(1, 0));
    assert_eq!(stands(desk.control.circuit())[1], ("Ry", 0, vec![1]));
    // It has an angle, so it is asked about at once.
    assert_eq!(desk.words("tv-gate-asks__title"), ["RY"]);
    desk.send(WiresMsg::Angle { nth: 0, says: "3π/".into() });
    assert_eq!(desk.paper.having("tv-gate-asks__wrong").len(), 1);
    desk.send(WiresMsg::Angle { nth: 0, says: "3π/4".into() });
    assert!(desk.paper.having("tv-gate-asks__wrong").is_empty() || desk.paper.has(desk.paper.having("tv-gate-asks__wrong")[0], "is-leaving"));
    assert_eq!(desk.control.circuit().ops[1].angles, [0.75 * PI]);
    desk.send(WiresMsg::Close);
    assert!(desk.paper.having("tv-gate-asks").iter().all(|id| desk.paper.has(*id, "is-leaving")));
}

#[test]
fn one_long_pull_of_an_angle_is_one_step_back() {
    let mut desk = desk();
    desk.send(WiresMsg::Pick(gate("Rx")));
    let sheet = desk.paper.having("tv-wires__sheet")[0];
    desk.event(sheet, On::Press, at(1, 0));
    for nth in 1..9 {
        desk.send(WiresMsg::Slide { nth: 0, value: f64::from(nth) * 0.3 });
    }
    assert!((desk.control.circuit().ops[1].angles[0] - 2.4).abs() < 1e-9);
    desk.send(WiresMsg::Undo);
    assert_eq!(desk.control.circuit().ops[1].angles, [PI / 2.0]);
    desk.send(WiresMsg::Undo);
    assert_eq!(desk.control.circuit().ops.len(), 4);
}

#[test]
fn it_is_built_with_the_keyboard() {
    let mut desk = desk();
    desk.send(WiresMsg::Set(Rc::new(Circuit::new(2, 0))));
    let sheet = desk.paper.having("tv-wires__sheet")[0];
    let mut key = |name: &str| desk.event(sheet, On::Key, Event { text: name.into(), ..Event::default() });
    for name in ["h", "ArrowRight", "c", "ArrowRight", "m", "ArrowDown", "m"] {
        key(name);
    }
    assert_eq!(stands(desk.control.circuit()), [("H", 0, vec![0]), ("Cx", 1, vec![0, 1]), ("Measure", 2, vec![0]), ("Measure", 3, vec![1])]);
    assert_eq!(desk.words("tv-wires__says"), ["Kubit 1, krok 4: Pomiar q1 → c1"]);
    desk.event(sheet, On::Key, Event { text: "Delete".into(), ..Event::default() });
    desk.event(sheet, On::Key, Event { text: "z".into(), command: true, ..Event::default() });
    assert_eq!(desk.control.circuit().ops.len(), 4);
}

#[test]
fn the_wires_of_a_gate_change_places() {
    let mut desk = desk();
    let id = desk.control.circuit().ops[1].id;
    desk.send(WiresMsg::Choose { id, more: false });
    assert_eq!(desk.words("tv-gate-asks__title"), ["CX"]);
    desk.send(WiresMsg::On { nth: 0, wire: 1 });
    assert_eq!(desk.control.circuit().ops[1].on, [1, 0], "the other one goes where this one was");
    desk.send(WiresMsg::Swap);
    desk.send(WiresMsg::Copy);
    assert_eq!(desk.control.circuit().ops.len(), 5);
    desk.send(WiresMsg::Remove);
    assert_eq!(*desk.control.circuit(), {
        let mut same = desk.control.circuit().clone();
        same.ops = bell().ops;
        same
    });
}

#[test]
fn it_is_walked_step_by_step() {
    let mut desk = desk();
    desk.send(WiresMsg::Step(1));
    assert_eq!(desk.control.done().len(), 1);
    assert_eq!(desk.words("tv-walk__what"), ["H q0"]);
    assert_eq!(desk.paper.having("is-later").len(), 3);
    desk.send(WiresMsg::Play);
    desk.wait();
    assert_eq!(desk.control.done().len(), 2);
    desk.wait();
    assert_eq!(desk.control.done().len(), 3);
    desk.wait();
    assert_eq!(desk.control.done().len(), 4);
    assert!(desk.later.is_empty(), "it stops at the end");
    // From the end it begins again.
    desk.send(WiresMsg::Play);
    assert_eq!(desk.control.done().len(), 0);
    desk.send(WiresMsg::Play);
    desk.wait();
    assert_eq!(desk.control.done().len(), 0, "stopped is stopped");
}

#[test]
fn what_nobody_may_change_is_only_walked() {
    let mut desk = Desk::new(Wires::new(Locale::default(), "Circuit").walks());
    desk.send(WiresMsg::Set(Rc::new(bell())));
    assert!(desk.paper.having("tv-gate-pick").is_empty() && desk.paper.having("tv-wires__bar").is_empty());
    let sheet = desk.paper.having("tv-wires__sheet")[0];
    desk.event(sheet, On::Press, at(1, 1));
    assert_eq!(desk.control.done().len(), 2);
    desk.event(sheet, On::Key, Event { text: "x".into(), ..Event::default() });
    let id = desk.control.circuit().ops[0].id;
    desk.send(WiresMsg::Choose { id, more: false });
    assert_eq!(desk.words("tv-gate-asks__title"), ["H"]);
    assert!(desk.paper.having("tv-gate-asks__foot").is_empty());
    desk.send(WiresMsg::Remove);
    assert_eq!(*desk.control.circuit(), bell());
}

// ---- what is read from a state --------------------------------------------------

#[test]
fn a_ball_goes_to_its_state_and_leaves_a_trail() {
    let mut desk = Desk::new(Balls::new(Locale::default()));
    desk.send(BallsMsg::Set(Rc::new(vec![[0.0, 0.0, 1.0], [0.0, 0.0, 1.0]])));
    assert_eq!(desk.words("tv-ball__says"), ["Szansa na 1: 0%", "Szansa na 1: 0%"]);
    desk.send(BallsMsg::Set(Rc::new(vec![[1.0, 0.0, 0.0], [0.0, 0.0, 0.0]])));
    let mut frames = 0;
    while !desk.later.is_empty() {
        desk.wait();
        frames += 1;
    }
    assert_eq!(frames, 26);
    assert_eq!(desk.paper.having("tv-ball__trail").len(), 2);
    assert_eq!(desk.words("tv-ball__says"), ["Szansa na 1: 50%", "Szansa na 1: 50%"]);
    // Only the second one has no state of its own.
    assert_eq!(desk.words("tv-tag"), ["splątany"]);
}

#[test]
fn the_cloud_says_what_is_in_it() {
    let mut desk = Desk::new(Cloud::new(Locale::default()));
    let half = 0.5f64.sqrt();
    desk.send(CloudMsg::Set { wires: 3, parts: Rc::new(vec![Part { at: 0, re: half, im: 0.0 }, Part { at: 3, re: 0.0, im: 0.0 }, Part { at: 7, re: 0.0, im: half }]) });
    let marks = desk.paper.having("tv-cloud__mark");
    assert_eq!(marks.iter().map(|id| desk.paper.attr(*id, "aria-label").replace('\u{a0}', " ")).collect::<Vec<_>>(), ["000: 50,0%, faza 0", "111: 50,0%, faza π/2"]);
    assert_eq!(hue(0.0), 250.0);
    assert_eq!(state(5, 4), "0101");
}

#[test]
fn bars_stand_in_the_order_of_their_states() {
    let all = vec![Share::new(3, "11", 0.4), Share::new(0, "00", 0.5), Share { ideal: Some(0.2), error: Some(0.01), times: Some(102), ..Share::new(1, "01", 0.1) }];
    let own = Shares::of(all, 2);
    assert_eq!((own.all.iter().map(|own| own.at).collect::<Vec<_>>(), own.left), (vec![0, 3], 1));
    struct Page;
    impl crate::Control for Page {
        type Msg = ();
        fn view(&self) -> crate::Node<()> {
            shares(&Locale::default(), "Counts", &Shares { all: vec![Share { ideal: Some(0.5), error: Some(0.02), times: Some(480), ..Share::new(0, "00", 0.46875) }], left: 3 })
        }
        fn update(&mut self, _: (), _: &mut crate::Cx<()>) {}
    }
    let desk = Desk::new(Page);
    let one = desk.paper.having("tv-odds__one")[0];
    assert_eq!(desk.paper.attr(one, "aria-label").replace('\u{a0}', " "), "00: 47%, 480 razy ± 2,0%, bez szumu 50%");
    assert_eq!(desk.words("tv-odds__foot"), ["bez szumu i 3 mniej prawdopodobnych"]);
}

#[test]
fn entangled_pairs_are_named() {
    struct Page(Vec<Tied>);
    impl crate::Control for Page {
        type Msg = ();
        fn view(&self) -> crate::Node<()> {
            ties(&Locale::default(), 3, &self.0)
        }
        fn update(&mut self, _: (), _: &mut crate::Cx<()>) {}
    }
    let desk = Desk::new(Page(vec![Tied { one: 0, two: 1, knows: 2.0, tied: 1.0 }, Tied { one: 1, two: 2, knows: 0.0, tied: 0.0 }]));
    assert_eq!(desk.words("tv-tied__one"), ["q0 · q1 100% splątania, 2,00 bitu"]);
    assert_eq!(desk.paper.having("is-tied").len(), 2);
    assert_eq!(Desk::new(Page(Vec::new())).words("tv-tied__none"), ["Kubity są od siebie niezależne"]);
}

#[test]
fn a_matrix_is_a_table_and_a_town() {
    let mut desk = Desk::new(Density::new(Locale::default()));
    desk.send(DensityMsg::Set(Rc::new(vec![[0.5, 0.0], [0.0, -0.5], [0.0, 0.5], [0.5, 0.0]])));
    assert_eq!(desk.words("tv-density__cell"), ["0,50", "", "", "0,50"]);
    desk.send(DensityMsg::Other(true));
    assert_eq!(desk.words("tv-density__cell"), ["", "−0,50", "0,50", ""]);
    desk.send(DensityMsg::Town(true));
    assert_eq!(desk.paper.having("tv-town__side").len(), 12);
    desk.send(DensityMsg::Set(Rc::new(vec![[1.0, 0.0]; 3])));
    assert_eq!(desk.words("tv-density__none"), ["Brak danych o macierzy"]);
}
