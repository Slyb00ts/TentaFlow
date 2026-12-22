// =============================================================================
// Plik: mtp_segmented.rs
// Opis: Sprawdza segmentowane decyzje acceptance/correction MTP B2 na GPU.
// Przykład: cargo test -p forge-kernels --test mtp_segmented -- --nocapture
// =============================================================================

use std::sync::Arc;

use forge_hal::{gpu, PoolSizes};
use forge_hal::{Device, Pool};
use forge_kernels::Kernels;
use forge_types::MemKind;
use half::f16;

fn device() -> Option<Arc<dyn Device>> {
    match gpu::open(
        0,
        PoolSizes {
            weights: 16 << 20,
            kv_cache: 4 << 20,
            activations: 16 << 20,
            kv_page_size: 256 << 10,
        },
    ) {
        Ok(device) => Some(device),
        Err(error) => {
            eprintln!("pominięto test MTP B2 bez CUDA: {error}");
            None
        }
    }
}

fn run_segmented_attention_exact_case(context: usize, tokens: usize, lane_swap: bool) {
    let Some(device) = device() else { return };
    let kernels = Kernels::load(device.clone()).unwrap();
    let stream = device.create_stream().unwrap();
    let head_dim = 256usize;
    let page_size = 32usize;
    let max_pages = 64usize;
    assert!(tokens > 0 && tokens <= context);
    let batch = 2usize;
    let q_heads = 2usize;
    let kv_heads = 1usize;
    let total = batch * tokens;
    let query_elements = total * q_heads * head_dim;
    let cache_elements = batch * max_pages * kv_heads * page_size * head_dim;
    let guard = 128usize;
    let canary = f16::from_bits(0x7bcd);

    let q = device
        .alloc(query_elements * 2, MemKind::Device, Pool::Activations)
        .unwrap();
    let k_cache = device
        .alloc(cache_elements * 2, MemKind::Device, Pool::Activations)
        .unwrap();
    let v_cache = device
        .alloc(cache_elements * 2, MemKind::Device, Pool::Activations)
        .unwrap();
    let page_tables = device
        .alloc(batch * max_pages * 4, MemKind::Device, Pool::Activations)
        .unwrap();
    let visible_lens = device
        .alloc(total * 4, MemKind::Device, Pool::Activations)
        .unwrap();
    let output = device
        .alloc(
            (query_elements + guard) * 2,
            MemKind::Device,
            Pool::Activations,
        )
        .unwrap();

    let mut q_values = vec![f16::ZERO; query_elements];
    for lane in 0..batch {
        for token in 0..tokens {
            for head in 0..q_heads {
                for element in 0..head_dim {
                    let index = ((lane * tokens + token) * q_heads + head) * head_dim + element;
                    let value = ((lane * 23 + token * 17 + head * 11 + element * 7) % 61) as f32;
                    q_values[index] = f16::from_f32((value - 30.0) / 128.0);
                }
            }
        }
    }
    let mut page_values = vec![-1i32; batch * max_pages];
    let mut k_values = vec![f16::ZERO; cache_elements];
    let mut v_values = vec![f16::ZERO; cache_elements];
    for lane in 0..batch {
        for logical_page in 0..context.div_ceil(page_size) {
            let physical_page = logical_page * batch + if lane_swap { 1 - lane } else { lane };
            page_values[lane * max_pages + logical_page] = physical_page as i32;
            for offset in 0..page_size {
                let position = logical_page * page_size + offset;
                for element in 0..head_dim {
                    let index = (physical_page * page_size + offset) * head_dim + element;
                    let key = ((lane * 29 + position * 13 + element * 5) % 67) as f32;
                    let value = ((lane * 31 + position * 19 + element * 3) % 71) as f32;
                    k_values[index] = f16::from_f32((key - 33.0) / 128.0);
                    v_values[index] = f16::from_f32((value - 35.0) / 64.0);
                }
            }
        }
    }
    let mut visible_values = Vec::with_capacity(total);
    for _lane in 0..batch {
        for token in 0..tokens {
            visible_values.push((context - tokens + token + 1) as i32);
        }
    }
    device
        .write(bytemuck::cast_slice(&q_values), &q, 0)
        .unwrap();
    device
        .write(bytemuck::cast_slice(&k_values), &k_cache, 0)
        .unwrap();
    device
        .write(bytemuck::cast_slice(&v_values), &v_cache, 0)
        .unwrap();
    device
        .write(bytemuck::cast_slice(&page_values), &page_tables, 0)
        .unwrap();
    device
        .write(bytemuck::cast_slice(&visible_values), &visible_lens, 0)
        .unwrap();
    device
        .write(
            bytemuck::cast_slice(&vec![canary; query_elements + guard]),
            &output,
            0,
        )
        .unwrap();
    kernels
        .attn_verify_segmented_f16_hd256(
            &output,
            &q,
            &k_cache,
            &v_cache,
            &page_tables,
            &visible_lens,
            batch,
            tokens,
            q_heads,
            kv_heads,
            page_size,
            max_pages,
            0.0625,
            &stream,
        )
        .unwrap();

    for lane in 0..batch {
        let lane_elements = tokens * q_heads * head_dim;
        let q_lane = device
            .alloc(lane_elements * 2, MemKind::Device, Pool::Activations)
            .unwrap();
        let page_table_lane = device
            .alloc(max_pages * 4, MemKind::Device, Pool::Activations)
            .unwrap();
        let visible_lane = device
            .alloc(tokens * 4, MemKind::Device, Pool::Activations)
            .unwrap();
        let expected = device
            .alloc(lane_elements * 2, MemKind::Device, Pool::Activations)
            .unwrap();
        device
            .write(
                bytemuck::cast_slice(&q_values[lane * lane_elements..(lane + 1) * lane_elements]),
                &q_lane,
                0,
            )
            .unwrap();
        device
            .write(
                bytemuck::cast_slice(&page_values[lane * max_pages..(lane + 1) * max_pages]),
                &page_table_lane,
                0,
            )
            .unwrap();
        device
            .write(
                bytemuck::cast_slice(&visible_values[lane * tokens..(lane + 1) * tokens]),
                &visible_lane,
                0,
            )
            .unwrap();
        kernels
            .attn_decode_batch_exact_f16_hd256(
                &expected,
                &q_lane,
                &k_cache,
                &v_cache,
                &page_table_lane,
                &visible_lane,
                tokens,
                q_heads,
                kv_heads,
                page_size,
                max_pages,
                0.0625,
                &stream,
            )
            .unwrap();
        device.synchronize().unwrap();
        let mut actual_bytes = vec![0u8; lane_elements * 2];
        let mut expected_bytes = vec![0u8; lane_elements * 2];
        device
            .read(&output, lane * lane_elements * 2, &mut actual_bytes)
            .unwrap();
        device.read(&expected, 0, &mut expected_bytes).unwrap();
        assert_eq!(
            actual_bytes, expected_bytes,
            "ctx={context}, lane_swap={lane_swap}, lane={lane}"
        );
    }

    let mut guard_bytes = vec![0u8; guard * 2];
    device
        .read(&output, query_elements * 2, &mut guard_bytes)
        .unwrap();
    assert!(
        bytemuck::cast_slice::<u8, f16>(&guard_bytes)
            .iter()
            .all(|value| *value == canary),
        "canary ctx={context}, lane_swap={lane_swap}"
    );
}

