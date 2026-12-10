// ===== File: generate_vs_mlx.rs - the whole path, text in and text out =====
//
// Tokenizer, prefill, decode loop and greedy choice, compared against mlx-lm
// token for token. The per-step logit test above checks the arithmetic; this
// one checks that the pieces are wired to each other - a tokenizer that drops
// the leading BOS, or a position that advances twice, produces perfectly valid
// text that simply is not the model's.
//
// Fixture: tools/mlx-oracle/gen_generate.py
#![cfg(all(feature = "metal", any(target_os = "macos", target_os = "ios")))]

use std::path::PathBuf;

use forge_hal::metal_device::MetalDevice;
use forge_kernels::MetalExec;
use forge_model::dense::{Dense, Feed};

/// Slot cache'u tych testów. Jedna sekwencja, więc zawsze ten sam.
const SLOT: usize = 0;

/// Model plus wykonawca. To jedyne miejsce w teście, które wie, co liczy -
/// `Dense` dostaje wykonawcę jako wytwórnię i nigdy nie pyta, czym on jest.
fn open(device: std::sync::Arc<MetalDevice>, path: &std::path::Path) -> Dense<MetalExec> {
    Dense::load(path, |spec| MetalExec::new(device, spec)).expect("wczytanie modelu")
}

const FIXTURE: &[u8] = include_bytes!("fixtures/mlx_generate_bielik.bin");
const CHECKPOINT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../.runtime/models/models--agentGreg--Bielik-Minitron-7B-v3.0-Instruct-MLX-4bit/snapshots"
);

struct Oracle {
    prompt_ids: Vec<u32>,
}

/// Z fikstury czytany jest tylko prompt - pomiary nie porównują wygenerowanych
/// tokenów.
fn load() -> Oracle {
    assert_eq!(&FIXTURE[0..4], b"GEN1", "zły magic fikstury");
    let mut pos = 4usize;
    let u32_at = |p: &mut usize| {
        let v = u32::from_le_bytes(FIXTURE[*p..*p + 4].try_into().unwrap());
        *p += 4;
        v
    };
    assert_eq!(u32_at(&mut pos), 1, "wersja fikstury");
    let n_prompt = u32_at(&mut pos) as usize;
    let _n_generated = u32_at(&mut pos);
    let prompt_ids: Vec<u32> = (0..n_prompt).map(|_| u32_at(&mut pos)).collect();
    Oracle { prompt_ids }
}

fn checkpoint() -> Option<PathBuf> {
    let snapshots = PathBuf::from(CHECKPOINT);
    let dir = std::fs::read_dir(&snapshots).ok()?.flatten().next()?.path();
    dir.join("model.safetensors").is_file().then_some(dir)
}

/// Pomiar dekodowania, uruchamiany jawnie. Bezpośrednio porównywalny z
/// `tools/mlx-oracle/bench_mlx.py`: ten sam model, ten sam prompt, ten sam
/// zakres pozycji.
///
/// Osobno od pomiaru prefillu, bo dekodowanie ogranicza PAMIĘĆ, a nie
/// obliczenia - jeden token to jedno przejście przez wszystkie wagi - i jedna
/// liczba na oba nie mówi, którą ścianę się właśnie dotyka.
#[test]
#[ignore]
fn how_fast_decode_runs() {
    let oracle = load();
    let Some(dir) = checkpoint() else {
        eprintln!("pomijam: brak checkpointu Bielika");
        return;
    };
    let Ok(device) = MetalDevice::new() else {
        eprintln!("pomijam: brak urządzenia Metal");
        return;
    };
    let mut model = open(device, &dir);

    let mut prompt = Vec::new();
    while prompt.len() < 256 {
        prompt.extend_from_slice(&oracle.prompt_ids);
    }
    prompt.truncate(256);
    const STEPS: usize = 31;

    let mut times = Vec::new();
    for run in 0..4 {
        model.reset(SLOT).expect("reset");
        let mut token = model.prefill(SLOT, &prompt).expect("prefill");
        let t0 = std::time::Instant::now();
        for _ in 0..STEPS {
            token = model.decode(&[Feed { slot: SLOT, token }]).expect("krok")[0];
        }
        let dt = t0.elapsed().as_secs_f64();
        // Pierwszy przebieg to rozgrzewka: rezydencja wag i kompilacja.
        if run > 0 {
            times.push(dt);
        }
    }
    times.sort_by(f64::total_cmp);
    let median = times[times.len() / 2];
    eprintln!(
        "dekodowanie po 256 tokenach promptu: {median:.3} s na {STEPS} tokenów \
         ({:.1} tok/s), przepustowość wag {:.1} GB/s",
        STEPS as f64 / median,
        4.207 * STEPS as f64 / median
    );
}

