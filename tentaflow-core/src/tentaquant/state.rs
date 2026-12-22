// ===== File: tentaquant/state.rs - reduced quantities of a run's state, on demand =====
//
// Plan §13.6 keeps the entanglement map cheap by recording only the pairs a
// gate touched, and answers the full map - every pair, the whole register - as
// a REQUEST (`StateQuery`). This is that request.
//
// It has two sources and they are not interchangeable, which is why the answer
// says which one it came from:
//
//   * the STORED FINAL STATE. Every quantity is computed here and now, so any
//     pair can be asked for, and the numbers are the crate's own - the same
//     functions the browser tier calls, so a query and a keyframe of the same
//     state agree bit for bit.
//   * the LAST KEYFRAME, for a run that recorded its evolution but stored no
//     state. A frame carries what was recorded and nothing more: a pair the
//     run never computed cannot be reconstructed from it, so the answer holds
//     the recorded subset rather than silently filling it with zeros.
//
// A run with neither is an error, not an empty answer: "no entanglement" and
// "nothing was stored" must never look the same.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::path::Path;

use anyhow::{anyhow, Result};
use num_complex::Complex64;
use tentaflow_protocol::tentaquant::{
    KeyframePair, KeyframeProbability, StateKeyframe, RUN_STATE_QUERY_MAX_PAIRS,
};
use tentaflow_quantum::sim::analysis;
use tentaflow_quantum::sim::statevector::bitstring;

use super::runs::{self, StoredState};
use crate::db::DbPool;

/// Where an answer came from, as the wire names it.
pub const SOURCE_STATE: &str = "state";
pub const SOURCE_KEYFRAME: &str = "keyframe";

/// One answer to a state query.
#[derive(Debug, Clone, PartialEq)]
pub struct StateAnswer {
    pub source: &'static str,
    pub step: u32,
    pub num_qubits: u32,
    pub bloch: Vec<[f64; 3]>,
    pub purity: Vec<f64>,
    pub pairs: Vec<KeyframePair>,
    pub probs_top: Vec<KeyframeProbability>,
}

/// Why a query could not be answered. `Missing` is its own outcome and not an
/// empty answer: "nothing was stored" and "no entanglement" must never look
/// the same to a reader.
pub enum StateQueryError {
    Invalid(String),
    Missing,
    Internal(anyhow::Error),
}

/// The whole query as ONE blocking step: pick the source, read it and reduce
/// it.
///
/// It belongs on a blocking thread - reading the state artifact and computing
/// up to [`RUN_STATE_QUERY_MAX_PAIRS`] reduced density matrices are both
/// passes over 2^n amplitudes, which is not work an async reactor thread may
/// do.
pub fn answer(
    pool: &DbPool,
    data_dir: &Path,
    run_id: &str,
    keyframes_sha256: Option<&str>,
    pairs: &[[u32; 2]],
    top_k: u32,
) -> std::result::Result<StateAnswer, StateQueryError> {
    if let Some(stored) =
        runs::stored_state(pool, data_dir, run_id).map_err(StateQueryError::Internal)?
    {
        let selection = requested_pairs(stored.num_qubits, pairs)
            .map_err(|e| StateQueryError::Invalid(e.to_string()))?;
        return from_state(&stored, &selection, top_k).map_err(StateQueryError::Internal);
    }
    let frames = match keyframes_sha256 {
        Some(sha256) => {
            runs::stored_keyframes(data_dir, sha256).map_err(StateQueryError::Internal)?
        }
        None => Vec::new(),
    };
    frames
        .last()
        .map(|frame| from_keyframe(frame, pairs, top_k))
        .ok_or(StateQueryError::Missing)
}

/// The pairs a request asks for: the ones it named, or every pair of the
/// register when it named none.
///
/// Each pair is a pass over the state vector, so "all" is bounded - an
/// unbounded `all` on a wide register is a request that never returns, which
/// is a refusal the caller can act on rather than a timeout.
pub fn requested_pairs(num_qubits: u32, asked: &[[u32; 2]]) -> Result<Vec<(usize, usize)>> {
    let n = num_qubits as usize;
    if asked.is_empty() {
        let total = n * n.saturating_sub(1) / 2;
        if total > RUN_STATE_QUERY_MAX_PAIRS {
            return Err(anyhow!(
                "every pair of {num_qubits} qubits is {total} reduced density matrices, over the \
                 {RUN_STATE_QUERY_MAX_PAIRS} this query allows; ask for the pairs you need"
            ));
        }
        let mut pairs = Vec::with_capacity(total);
        for i in 0..n {
            for j in (i + 1)..n {
                pairs.push((i, j));
            }
        }
        return Ok(pairs);
    }
    if asked.len() > RUN_STATE_QUERY_MAX_PAIRS {
        return Err(anyhow!(
            "a state query asks for at most {RUN_STATE_QUERY_MAX_PAIRS} pairs"
        ));
    }
    asked
        .iter()
        .map(|[i, j]| {
            let (i, j) = (*i as usize, *j as usize);
            if i >= n || j >= n {
                return Err(anyhow!(
                    "qubit pair ({i}, {j}) is outside a register of {num_qubits} qubits"
                ));
            }
            if i == j {
                return Err(anyhow!("a qubit pair must name two different qubits"));
            }
            Ok((i, j))
        })
        .collect()
}

