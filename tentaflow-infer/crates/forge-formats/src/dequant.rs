// ===== File: dequant.rs - CPU reference dequantization (golden source for GPU kernels) =====
//
// Semantics match llama.cpp `dequantize_row_*` exactly (verified against the
// pinned checkout used by TentaFlow native-libs). These functions are the
// correctness oracle for every fused GPU dequant kernel, so clarity beats
// speed here.

use crate::iq_tables::{
    IQ1S_GRID, IQ2S_GRID, IQ2XS_GRID, IQ2XXS_GRID, IQ3S_GRID, IQ3XXS_GRID, KSIGNS_IQ2XS,
};
use forge_types::{DType, ForgeError, QuantKind, Result};
use half::f16;

fn fmt_err(msg: impl Into<String>) -> ForgeError {
    ForgeError::Format(msg.into())
}

const QK_K: usize = 256;

/// IQ4_NL / IQ4_XS non-linear 4-bit codebook (ggml `kvalues_iq4nl`).
const KVALUES_IQ4NL: [i8; 16] = [
    -127, -104, -83, -65, -49, -35, -22, -10, 1, 13, 25, 38, 53, 69, 89, 113,
];

/// MXFP4 codebook: 2 × E2M1 values as integers (ggml `kvalues_mxfp4`); the
/// block scale is therefore halved (`e8m0_to_fp32_half`).
const KVALUES_MXFP4: [i8; 16] = [0, 1, 2, 3, 4, 6, 8, 12, 0, -1, -2, -3, -4, -6, -8, -12];

fn f16_le(bytes: &[u8]) -> f32 {
    f16::from_bits(u16::from_le_bytes([bytes[0], bytes[1]])).to_f32()
}

fn bf16_le(bytes: &[u8]) -> f32 {
    f32::from_bits((u16::from_le_bytes([bytes[0], bytes[1]]) as u32) << 16)
}

/// ggml `ggml_e8m0_to_fp32_half`: 2^(e-127) / 2 with denormal handling.
fn e8m0_to_f32_half(e: u8) -> f32 {
    let bits: u32 = if e < 2 {
        0x0020_0000 << e
    } else {
        (e as u32 - 1) << 23
    };
    f32::from_bits(bits)
}

/// GGML przechowuje skalę UE4M3 bez znaku, a tablicę E2M1 jako wartości
/// podwojone, dlatego skala zwracana tutaj zawiera czynnik 0,5.
fn ue4m3_to_f32_half(value: u8) -> f32 {
    if value == 0 || value == 0x7f {
        return 0.0;
    }
    let exponent = (value >> 3) & 0x0f;
    let mantissa = (value & 0x07) as f32;
    let decoded = if exponent == 0 {
        mantissa * 2f32.powi(-9)
    } else {
        (1.0 + mantissa / 8.0) * 2f32.powi(exponent as i32 - 7)
    };
    decoded * 0.5
}

