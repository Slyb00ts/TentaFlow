// ===== File: qwen3_moe.rs - a mixture-of-experts checkpoint, end to end =====
//
// Qwen3-30B-A3B is the first checkpoint on this path that is not a dense llama,
// and it brings three things at once: a query projection wider than the
// residual stream, a learned per-head norm on Q and K, and a routed FFN. Each
// has its own hermetic gate in `forge-kernels`; this file is the one that says
// they compose, on real weights, in the order a real model runs them.
//
// Two gates, and they answer different questions. The comparison against the
// host reference says the arithmetic is the same arithmetic. The English
// continuation says the result is a MODEL - two implementations of the same
// misunderstanding would agree with each other and still say nothing.

#[allow(dead_code)]
mod common;

use std::path::PathBuf;
use std::sync::Arc;

use forge_hal::{cuda::CudaDevice, PoolSizes};
use forge_kernels::CudaExec;
use forge_model::dense::Dense;

const SLOT: usize = 0;

fn checkpoint() -> Option<PathBuf> {
    let dir = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../.runtime/models/qwen3-30b-a3b-gguf"
    ));
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "gguf"))
}

/// Pools sized for this checkpoint rather than by fraction.
///
/// 18.56 GB of weights on a part whose CUDA allocator reports about 20 GB free,
/// so the other two pools are what is left rather than what is comfortable.
fn device() -> Option<Arc<CudaDevice>> {
    if CudaDevice::free_vram(0).is_err() {
        eprintln!("pomijam: brak urządzenia CUDA");
        return None;
    }
    let pools = PoolSizes {
        weights: 18 << 30,
        kv_cache: 512 << 20,
        kv_page_size: PoolSizes::DEFAULT_KV_PAGE,
        activations: 320 << 20,
    };
    Some(CudaDevice::new(0, pools).expect("karta jest, a nie oddała pul"))
}

/// A step recorded at one width, after the buffers it names were replaced.
///
/// The executor records a decode step once and replays it, which makes the
/// recording a set of ADDRESSES. The mixture's scratch is sized for the widest
/// step seen so far and REPLACED when a wider one arrives, so a long prompt
/// that follows a short conversation frees exactly the buffers the recorded
/// decode step launches over.
///
/// Held by the RECORDING COUNT rather than by tokens, deliberately. The
/// released region stays mapped, so a stale recording reads and writes its own
/// now-unowned scratch and keeps answering correctly - right up until that
/// memory is handed to something else. A token comparison would pass today and
/// say nothing about the invariant that has to hold.
#[test]
#[ignore = "wymaga karty NVIDIA i checkpointu Qwen3-MoE"]
fn a_recorded_step_does_not_outlive_the_buffers_it_names() {
    let Some(path) = checkpoint() else {
        eprintln!("pomijam: brak checkpointu Qwen3-MoE");
        return;
    };
    let Some(device) = device() else { return };
    let mut model = Dense::load(&path, |spec| CudaExec::new(device.clone() as Arc<_>, spec))
        .expect("wczytanie Qwen3-MoE na CUDA");

    let prompt = vec![1u32, 991, 302, 15, 4234];
    // Long enough that a step is recorded rather than only warmed up.
    model.reset(SLOT).expect("reset");
    let before = model.generate(SLOT, &prompt, 8).expect("przebieg samotny");
    assert_eq!(
        model.exec_mut().recorded_steps(),
        1,
        "krok dekodowania nie został w ogóle nagrany"
    );

    // Wider than anything the short prompt asked for, so the mixture sizes its
    // scratch again: 64 tokens is 512 selections against the 40 of five.
    let long: Vec<u32> = prompt.iter().cycle().take(64).copied().collect();
    model.reset(1).expect("reset drugiego slotu");
    model.prefill(1, &long).expect("długi prefill");
    assert_eq!(
        model.exec_mut().recorded_steps(),
        0,
        "nagranie przeżyło bufory, które nazywa"
    );

    model.reset(SLOT).expect("reset");
    let after = model.generate(SLOT, &prompt, 8).expect("przebieg samotny");
    assert_eq!(
        before, after,
        "ten sam prompt po szerszym kroku poszedł inaczej: {before:?} wobec {after:?}"
    );
}
