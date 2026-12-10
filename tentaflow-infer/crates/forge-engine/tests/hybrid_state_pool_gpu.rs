// =============================================================================
// Plik: hybrid_state_pool_gpu.rs
// Opis: Sprawdza na CUDA izolację, eventy i reuse stanów DeltaNet oraz MTP.
// Przykład: FORGE_TEST_HYBRID_GGUF=model.gguf cargo test -p forge-engine --release --test hybrid_state_pool_gpu -- --nocapture
// =============================================================================

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use forge_engine::kv::SeqKv;
use forge_engine::model::{Model, ModelConfig};
use forge_engine::sample::{GpuSampler, SamplingParams};
use forge_engine::server::{spawn_engine_batched, EngineEvent, EngineRequest};
use forge_engine::speculation::{SpeculationCoordinator, SpeculativeConfig, SpeculativeState};
use forge_engine::tier::KvTierConfig;
use forge_formats::Gguf;
use forge_hal::Device;
use forge_hal::{gpu, PoolSizes};
use forge_tokenize::gguf_vocab;
use forge_tokenize::Tokenizer;

mod common;

#[link(name = "dl")]
unsafe extern "C" {}

const STEPS: usize = 6;
static GPU_TEST_LOCK: Mutex<()> = Mutex::new(());

type TestResult<T> = Result<T, Box<dyn Error>>;

fn greedy_sampler() -> GpuSampler {
    GpuSampler::new(SamplingParams {
        temperature: 0.0,
        ..SamplingParams::default()
    })
}

fn prompt(vocab: usize, salt: usize, len: usize) -> Vec<u32> {
    assert!(vocab > 2, "model testowy musi mieć niepusty słownik");
    (0..len)
        .map(|index| 1 + ((salt + index * 17) % (vocab - 1)) as u32)
        .collect()
}

fn prepare(model: &mut Model, prompt: &[u32]) -> TestResult<(SeqKv, GpuSampler, u32)> {
    let mut seq = model.new_seq();
    let mut sampler = greedy_sampler();
    model.prefill_chunk(&mut seq, prompt)?;
    let next = model.sample_last_logits(&mut sampler)?;
    Ok((seq, sampler, next))
}

struct MtpLane {
    seq: SeqKv,
    next: u32,
    tokens: Vec<u32>,
}

fn advance_mtp_budget(
    model: &mut Model,
    lane: &mut MtpLane,
    target: usize,
    budget: usize,
) -> TestResult<()> {
    if lane.tokens.len() >= target {
        return Ok(());
    }
    lane.tokens.push(lane.next);
    if lane.tokens.len() >= target {
        return Ok(());
    }
    let (draft, accepted, correction) = model.native_mtp_step(&mut lane.seq, lane.next, budget)?;
    for &token in &draft[..accepted] {
        if lane.tokens.len() < target {
            lane.tokens.push(token);
        }
    }
    lane.next = correction;
    Ok(())
}

fn generate_mtp(model: &mut Model, prompt: &[u32], target: usize) -> TestResult<Vec<u32>> {
    generate_mtp_budget(model, prompt, target, 3)
}

fn generate_mtp_budget(
    model: &mut Model,
    prompt: &[u32],
    target: usize,
    budget: usize,
) -> TestResult<Vec<u32>> {
    let (seq, _, next) = prepare(model, prompt)?;
    let mut lane = MtpLane {
        seq,
        next,
        tokens: Vec::with_capacity(target),
    };
    while lane.tokens.len() < target {
        advance_mtp_budget(model, &mut lane, target, budget)?;
    }
    model.release_seq(&mut lane.seq);
    Ok(lane.tokens)
}

struct ComboLane {
    seq: SeqKv,
    next: u32,
    tokens: Vec<u32>,
    proposer: SpeculativeState,
    ngram_forwards: usize,
}