/// Dequantize a full tensor to f32. `data` must be exactly the packed bytes
/// for `numel` elements of the given format.
pub fn dequantize_to_f32(
    dtype: DType,
    quant: QuantKind,
    data: &[u8],
    numel: usize,
) -> Result<Vec<f32>> {
    if quant == QuantKind::None {
        return dequantize_plain(dtype, data, numel);
    }
    let be = quant.block_elems();
    let bb = quant.block_bytes();
    if numel % be != 0 {
        return Err(fmt_err(format!(
            "dequant: {numel} elements not divisible by {quant:?} block size {be}"
        )));
    }
    let nb = numel / be;
    let expected = nb
        .checked_mul(bb)
        .ok_or_else(|| fmt_err("dequant: size overflow"))?;
    if data.len() != expected {
        return Err(fmt_err(format!(
            "dequant: {quant:?} expects {expected} bytes for {numel} elements, got {}",
            data.len()
        )));
    }

    let mut out = vec![0.0f32; numel];
    for (i, block) in data.chunks_exact(bb).enumerate() {
        let y = &mut out[i * be..(i + 1) * be];
        match quant {
            QuantKind::Q4_0 => dq_q4_0(block, y),
            QuantKind::Q4_1 => dq_q4_1(block, y),
            QuantKind::Q5_0 => dq_q5_0(block, y),
            QuantKind::Q5_1 => dq_q5_1(block, y),
            QuantKind::Q8_0 => dq_q8_0(block, y),
            QuantKind::Q2K => dq_q2_k(block, y),
            QuantKind::Q3K => dq_q3_k(block, y),
            QuantKind::Q4K => dq_q4_k(block, y),
            QuantKind::Q5K => dq_q5_k(block, y),
            QuantKind::Q6K => dq_q6_k(block, y),
            QuantKind::Q8K => dq_q8_k(block, y),
            QuantKind::IQ1S => dq_iq1_s(block, y),
            QuantKind::IQ1M => dq_iq1_m(block, y),
            QuantKind::IQ2XXS => dq_iq2_xxs(block, y),
            QuantKind::IQ2XS => dq_iq2_xs(block, y),
            QuantKind::IQ2S => dq_iq2_s(block, y),
            QuantKind::IQ3XXS => dq_iq3_xxs(block, y),
            QuantKind::IQ3S => dq_iq3_s(block, y),
            QuantKind::IQ4NL => dq_iq4_nl(block, y),
            QuantKind::IQ4XS => dq_iq4_xs(block, y),
            QuantKind::MXFP4 => dq_mxfp4(block, y),
            QuantKind::NVFP4Gguf => {
                if block[..4].iter().any(|scale| scale & 0x80 != 0) {
                    return Err(fmt_err(format!(
                        "dequant: NVFP4Gguf block {i} contains invalid UE4M3 scale"
                    )));
                }
                dq_nvfp4_gguf(block, y)
            }
            other => {
                return Err(ForgeError::Unsupported(format!(
                    "dequant: no CPU reference for {other:?}"
                )))
            }
        }
    }
    Ok(out)
}

fn dequantize_plain(dtype: DType, data: &[u8], numel: usize) -> Result<Vec<f32>> {
    let expected = numel
        .checked_mul(dtype.size())
        .ok_or_else(|| fmt_err("dequant: size overflow"))?;
    if data.len() != expected {
        return Err(fmt_err(format!(
            "dequant: {dtype} expects {expected} bytes for {numel} elements, got {}",
            data.len()
        )));
    }
    match dtype {
        DType::F32 => Ok(data
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect()),
        DType::F16 => Ok(data.chunks_exact(2).map(f16_le).collect()),
        DType::BF16 => Ok(data.chunks_exact(2).map(bf16_le).collect()),
        DType::I8 => Ok(data.iter().map(|&b| b as i8 as f32).collect()),
        other => Err(ForgeError::Unsupported(format!(
            "dequant: no f32 conversion for plain {other}"
        ))),
    }
}

// --- legacy 32-element blocks ---

fn dq_q4_0(b: &[u8], y: &mut [f32]) {
    let d = f16_le(&b[0..2]);
    let qs = &b[2..18];
    for j in 0..16 {
        y[j] = ((qs[j] & 0x0F) as i32 - 8) as f32 * d;
        y[j + 16] = ((qs[j] >> 4) as i32 - 8) as f32 * d;
    }
}

fn dq_q4_1(b: &[u8], y: &mut [f32]) {
    let d = f16_le(&b[0..2]);
    let m = f16_le(&b[2..4]);
    let qs = &b[4..20];
    for j in 0..16 {
        y[j] = (qs[j] & 0x0F) as f32 * d + m;
        y[j + 16] = (qs[j] >> 4) as f32 * d + m;
    }
}

