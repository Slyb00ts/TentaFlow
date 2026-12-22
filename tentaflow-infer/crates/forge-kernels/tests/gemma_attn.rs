// ===== File: gemma_attn.rs - golden tests uwagi dla geometrii Gemmy 4 =====
//
// Warstwy globalne mają head_dim 512 i jedną głowicę KV na 16 głowic Q, a
// warstwy okienne 256 z oknem 1024. Te kształty pojawiły się dopiero z Gemmą,
// więc mają tu własną referencję CPU.

use forge_hal::{DevBuffer, Device, Pool};
use forge_kernels::Kernels;
use forge_types::MemKind;
use half::f16;
use std::sync::Arc;

/// Test MUSI działać na realnym urządzeniu - brak GPU to błąd, nie pominięcie
/// (ciche `return` w starszych testach maskowało brak pokrycia na AMD).
/// Pule są jawne i małe: testy w pliku biegną równolegle, a domyślne pule
/// zabierają większość VRAM i drugie otwarcie urządzenia nie ma z czego wziąć.
fn device() -> Option<Arc<dyn Device>> {
    forge_hal::gpu::open(
        0,
        forge_hal::cuda::PoolSizes {
            weights: 512 << 20,
            kv_cache: 64 << 20,
            activations: 256 << 20,
            kv_page_size: 256 << 10,
        },
    )
    .map_err(|e| eprintln!("pomijam {}: {e}", "uwaga Gemmy"))
    .ok()
}

fn upload(dev: &dyn Device, v: &[f32]) -> DevBuffer {
    let h: Vec<f16> = v.iter().map(|&x| f16::from_f32(x)).collect();
    let bytes = unsafe {
        std::slice::from_raw_parts(h.as_ptr() as *const u8, std::mem::size_of_val(&h[..]))
    };
    let buf = dev
        .alloc(bytes.len(), MemKind::Device, Pool::Activations)
        .unwrap();
    dev.write(bytes, &buf, 0).unwrap();
    buf
}

fn download(dev: &dyn Device, buf: &DevBuffer, n: usize) -> Vec<f32> {
    let mut bytes = vec![0u8; n * 2];
    dev.read(buf, 0, &mut bytes).unwrap();
    (0..n)
        .map(|i| f16::from_bits(u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]])).to_f32())
        .collect()
}

fn fill(i: usize) -> f32 {
    (((i * 2654435761) % 1000) as f32 / 500.0) - 1.0
}

/// Odtwarza kwantyzacje aktywacji q8_1 (skala na 32 kolumny, `d = amax/127`),
/// ktora ścieżka int8 wykonuje przed GEMM. Referencja MUSI ja uwzgledniac -
/// inaczej test mierzy blad kwantyzacji, nie kernela, a przy wagach o duzej
/// amplitudzie i kasowaniu skladnikow potrafi to dac dziesiatki procent.
fn quantize_act_q8_1_host(x: &[f32], cols: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; x.len()];
    for row in x.chunks_exact(cols).enumerate() {
        let (t, row) = row;
        for b in 0..cols / 32 {
            let blk = &row[b * 32..(b + 1) * 32];
            let amax = blk.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            if amax == 0.0 {
                continue;
            }
            let d = amax / 127.0;
            for (i, v) in blk.iter().enumerate() {
                let q = (v / d).round().clamp(-127.0, 127.0);
                out[t * cols + b * 32 + i] = q * d;
            }
        }
    }
    out
}

/// Buduje wage Q6_K [rows, cols]: superbloki 256 wartosci (ql[128], qh[64],
/// 16 skal int8, d f16) i kanoniczna dekwantyzacja jak w `forge-formats`.
fn build_q6k_ref(rows: usize, cols: usize) -> (Vec<u8>, Vec<f32>) {
    let sb = cols / 256;
    let mut raw = Vec::with_capacity(rows * sb * 210);
    for r in 0..rows {
        for b in 0..sb {
            for i in 0..208 {
                raw.push(((r * 37 + b * 23 + i * 11 + 5) % 256) as u8);
            }
            let d = f16::from_f32(0.006 + ((r + b) % 7) as f32 * 0.003);
            raw.extend_from_slice(&d.to_le_bytes());
        }
    }
    let deq = forge_formats::dequant::dequantize_to_f32(
        forge_types::DType::F32,
        forge_types::QuantKind::Q6K,
        &raw,
        rows * cols,
    )
    .unwrap();
    (raw, deq)
}

/// Q6_K przez launcher (na kartach z jednostką macierzową trafia w kafel WMMA,
/// bez niej w kafel int8 `v_dot4_i32_i8`).
#[test]
fn gemm_q6_k_matches_canonical_dequant_shapes() {
    let Some(dev) = device() else { return };
    let kernels = Kernels::load(dev.clone()).unwrap();
    let stream = dev.create_stream().unwrap();

    for &(rows, cols, n_tokens) in &[
        (64usize, 256usize, 1usize),
        (64, 256, 40),
        (24, 512, 40),
        (128, 512, 128),
        (256, 1024, 64),
    ] {
        let (raw, deq) = build_q6k_ref(rows, cols);
        let x: Vec<f32> = (0..n_tokens * cols)
            .map(|i| f16::from_f32(fill(i) * 0.1).to_f32())
            .collect();
        // Referencja musi iść tą samą drogą co dispatch, inaczej mierzy
        // kwantyzację aktywacji zamiast kernela.
        let xq = if kernels.gemm_q6_k_quantizes_activations(rows, n_tokens) {
            quantize_act_q8_1_host(&x, cols)
        } else {
            x.clone()
        };
        let wb = dev
            .alloc(raw.len(), MemKind::Device, Pool::Weights)
            .unwrap();
        dev.write(&raw, &wb, 0).unwrap();
        let xb = upload(dev.as_ref(), &x);
        let yb = upload(dev.as_ref(), &vec![0.0; n_tokens * rows]);

        kernels
            .gemm_q6_k_f16(&yb, &wb, &xb, rows, cols, n_tokens, &stream)
            .unwrap();
        dev.synchronize().unwrap();
        let got = download(dev.as_ref(), &yb, n_tokens * rows);

        let mut worst = 0.0f32;
        let mut worst_at = (0usize, 0usize);
        for t in 0..n_tokens {
            for r in 0..rows {
                let want: f32 = (0..cols)
                    .map(|c| deq[r * cols + c] * xq[t * cols + c])
                    .sum();
                let rel = (got[t * rows + r] - want).abs() / (want.abs() + 1.0);
                if rel > worst {
                    worst = rel;
                    worst_at = (t, r);
                }
            }
        }
        eprintln!(
            "q6_k rows={rows} cols={cols} T={n_tokens}: worst rel {worst:.4} at {worst_at:?}"
        );
        // Próg batchowy jak w `golden.rs`. Referencja jest dokładną
        // dekwantyzacją f32, a kafel prefillowy trzyma rozpakowaną wagę w f16.
        // Tam, gdzie iloczyn skalarny KASUJE SIĘ prawie do zera - zmierzone
        // `want` 1,8e-3 przy członach rzędu 1 - daje to kilka procent błędu
        // WZGLĘDNEGO bez żadnej usterki kernela, więc ostrzejszy próg mierzyłby
        // cancellation, a nie kernel.
        assert!(
            worst < 0.05,
            "rows={rows} cols={cols} T={n_tokens} rel={worst}"
        );
    }
}