fn seeded_ngram_state(
    coordinator: &SpeculationCoordinator,
    prompt: &[u32],
    next: u32,
    vocab: usize,
) -> TestResult<SpeculativeState> {
    let mut history = prompt.to_vec();
    let x = next.wrapping_add(4) % vocab as u32;
    let y = next.wrapping_add(5) % vocab as u32;
    history.extend([
        x,
        y,
        next,
        next.wrapping_add(1) % vocab as u32,
        next.wrapping_add(2) % vocab as u32,
        next.wrapping_add(3) % vocab as u32,
        x,
        y,
    ]);
    Ok(coordinator
        .new_state(&history)?
        .expect("n-gram powinien mieć stan hostowy"))
}

fn advance_combo(model: &mut Model, lane: &mut ComboLane, target: usize) -> TestResult<()> {
    if lane.tokens.len() >= target {
        return Ok(());
    }
    lane.tokens.push(lane.next);
    lane.proposer.observe(lane.next);
    if lane.tokens.len() >= target {
        return Ok(());
    }
    let draft = lane.proposer.draft(3)?;
    let (accepted, correction) = if draft.len() == 3 {
        lane.ngram_forwards += 1;
        let result =
            model.verify_greedy_draft_with_mtp_catchup(&mut lane.seq, lane.next, &draft)?;
        lane.proposer.commit(&draft, result.0)?;
        result
    } else {
        lane.proposer.cancel_draft();
        let (mtp_draft, accepted, correction) =
            model.native_mtp_step(&mut lane.seq, lane.next, 3)?;
        lane.proposer.observe_all(&mtp_draft[..accepted]);
        for &token in &mtp_draft[..accepted] {
            if lane.tokens.len() < target {
                lane.tokens.push(token);
            }
        }
        lane.next = correction;
        return Ok(());
    };
    for &token in &draft[..accepted] {
        if lane.tokens.len() < target {
            lane.tokens.push(token);
        }
    }
    lane.next = correction;
    Ok(())
}

fn generate_combo(model: &mut Model, prompt: &[u32], target: usize) -> TestResult<Vec<u32>> {
    let coordinator = SpeculationCoordinator::new(SpeculativeConfig::ngram(3)?)?;
    let (seq, _, next) = prepare(model, prompt)?;
    let vocab = model.weights.descriptor.params.vocab_size;
    let mut lane = ComboLane {
        seq,
        next,
        tokens: Vec::with_capacity(target),
        proposer: seeded_ngram_state(&coordinator, prompt, next, vocab)?,
        ngram_forwards: 0,
    };
    while lane.tokens.len() < target {
        advance_combo(model, &mut lane, target)?;
    }
    model.release_seq(&mut lane.seq);
    assert!(
        lane.ngram_forwards > 0,
        "serial MTP+n-gram nie wykonał pełnego draftu"
    );
    Ok(lane.tokens)
}

fn load_model(path: &Path, native_mtp: bool) -> Option<Model> {
    load_model_sized(path, native_mtp, 32, 8)
}

fn load_model_sized(
    path: &Path,
    native_mtp: bool,
    max_seq_len: usize,
    kv_pages: usize,
) -> Option<Model> {
    load_model_sized_with_tier(
        path,
        native_mtp,
        max_seq_len,
        kv_pages,
        KvTierConfig::default(),
    )
}

