// ===== File: tentaquant/keyframes.rs - the recorded evolution of a run =====
//
// A T1 run may record one [`StateKeyframe`] per gate (plan §13.6, "record
// evolution"): Bloch vectors, purity, the reduced density matrices of the
// gate's qubits, the heaviest amplitudes with the partners the gate mixed them
// with, and the heaviest bitstring probabilities. The browser interpolates
// between two keyframes exactly, which is why a frame carries the gate matrix
// and the partner amplitudes and not just a picture of the state.
//
// Two consumers, one producer:
//   * live - each frame goes out on the run stream as it is computed, so the
//     run view animates while the run is still executing;
//   * afterwards - the whole series is stored as ONE CBOR artifact in the
//     lab's content store and `runs.keyframes_sha256` points at it, so a
//     reader who never held the stream replays the same evolution.
//
// The conversion below is the ONLY place the crate's `Keyframe` becomes a wire
// `StateKeyframe`. Complex numbers travel as `[re, im]` rather than as the
// crate's `{re, im}` struct: it halves the CBOR of a 4×4 density matrix and it
// is what the browser's typed-array readers already expect.

use anyhow::{anyhow, Result};
use num_complex::Complex64;
use tentaflow_protocol::tentaquant::{
    KeyframeAmplitude, KeyframeGate, KeyframePair, KeyframePartner, KeyframeProbability,
    StateKeyframe,
};
use tentaflow_quantum::sim::statevector::{Keyframe, KeyframeOptions, PairSelection};

fn complex(value: Complex64) -> [f64; 2] {
    [value.re, value.im]
}

fn complexes(values: &[Complex64]) -> Vec<[f64; 2]> {
    values.iter().copied().map(complex).collect()
}

/// Wire form of one keyframe the simulator produced.
pub fn to_wire(frame: &Keyframe) -> StateKeyframe {
    StateKeyframe {
        step: frame.step as u32,
        gate: frame.gate.as_ref().map(|gate| KeyframeGate {
            name: gate.name.clone(),
            qubits: gate.qubits.iter().map(|q| *q as u32).collect(),
            matrix: complexes(&gate.matrix),
        }),
        bloch: frame.bloch.clone(),
        purity: frame.purity.clone(),
        pairs: frame
            .pairs
            .iter()
            .map(|pair| KeyframePair {
                qubits: [pair.qubits.0 as u32, pair.qubits.1 as u32],
                rho: complexes(&pair.rho),
                mutual_information: pair.mutual_information,
                concurrence: pair.concurrence,
            })
            .collect(),
        top: frame
            .top
            .iter()
            .map(|group| KeyframeAmplitude {
                index: group.index as u64,
                amplitude: complex(group.amplitude),
                partners: group
                    .partners
                    .iter()
                    .map(|(index, amplitude)| KeyframePartner {
                        index: *index as u64,
                        amplitude: complex(*amplitude),
                    })
                    .collect(),
            })
            .collect(),
        probs_top: frame
            .probs_top
            .iter()
            .map(|(bitstring, probability)| KeyframeProbability {
                bitstring: bitstring.clone(),
                probability: *probability,
            })
            .collect(),
    }
}

/// Keyframe budget of one run, from the options the caller sent. Unknown pair
/// selections fall back to the gate's own qubits - the default of plan §13.6,
/// and the only selection whose cost does not grow with the register.
pub fn options(top_k: u32, probs_top: u32, pairs: &str) -> KeyframeOptions {
    KeyframeOptions {
        pairs: match pairs {
            "none" => PairSelection::None,
            "all" => PairSelection::All,
            _ => PairSelection::GateQubits,
        },
        top_k: top_k as usize,
        probs_top: probs_top as usize,
    }
}

/// The whole series as ONE CBOR document, the artifact stored in the content
/// store. Same codec as the protocol frames, so a keyframe read back from the
/// store decodes into exactly the value that was streamed.
pub fn encode_bundle(frames: &[StateKeyframe]) -> Result<Vec<u8>> {
    tentaflow_protocol::cbor::encode(&frames).map_err(|e| anyhow!("keyframe bundle encode: {e}"))
}

/// Reads a stored series back.
pub fn decode_bundle(bytes: &[u8]) -> Result<Vec<StateKeyframe>> {
    tentaflow_protocol::cbor::decode::<Vec<StateKeyframe>>(bytes)
        .map_err(|e| anyhow!("keyframe bundle decode: {e}"))
}
