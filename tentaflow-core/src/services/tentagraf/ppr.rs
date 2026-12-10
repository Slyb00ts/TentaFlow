// ===== File: services/tentagraf/ppr.rs - Personalized PageRank over the TentaGraf adjacency =====
//
// Power iteration of `pi = (1 - d) * r + d * W^T pi`, where `r` is the
// personalization (reset) vector built from the seed weights and `W` splits a
// node's mass over its edges in proportion to their weights. A node without
// edges (a passage with no entity, an isolated entity) cannot pass its mass
// on, so that mass goes back to the reset vector - the sum stays 1 and a
// dangling seed does not leak probability.
//
// Example:
//   let scores = personalized_pagerank(&csr, &[(seed, 1.0)], 0.5, 100, 1e-10);

use super::csr::Csr;

/// Stationary distribution of the walk, indexed by node. `seeds` are
/// `(node, weight)` pairs forming the reset vector: indices outside the graph
/// and weights that are not positive (or NaN) are ignored, a node named twice
/// gets the sum of its weights, and the result is normalized to sum 1. With no
/// valid seed the reset vector is uniform (plain PageRank). `damping` is the
/// probability of following an edge, `1 - damping` of a reset. Iteration stops
/// after `max_iters` steps or once the L1 change of a step drops below
/// `tolerance`.
pub fn personalized_pagerank(
    csr: &Csr,
    seeds: &[(usize, f64)],
    damping: f64,
    max_iters: usize,
    tolerance: f64,
) -> Vec<f64> {
    let n = csr.node_count();
    if n == 0 {
        return Vec::new();
    }
    let damping = damping.clamp(0.0, 1.0);

    let mut reset = vec![0.0f64; n];
    let mut weight_sum = 0.0f64;
    for &(node, weight) in seeds {
        if node >= n || weight.is_nan() || weight <= 0.0 || !weight.is_finite() {
            continue;
        }
        reset[node] += weight;
        weight_sum += weight;
    }
    if weight_sum > 0.0 {
        reset.iter_mut().for_each(|r| *r /= weight_sum);
    } else {
        reset.iter_mut().for_each(|r| *r = 1.0 / n as f64);
    }

    let degrees: Vec<f64> = (0..n).map(|u| csr.weighted_degree(u)).collect();
    let mut pi = reset.clone();
    let mut next = vec![0.0f64; n];
    for _ in 0..max_iters {
        next.iter_mut().for_each(|x| *x = 0.0);
        let mut dangling = 0.0f64;
        for (u, &mass) in pi.iter().enumerate() {
            if degrees[u] <= 0.0 {
                dangling += mass;
                continue;
            }
            let share = damping * mass / degrees[u];
            for (&v, &w) in csr.neighbors(u).iter().zip(csr.neighbor_weights(u)) {
                next[v] += share * w;
            }
        }
        let to_reset = (1.0 - damping) + damping * dangling;
        for (x, &r) in next.iter_mut().zip(&reset) {
            *x += to_reset * r;
        }
        let change: f64 = next.iter().zip(&pi).map(|(a, b)| (a - b).abs()).sum();
        std::mem::swap(&mut pi, &mut next);
        if change < tolerance {
            break;
        }
    }
    pi
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    /// One edge, reset on node 0, d = 0.5: pi0 = 0.5 + 0.5 * pi1 and
    /// pi1 = 0.5 * pi0, so pi = (2/3, 1/3).
    #[test]
    fn a_single_edge_has_the_closed_form_distribution() {
        let csr = Csr::from_undirected(2, &[(0, 1, 1.0)]);
        let pi = personalized_pagerank(&csr, &[(0, 1.0)], 0.5, 200, 1e-14);
        close(pi[0], 2.0 / 3.0);
        close(pi[1], 1.0 / 3.0);
    }
}
