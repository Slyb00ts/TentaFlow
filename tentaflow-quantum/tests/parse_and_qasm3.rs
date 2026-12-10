// ===== File: tests/parse_and_qasm3.rs - subset coverage, diagnostics and canonical round trips =====

mod common;

use rand::rngs::StdRng;
use rand::SeedableRng;
use tentaflow_quantum::error::Error;
use tentaflow_quantum::ir::Circuit;
use tentaflow_quantum::parse::{parse_qasm3, InputValues};

fn roundtrip(circuit: &Circuit) {
    let text = circuit.to_qasm3();
    let reparsed = parse_qasm3(&text, &InputValues::new())
        .unwrap_or_else(|error| panic!("canonical output does not parse: {error}\n{text}"));
    assert_eq!(
        &reparsed, circuit,
        "round trip changed the circuit:\n{text}"
    );
    assert_eq!(reparsed.to_qasm3(), text, "emission is not idempotent");
}

#[test]
fn random_circuits_round_trip_through_canonical_text() {
    let mut rng = StdRng::seed_from_u64(31337);
    for num_qubits in 1..=4 {
        for _ in 0..10 {
            let circuit = common::random_universal_circuit(&mut rng, num_qubits, 20);
            roundtrip(&circuit);
        }
    }
}

#[test]
fn the_parser_panic_on_logic_operators_becomes_an_error() {
    let error = parse_qasm3(
        "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[1] q;\nbit[2] c;\nif (c[0] == 1 && c[1] == 0) { x q[0]; }\n",
        &InputValues::new(),
    )
    .unwrap_err();
    assert!(
        matches!(error, Error::ParserPanic { .. }),
        "unexpected error {error}"
    );
}