fn dq_q5_0(b: &[u8], y: &mut [f32]) {
    let d = f16_le(&b[0..2]);
    let qh = u32::from_le_bytes([b[2], b[3], b[4], b[5]]);
    let qs = &b[6..22];
    for j in 0..16 {
        let xh0 = ((qh >> j) << 4) & 0x10;
        let xh1 = (qh >> (j + 12)) & 0x10;
        y[j] = (((qs[j] & 0x0F) as u32 | xh0) as i32 - 16) as f32 * d;
        y[j + 16] = (((qs[j] >> 4) as u32 | xh1) as i32 - 16) as f32 * d;
    }
}

fn dq_q5_1(b: &[u8], y: &mut [f32]) {
    let d = f16_le(&b[0..2]);
    let m = f16_le(&b[2..4]);
    let qh = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    let qs = &b[8..24];
    for j in 0..16 {
        let xh0 = ((qh >> j) << 4) & 0x10;
        let xh1 = (qh >> (j + 12)) & 0x10;
        y[j] = ((qs[j] & 0x0F) as u32 | xh0) as f32 * d + m;
        y[j + 16] = ((qs[j] >> 4) as u32 | xh1) as f32 * d + m;
    }
}

fn dq_q8_0(b: &[u8], y: &mut [f32]) {
    let d = f16_le(&b[0..2]);
    for j in 0..32 {
        y[j] = (b[2 + j] as i8) as f32 * d;
    }
}

// --- K-quants (256-element superblocks) ---

fn dq_q2_k(b: &[u8], y: &mut [f32]) {
    // Layout: scales[16], qs[64], d f16, dmin f16.
    let scales = &b[0..16];
    let qs = &b[16..80];
    let d = f16_le(&b[80..82]);
    let min = f16_le(&b[82..84]);

    let mut is = 0usize;
    let mut yi = 0usize;
    for n in (0..QK_K).step_by(128) {
        let q = &qs[n / 4..n / 4 + 32];
        for shift in [0u8, 2, 4, 6] {
            for half in 0..2 {
                let sc = scales[is];
                is += 1;
                let dl = d * (sc & 0x0F) as f32;
                let ml = min * (sc >> 4) as f32;
                for l in 0..16 {
                    y[yi] = dl * ((q[l + 16 * half] >> shift) & 3) as f32 - ml;
                    yi += 1;
                }
            }
        }
    }
}

fn dq_q3_k(b: &[u8], y: &mut [f32]) {
    // Layout: hmask[32], qs[64], scales[12], d f16.
    let hm = &b[0..32];
    let qs = &b[32..96];
    let raw_scales = &b[96..108];
    let d_all = f16_le(&b[108..110]);

    // 6-bit scale unpack, identical bit shuffle to llama.cpp (kmask1/kmask2).
    const KMASK1: u32 = 0x0303_0303;
    const KMASK2: u32 = 0x0f0f_0f0f;
    let a0 = u32::from_le_bytes([raw_scales[0], raw_scales[1], raw_scales[2], raw_scales[3]]);
    let a1 = u32::from_le_bytes([raw_scales[4], raw_scales[5], raw_scales[6], raw_scales[7]]);
    let tmp = u32::from_le_bytes([raw_scales[8], raw_scales[9], raw_scales[10], raw_scales[11]]);
    let aux = [
        (a0 & KMASK2) | ((tmp & KMASK1) << 4),
        (a1 & KMASK2) | (((tmp >> 2) & KMASK1) << 4),
        ((a0 >> 4) & KMASK2) | (((tmp >> 4) & KMASK1) << 4),
        ((a1 >> 4) & KMASK2) | (((tmp >> 6) & KMASK1) << 4),
    ];
    let mut scales = [0i8; 16];
    for (i, a) in aux.iter().enumerate() {
        for (k, s) in a.to_le_bytes().iter().enumerate() {
            scales[i * 4 + k] = *s as i8;
        }
    }

    let mut is = 0usize;
    let mut m: u8 = 1;
    let mut yi = 0usize;
    for n in (0..QK_K).step_by(128) {
        let q = &qs[n / 4..n / 4 + 32];
        for shift in [0u8, 2, 4, 6] {
            for half in 0..2 {
                let dl = d_all * (scales[is] as f32 - 32.0);
                is += 1;
                for l in 0..16 {
                    let idx = l + 16 * half;
                    let lo = ((q[idx] >> shift) & 3) as i32;
                    let hi = if hm[idx] & m != 0 { 0 } else { 4 };
                    y[yi] = dl * (lo - hi) as f32;
                    yi += 1;
                }
            }
            m <<= 1;
        }
    }
}