fn load_model_sized_with_tier(
    path: &Path,
    native_mtp: bool,
    max_seq_len: usize,
    kv_pages: usize,
    kv_tier: KvTierConfig,
) -> Option<Model> {
    let free = match gpu::free_vram(0) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("pominięto test puli hybrydowej: brak CUDA: {error}");
            return None;
        }
    };
    let activations = std::env::var("FORGE_TEST_ACTIVATIONS_MB")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .map(|value| value << 20)
        .unwrap_or_else(|| {
            if native_mtp {
                3usize << 29
            } else {
                1usize << 30
            }
        });
    let kv_cache = 256usize << 20;
    let weights = common::weights_pool(path, free, activations + kv_cache, "test puli hybrydowej")?;
    let device: Arc<dyn Device> = match gpu::open(
        0,
        PoolSizes {
            weights,
            kv_cache,
            activations,
            kv_page_size: PoolSizes::DEFAULT_KV_PAGE,
        },
    ) {
        Ok(device) => device,
        Err(error) => {
            eprintln!("pominięto test puli hybrydowej: nie można utworzyć CUDA: {error}");
            return None;
        }
    };
    Some(
        Model::load_gguf(
            device,
            path,
            ModelConfig {
                weight_host_budget: 0,
                weight_spill_dir: None,
                kv_page_size: 32,
                kv_pages,
                max_seq_len,
                prefix_cache: false,
                native_mtp,
                kv_tier,
                ..ModelConfig::default()
            },
        )
        .expect("model hybrydowy powinien się załadować"),
    )
}

fn tokenizer(path: &Path) -> TestResult<Tokenizer> {
    let gguf = Gguf::open(path)?;
    let vocab = gguf_vocab(&gguf)?;
    Ok(Tokenizer::from_gguf_vocab(&vocab)?)
}

fn collect_events(rx: Receiver<EngineEvent>) -> TestResult<Vec<u32>> {
    let mut tokens = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(120))? {
            EngineEvent::Token { id, .. } => tokens.push(id),
            EngineEvent::Done { tokens: count, .. } => {
                assert_eq!(tokens.len(), count);
                return Ok(tokens);
            }
            EngineEvent::Error(error) => return Err(error.into()),
        }
    }
}

fn server_request(prompt_tokens: Vec<u32>, max_tokens: usize) -> EngineRequest {
    EngineRequest {
        prompt_tokens,
        max_tokens,
        sampling: SamplingParams {
            temperature: 0.0,
            ..SamplingParams::default()
        },
        ..EngineRequest::default()
    }
}

fn run_server_hol_admission(path: &Path) -> TestResult<()> {
    let Some(model) = load_model_sized(path, false, 192, 6) else {
        return Ok(());
    };
    let vocab = model.weights.descriptor.params.vocab_size;
    let engine = spawn_engine_batched(
        model,
        Arc::new(tokenizer(path)?),
        2,
        32,
        12,
        SpeculativeConfig::off(),
    )?;
    let blocker = engine.submit(server_request(prompt(vocab, 919, 8), 88))?;
    match blocker.recv_timeout(Duration::from_secs(120))? {
        EngineEvent::Token { .. } => {}
        EngineEvent::Done { .. } => {
            return Err("request blokujący skończył się przed testem HOL".into());
        }
        EngineEvent::Error(error) => return Err(error.into()),
    }
    let delayed = engine.submit(server_request(prompt(vocab, 977, 8), 120))?;
    let small = engine.submit(server_request(prompt(vocab, 1031, 8), STEPS))?;
    assert_eq!(collect_events(small)?.len(), STEPS);
    assert!(matches!(delayed.try_recv(), Err(TryRecvError::Empty)));
    drop((blocker, delayed));
    engine.shutdown()?;
    Ok(())
}

