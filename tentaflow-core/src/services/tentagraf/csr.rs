// ===== File: services/tentagraf/csr.rs - compressed sparse row adjacency of the TentaGraf =====
//
// The graph Personalized PageRank walks: entity and passage nodes numbered
// 0..n, every undirected edge stored as two directed entries.
// `offsets[u]..offsets[u + 1]` is the range of node `u`'s neighbours in
// `targets` / `weights`. Built once per graph version from the tables
// (`retrieve::GraphIndex`) and shared read-only by every search of that
// version.

/// Weighted adjacency in CSR form. `offsets` has `node_count + 1` entries;
/// `targets` and `weights` run in parallel, one entry per directed edge.
#[derive(Debug, Clone, PartialEq)]
pub struct Csr {
    offsets: Vec<usize>,
    targets: Vec<usize>,
    weights: Vec<f64>,
}

impl Csr {
    /// Builds the adjacency of an undirected graph with `node_count` nodes from
    /// `(a, b, weight)` edges. Each edge is entered in both directions;
    /// self-loops, edges naming a node outside the range and weights that are
    /// not finite and positive carry no mass in PageRank, so they are left out.
    /// Neighbours of a node come in edge order, which keeps the walk
    /// deterministic for a given edge list.
    pub fn from_undirected(node_count: usize, edges: &[(usize, usize, f64)]) -> Csr {
        let usable = |&&(a, b, w): &&(usize, usize, f64)| {
            a != b && a < node_count && b < node_count && w.is_finite() && w > 0.0
        };
        let mut degree = vec![0usize; node_count];
        for &(a, b, _) in edges.iter().filter(usable) {
            degree[a] += 1;
            degree[b] += 1;
        }
        let mut offsets = Vec::with_capacity(node_count + 1);
        offsets.push(0);
        for d in &degree {
            offsets.push(offsets.last().copied().unwrap_or(0) + d);
        }
        let total = offsets[node_count];
        let mut cursor = offsets[..node_count].to_vec();
        let mut targets = vec![0usize; total];
        let mut weights = vec![0.0f64; total];
        for &(a, b, w) in edges.iter().filter(usable) {
            for (from, to) in [(a, b), (b, a)] {
                let at = cursor[from];
                targets[at] = to;
                weights[at] = w;
                cursor[from] += 1;
            }
        }
        Csr {
            offsets,
            targets,
            weights,
        }
    }

    pub fn node_count(&self) -> usize {
        self.offsets.len() - 1
    }

    /// Directed entries (twice the number of undirected edges).
    pub fn entry_count(&self) -> usize {
        self.targets.len()
    }

    pub fn neighbors(&self, u: usize) -> &[usize] {
        &self.targets[self.offsets[u]..self.offsets[u + 1]]
    }

    /// Weights of `neighbors(u)`, in the same order.
    pub fn neighbor_weights(&self, u: usize) -> &[f64] {
        &self.weights[self.offsets[u]..self.offsets[u + 1]]
    }

    /// Sum of the weights of `u`'s edges: the denominator of a step's split.
    pub fn weighted_degree(&self, u: usize) -> f64 {
        self.neighbor_weights(u).iter().sum()
    }

    /// Bytes the adjacency holds, for the memory budget of the graph cache.
    pub fn heap_bytes(&self) -> usize {
        self.offsets.len() * std::mem::size_of::<usize>()
            + self.targets.len() * std::mem::size_of::<usize>()
            + self.weights.len() * std::mem::size_of::<f64>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_undirected_edge_is_entered_both_ways() {
        let csr = Csr::from_undirected(4, &[(0, 1, 2.0), (1, 2, 3.0), (0, 0, 9.0), (2, 7, 1.0)]);
        assert_eq!(csr.node_count(), 4);
        // The self-loop and the edge to a node outside the range are dropped.
        assert_eq!(csr.entry_count(), 4);
        assert_eq!(csr.neighbors(0), &[1]);
        assert_eq!(csr.neighbors(1), &[0, 2]);
        assert_eq!(csr.neighbor_weights(1), &[2.0, 3.0]);
        assert_eq!(csr.neighbors(2), &[1]);
        assert!(csr.neighbors(3).is_empty());
        assert_eq!(csr.weighted_degree(1), 5.0);
    }

    #[test]
    fn edges_without_mass_are_left_out() {
        let csr = Csr::from_undirected(2, &[(0, 1, 0.0), (0, 1, -1.0), (0, 1, f64::NAN)]);
        assert_eq!(csr.entry_count(), 0);
        assert!(csr.neighbors(0).is_empty());
    }
}