/// llama.cpp `get_scale_min_k4`: 8 × (6-bit scale, 6-bit min) packed in 12 bytes.
fn get_scale_min_k4(j: usize, q: &[u8]) -> (u8, u8) {
    if j < 4 {
        (q[j] & 63, q[j + 4] & 63)
    } else {
        (
            (q[j + 4] & 0x0F) | ((q[j - 4] >> 6) << 4),
            (q[j + 4] >> 4) | ((q[j] >> 6) << 4),
        )
    }
}

fn dq_q4_k(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, dmin f16, scales[12], qs[128].
    let d = f16_le(&b[0..2]);
    let min = f16_le(&b[2..4]);
    let scales = &b[4..16];
    let qs = &b[16..144];

    let mut yi = 0usize;
    let mut is = 0usize;
    for j in (0..QK_K).step_by(64) {
        let q = &qs[j / 2..j / 2 + 32];
        let (sc1, m1) = get_scale_min_k4(is, scales);
        let (sc2, m2) = get_scale_min_k4(is + 1, scales);
        let (d1, mm1) = (d * sc1 as f32, min * m1 as f32);
        let (d2, mm2) = (d * sc2 as f32, min * m2 as f32);
        for &qb in q {
            y[yi] = d1 * (qb & 0x0F) as f32 - mm1;
            yi += 1;
        }
        for &qb in q {
            y[yi] = d2 * (qb >> 4) as f32 - mm2;
            yi += 1;
        }
        is += 2;
    }
}

fn dq_q5_k(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, dmin f16, scales[12], qh[32], qs[128].
    let d = f16_le(&b[0..2]);
    let min = f16_le(&b[2..4]);
    let scales = &b[4..16];
    let qh = &b[16..48];
    let qs = &b[48..176];

    let mut yi = 0usize;
    let mut is = 0usize;
    let mut u1: u8 = 1;
    let mut u2: u8 = 2;
    for j in (0..QK_K).step_by(64) {
        let ql = &qs[j / 2..j / 2 + 32];
        let (sc1, m1) = get_scale_min_k4(is, scales);
        let (sc2, m2) = get_scale_min_k4(is + 1, scales);
        let (d1, mm1) = (d * sc1 as f32, min * m1 as f32);
        let (d2, mm2) = (d * sc2 as f32, min * m2 as f32);
        for l in 0..32 {
            let hi = if qh[l] & u1 != 0 { 16 } else { 0 };
            y[yi] = d1 * ((ql[l] & 0x0F) as u32 + hi) as f32 - mm1;
            yi += 1;
        }
        for l in 0..32 {
            let hi = if qh[l] & u2 != 0 { 16 } else { 0 };
            y[yi] = d2 * ((ql[l] >> 4) as u32 + hi) as f32 - mm2;
            yi += 1;
        }
        is += 2;
        u1 <<= 2;
        u2 <<= 2;
    }
}

fn dq_q6_k(b: &[u8], y: &mut [f32]) {
    // Layout: ql[128], qh[64], scales[16] i8, d f16.
    let ql = &b[0..128];
    let qh = &b[128..192];
    let sc = &b[192..208];
    let d = f16_le(&b[208..210]);

    for n in 0..2 {
        let y = &mut y[n * 128..(n + 1) * 128];
        let ql = &ql[n * 64..(n + 1) * 64];
        let qh = &qh[n * 32..(n + 1) * 32];
        let sc = &sc[n * 8..(n + 1) * 8];
        for l in 0..32 {
            let is = l / 16;
            let q1 = ((ql[l] & 0x0F) | (((qh[l]) & 3) << 4)) as i32 - 32;
            let q2 = ((ql[l + 32] & 0x0F) | (((qh[l] >> 2) & 3) << 4)) as i32 - 32;
            let q3 = ((ql[l] >> 4) | (((qh[l] >> 4) & 3) << 4)) as i32 - 32;
            let q4 = ((ql[l + 32] >> 4) | (((qh[l] >> 6) & 3) << 4)) as i32 - 32;
            y[l] = d * (sc[is] as i8) as f32 * q1 as f32;
            y[l + 32] = d * (sc[is + 2] as i8) as f32 * q2 as f32;
            y[l + 64] = d * (sc[is + 4] as i8) as f32 * q3 as f32;
            y[l + 96] = d * (sc[is + 6] as i8) as f32 * q4 as f32;
        }
    }
}