/// Everything §13.6 draws, computed from the stored final state.
pub fn from_state(
    state: &StoredState,
    pairs: &[(usize, usize)],
    top_k: u32,
) -> Result<StateAnswer> {
    let n = state.num_qubits as usize;
    let bloch =
        analysis::bloch_vectors(&state.amplitudes, n).map_err(|e| anyhow!("bloch vectors: {e}"))?;
    let purity = analysis::purity_from_bloch(&bloch);
    let mut computed = Vec::with_capacity(pairs.len());
    for (i, j) in pairs {
        let rho = analysis::reduced_density_matrix(&state.amplitudes, n, &[*i, *j])
            .map_err(|e| anyhow!("reduced density matrix of ({i}, {j}): {e}"))?;
        computed.push(KeyframePair {
            qubits: [*i as u32, *j as u32],
            rho: rho.iter().map(|v| [v.re, v.im]).collect(),
            mutual_information: analysis::mutual_information(&state.amplitudes, n, *i, *j)
                .map_err(|e| anyhow!("mutual information of ({i}, {j}): {e}"))?,
            concurrence: analysis::concurrence(&state.amplitudes, n, *i, *j)
                .map_err(|e| anyhow!("concurrence of ({i}, {j}): {e}"))?,
        });
    }
    Ok(StateAnswer {
        source: SOURCE_STATE,
        // A stored final state carries no step index - it IS the end of the
        // program - so the answer says 0 rather than inventing a position in
        // a timeline this source does not have.
        step: 0,
        num_qubits: state.num_qubits,
        bloch,
        purity,
        pairs: computed,
        probs_top: top_probabilities(&state.amplitudes, n, top_k as usize),
    })
}

/// The same answer out of a recorded frame - restricted to what that frame
/// holds. `asked` empty means "every pair", and for a frame that is every pair
/// it recorded.
pub fn from_keyframe(frame: &StateKeyframe, asked: &[[u32; 2]], top_k: u32) -> StateAnswer {
    let pairs = frame
        .pairs
        .iter()
        .filter(|pair| {
            asked.is_empty()
                || asked
                    .iter()
                    .any(|[i, j]| pair.qubits == [*i, *j] || pair.qubits == [*j, *i])
        })
        .cloned()
        .collect();
    let mut probs_top = frame.probs_top.clone();
    if top_k > 0 {
        probs_top.truncate(top_k as usize);
    }
    StateAnswer {
        source: SOURCE_KEYFRAME,
        step: frame.step,
        num_qubits: frame.bloch.len() as u32,
        bloch: frame.bloch.clone(),
        purity: frame.purity.clone(),
        pairs,
        probs_top,
    }
}

/// The heaviest `k` outcome probabilities, biggest first.
///
/// A bounded min-heap over INDICES, rendered afterwards: a state at the
/// storage ceiling is millions of amplitudes and `k` reaches
/// [`tentaflow_protocol::tentaquant::RUN_STATE_QUERY_TOP_K_MAX`], so neither
/// collecting them all nor shifting a sorted window per candidate is
/// acceptable - this is `O(n log k)` with `k` entries live. Equal probabilities keep the lower index, which is the lower
/// bitstring, so two queries of one state answer in the same order.
///
/// The heap is keyed on the probability's BIT PATTERN, which orders positive
/// finite floats exactly as the floats do, so the comparison needs no wrapper
/// type and cannot be tripped by a NaN - the loop filters those out.
fn top_probabilities(
    amplitudes: &[Complex64],
    num_qubits: usize,
    k: usize,
) -> Vec<KeyframeProbability> {
    if k == 0 {
        return Vec::new();
    }
    // `(Reverse(bits), index)`: the heap's MAXIMUM is the smallest
    // probability and, among equals, the largest index - exactly the entry to
    // evict.
    let mut heap: BinaryHeap<(Reverse<u64>, usize)> = BinaryHeap::with_capacity(k + 1);
    for (index, amplitude) in amplitudes.iter().enumerate() {
        let probability = amplitude.norm_sqr();
        if !probability.is_finite() || probability <= 0.0 {
            continue;
        }
        let candidate = (Reverse(probability.to_bits()), index);
        if heap.len() == k {
            match heap.peek() {
                Some(worst) if candidate >= *worst => continue,
                _ => {
                    heap.pop();
                }
            }
        }
        heap.push(candidate);
    }
    let mut top = heap.into_vec();
    // Ascending on this key is descending probability, then ascending index.
    top.sort_unstable();
    top.into_iter()
        .map(|(Reverse(bits), index)| KeyframeProbability {
            bitstring: bitstring(index, num_qubits),
            probability: f64::from_bits(bits),
        })
        .collect()
}
