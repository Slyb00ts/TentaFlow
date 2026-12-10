// ===== File: metal_backend.rs - the Metal backend through the public Device trait =====
//
// Exercised the way the engine uses it: allocate, write, load a module, launch
// on a stream, synchronize, read back. Skips cleanly when no Metal device is
// present so the suite stays green elsewhere.
#![cfg(all(feature = "metal", any(target_os = "macos", target_os = "ios")))]

use std::sync::Arc;

use forge_hal::metal_device::MetalDevice;
use forge_hal::{Device, LaunchArgs, LaunchConfig, Pool};
use forge_types::MemKind;

const SRC: &str = r#"
    #include <metal_stdlib>
    using namespace metal;
    kernel void scale_add(device float* out [[buffer(0)]],
                          device const float* in [[buffer(1)]],
                          constant float& k [[buffer(2)]],
                          constant uint& n [[buffer(3)]],
                          uint gid [[thread_position_in_grid]]) {
        if (gid < n) { out[gid] = in[gid] * k + 1.0f; }
    }
"#;

fn device() -> Option<Arc<MetalDevice>> {
    match MetalDevice::new() {
        Ok(dev) => Some(dev),
        Err(e) => {
            eprintln!("pomijam test Metal: {e}");
            None
        }
    }
}

fn write_f32(dev: &dyn Device, buf: &forge_hal::DevBuffer, values: &[f32]) {
    let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    dev.write(&bytes, buf, 0).unwrap();
}

fn read_f32(dev: &dyn Device, buf: &forge_hal::DevBuffer, n: usize) -> Vec<f32> {
    let mut bytes = vec![0u8; n * 4];
    dev.read(buf, 0, &mut bytes).unwrap();
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

#[test]
fn launches_a_kernel_through_the_trait() {
    let Some(dev) = device() else { return };
    let n = 1024usize;
    let input = dev.alloc(n * 4, MemKind::Device, Pool::Weights).unwrap();
    let output = dev.alloc(n * 4, MemKind::Device, Pool::Weights).unwrap();
    let values: Vec<f32> = (0..n).map(|i| i as f32).collect();
    write_f32(dev.as_ref(), &input, &values);

    let module = dev.load_module(SRC.as_bytes()).unwrap();
    let kernel = module.kernel("scale_add").unwrap();
    let stream = dev.create_stream().unwrap();

    let args = LaunchArgs::new()
        .buf(&output)
        .buf(&input)
        .scalar(3.0f32)
        .scalar(n as u32);
    dev.launch(
        &kernel,
        &LaunchConfig::linear(n as u32, 256),
        &args,
        &stream,
    )
    .unwrap();
    stream.synchronize().unwrap();

    let got = read_f32(dev.as_ref(), &output, n);
    for (i, v) in got.iter().enumerate() {
        assert_eq!(*v, i as f32 * 3.0 + 1.0, "element {i}");
    }
}