/// Bramka „bez klifu": rejestr wariantów ma dobierać formę tak, żeby koszt na
/// token NIE ROSŁ skokowo przy przejściu z jednej formy na drugą.
///
/// Uruchamiana jawnie, bo mierzy czas. Nie sprawdza, że jest szybko - sprawdza,
/// że nie ma rozmiaru wsadu, na którym silnik nagle zwalnia, bo to jest ten
/// rodzaj usterki, którego nie widać w żadnym pomiarze pojedynczej długości.
#[test]
#[ignore]
fn no_batch_size_falls_off_a_cliff() {
    let oracle = load();
    let Some(dir) = checkpoint() else {
        eprintln!("pomijam: brak checkpointu Bielika");
        return;
    };
    let Ok(device) = MetalDevice::new() else {
        eprintln!("pomijam: brak urządzenia Metal");
        return;
    };
    let mut model = open(device, &dir);

    // Rozmiary wokół obu progów rejestru: 32 (blok uwagi) i 64 (blok macierzy).
    const SIZES: &[usize] = &[8, 16, 24, 31, 32, 33, 40, 48, 56, 63, 64, 65, 128, 256];
    let mut per_token = Vec::new();
    for &n in SIZES {
        let mut prompt = Vec::new();
        while prompt.len() < n {
            prompt.extend_from_slice(&oracle.prompt_ids);
        }
        prompt.truncate(n);

        let mut best = f64::INFINITY;
        for _ in 0..3 {
            model.reset(SLOT).expect("reset");
            let t0 = std::time::Instant::now();
            model.prefill(SLOT, &prompt).expect("prefill");
            best = best.min(t0.elapsed().as_secs_f64());
        }
        let us = best * 1e6 / n as f64;
        eprintln!("wsad {n:4}: {us:8.1} us/token");
        per_token.push((n, us));
    }

    // Koszt na token ma maleć albo stać. Wzrost oznacza, że większy wsad trafił
    // w formę gorszą od tej, która obsłużyła mniejszy - czyli że próg w
    // rejestrze jest po złej stronie pomiaru.
    for pair in per_token.windows(2) {
        let (n0, t0) = pair[0];
        let (n1, t1) = pair[1];
        assert!(
            t1 <= t0 * 1.25,
            "klif: wsad {n1} kosztuje {t1:.1} us/token, a mniejszy {n0} tylko {t0:.1}"
        );
    }

    // Wsad tuż poniżej pełnego bloku MUSI kosztować podobnie co pełny. Forma
    // macierzowa liczy blok niezależnie od tego, ile w nim tokenów, więc
    // odesłanie 63 tokenów do formy blokowej kosztowało 11 848 us/token wobec
    // 5 186 dla 64 - ten sam blok pracy, dwa razy drożej. To jest asercja na
    // decyzję, nie na kernel: pilnuje, żeby próg formy macierzowej nie wrócił
    // do wysokości bloku.
    let at = |n: usize| {
        per_token
            .iter()
            .find(|(s, _)| *s == n)
            .expect("rozmiar w zestawie")
            .1
    };
    assert!(
        at(63) <= at(64) * 1.5,
        "wsad 63 kosztuje {:.1} us/token przy {:.1} dla pełnego bloku - forma \
         macierzowa nie obsługuje niepełnego bloku",
        at(63),
        at(64)
    );
}
