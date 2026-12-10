// =============================================================================
// Plik: ops/linear.rs
// Opis: Linear layer - matvec + bias. Wrapper nad matmul::matvec_f32_simd.
// =============================================================================

use super::matmul::matvec_f32_simd;

/// Linear layer: out = W * x
/// weights shape: [out_dim, in_dim]
pub fn linear(weights: &[f32], x: &[f32], in_dim: usize, out_dim: usize, out: &mut [f32]) {
    matvec_f32_simd(weights, x, out_dim, in_dim, out);
}

/// Linear layer z bias: out = W * x + b
pub fn linear_bias(
    weights: &[f32],
    bias: &[f32],
    x: &[f32],
    in_dim: usize,
    out_dim: usize,
    out: &mut [f32],
) {
    debug_assert_eq!(bias.len(), out_dim);
    matvec_f32_simd(weights, x, out_dim, in_dim, out);
    for i in 0..out_dim {
        out[i] += bias[i];
    }
}
