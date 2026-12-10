// =============================================================================
// Plik: q8_prepared.rs
// Opis: Sprawdza współdzieloną kwantyzację Q8_1 dla grupy projekcji DeltaNet.
// Przykład: cargo test -p forge-kernels --release --test q8_prepared -- --nocapture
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
            weights: 256 << 20,
            kv_cache: 4 << 20,
            activations: 128 << 20,
            kv_page_size: 256 << 10,
        },
    ) {
        Ok(device) => Some(device),
        Err(error) => {
            eprintln!("pominięto test prepared Q8 bez CUDA: {error}");
            None
        }
    }
}

fn weights(rows: usize, cols: usize, seed: usize) -> Vec<u8> {
    let mut data = vec![0u8; rows * (cols / 32) * 34];
    for (index, block) in data.chunks_exact_mut(34).enumerate() {
        block[..2].copy_from_slice(&f16::from_f32(0.0078125).to_bits().to_le_bytes());
        for (byte, value) in block[2..].iter_mut().enumerate() {
            *value = ((index * 17 + byte * 13 + seed * 29) & 0xff) as u8;
        }
    }
    data
}

fn activations(tokens: usize, cols: usize) -> Vec<f16> {
    (0..tokens * cols)
        .map(|index| f16::from_f32(((index * 31 % 67) as f32 - 33.0) / 16.0))
        .collect()
}

#[test]
fn prepared_q8_chroni_scratch_miedzy_dwoma_streamami() {
    let Some(device) = device() else { return };
    let kernels = Kernels::load(device.clone()).unwrap();
    let stream_a = device.create_stream().unwrap();
    let stream_b = device.create_stream().unwrap();
    let tokens_a = 6usize;
    let tokens_b = 8usize;
    let cols = 512usize;
    let rows = [2048usize, 48, 48];
    let weight_offset = 68usize;
    let guard = 19usize;
    let mut weight_buffers = Vec::with_capacity(rows.len());
    for (seed, &projection_rows) in rows.iter().enumerate() {
        let mut host = vec![0xa5; weight_offset];
        host.extend(weights(projection_rows, cols, seed));
        let buffer = device
            .alloc(host.len(), MemKind::Device, Pool::Weights)
            .unwrap();
        device.write(&host, &buffer, 0).unwrap();
        weight_buffers.push(buffer);
    }
    let host_a = activations(tokens_a, cols);
    let host_b = activations(tokens_b, cols)
        .iter()
        .enumerate()
        .map(|(index, value)| f16::from_f32(value.to_f32() * -0.75 + (index % 11) as f32 / 32.0))
        .collect::<Vec<_>>();
    let x_a = device
        .alloc(host_a.len() * 2, MemKind::Device, Pool::Activations)
        .unwrap();
    let x_b = device
        .alloc(host_b.len() * 2, MemKind::Device, Pool::Activations)
        .unwrap();
    device
        .write(bytemuck::cast_slice::<f16, u8>(&host_a), &x_a, 0)
        .unwrap();
    device
        .write(bytemuck::cast_slice::<f16, u8>(&host_b), &x_b, 0)
        .unwrap();

    let baseline = |x: &forge_hal::DevBuffer, tokens: usize, stream: &forge_hal::Stream| {
        let mut outputs = Vec::with_capacity(rows.len());
        for (&projection_rows, weight) in rows.iter().zip(&weight_buffers) {
            let initial = vec![f16::from_bits(0x7bcd); tokens * projection_rows + guard];
            let output = device
                .alloc(initial.len() * 2, MemKind::Device, Pool::Activations)
                .unwrap();
            device
                .write(bytemuck::cast_slice::<f16, u8>(&initial), &output, 0)
                .unwrap();
            kernels
                .gemm_q8_0_i8mma_at(
                    &output,
                    weight,
                    weight_offset,
                    x,
                    projection_rows,
                    cols,
                    tokens,
                    stream,
                )
                .unwrap();
            outputs.push(output);
        }
        stream.synchronize().unwrap();
        outputs
            .iter()
            .zip(rows)
            .map(|(output, projection_rows)| {
                let mut bytes = vec![0u8; (tokens * projection_rows + guard) * 2];
                device.read(output, 0, &mut bytes).unwrap();
                bytes
            })
            .collect::<Vec<_>>()
    };
    let expected_a = baseline(&x_a, tokens_a, &stream_a);
    let expected_b = baseline(&x_b, tokens_b, &stream_b);

    let mut outputs_a = Vec::with_capacity(rows.len());
    {
        let mut prepared = kernels
            .prepare_q8_1(&x_a, cols, tokens_a, &stream_a)
            .unwrap();
        for (&projection_rows, weight) in rows.iter().zip(&weight_buffers) {
            let initial = vec![f16::from_bits(0x7bcd); tokens_a * projection_rows + guard];
            let output = device
                .alloc(initial.len() * 2, MemKind::Device, Pool::Activations)
                .unwrap();
            device
                .write(bytemuck::cast_slice::<f16, u8>(&initial), &output, 0)
                .unwrap();
            kernels
                .gemm_q8_0_i8mma_prepared_at(
                    &output,
                    weight,
                    weight_offset,
                    &mut prepared,
                    projection_rows,
                    cols,
                    tokens_a,
                )
                .unwrap();
            outputs_a.push(output);
        }
    }
    let mut outputs_b = Vec::with_capacity(rows.len());
    std::thread::scope(|scope| {
        let churn_device = device.clone();
        let churn = scope.spawn(move || {
            for _ in 0..128 {
                let codes = churn_device
                    .alloc(tokens_b * cols, MemKind::Device, Pool::Activations)
                    .unwrap();
                let scales = churn_device
                    .alloc(
                        tokens_b * (cols / 32) * 4,
                        MemKind::Device,
                        Pool::Activations,
                    )
                    .unwrap();
                drop((codes, scales));
            }
        });
        {
            let mut prepared = kernels
                .prepare_q8_1(&x_b, cols, tokens_b, &stream_b)
                .unwrap();
            for (&projection_rows, weight) in rows.iter().zip(&weight_buffers) {
                let initial = vec![f16::from_bits(0x7bcd); tokens_b * projection_rows + guard];
                let output = device
                    .alloc(initial.len() * 2, MemKind::Device, Pool::Activations)
                    .unwrap();
                device
                    .write(bytemuck::cast_slice::<f16, u8>(&initial), &output, 0)
                    .unwrap();
                kernels
                    .gemm_q8_0_i8mma_prepared_at(
                        &output,
                        weight,
                        weight_offset,
                        &mut prepared,
                        projection_rows,
                        cols,
                        tokens_b,
                    )
                    .unwrap();
                outputs_b.push(output);
            }
        }
        churn.join().unwrap();
    });
    stream_b.synchronize().unwrap();

    for (lane, tokens, outputs, expected) in [
        (0usize, tokens_a, &outputs_a, &expected_a),
        (1usize, tokens_b, &outputs_b, &expected_b),
    ]
    .into_iter()
    {
        for (projection, ((output, expected), projection_rows)) in
            outputs.iter().zip(expected).zip(rows).enumerate()
        {
            let mut actual = vec![0u8; (tokens * projection_rows + guard) * 2];
            device.read(output, 0, &mut actual).unwrap();
            assert_eq!(
                &actual, expected,
                "lane={lane}, T={tokens}, projekcja={projection}"
            );
        }
    }
}
