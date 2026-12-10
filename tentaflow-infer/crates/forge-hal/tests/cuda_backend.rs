// ===== File: cuda_backend.rs - CUDA backend tests: bounds checking, graph replay lifetime =====
//
// Every test skips gracefully (with a stderr note) when no CUDA device is
// present, so the suite stays green on GPU-less CI while fully exercising the
// backend on real hardware.

#![cfg(feature = "cuda")]

use std::sync::Arc;

use forge_hal::cuda::{CudaDevice, PoolSizes};
use forge_hal::{Device, LaunchArgs, LaunchConfig, Pool};
use forge_types::MemKind;

const TEST_PTX: &[u8] = include_bytes!("kernels/hal_test_kernels.ptx");

const TEST_POOLS: PoolSizes = PoolSizes {
    weights: 32 * 1024 * 1024,
    kv_cache: 16 * 1024 * 1024,
    kv_page_size: 64 * 1024,
    activations: 16 * 1024 * 1024,
};

fn device() -> Option<Arc<CudaDevice>> {
    // `catch_unwind`, not just the `Err` arm: on a host with no CUDA driver
    // library at all - any Mac, for one - cudarc panics while lazily loading
    // it, so the graceful skip below never got a chance and the whole suite
    // went red instead of quiet.
    let created = std::panic::catch_unwind(|| CudaDevice::new(0, TEST_POOLS));
    let created = match created {
        Ok(result) => result,
        Err(_) => {
            eprintln!("skipping CUDA test: brak sterownika CUDA na tej maszynie");
            return None;
        }
    };
    match created {
        Ok(dev) => Some(dev),
        Err(e) => {
            eprintln!("skipping CUDA test: no usable CUDA device ({e})");
            None
        }
    }
}

fn write_f32(dev: &CudaDevice, buf: &forge_hal::DevBuffer, data: &[f32]) {
    let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
    dev.write(&bytes, buf, 0).unwrap();
}

fn read_f32(dev: &CudaDevice, buf: &forge_hal::DevBuffer, n: usize) -> Vec<f32> {
    let mut bytes = vec![0u8; n * 4];
    dev.read(buf, 0, &mut bytes).unwrap();
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

#[test]
fn graph_survives_handle_drop_during_replay() {
    let Some(dev) = device() else { return };
    let stream = dev.create_stream().unwrap();
    let module = dev.load_module(TEST_PTX).unwrap();
    let scale2 = module.kernel("scale2").unwrap();

    let n = 4096u32;
    let x = dev
        .alloc(n as usize * 4, MemKind::Device, Pool::Activations)
        .unwrap();
    write_f32(&dev, &x, &vec![1.0f32; n as usize]);

    let cfg = LaunchConfig::linear(n, 128);
    dev.begin_capture(&stream).unwrap();
    // Enough sequential work that the replay is still in flight when the
    // ExecGraph handle drops below.
    for _ in 0..64 {
        dev.launch(&scale2, &cfg, &LaunchArgs::new().buf(&x).scalar(n), &stream)
            .unwrap();
    }
    let graph = dev.end_capture(&stream).unwrap();

    // Dropping the last handle right after launch must not free the retained
    // buffers/kernels while the asynchronous replay still uses them.
    dev.launch_graph(&graph, &stream).unwrap();
    drop(graph);
    stream.synchronize().unwrap();

    let expected = 2.0f32.powi(64);
    assert!(read_f32(&dev, &x, n as usize)
        .iter()
        .all(|&v| v == expected));
    // Device-level synchronize prunes the pending-launch retention list.
    dev.synchronize().unwrap();
}

#[test]
fn bounds_check_rejects_offset_overflow() {
    let Some(dev) = device() else { return };
    let stream = dev.create_stream().unwrap();
    let a = dev.alloc(64, MemKind::Device, Pool::KvCache).unwrap();
    let b = dev.alloc(64, MemKind::Device, Pool::KvCache).unwrap();
    // `offset + bytes` wrapping past usize::MAX must fail the bound, not
    // slip through and issue an out-of-range CUDA copy.
    assert!(dev.copy(&a, usize::MAX - 8, &b, 0, 64, &stream).is_err());
    assert!(dev.copy(&a, 0, &b, usize::MAX - 8, 64, &stream).is_err());
    assert!(dev.write(&[0u8; 16], &a, usize::MAX - 8).is_err());
    let mut out = [0u8; 16];
    assert!(dev.read(&a, usize::MAX - 8, &mut out).is_err());
}
