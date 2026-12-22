// ===== File: tests/gate_algebra.rs - gate matrices, adjoints, powers and single-qubit fusion =====

mod common;

use num_complex::Complex64;
use rand::rngs::StdRng;
use rand::SeedableRng;
use tentaflow_quantum::gate::Gate;
use tentaflow_quantum::linalg;
use tentaflow_quantum::sim::statevector::{compile, fuse, statevector, SimOptions};
use tentaflow_quantum::sim::{Cancel, Device};

fn all_gates() -> Vec<Gate> {
    vec![
        Gate::Id,
        Gate::X,
        Gate::Y,
        Gate::Z,
        Gate::H,
        Gate::S,
        Gate::Sdg,
        Gate::T,
        Gate::Tdg,
        Gate::Sx,
        Gate::SxDg,
        Gate::P(0.7),
        Gate::Rx(0.7),
        Gate::Ry(-1.3),
        Gate::Rz(2.1),
        Gate::U(0.3, 0.4, 0.5),
        Gate::Cx,
        Gate::Cy,
        Gate::Cz,
        Gate::Ch,
        Gate::Swap,
        Gate::Cp(1.1),
        Gate::Crx(0.9),
        Gate::Cry(-0.4),
        Gate::Crz(1.7),
        Gate::Cu(0.3, 0.4, 0.5, 0.6),
    ]
}

fn identity(dim: usize) -> Vec<Complex64> {
    linalg::identity(dim)
}

#[test]
fn every_gate_matrix_is_unitary() {
    for gate in all_gates() {
        let matrix = gate.matrix();
        let dim = matrix.dim();
        let product = linalg::matmul(
            matrix.as_slice(),
            &linalg::dagger(matrix.as_slice(), dim),
            dim,
        );
        common::assert_close(&product, &identity(dim), 1e-12);
    }
}

#[test]
fn fusing_single_qubit_gates_keeps_the_state() {
    let mut rng = StdRng::seed_from_u64(9090);
    for _ in 0..20 {
        let circuit = common::random_universal_circuit(&mut rng, 4, 40);
        let program = compile(&circuit).unwrap();
        let fused = fuse(&program);
        assert!(fused.len() <= program.len());
        let state = statevector(
            &circuit,
            &SimOptions::default(),
            Device::Cpu,
            Cancel::none(),
        )
        .unwrap();
        common::assert_close(&state, &common::dense_state(&circuit), 1e-11);
    }
}