fn dq_q8_k(b: &[u8], y: &mut [f32]) {
    // Layout: d f32, qs[256] i8, bsums[16] i16 (bsums unused for dequant).
    let d = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    for j in 0..QK_K {
        y[j] = d * (b[4 + j] as i8) as f32;
    }
}

// --- I-quants / microscaling ---

/// ggml `IQ1S_DELTA` (shared by IQ1_S and IQ1_M).
const IQ1S_DELTA: f32 = 0.125;

/// 8 grid byte values from a u64 codebook entry (LE byte order, matching
/// ggml's `(const uint8_t *)(grid + idx)` reads).
fn grid8(entry: u64) -> [u8; 8] {
    entry.to_le_bytes()
}

/// Apply the ksigns/kmask sign pattern to 8 grid magnitudes.
fn signed8(db: f32, grid: [u8; 8], signs: u8, y: &mut [f32]) {
    for (j, g) in grid.iter().enumerate() {
        let s = if signs & (1 << j) != 0 { -1.0 } else { 1.0 };
        y[j] = db * *g as f32 * s;
    }
}

fn dq_iq1_s(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, qs[32], qh u16[8].
    let d = f16_le(&b[0..2]);
    let qs = &b[2..34];
    let mut yi = 0usize;
    for ib in 0..QK_K / 32 {
        let qh = u16::from_le_bytes([b[34 + 2 * ib], b[35 + 2 * ib]]);
        let dl = d * (2 * ((qh >> 12) & 7) + 1) as f32;
        let delta = if qh & 0x8000 != 0 {
            -IQ1S_DELTA
        } else {
            IQ1S_DELTA
        };
        for l in 0..4 {
            let idx = qs[4 * ib + l] as usize | ((((qh >> (3 * l)) & 7) as usize) << 8);
            for g in grid8(IQ1S_GRID[idx]) {
                y[yi] = dl * (g as i8 as f32 + delta);
                yi += 1;
            }
        }
    }
}

fn dq_iq1_m(b: &[u8], y: &mut [f32]) {
    // Layout: qs[32], qh[16], scales[8]; the superblock d is spread over the
    // top nibbles of the four 16-bit scale words (iq1m_scale_t).
    let qs = &b[0..32];
    let qh = &b[32..48];
    let sc: [u16; 4] = core::array::from_fn(|i| u16::from_le_bytes([b[48 + 2 * i], b[49 + 2 * i]]));
    let d_bits =
        (sc[0] >> 12) | ((sc[1] >> 8) & 0x00f0) | ((sc[2] >> 4) & 0x0f00) | (sc[3] & 0xf000);
    let d = f16::from_bits(d_bits).to_f32();

    let mut yi = 0usize;
    for ib in 0..QK_K / 32 {
        let dl1 = d * (2 * ((sc[ib / 2] >> (6 * (ib % 2))) & 0x7) + 1) as f32;
        let dl2 = d * (2 * ((sc[ib / 2] >> (6 * (ib % 2) + 3)) & 0x7) + 1) as f32;
        let q = &qs[4 * ib..4 * ib + 4];
        let h = &qh[2 * ib..2 * ib + 2];
        let idx = [
            q[0] as usize | (((h[0] as usize) << 8) & 0x700),
            q[1] as usize | (((h[0] as usize) << 4) & 0x700),
            q[2] as usize | (((h[1] as usize) << 8) & 0x700),
            q[3] as usize | (((h[1] as usize) << 4) & 0x700),
        ];
        let delta = [
            if h[0] & 0x08 != 0 {
                -IQ1S_DELTA
            } else {
                IQ1S_DELTA
            },
            if h[0] & 0x80 != 0 {
                -IQ1S_DELTA
            } else {
                IQ1S_DELTA
            },
            if h[1] & 0x08 != 0 {
                -IQ1S_DELTA
            } else {
                IQ1S_DELTA
            },
            if h[1] & 0x80 != 0 {
                -IQ1S_DELTA
            } else {
                IQ1S_DELTA
            },
        ];
        for l in 0..4 {
            let dl = if l < 2 { dl1 } else { dl2 };
            for g in grid8(IQ1S_GRID[idx[l]]) {
                y[yi] = dl * (g as i8 as f32 + delta[l]);
                yi += 1;
            }
        }
    }
}