#[test]
fn cuda_mtp_i_mtp_ngram_izoluja_przeplatane_sekwencje() -> TestResult<()> {
    let Some(path) = std::env::var_os("FORGE_TEST_HYBRID_GGUF").map(PathBuf::from) else {
        eprintln!("pominięto test puli MTP: brak FORGE_TEST_HYBRID_GGUF");
        return Ok(());
    };
    assert!(path.is_file(), "FORGE_TEST_HYBRID_GGUF nie wskazuje pliku");
    let _gpu_lock = GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut model) = load_model(&path, true) else {
        return Ok(());
    };
    model.validate_native_mtp_target()?;
    model.preflight_hybrid_state_slots(2)?;

    let vocab = model.weights.descriptor.params.vocab_size;
    let first_prompt = prompt(vocab, 17, 8);
    let second_prompt = prompt(vocab, 131, 8);
    let first_oracle = generate_mtp(&mut model, &first_prompt, STEPS)?;
    let second_oracle = generate_mtp(&mut model, &second_prompt, STEPS)?;

    let (first_seq, _, first_next) = prepare(&mut model, &first_prompt)?;
    let (second_seq, _, second_next) = prepare(&mut model, &second_prompt)?;
    let mut first = MtpLane {
        seq: first_seq,
        next: first_next,
        tokens: Vec::with_capacity(STEPS),
    };
    let mut second = MtpLane {
        seq: second_seq,
        next: second_next,
        tokens: Vec::with_capacity(STEPS),
    };
    while first.tokens.len() < STEPS || second.tokens.len() < STEPS {
        advance_mtp_budget(&mut model, &mut first, STEPS, 3)?;
        advance_mtp_budget(&mut model, &mut second, STEPS, 3)?;
    }
    model.release_seq(&mut first.seq);
    model.release_seq(&mut second.seq);
    assert_eq!(first.tokens, first_oracle);
    assert_eq!(second.tokens, second_oracle);

    let first_combo_oracle = generate_combo(&mut model, &first_prompt, STEPS)?;
    let second_combo_oracle = generate_combo(&mut model, &second_prompt, STEPS)?;
    let coordinator = SpeculationCoordinator::new(SpeculativeConfig::ngram(3)?)?;
    let (first_seq, _, first_next) = prepare(&mut model, &first_prompt)?;
    let (second_seq, _, second_next) = prepare(&mut model, &second_prompt)?;
    let mut first = ComboLane {
        seq: first_seq,
        next: first_next,
        tokens: Vec::with_capacity(STEPS),
        proposer: seeded_ngram_state(&coordinator, &first_prompt, first_next, vocab)?,
        ngram_forwards: 0,
    };
    let mut second = ComboLane {
        seq: second_seq,
        next: second_next,
        tokens: Vec::with_capacity(STEPS),
        proposer: seeded_ngram_state(&coordinator, &second_prompt, second_next, vocab)?,
        ngram_forwards: 0,
    };
    while first.tokens.len() < STEPS || second.tokens.len() < STEPS {
        advance_combo(&mut model, &mut first, STEPS)?;
        advance_combo(&mut model, &mut second, STEPS)?;
    }
    model.release_seq(&mut first.seq);
    model.release_seq(&mut second.seq);
    assert_eq!(first.tokens, first_combo_oracle);
    assert_eq!(second.tokens, second_combo_oracle);
    assert!(
        first.ngram_forwards > 0,
        "lane A nie wykonała pełnego draftu n-gram"
    );
    assert!(
        second.ngram_forwards > 0,
        "lane B nie wykonała pełnego draftu n-gram"
    );

    let (mut cancelled, _, cancelled_next) = prepare(&mut model, &first_prompt)?;
    let before_cancel = model.debug_mtp_state_snapshot(&cancelled)?;
    let cancelled_draft = model.mtp_propose_k(&mut cancelled, cancelled_next, 3)?;
    let after_cancel = model.debug_mtp_state_snapshot(&cancelled)?;
    assert_eq!(after_cancel, before_cancel);
    model.release_seq(&mut cancelled);

    let (mut reused, _, reused_next) = prepare(&mut model, &first_prompt)?;
    let reused_draft = model.mtp_propose_k(&mut reused, reused_next, 3)?;
    model.release_seq(&mut reused);
    assert_eq!(reused_next, cancelled_next);
    assert_eq!(reused_draft, cancelled_draft);

    Ok(())
}

