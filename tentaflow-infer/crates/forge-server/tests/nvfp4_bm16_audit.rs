// =============================================================================
// Plik: nvfp4_bm16_audit.rs
// Opis: Sprawdza, że kafel NVFP4 BM32 generuje to samo co BM16 i w obu połówkach.
// Przykład: cargo test --release -p forge-server --test nvfp4_bm16_audit -- --ignored
// =============================================================================

use std::fs;
use std::path::Path;
use std::sync::Arc;

use forge_engine::model::{Model, ModelConfig};
use forge_engine::sample::SeqSampleParams;
use forge_engine::weights::NvFp4CtLayoutPolicy;
use forge_hal::Device;
use forge_hal::{gpu, PoolSizes};
use forge_server::source::{kv_pool_bytes, load_model, read_descriptor};

const BIELIK_DIR: &str = "/home/critix/repos/rust/TentaFlow/.runtime/models/models--TentaFlow--Bielik-PL-Minitron-7B-NVFP4/snapshots/831550e879fd7d700e3f6d79dffc14373deda3a7";
const PROMPT_DIR: &str = "/home/critix/.cache/tentaflow-profiles/concurrency-matrix-p1024-o256";
const PROMPT_FILES: [&str; 16] = [
    "prompt01-architecture.u32le",
    "prompt02-execution.u32le",
    "prompt03-roadmap.u32le",
    "prompt04-scheduler.u32le",
    "prompt05-memory.u32le",
    "prompt06-speculation.u32le",
    "prompt07-mtp_results.u32le",
    "prompt08-mtp_kernels.u32le",
    "prompt09-mtp_serving.u32le",
    "prompt10-comparison_a.u32le",
    "prompt11-comparison_b.u32le",
    "prompt12-comparison_c.u32le",
    "prompt13-codegen_a.u32le",
    "prompt14-codegen_b.u32le",
    "prompt15-status_a.u32le",
    "prompt16-status_b.u32le",
];

fn top2(values: &[f32]) -> (usize, usize) {
    let mut first = 0usize;
    let mut second = 1usize;
    if values[second] > values[first] {
        std::mem::swap(&mut first, &mut second);
    }
    for index in 2..values.len() {
        if values[index] > values[first] {
            second = first;
            first = index;
        } else if values[index] > values[second] {
            second = index;
        }
    }
    (first, second)
}

fn greedy_params() -> SeqSampleParams {
    SeqSampleParams {
        greedy: true,
        k: 1,
        inv_t: 1.0,
        top_p: 1.0,
        min_p: 0.0,
        seed: 0,
        step: 0,
        penalty: 1.0,
        frequency_penalty: 0.0,
        presence_penalty: 0.0,
        penalty_ids: Vec::new(),
        penalty_counts: Vec::new(),
    }
}

fn read_prompts() -> Vec<Vec<u32>> {
    PROMPT_FILES
        .iter()
        .map(|name| {
            let bytes = fs::read(Path::new(PROMPT_DIR).join(name)).expect("odczyt promptu");
            assert_eq!(
                bytes.len(),
                1024 * 4,
                "prompt {name} ma nieprawidłowy rozmiar"
            );
            bytes
                .chunks_exact(4)
                .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
                .collect()
        })
        .collect()
}

fn load_bielik(batch: usize, layout: NvFp4CtLayoutPolicy) -> Model {
    let path = Path::new(BIELIK_DIR);
    let descriptor = read_descriptor(path).expect("odczyt deskryptora");
    let kv_page_size = 32;
    let kv_pages = (batch.max(1) * 48).max(96);
    let device = gpu::open(
        0,
        PoolSizes {
            weights: 12 << 30,
            kv_cache: kv_pool_bytes(
                &descriptor,
                kv_page_size,
                kv_pages,
                forge_engine::kv::KvQuant::F16,
                false,
            )
            .expect("rozmiar KV")
            .max(1 << 30),
            activations: 2 << 30,
            kv_page_size: PoolSizes::DEFAULT_KV_PAGE,
        },
    )
    .expect("urządzenie CUDA");
    let device: Arc<dyn Device> = device;
    load_model(
        device,
        path,
        ModelConfig {
            weight_spill_dir: None,
            weight_host_budget: 0,
            kv_page_size,
            kv_pages,
            max_seq_len: 2048,
            kv_quant: forge_engine::kv::KvQuant::F16,
            kv_tier: Default::default(),
            prefix_cache: false,
            layer_range: None,
            tp_shard: forge_formats::TpShard { rank: 0, world: 1 },
            native_mtp: false,
            nvfp4_gguf_layout: forge_engine::model::Nvfp4GgufLayout::RowMajor36,
            nvfp4_ct_layout: layout,
        },
    )
    .expect("wczytanie Bielika")
    .model
}

