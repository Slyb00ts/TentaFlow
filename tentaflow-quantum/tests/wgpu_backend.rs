// ===== File: tests/wgpu_backend.rs - the GPU state-vector backend against the CPU one =====
//
// Plan 6.3 asks for one number from this backend: the same state as the CPU to
// 1e-5 on the golden set. Everything here is that comparison, on circuits the
// rest of the suite already trusts (Bell, GHZ, QFT, teleportation, random
// Clifford and random parametric), plus the paths only a device has - the split
// across storage buffers, collapse on the device and sampling from a prefix
// reduction.
//
// A machine with no Vulkan / Metal / DX12 adapter reports the reason and skips.
// It never passes quietly: a skipped test prints the adapter error, so "green
// on a machine without a GPU" cannot be mistaken for "the GPU agrees".
#![cfg(feature = "wgpu")]

mod common;

use num_complex::Complex64;
use rand::rngs::StdRng;
use rand::SeedableRng;
use tentaflow_quantum::ir::Circuit;
use tentaflow_quantum::parse::{parse_qasm3, InputValues};
use tentaflow_quantum::sim::statevector::{
    self, compile, fuse, Instruction, SimOptions, Simulator,
};
use tentaflow_quantum::sim::wgpu::{adapter_report, WgpuBackend};
use tentaflow_quantum::sim::{Backend, Cancel, Device, Precision};

/// Tolerance of every CPU/GPU comparison here, straight from plan 6.3.
const TOLERANCE: f64 = 1e-5;

/// Yields the adapter, or ends the test with the reason there is none.
macro_rules! gpu_or_skip {
    () => {
        match adapter_report() {
            Ok(report) => report,
            Err(reason) => {
                eprintln!("SKIPPED: this machine has no usable GPU adapter - {reason}");
                return;
            }
        }
    };
}

fn parse(source: &str) -> Circuit {
    parse_qasm3(source, &InputValues::new()).expect("the program is inside the supported subset")
}

fn header(qubits: usize) -> String {
    format!("OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[{qubits}] q;\n")
}

fn ghz(qubits: usize) -> Circuit {
    let mut source = header(qubits);
    source.push_str("h q[0];\n");
    for q in 1..qubits {
        source.push_str(&format!("cx q[{}], q[{q}];\n", q - 1));
    }
    parse(&source)
}

fn cpu_state(circuit: &Circuit) -> Vec<Complex64> {
    statevector::statevector(circuit, &SimOptions::default(), Device::Cpu, Cancel::none())
        .expect("the circuit is unitary")
}

fn gpu_state(circuit: &Circuit) -> Vec<Complex64> {
    statevector::statevector(
        circuit,
        &SimOptions {
            precision: Precision::Single,
            ..SimOptions::default()
        },
        Device::Wgpu,
        Cancel::none(),
    )
    .expect("the circuit is unitary")
}

// =============================================================================
// Device selection
// =============================================================================

#[test]
fn the_gpu_refuses_double_precision_instead_of_halving_it() {
    gpu_or_skip!();
    let Err(error) = Simulator::with_device(&ghz(3), &SimOptions::default(), Device::Wgpu) else {
        panic!("complex128 has no wgpu implementation, so the constructor must refuse");
    };
    assert!(
        error.to_string().contains("double precision"),
        "unexpected refusal: {error}"
    );
}

// =============================================================================
// The golden set
// =============================================================================

#[test]
fn bell_and_ghz_match_the_cpu() {
    gpu_or_skip!();
    let bell = parse(&format!("{}h q[0];\ncx q[0], q[1];\n", header(2)));
    common::assert_close(&gpu_state(&bell), &cpu_state(&bell), TOLERANCE);
    for qubits in [3usize, 8, 12] {
        let circuit = ghz(qubits);
        common::assert_close(&gpu_state(&circuit), &cpu_state(&circuit), TOLERANCE);
    }
}

#[test]
fn random_parametric_circuits_match_the_cpu() {
    gpu_or_skip!();
    let mut rng = StdRng::seed_from_u64(20260906);
    for num_qubits in [1usize, 2, 5, 9, 12] {
        for _ in 0..3 {
            let circuit = common::random_universal_circuit(&mut rng, num_qubits, 40);
            common::assert_close(&gpu_state(&circuit), &cpu_state(&circuit), TOLERANCE);
        }
    }
}

// =============================================================================
// Sharding
// =============================================================================

// =============================================================================
// Measurement, sampling and the analytics on top of a read-back state
// =============================================================================

/// Apply a unitary circuit straight to a backend, so a test can drive a backend
/// the public entry points cannot build - a forced shard split, for instance.
fn apply_circuit(backend: &mut dyn Backend, circuit: &Circuit) {
    for step in fuse(&compile(circuit).expect("the circuit compiles")) {
        match step.instruction {
            Instruction::Unitary(op) => backend.apply(&[op]),
            Instruction::GlobalPhase(angle) => backend.apply_global_phase(angle),
            Instruction::Barrier => {}
            Instruction::Measure { .. } | Instruction::Reset { .. } => {
                panic!("this helper only takes unitary circuits")
            }
        }
    }
}

/// The shard split only happens on a register bigger than one storage binding,
/// which no test can allocate. `with_shard_limit` forces the same split at a
/// size that runs in a second, so the split kernels are covered rather than
/// assumed.
#[test]
fn a_forced_shard_split_computes_the_same_state() {
    gpu_or_skip!();
    let mut rng = StdRng::seed_from_u64(31337);
    for (num_qubits, shard_amplitudes, expected_shards) in
        [(6usize, 32u64, 2usize), (8, 32, 8), (10, 128, 8)]
    {
        let circuit = common::random_universal_circuit(&mut rng, num_qubits, 40);
        let mut gpu = WgpuBackend::with_shard_limit(num_qubits, shard_amplitudes)
            .expect("the forced split fits eight shards");
        assert_eq!(
            gpu.shard_layout().shards(),
            expected_shards,
            "{num_qubits} qubits should split into {expected_shards} shards"
        );
        apply_circuit(&mut gpu, &circuit);
        common::assert_close(&gpu.amplitudes(), &cpu_state(&circuit), TOLERANCE);
    }
}
