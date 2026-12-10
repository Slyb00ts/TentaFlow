// ===== File: tests/golden_circuits.rs - analytic golden states and the dense-matrix cross check =====

mod common;

use std::f64::consts::{PI, TAU};

use num_complex::Complex64;
use rand::rngs::StdRng;
use rand::SeedableRng;
use tentaflow_quantum::parse::{parse_qasm3, InputValues};
use tentaflow_quantum::sim::statevector::{self, SimOptions};
use tentaflow_quantum::sim::{Cancel, Device};

fn parse(source: &str) -> tentaflow_quantum::ir::Circuit {
    parse_qasm3(source, &InputValues::new()).expect("the program is inside the supported subset")
}

fn header(qubits: usize) -> String {
    format!("OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[{qubits}] q;\n")
}

fn final_state(source: &str) -> Vec<Complex64> {
    let circuit = parse(source);
    let simulated = statevector::statevector(
        &circuit,
        &SimOptions::default(),
        Device::Cpu,
        Cancel::none(),
    )
    .unwrap();
    common::assert_close(&simulated, &common::dense_state(&circuit), 1e-12);
    simulated
}

fn qft_source(n: usize) -> String {
    let mut source = header(n);
    for j in (0..n).rev() {
        source.push_str(&format!("h q[{j}];\n"));
        for k in 0..j {
            let angle = PI / (1u64 << (j - k)) as f64;
            source.push_str(&format!("cp({angle}) q[{k}], q[{j}];\n"));
        }
    }
    for i in 0..n / 2 {
        source.push_str(&format!("swap q[{i}], q[{}];\n", n - 1 - i));
    }
    source
}

#[test]
fn qft_state_amplitudes_carry_the_expected_phases() {
    // Prepare |5> and transform it: amplitude k must be exp(2 pi i * 5 k / 8)/sqrt(8).
    let mut source = header(3);
    source.push_str("x q[0];\nx q[2];\n");
    source.push_str(&qft_source(3)[header(3).len()..]);
    let state = final_state(&source);
    let norm = 1.0 / (8.0f64).sqrt();
    let expected: Vec<Complex64> = (0..8)
        .map(|k| Complex64::from_polar(norm, TAU * (5 * k) as f64 / 8.0))
        .collect();
    common::assert_close(&state, &expected, 1e-12);
}

#[test]
fn simulator_agrees_with_the_dense_reference_on_random_circuits() {
    let mut rng = StdRng::seed_from_u64(20260903);
    for num_qubits in 1..=4 {
        for _ in 0..12 {
            let circuit = common::random_universal_circuit(&mut rng, num_qubits, 24);
            let simulated = statevector::statevector(
                &circuit,
                &SimOptions::default(),
                Device::Cpu,
                Cancel::none(),
            )
            .unwrap();
            common::assert_close(&simulated, &common::dense_state(&circuit), 1e-11);
            let unitary =
                statevector::circuit_unitary(&circuit, &SimOptions::default(), Device::Cpu)
                    .unwrap();
            common::assert_close(&unitary, &common::dense_unitary(&circuit), 1e-11);
        }
    }
}