fn prefill_serial(
    model: &mut Model,
    seq: &mut forge_engine::kv::SeqKv,
    prompt: &[u32],
) -> Vec<f32> {
    let chunks = prompt.chunks(128).collect::<Vec<_>>();
    for chunk in &chunks[..chunks.len() - 1] {
        model
            .prefill_chunk_device_sync(seq, chunk)
            .expect("serial prefill");
    }
    model
        .prefill_chunk(seq, chunks[chunks.len() - 1])
        .expect("finalny serial prefill")
}

fn prefill_serial_batch(
    model: &mut Model,
    seqs: &mut [forge_engine::kv::SeqKv],
    prompts: &[Vec<u32>],
) -> Vec<f32> {
    let mut logits = Vec::new();
    for (seq, prompt) in seqs.iter_mut().zip(prompts) {
        logits.extend(prefill_serial(model, seq, prompt));
    }
    logits
}

/// Generuje `steps` tokenów greedy dla `batch` sekwencji jednym batchowym
/// dekodem i zwraca kontynuację per lane.
fn free_generate(model: &mut Model, prompts: &[Vec<u32>], steps: usize) -> Vec<Vec<u32>> {
    let batch = prompts.len();
    let params = vec![greedy_params(); batch];
    let mut seqs = (0..batch).map(|_| model.new_seq()).collect::<Vec<_>>();
    let initial = prefill_serial_batch(model, &mut seqs, prompts);
    let vocab = initial.len() / batch;
    let mut current = (0..batch)
        .map(|lane| top2(&initial[lane * vocab..(lane + 1) * vocab]).0 as u32)
        .collect::<Vec<_>>();
    let mut ids = vec![Vec::with_capacity(steps); batch];
    for step in 0..steps {
        for lane in 0..batch {
            ids[lane].push(current[lane]);
        }
        if step + 1 < steps {
            let mut refs = seqs.iter_mut().collect::<Vec<_>>();
            current = model
                .batched_decode(&mut refs, &current, &params)
                .expect("batchowy dekod");
        }
    }
    for seq in &mut seqs {
        model.release_seq(seq);
    }
    ids
}

/// Kafel BM32 nie ma zewnętrznej referencji pełnych logitów, więc parytet
/// sprawdzamy strukturalnie: obie połowy kafla liczą to samo dla tych samych
/// promptów, a lane 0..15 muszą zgadzać się z audytowanym kaflem BM16.
#[test]
#[ignore = "wymaga CUDA i lokalnego Bielika"]
fn nvfp4_bm32_zgadza_sie_z_bm16_i_obiema_polowkami_kafla() {
    if !Path::new(BIELIK_DIR).is_dir() {
        eprintln!("pominięto: brak modelu Bielik");
        return;
    }
    const STEPS_PARITY: usize = 32;
    let prompts = read_prompts();
    assert_eq!(prompts.len(), 16, "test zakłada 16 promptów bazowych");
    let doubled: Vec<Vec<u32>> = prompts.iter().chain(prompts.iter()).cloned().collect();

    let mut model = load_bielik(32, NvFp4CtLayoutPolicy::S0N64K128);
    let wide = free_generate(&mut model, &doubled, STEPS_PARITY);
    let narrow = free_generate(&mut model, &prompts, STEPS_PARITY);

    for lane in 0..16 {
        assert_eq!(
            wide[lane],
            wide[lane + 16],
            "połówki kafla BM32 rozjechały się na lane {lane}"
        );
        assert_eq!(
            wide[lane], narrow[lane],
            "BM32 rozjechał się z BM16 na lane {lane}"
        );
    }
}
