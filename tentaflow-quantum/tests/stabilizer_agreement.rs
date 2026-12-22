// ===== File: tests/stabilizer_agreement.rs - the tableau must reproduce the state vector =====

mod common;

use rand::rngs::StdRng;
use rand::SeedableRng;
use tentaflow_quantum::grade;
use tentaflow_quantum::sim::stabilizer;
use tentaflow_quantum::sim::statevector::{self, SimOptions};
use tentaflow_quantum::sim::{Cancel, Device};

#[test]
fn stabilizer_and_statevector_agree_on_random_clifford_circuits() {
    let mut rng = StdRng::seed_from_u64(90210);
    for num_qubits in 1..=4 {
        for round in 0..8u64 {
            let circuit = common::random_clifford_circuit(&mut rng, num_qubits, 20);
            assert!(
                circuit.is_clifford(),
                "generator produced a non-Clifford gate"
            );
            let options = SimOptions {
                seed: 1000 + round,
                ..SimOptions::default()
            };
            let shots = 30_000;
            let exact =
                statevector::run(&circuit, &options, Device::Cpu, shots, Cancel::none()).unwrap();
            let tableau = stabilizer::run(&circuit, &options, shots, Cancel::none()).unwrap();
            let distance = grade::total_variation_distance(&exact.counts, &tableau.counts).unwrap();
            assert!(
                distance < 0.03,
                "TVD {distance} between state vector and tableau on {num_qubits} qubits"
            );
        }
    }
}
