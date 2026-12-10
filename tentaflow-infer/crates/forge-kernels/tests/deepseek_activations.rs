// ===== File: deepseek_activations.rs - kernele aktywacji DeepSeeka V4 na GPU =====
//
// Pięć operacji, których nie ma w pozostałych architekturach. Referencje CPU są
// tu powtórzone celowo: te same wzory zostały wcześniej przypięte do
// implementacji autorów modelu na prawdziwych wagach
// (`forge-formats/tests/deepseek_v4_attention.rs`), więc zgodność kernela z
// referencją CPU domyka łańcuch aż do modelu.

use std::sync::Arc;

use forge_hal::cuda::PoolSizes;
use forge_hal::{DevBuffer, Device, Pool};
use forge_kernels::Kernels;
use forge_types::MemKind;
use half::f16;

/// Te kernele są w PTX, więc biegną wyłącznie na CUDA. Na maszynie bez niej
/// test nie ma czego sprawdzić i mówi to wprost, zamiast wywalać cały zestaw.
fn device() -> Option<Arc<dyn Device>> {
    forge_hal::gpu::open(
        0,
        PoolSizes {
            weights: 64 << 20,
            kv_cache: 16 << 20,
            activations: 64 << 20,
            kv_page_size: 256 << 10,
        },
    )
    .map_err(|e| eprintln!("pomijam {}: {e}", "kernele aktywacji DeepSeeka"))
    .ok()
}

fn upload_f16(dev: &dyn Device, values: &[f32]) -> DevBuffer {
    let host: Vec<f16> = values.iter().map(|v| f16::from_f32(*v)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(host.as_ptr() as *const u8, host.len() * 2) };
    let buf = dev
        .alloc(bytes.len(), MemKind::Device, Pool::Activations)
        .unwrap();
    dev.write(bytes, &buf, 0).unwrap();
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

/// Wartości f16 po drodze, więc porównujemy z tolerancją f16, nie f32.
fn assert_close(got: &[f32], want: &[f32], tol: f32, what: &str) {
    let mut worst = 0f32;
    for (g, w) in got.iter().zip(want) {
        worst = worst.max((g - w).abs() / w.abs().max(1e-3));
    }
    assert!(worst < tol, "{what}: największy błąd względny {worst:.3e}");
    assert!(
        want.iter().any(|v| v.abs() > 1e-3),
        "{what}: referencja jest zerowa, test nic nie dowodzi"
    );
}

fn pattern(n: usize, seed: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (((i * seed + 13) % 197) as f32 - 98.0) * 0.031)
        .collect()
}

fn upload_i32(dev: &dyn Device, values: &[i32]) -> DevBuffer {
    let bytes =
        unsafe { std::slice::from_raw_parts(values.as_ptr() as *const u8, values.len() * 4) };
    let buf = dev
        .alloc(bytes.len(), MemKind::Device, Pool::Activations)
        .unwrap();
    dev.write(bytes, &buf, 0).unwrap();
    buf
}

fn upload_f32(dev: &dyn Device, values: &[f32]) -> DevBuffer {
    let bytes =
        unsafe { std::slice::from_raw_parts(values.as_ptr() as *const u8, values.len() * 4) };
    let buf = dev
        .alloc(bytes.len(), MemKind::Device, Pool::Activations)
        .unwrap();
    dev.write(bytes, &buf, 0).unwrap();
    buf
}

/// Rzadka uwaga. Test sprawdza też, że kotwica wchodzi WYŁĄCZNIE do mianownika:
/// drugi przebieg z bardzo dużą kotwicą musi wygasić wyjście, a nie je przesunąć.
#[test]
fn sparse_attention_matches_the_cpu_reference() {
    let Some(dev) = device() else { return };
    let kernels = Kernels::load(dev.clone()).unwrap();
    let stream = dev.create_stream().unwrap();
    let (head_dim, n_heads, n_kv, n_idx) = (128usize, 4usize, 16usize, 10usize);

    let q = pattern(n_heads * head_dim, 31);
    let kv = pattern(n_kv * head_dim, 47);
    // Część indeksów zamaskowana - muszą zostać pominięte, a nie odczytane.
    let idxs: Vec<i32> = (0..n_idx)
        .map(|i| {
            if i % 4 == 3 {
                -1
            } else {
                ((i * 3) % n_kv) as i32
            }
        })
        .collect();

    let q_buf = upload_f16(dev.as_ref(), &q);
    let kv_buf = upload_f16(dev.as_ref(), &kv);
    let idx_buf = upload_i32(dev.as_ref(), &idxs);
    let scale = (head_dim as f32).sqrt().recip();

    for sink_value in [0.5f32, 40.0] {
        let sink: Vec<f32> = (0..n_heads).map(|h| sink_value + h as f32 * 0.1).collect();
        let sink_buf = upload_f32(dev.as_ref(), &sink);
        let out = dev
            .alloc(n_heads * head_dim * 2, MemKind::Device, Pool::Activations)
            .unwrap();
        kernels
            .sparse_attn_f16(
                &out, &q_buf, &kv_buf, &sink_buf, &idx_buf, head_dim, n_heads, n_idx, scale,
                &stream,
            )
            .unwrap();
        stream.synchronize().unwrap();
        let got = download_f16(dev.as_ref(), &out, n_heads * head_dim);

        let r = |v: f32| f16::from_f32(v).to_f32();
        let mut want = vec![0f32; n_heads * head_dim];
        for head in 0..n_heads {
            let valid: Vec<usize> = idxs
                .iter()
                .filter(|i| **i >= 0)
                .map(|i| *i as usize)
                .collect();
            let scores: Vec<f32> = valid
                .iter()
                .map(|k| {
                    (0..head_dim)
                        .map(|d| r(q[head * head_dim + d]) * r(kv[k * head_dim + d]))
                        .sum::<f32>()
                        * scale
                })
                .collect();
            let max = scores.iter().fold(f32::NEG_INFINITY, |m, v| m.max(*v));
            let exps: Vec<f32> = scores.iter().map(|s| (s - max).exp()).collect();
            let denom: f32 = exps.iter().sum::<f32>() + (sink[head] - max).exp();
            for (w, k) in exps.iter().zip(&valid) {
                for d in 0..head_dim {
                    want[head * head_dim + d] += w * r(kv[k * head_dim + d]);
                }
            }
            for d in 0..head_dim {
                want[head * head_dim + d] /= denom;
            }
        }
        if sink_value < 1.0 {
            assert_close(&got, &want, 1e-2, "rzadka uwaga");
        } else {
            // Kotwica dominuje mianownik, więc wyjście musi zdążyć do zera -
            // gdyby wchodziła też do licznika, zostałoby duże.
            let peak = got.iter().fold(0f32, |m, v| m.max(v.abs()));
            assert!(
                peak < 1e-2,
                "kotwica nie wygasiła wyjścia (szczyt {peak:.3e})"
            );
        }
    }
}