#[test]
fn segmentowana_atencja_nvidia_jest_bitowo_zgodna_z_serial() {
    for (context, tokens) in [
        (1usize, 1usize),
        (31, 6),
        (32, 6),
        (32, 32),
        (33, 6),
        (64, 32),
        (128, 6),
        (512, 8),
        (2048, 8),
    ] {
        for lane_swap in [false, true] {
            run_segmented_attention_exact_case(context, tokens, lane_swap);
        }
    }
}

#[test]
fn kernele_b8_nie_czytaja_ani_nie_zapisuja_nieaktywnych_wierszy() {
    let Some(device) = device() else { return };
    let kernels = Kernels::load(device.clone()).unwrap();
    let stream = device.create_stream().unwrap();
    let rows = 9usize;
    let cols = 64usize;
    let guard_elements = 17usize;
    let mut q8_weights = vec![0u8; rows * (cols / 32) * 34];
    for block in q8_weights.chunks_exact_mut(34) {
        block[..2].copy_from_slice(&f16::ONE.to_bits().to_le_bytes());
        block[2..].fill(1);
    }
    let nvfp4_weights = vec![0u8; rows * (cols / 64) * 36];
    let q8 = device
        .alloc(q8_weights.len(), MemKind::Device, Pool::Weights)
        .unwrap();
    let nvfp4 = device
        .alloc(nvfp4_weights.len(), MemKind::Device, Pool::Weights)
        .unwrap();
    device.write(&q8_weights, &q8, 0).unwrap();
    device.write(&nvfp4_weights, &nvfp4, 0).unwrap();

    for tokens in [6usize, 8] {
        let input_values: Vec<f16> = (0..tokens * cols)
            .map(|index| f16::from_f32((index % 31) as f32 * 0.01 - 0.15))
            .collect();
        let input = device
            .alloc(input_values.len() * 2, MemKind::Device, Pool::Activations)
            .unwrap();
        device
            .write(bytemuck::cast_slice(&input_values), &input, 0)
            .unwrap();

        let f16_canary = f16::from_bits(0x7bcd);
        let f16_output_values = vec![f16_canary; tokens * rows + guard_elements];
        let q8_output = device
            .alloc(
                f16_output_values.len() * 2,
                MemKind::Device,
                Pool::Activations,
            )
            .unwrap();
        let nvfp4_output = device
            .alloc(
                f16_output_values.len() * 2,
                MemKind::Device,
                Pool::Activations,
            )
            .unwrap();
        device
            .write(bytemuck::cast_slice(&f16_output_values), &q8_output, 0)
            .unwrap();
        device
            .write(bytemuck::cast_slice(&f16_output_values), &nvfp4_output, 0)
            .unwrap();
        kernels
            .gemm_q8_0_i8mma_at(&q8_output, &q8, 0, &input, rows, cols, tokens, &stream)
            .unwrap();
        kernels
            .gemm_nvfp4_gguf_f16(
                &nvfp4_output,
                &nvfp4,
                &input,
                rows,
                cols,
                tokens,
                1.0,
                &stream,
            )
            .unwrap();

        let f32_canary = f32::from_bits(0x7fc0_1234);
        let exact_output_values = vec![f32_canary; tokens * rows + guard_elements];
        let exact_output = device
            .alloc(
                exact_output_values.len() * 4,
                MemKind::Device,
                Pool::Activations,
            )
            .unwrap();
        device
            .write(bytemuck::cast_slice(&exact_output_values), &exact_output, 0)
            .unwrap();
        kernels
            .gemm_q8_0_f16_exact_out_f32_at(
                &exact_output,
                &q8,
                0,
                &input,
                rows,
                cols,
                tokens,
                &stream,
            )
            .unwrap();
        device.synchronize().unwrap();

        for output in [&q8_output, &nvfp4_output] {
            let mut bytes = vec![0u8; f16_output_values.len() * 2];
            device.read(output, 0, &mut bytes).unwrap();
            let values = bytemuck::cast_slice::<u8, f16>(&bytes);
            assert!(values[..tokens * rows]
                .iter()
                .all(|value| *value != f16_canary));
            assert!(values[tokens * rows..]
                .iter()
                .all(|value| *value == f16_canary));
        }
        let mut exact_bytes = vec![0u8; exact_output_values.len() * 4];
        device.read(&exact_output, 0, &mut exact_bytes).unwrap();
        let exact_values = bytemuck::cast_slice::<u8, f32>(&exact_bytes);
        assert!(exact_values[..tokens * rows]
            .iter()
            .all(|value| value.to_bits() != f32_canary.to_bits()));
        assert!(exact_values[tokens * rows..]
            .iter()
            .all(|value| value.to_bits() == f32_canary.to_bits()));
    }
}
