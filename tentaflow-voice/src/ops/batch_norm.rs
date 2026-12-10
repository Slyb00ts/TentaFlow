// =============================================================================
// Plik: ops/batch_norm.rs
// Opis: BatchNorm1D inference forward pass.
//       y[c, t] = gamma[c] * (x[c, t] - running_mean[c]) / sqrt(running_var[c] + eps) + beta[c]
//
//       W praktyce dla speedup pre-computujemy: scale = gamma / sqrt(var + eps)
//       i shift = beta - scale * mean, wtedy: y = scale * x + shift.
// =============================================================================

/// Parametry BatchNorm1D pre-obliczone do formy affine: y = scale*x + shift
pub struct BatchNorm1dFused {
    pub num_features: usize,
    pub scale: Vec<f32>,
    pub shift: Vec<f32>,
}

impl BatchNorm1dFused {
    /// Fuzuje gamma/beta/mean/var w scale i shift.
    pub fn new(gamma: &[f32], beta: &[f32], mean: &[f32], var: &[f32], eps: f32) -> Self {
        let n = gamma.len();
        assert_eq!(beta.len(), n);
        assert_eq!(mean.len(), n);
        assert_eq!(var.len(), n);

        let mut scale = vec![0.0_f32; n];
        let mut shift = vec![0.0_f32; n];
        for c in 0..n {
            let s = gamma[c] / (var[c] + eps).sqrt();
            scale[c] = s;
            shift[c] = beta[c] - s * mean[c];
        }

        Self {
            num_features: n,
            scale,
            shift,
        }
    }

    /// Aplikuje in-place: y[c, t] = scale[c] * y[c, t] + shift[c]
    /// dla tensora o shape [num_features, length]
    pub fn apply(&self, data: &mut [f32], length: usize) {
        debug_assert_eq!(data.len(), self.num_features * length);
        for c in 0..self.num_features {
            let s = self.scale[c];
            let b = self.shift[c];
            let offset = c * length;
            for t in 0..length {
                data[offset + t] = s * data[offset + t] + b;
            }
        }
    }
}