fn dq_iq2_xxs(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, qs u16[32]. Per 32 elements: 4 grid-index bytes + one
    // u32 packing 4x7-bit sign codes and a 4-bit scale in the top bits.
    let d = f16_le(&b[0..2]);
    let mut yi = 0usize;
    for ib32 in 0..QK_K / 32 {
        let base = 2 + 8 * ib32;
        let aux8 = &b[base..base + 4];
        let aux32_1 = u32::from_le_bytes([b[base + 4], b[base + 5], b[base + 6], b[base + 7]]);
        let db = d * (0.5 + (aux32_1 >> 28) as f32) * 0.25;
        for l in 0..4 {
            let signs = KSIGNS_IQ2XS[((aux32_1 >> (7 * l)) & 127) as usize];
            signed8(
                db,
                grid8(IQ2XXS_GRID[aux8[l] as usize]),
                signs,
                &mut y[yi..],
            );
            yi += 8;
        }
    }
}

fn dq_iq2_xs(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, qs u16[32] (9-bit grid index + 7-bit sign code), scales[8].
    let d = f16_le(&b[0..2]);
    let scales = &b[66..74];
    let mut yi = 0usize;
    for ib32 in 0..QK_K / 32 {
        let db = [
            d * (0.5 + (scales[ib32] & 0x0F) as f32) * 0.25,
            d * (0.5 + (scales[ib32] >> 4) as f32) * 0.25,
        ];
        for l in 0..4 {
            let q = u16::from_le_bytes([b[2 + 8 * ib32 + 2 * l], b[3 + 8 * ib32 + 2 * l]]);
            let signs = KSIGNS_IQ2XS[(q >> 9) as usize];
            signed8(
                db[l / 2],
                grid8(IQ2XS_GRID[(q & 511) as usize]),
                signs,
                &mut y[yi..],
            );
            yi += 8;
        }
    }
}

