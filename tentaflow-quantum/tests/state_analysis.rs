// ===== File: tests/state_analysis.rs - stepping, fractional gates, keyframes and entanglement measures =====

mod common;

use num_complex::Complex64;
use tentaflow_quantum::gate::Gate;
use tentaflow_quantum::ir::Circuit;
use tentaflow_quantum::sim::statevector::{SimOptions, Simulator};
use tentaflow_quantum::sim::Device;

/// A bare `cx` is the smallest gate whose Cayley branch search lands off the
/// principal branch. |00> sits in its `+1` eigenspace, so the amplitude there
/// must not move at all while the slider crosses the gate; before the eigenphase
/// was folded into `(-pi, pi]` it wound a whole turn (1, -i, -1, +i, 1) between
/// the endpoints - invisible in every probability, plain in a phase-coloured
/// amplitude bar.
#[test]
fn a_bare_cx_never_winds_the_phase_of_the_state_it_leaves_alone() {
    let mut circuit = Circuit::new();
    circuit.add_qubit_register("q", 2).unwrap();
    circuit.push_gate(Gate::Cx, &[0, 1]).unwrap();
    let mut simulator =
        Simulator::with_device(&circuit, &SimOptions::default(), Device::Cpu).unwrap();

    for twentieth in 0..=20 {
        let t = twentieth as f64 / 20.0;
        let state = simulator.step_fraction(t).unwrap();
        assert!(
            (state[0] - Complex64::new(1.0, 0.0)).norm() < 1e-12,
            "amp[0] at t = {t} is {}, not 1",
            state[0]
        );
    }

    let full = simulator.step_fraction(1.0).unwrap();
    assert!(simulator.step());
    common::assert_close(&full, &simulator.amplitudes(), 1e-12);
}
