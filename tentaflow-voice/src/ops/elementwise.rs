// =============================================================================
// Plik: ops/elementwise.rs
// Opis: Element-wise operacje (Add/Sub/Mul/Div/Pow/Sqrt) - wszystkie z SIMD.
// =============================================================================

use wide::f32x8;

/// out[i] = a[i] + b[i] - z SIMD
pub fn add(a: &[f32], b: &[f32], out: &mut [f32]) {
    debug_assert_eq!(a.len(), b.len());
    debug_assert_eq!(a.len(), out.len());
    let n = a.len();
    let simd_chunks = n / 8;
    for i in 0..simd_chunks {
        let off = i * 8;
        let va = f32x8::from([a[off], a[off+1], a[off+2], a[off+3], a[off+4], a[off+5], a[off+6], a[off+7]]);
        let vb = f32x8::from([b[off], b[off+1], b[off+2], b[off+3], b[off+4], b[off+5], b[off+6], b[off+7]]);
        let r = (va + vb).to_array();
        out[off..off+8].copy_from_slice(&r);
    }
    for i in (simd_chunks * 8)..n {
        out[i] = a[i] + b[i];
    }
}

/// In-place: a[i] += b[i]
pub fn add_inplace(a: &mut [f32], b: &[f32]) {
    debug_assert_eq!(a.len(), b.len());
    let n = a.len();
    let simd_chunks = n / 8;
    for i in 0..simd_chunks {
        let off = i * 8;
        let va = f32x8::from([a[off], a[off+1], a[off+2], a[off+3], a[off+4], a[off+5], a[off+6], a[off+7]]);
        let vb = f32x8::from([b[off], b[off+1], b[off+2], b[off+3], b[off+4], b[off+5], b[off+6], b[off+7]]);
        let r = (va + vb).to_array();
        a[off..off+8].copy_from_slice(&r);
    }
    for i in (simd_chunks * 8)..n {
        a[i] += b[i];
    }
}

/// out[i] = a[i] * b[i] - z SIMD
pub fn mul(a: &[f32], b: &[f32], out: &mut [f32]) {
    debug_assert_eq!(a.len(), b.len());
    debug_assert_eq!(a.len(), out.len());
    let n = a.len();
    let simd_chunks = n / 8;
    for i in 0..simd_chunks {
        let off = i * 8;
        let va = f32x8::from([a[off], a[off+1], a[off+2], a[off+3], a[off+4], a[off+5], a[off+6], a[off+7]]);
        let vb = f32x8::from([b[off], b[off+1], b[off+2], b[off+3], b[off+4], b[off+5], b[off+6], b[off+7]]);
        let r = (va * vb).to_array();
        out[off..off+8].copy_from_slice(&r);
    }
    for i in (simd_chunks * 8)..n {
        out[i] = a[i] * b[i];
    }
}

/// In-place: a[i] *= b[i]
pub fn mul_inplace(a: &mut [f32], b: &[f32]) {
    debug_assert_eq!(a.len(), b.len());
    let n = a.len();
    let simd_chunks = n / 8;
    for i in 0..simd_chunks {
        let off = i * 8;
        let va = f32x8::from([a[off], a[off+1], a[off+2], a[off+3], a[off+4], a[off+5], a[off+6], a[off+7]]);
        let vb = f32x8::from([b[off], b[off+1], b[off+2], b[off+3], b[off+4], b[off+5], b[off+6], b[off+7]]);
        let r = (va * vb).to_array();
        a[off..off+8].copy_from_slice(&r);
    }
    for i in (simd_chunks * 8)..n {
        a[i] *= b[i];
    }
}

/// In-place: a[i] *= scalar
pub fn mul_scalar_inplace(a: &mut [f32], scalar: f32) {
    let n = a.len();
    let simd_chunks = n / 8;
    let s = f32x8::splat(scalar);
    for i in 0..simd_chunks {
        let off = i * 8;
        let va = f32x8::from([a[off], a[off+1], a[off+2], a[off+3], a[off+4], a[off+5], a[off+6], a[off+7]]);
        let r = (va * s).to_array();
        a[off..off+8].copy_from_slice(&r);
    }
    for i in (simd_chunks * 8)..n {
        a[i] *= scalar;
    }
}

/// out[i] = sqrt(a[i] + eps) - element-wise
pub fn sqrt_with_eps(a: &mut [f32], eps: f32) {
    for v in a.iter_mut() {
        *v = (*v + eps).sqrt();
    }
}

/// L2 norm in-place: a[i] = a[i] / ||a||
pub fn l2_normalize(a: &mut [f32]) {
    let norm: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-12 {
        let inv = 1.0 / norm;
        mul_scalar_inplace(a, inv);
    }
}
