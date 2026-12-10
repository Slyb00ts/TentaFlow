// ===== File: golden_encoder.rs - GPU vs CPU reference for encoder attention =====
// Covers attn_full (bidirectional and causal with q_offset), the attention
// kernel the Whisper encoder depends on. Skips cleanly without a CUDA device.

use std::sync::Arc;

use forge_hal::{gpu, PoolSizes};
use forge_hal::{DevBuffer, Device, Pool};
use forge_kernels::Kernels;
use forge_types::MemKind;
use half::f16;

fn device() -> Option<Arc<dyn Device>> {
    match gpu::open(
        0,
        PoolSizes {
            weights: 256 << 20,
            kv_cache: 64 << 20,
            activations: 64 << 20,
            kv_page_size: 256 << 10,
        },
    ) {
        Ok(d) => Some(d),
        Err(e) => {
            eprintln!("skipping CUDA golden tests: {e}");
            None
        }
    }
}

fn fill(i: usize) -> f32 {
    ((i * 37 % 19) as f32 - 9.0) * 0.05
}

fn upload_f16(dev: &dyn Device, vals: &[f32]) -> DevBuffer {
    let host: Vec<f16> = vals.iter().map(|&v| f16::from_f32(v)).collect();
    let bytes: Vec<u8> = bytemuck::cast_slice(&host).to_vec();
    let buf = dev
        .alloc(bytes.len(), MemKind::Device, Pool::Weights)
        .unwrap();
    dev.write(&bytes, &buf, 0).unwrap();
    buf
}

fn download_f16(dev: &dyn Device, buf: &DevBuffer, n: usize) -> Vec<f32> {
    let mut bytes = vec![0u8; n * 2];
    dev.read(buf, 0, &mut bytes).unwrap();
    bytes
        .chunks_exact(2)
        .map(|c| f16::from_le_bytes([c[0], c[1]]).to_f32())
        .collect()
}

fn max_abs_err(got: &[f32], want: &[f32]) -> f32 {
    got.iter()
        .zip(want)
        .map(|(g, w)| (g - w).abs())
        .fold(0.0, f32::max)
}

fn quantize(vals: &[f32]) -> Vec<f32> {
    vals.iter().map(|&v| f16::from_f32(v).to_f32()).collect()
}

#[allow(clippy::too_many_arguments)]
fn attn_full_ref(
    q: &[f32],
    k: &[f32],
    v: &[f32],
    n_q: usize,
    heads: usize,
    head_dim: usize,
    n_kv: usize,
    causal: bool,
    q_offset: usize,
    scale: f32,
) -> Vec<f32> {
    let mut out = vec![0.0f32; n_q * heads * head_dim];
    for t in 0..n_q {
        let limit = if causal {
            (q_offset + t + 1).min(n_kv)
        } else {
            n_kv
        };
        for h in 0..heads {
            let qv = &q[(t * heads + h) * head_dim..(t * heads + h + 1) * head_dim];
            let mut scores = vec![0.0f32; limit];
            for (p, s) in scores.iter_mut().enumerate() {
                let kv = &k[(p * heads + h) * head_dim..(p * heads + h + 1) * head_dim];
                *s = qv.iter().zip(kv).map(|(a, b)| a * b).sum::<f32>() * scale;
            }
            let m = scores.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
            let exp: Vec<f32> = scores.iter().map(|s| (s - m).exp()).collect();
            let denom: f32 = exp.iter().sum();
            let o = &mut out[(t * heads + h) * head_dim..(t * heads + h + 1) * head_dim];
            for (p, &e) in exp.iter().enumerate() {
                let vv = &v[(p * heads + h) * head_dim..(p * heads + h + 1) * head_dim];
                for (oi, &vi) in o.iter_mut().zip(vv) {
                    *oi += e / denom * vi;
                }
            }
        }
    }
    out
}

#[test]
fn attn_full_matches_reference() {
    let Some(dev) = device() else { return };
    let kernels = Kernels::load(dev.clone()).unwrap();
    let stream = dev.create_stream().unwrap();

    let (heads, head_dim, n_kv) = (4usize, 64usize, 37usize);
    let scale = 1.0 / (head_dim as f32).sqrt();
    let k = quantize(&(0..n_kv * heads * head_dim).map(fill).collect::<Vec<_>>());
    let v = quantize(
        &(0..n_kv * heads * head_dim)
            .map(|i| fill(i + 7))
            .collect::<Vec<_>>(),
    );
    let kb = upload_f16(dev.as_ref(), &k);
    let vb = upload_f16(dev.as_ref(), &v);

    // Bidirectional, multiple query rows (encoder case).
    let n_q = n_kv;
    let q = quantize(
        &(0..n_q * heads * head_dim)
            .map(|i| fill(i + 3))
            .collect::<Vec<_>>(),
    );
    let qb = upload_f16(dev.as_ref(), &q);
    let ob = upload_f16(dev.as_ref(), &vec![0.0; n_q * heads * head_dim]);
    kernels
        .attn_full_f16(
            &ob, &qb, &kb, &vb, n_q, heads, heads, head_dim, n_kv, false, 0, scale, &stream,
        )
        .unwrap();
    dev.synchronize().unwrap();
    let got = download_f16(dev.as_ref(), &ob, n_q * heads * head_dim);
    let want = attn_full_ref(&q, &k, &v, n_q, heads, head_dim, n_kv, false, 0, scale);
    assert!(max_abs_err(&got, &want) < 0.02, "bidirectional");

    // Single-query causal with q_offset (decode case): only the first
    // q_offset+1 keys are admitted.
    let q1 = quantize(
        &(0..heads * head_dim)
            .map(|i| fill(i + 9))
            .collect::<Vec<_>>(),
    );
    let q1b = upload_f16(dev.as_ref(), &q1);
    let o1b = upload_f16(dev.as_ref(), &vec![0.0; heads * head_dim]);
    let q_offset = 20usize;
    kernels
        .attn_full_f16(
            &o1b,
            &q1b,
            &kb,
            &vb,
            1,
            heads,
            heads,
            head_dim,
            q_offset + 1,
            true,
            q_offset,
            scale,
            &stream,
        )
        .unwrap();
    dev.synchronize().unwrap();
    let got1 = download_f16(dev.as_ref(), &o1b, heads * head_dim);
    let want1 = attn_full_ref(
        &q1,
        &k,
        &v,
        1,
        heads,
        head_dim,
        q_offset + 1,
        true,
        q_offset,
        scale,
    );
    assert!(max_abs_err(&got1, &want1) < 0.02, "causal decode");
}