fn dq_iq2_s(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, qs[64] (first 32 grid-index low bytes, then 32 explicit
    // sign bytes), qh[8] (2 high index bits per index byte), scales[8].
    let d = f16_le(&b[0..2]);
    let qs = &b[2..34];
    let signs = &b[34..66];
    let qh = &b[66..74];
    let scales = &b[74..82];
    let mut yi = 0usize;
    for ib32 in 0..QK_K / 32 {
        let db = [
            d * (0.5 + (scales[ib32] & 0x0F) as f32) * 0.25,
            d * (0.5 + (scales[ib32] >> 4) as f32) * 0.25,
        ];
        for l in 0..4 {
            let idx = qs[4 * ib32 + l] as usize | (((qh[ib32] as usize) << (8 - 2 * l)) & 0x300);
            signed8(
                db[l / 2],
                grid8(IQ2S_GRID[idx]),
                signs[4 * ib32 + l],
                &mut y[yi..],
            );
            yi += 8;
        }
    }
}

/// 4 grid byte values from a u32 codebook entry (LE, same cast as grid8).
fn grid4(entry: u32) -> [u8; 4] {
    entry.to_le_bytes()
}

fn dq_iq3_xxs(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, qs[96] (64 grid-index bytes, then 8 u32 sign/scale words).
    let d = f16_le(&b[0..2]);
    let qs = &b[2..66];
    let sas = &b[66..98];
    let mut yi = 0usize;
    for ib32 in 0..QK_K / 32 {
        let aux32 = u32::from_le_bytes([
            sas[4 * ib32],
            sas[4 * ib32 + 1],
            sas[4 * ib32 + 2],
            sas[4 * ib32 + 3],
        ]);
        let db = d * (0.5 + (aux32 >> 28) as f32) * 0.5;
        for l in 0..4 {
            let signs = KSIGNS_IQ2XS[((aux32 >> (7 * l)) & 127) as usize];
            let g1 = grid4(IQ3XXS_GRID[qs[8 * ib32 + 2 * l] as usize]);
            let g2 = grid4(IQ3XXS_GRID[qs[8 * ib32 + 2 * l + 1] as usize]);
            for j in 0..4 {
                let s1 = if signs & (1 << j) != 0 { -1.0 } else { 1.0 };
                let s2 = if signs & (1 << (j + 4)) != 0 {
                    -1.0
                } else {
                    1.0
                };
                y[yi + j] = db * g1[j] as f32 * s1;
                y[yi + j + 4] = db * g2[j] as f32 * s2;
            }
            yi += 8;
        }
    }
}

fn dq_iq3_s(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, qs[64], qh[8], signs[32], scales[4].
    let d = f16_le(&b[0..2]);
    let qs = &b[2..66];
    let qh = &b[66..74];
    let signs = &b[74..106];
    let scales = &b[106..110];
    let mut yi = 0usize;
    for ib32 in (0..QK_K / 32).step_by(2) {
        let db1 = d * (1 + 2 * (scales[ib32 / 2] & 0x0F)) as f32;
        let db2 = d * (1 + 2 * (scales[ib32 / 2] >> 4)) as f32;
        for half in 0..2 {
            let db = if half == 0 { db1 } else { db2 };
            let q = &qs[8 * (ib32 + half)..8 * (ib32 + half) + 8];
            let s = &signs[4 * (ib32 + half)..4 * (ib32 + half) + 4];
            let h = qh[ib32 + half] as usize;
            for l in 0..4 {
                let g1 = grid4(IQ3S_GRID[q[2 * l] as usize | ((h << (8 - 2 * l)) & 256)]);
                let g2 = grid4(IQ3S_GRID[q[2 * l + 1] as usize | ((h << (7 - 2 * l)) & 256)]);
                for j in 0..4 {
                    let s1 = if s[l] & (1 << j) != 0 { -1.0 } else { 1.0 };
                    let s2 = if s[l] & (1 << (j + 4)) != 0 {
                        -1.0
                    } else {
                        1.0
                    };
                    y[yi + j] = db * g1[j] as f32 * s1;
                    y[yi + j + 4] = db * g2[j] as f32 * s2;
                }
                yi += 8;
            }
        }
    }
}

fn dq_iq4_nl(b: &[u8], y: &mut [f32]) {
    let d = f16_le(&b[0..2]);
    let qs = &b[2..18];
    for j in 0..16 {
        y[j] = d * KVALUES_IQ4NL[(qs[j] & 0x0F) as usize] as f32;
        y[j + 16] = d * KVALUES_IQ4NL[(qs[j] >> 4) as usize] as f32;
    }
}

fn dq_iq4_xs(b: &[u8], y: &mut [f32]) {
    // Layout: d f16, scales_h u16, scales_l[4], qs[128].
    let d = f16_le(&b[0..2]);
    let scales_h = u16::from_le_bytes([b[2], b[3]]);
    let scales_l = &b[4..8];
    let qs = &b[8..136];

    for ib in 0..8 {
        let ls = ((scales_l[ib / 2] >> (4 * (ib % 2))) & 0x0F) as i32
            | ((((scales_h >> (2 * ib)) & 3) as i32) << 4);
        let dl = d * (ls - 32) as f32;
        let q = &qs[ib * 16..(ib + 1) * 16];
        let y = &mut y[ib * 32..(ib + 1) * 32];
        for j in 0..16 {
            y[j] = dl * KVALUES_IQ4NL[(q[j] & 0x0F) as usize] as f32;
            y[j + 16] = dl * KVALUES_IQ4NL[(q[j] >> 4) as usize] as f32;
        }
    }
}

fn dq_mxfp4(b: &[u8], y: &mut [f32]) {
    // Layout: e u8 (E8M0), qs[16].
    let d = e8m0_to_f32_half(b[0]);
    let qs = &b[1..17];
    for j in 0..16 {
        y[j] = KVALUES_MXFP4[(qs[j] & 0x0F) as usize] as f32 * d;
        y[j + 16] = KVALUES_MXFP4[(qs[j] >> 4) as usize] as f32 * d;
    }
}

fn dq_nvfp4_gguf(b: &[u8], y: &mut [f32]) {
    // Cztery podbloki po 16 elementów mają osobne skale i po osiem par E2M1.
    for subblock in 0..4 {
        let scale = ue4m3_to_f32_half(b[subblock]);
        let packed = &b[4 + subblock * 8..4 + (subblock + 1) * 8];
        let output = &mut y[subblock * 16..(subblock + 1) * 16];
        for (index, &pair) in packed.iter().enumerate() {
            output[index] = KVALUES_MXFP4[(pair & 0x0f) as usize] as f32 * scale;
            output[index + 8] = KVALUES_MXFP4[(pair >> 4) as usize] as f32 * scale;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f16_bytes(v: f32) -> [u8; 2] {
        f16::from_f32(v).to_bits().to_le_bytes()
    }

    fn dq(quant: QuantKind, block: &[u8]) -> Vec<f32> {
        dequantize_to_f32(DType::U8, quant, block, quant.block_elems()).unwrap()
    }

    #[test]
    fn q4_k_both_scale_branches() {
        let mut b = vec![0u8; 144];
        b[0..2].copy_from_slice(&f16_bytes(1.0)); // d
        b[2..4].copy_from_slice(&f16_bytes(0.25)); // dmin
        let scales = &mut b[4..16];
        scales[0] = 2; // sc0 = 2
        scales[4] = 4; // m0 = 4
        scales[1] = 3; // sc1 = 3
        scales[5] = 0; // m1 = 0
                       // j >= 4 branch: sc4 = (q[8]&0xF) | ((q[0]>>6)<<4); m4 = (q[8]>>4) | ((q[4]>>6)<<4)
        scales[8] = 0x21; // sc4 low = 1, m4 low = 2
        b[16] = 0x53; // qs[0]: elem0 = 3, elem32 = 5
        b[16 + 64] = 0x0F; // qs[64]: elem128 = 15 (sub-block is=4)
        let y = dq(QuantKind::Q4K, &b);
        assert_eq!(y[0], 1.0 * 2.0 * 3.0 - 0.25 * 4.0); // 5.0
        assert_eq!(y[32], 1.0 * 3.0 * 5.0 - 0.0); // 15.0
        assert_eq!(y[128], 1.0 * 1.0 * 15.0 - 0.25 * 2.0); // 14.5
    }

    #[test]
    fn nvfp4_gguf_rejects_corrupt_blocks() {
        assert!(dequantize_to_f32(DType::U8, QuantKind::NVFP4Gguf, &[0u8; 35], 64,).is_err());
        assert!(dequantize_to_f32(DType::U8, QuantKind::NVFP4Gguf, &[0u8; 36], 63,).is_err());
        let mut invalid_scale = [0u8; 36];
        invalid_scale[0] = 0x80;
        assert!(dequantize_to_f32(DType::U8, QuantKind::NVFP4Gguf, &invalid_scale, 64,).is_err());
    }
}