#[cfg(feature = "test-hooks")]
#[test]
fn layer_major_rollback_przywraca_target_i_mtp_bitowo() -> TestResult<()> {
    let Some(path) = std::env::var_os("FORGE_TEST_HYBRID_GGUF").map(PathBuf::from) else {
        eprintln!("pominięto rollback layer-major: brak FORGE_TEST_HYBRID_GGUF");
        return Ok(());
    };
    let _gpu_lock = GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut model) = load_model_sized(&path, true, 128, 8) else {
        return Ok(());
    };
    let vocab = model.weights.descriptor.params.vocab_size;
    let mut seq = model.new_seq();
    model.prefill_chunk(&mut seq, &prompt(vocab, 3109, 33))?;
    let tokens = prompt(vocab, 4001, 32);

    for (fail_after_layer, fail_mtp_catchup, fail_after_mtp_commit, expected) in [
        (Some(5), false, false, "po warstwie 5"),
        (None, true, false, "catch-up MTP"),
        (None, false, true, "po commit MTP"),
    ] {
        let target_before = model.debug_hybrid_sequence_snapshot(&mut seq)?;
        let mtp_before = model.debug_mtp_state_snapshot(&seq)?;
        let pages_before = seq.pages.clone();
        let len_before = seq.len;
        let error = model
            .debug_hybrid_layer_major_rollback(
                &mut seq,
                &tokens,
                fail_after_layer,
                fail_mtp_catchup,
                fail_after_mtp_commit,
            )
            .expect_err("test wymusza błąd layer-major");
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(seq.len, len_before);
        assert_eq!(seq.pages, pages_before);
        assert_eq!(
            model.debug_hybrid_sequence_snapshot(&mut seq)?,
            target_before,
            "rollback targetu po błędzie {expected}"
        );
        common::assert_mtp_snapshot_eq(
            &model.debug_mtp_state_snapshot(&seq)?,
            &mtp_before,
            &format!("rollback MTP po błędzie {expected}"),
        );
    }
    model.release_seq(&mut seq);
    Ok(())
}

#[test]
fn hybrid_prefill_mtp_catchup_b2_kwarantannuje_pare_po_bledzie_rollbacku() -> TestResult<()> {
    let Some(path) = std::env::var_os("FORGE_TEST_HYBRID_GGUF").map(PathBuf::from) else {
        eprintln!("pominięto błąd rollbacku catch-up MTP B2: brak FORGE_TEST_HYBRID_GGUF");
        return Ok(());
    };
    let _gpu_lock = GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(mut model) = load_model_sized(&path, true, 64, 8) else {
        return Ok(());
    };
    if !model.hybrid_prefill_b2_capable(32) {
        return Ok(());
    }
    let vocab = model.weights.descriptor.params.vocab_size;
    let chunks = [prompt(vocab, 2201, 32), prompt(vocab, 2601, 32)];
    let mut seqs = [model.new_seq(), model.new_seq()];
    let [first, second] = &mut seqs;
    let mut lanes = [first, second];
    model.hybrid_prefill_b2_t32_device(&mut lanes, [&chunks[0], &chunks[1]])?;

    let error = model
        .debug_hybrid_prefill_mtp_catchup_b2_rollback_failure(
            &mut lanes,
            [&chunks[0], &chunks[1]],
            [true, true],
            1,
            0,
        )
        .expect_err("test wymusza błąd lane i rollbacku pary");
    assert!(error.to_string().contains("rollback pary nie powiódł się"));

    let reuse = model
        .debug_hybrid_prefill_mtp_catchup_b2_rollback(
            &mut lanes,
            [&chunks[0], &chunks[1]],
            [true, true],
            0,
        )
        .expect_err("zatruta pula nie może ponownie wydać pary MTP");
    assert!(reuse.to_string().contains("zatruta"));
    Ok(())
}

#[test]
fn server_admission_omija_duzy_request_czekajacy_na_kv() -> TestResult<()> {
    let Some(path) = std::env::var_os("FORGE_TEST_HYBRID_GGUF").map(PathBuf::from) else {
        eprintln!("pominięto E2E HOL admission: brak FORGE_TEST_HYBRID_GGUF");
        return Ok(());
    };
    assert!(path.is_file(), "FORGE_TEST_HYBRID_GGUF nie wskazuje pliku");
    let _gpu_lock = GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    run_server_hol_admission(&path)
}
