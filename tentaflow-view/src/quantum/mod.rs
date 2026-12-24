// =============================================================================
// File: tentaflow-view/src/quantum/mod.rs
// Purpose: What a quantum computer is shown with: the circuit that is built by
//          hand, the balls of single qubits, the ball of all states, chances and
//          measurements, the density matrix and what is entangled with what.
//          Nothing here computes a state; it comes from a simulator.
// =============================================================================

pub mod amplitudes;
pub mod balls;
pub mod circuit;
pub mod density;
pub mod shares;
pub mod ties;
mod turn;
pub mod wires;

pub use amplitudes::amplitudes;
pub use balls::{Balls, BallsMsg, Cloud, CloudMsg};
pub use circuit::{Circuit, Does, Gate, Op};
pub use density::{Density, DensityMsg};
pub use shares::{shares, wheel, Share, Shares};
pub use ties::{ties, Tied};
pub use wires::{Wires, WiresMsg};

/// Where the colours of a phase begin; half a turn further is the opposite one.
pub fn hue(phase: f64) -> f64 {
    (250.0 + phase.to_degrees()).rem_euclid(360.0)
}

/// How a state of all qubits is called: qubit 0 stands last, as on paper.
pub fn state(at: usize, wires: usize) -> String {
    format!("{at:0wide$b}", wide = wires.max(1))
}
