// ===== File: tests/runtime_contract.rs - limits, error paths and wire serialisation of the IR =====

use tentaflow_quantum::error::Error;
use tentaflow_quantum::gate::Gate;
use tentaflow_quantum::ir::Circuit;
use tentaflow_quantum::sim::statevector::{self, SimOptions};
use tentaflow_quantum::sim::{Cancel, Device};

fn bell_with_measurement() -> Circuit {
    let mut circuit = Circuit::new();
    circuit.add_qubit_register("q", 2).unwrap();
    circuit.add_clbit_register("c", 2).unwrap();
    circuit.push_gate(Gate::H, &[0]).unwrap();
    circuit.push_gate(Gate::Cx, &[0, 1]).unwrap();
    circuit.push_measure(0, 0).unwrap();
    circuit.push_measure(1, 1).unwrap();
    circuit
}

#[test]
fn a_circuit_wider_than_the_limit_is_refused_before_allocation() {
    let mut circuit = Circuit::new();
    circuit.add_qubit_register("q", 12).unwrap();
    let options = SimOptions {
        max_qubits: 8,
        ..SimOptions::default()
    };
    match statevector::statevector(&circuit, &options, Device::Cpu, Cancel::none()).unwrap_err() {
        Error::TooManyQubits { qubits, limit } => {
            assert_eq!(qubits, 12);
            assert_eq!(limit, 8);
        }
        other => panic!("unexpected error {other}"),
    }
}

#[test]
fn the_same_seed_gives_the_same_counts() {
    let circuit = bell_with_measurement();
    let options = SimOptions {
        seed: 12345,
        ..SimOptions::default()
    };
    let first = statevector::run(&circuit, &options, Device::Cpu, 5000, Cancel::none()).unwrap();
    let second = statevector::run(&circuit, &options, Device::Cpu, 5000, Cancel::none()).unwrap();
    assert_eq!(first.counts, second.counts);
    let other = statevector::run(
        &circuit,
        &SimOptions {
            seed: 999,
            ..options
        },
        Device::Cpu,
        5000,
        Cancel::none(),
    )
    .unwrap();
    assert_ne!(first.counts, other.counts);
    assert_eq!(first.counts.values().sum::<u64>(), 5000);
    assert_eq!(first.counts.keys().count(), 2);
}
