// ===== File: cuda_vs_reference.rs - the CUDA executor against the host oracle =====
//
// The same `Dense`, the same checkpoint, the same operations - computed twice
// by two executors that share nothing below the contract. One reads GGUF
// superblocks with Mojo kernels on the GPU; the other rewrites them into the
// affine triple and multiplies them in scalar f32 on the CPU. Neither decoder
// is derived from the other, so agreement is evidence and not a coincidence.
//
// Why the reference and not the recorded mlx-lm logits: the fixture belongs to
// the MLX 4-bit export of Bielik, and these kernels read the source's blocks
// rather than the affine triple, so they cannot be pointed at that checkpoint
// at all. The GGUF build is the same MODEL but not the same WEIGHTS - Q4_K_M
// is a different quantization, so its logits are legitimately different
// numbers, and holding them to a fixture recorded from another quantization
// would be measuring the quantization. The reference answers any input, which
// is what §4 of docs/ZADANIE_CUDA_EXECUTOR.md calls the more important half.

// Wspólny moduł niesie też fiksturę mlx-lm, której ten plik nie używa - a
// każdy plik testowy jest osobną binarką, więc kompilator liczy jej martwość
// osobno dla każdego z nich.
#[allow(dead_code)]
mod common;

use std::path::PathBuf;
use std::sync::Arc;

use forge_hal::{cuda::CudaDevice, PoolSizes};
use forge_kernels::CudaExec;
use forge_model::dense::{Dense, Feed};

/// The GGUF build of Bielik. Found by extension rather than by name - the file
/// is named by whoever published it, and a hardcoded name turns a rename into
/// "no checkpoint, skipping".
fn checkpoint() -> Option<PathBuf> {
    let dir = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../.runtime/models/bielik-minitron-7b-v3-gguf"
    ));
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "gguf"))
}

/// The card, or nothing - and the difference between "nothing" and "busy".
///
/// A test that skips when the device fails to open reports a pass for a machine
/// whose card was merely taken by the previous run. So the two cases are told
/// apart: no CUDA at all is a skip, a CUDA that refuses the pools is a failure
/// with the reason attached.
fn device() -> Option<Arc<CudaDevice>> {
    if CudaDevice::free_vram(0).is_err() {
        eprintln!("pomijam: brak urządzenia CUDA");
        return None;
    }
    Some(CudaDevice::new(0, pools()).expect("karta jest, a nie oddała pul"))
}

/// Pools claimed for this test.
///
/// Explicit rather than `with_default_pools`, which takes 90% of free VRAM: on
/// a unified-memory part that is a hundred gigabytes taken from the machine
/// running the reference in the same process.
fn pools() -> PoolSizes {
    PoolSizes {
        weights: 8 << 30,
        kv_cache: 2 << 30,
        kv_page_size: PoolSizes::DEFAULT_KV_PAGE,
        activations: 1 << 30,
    }
}

/// Slot cache'u, w którym siedzą testy jednosekwencyjne.
const SLOT: usize = 0;

/// Dwa nasze własne przebiegi liczą to samo, z dokładnością do zaokrąglenia.
///
/// Różni się od `common::agrees` w JEDNYM miejscu i celowo: tam wzorcem jest
/// mlx-lm, więc wybrany token JEST odpowiedzią i musi się zgadzać co do
/// identyfikatora. Tutaj obie strony to nasze kernele, dzielące tę samą
/// arytmetykę i różniące się wyłącznie kolejnością sumowania - więc pierwsze
/// miejsce podlega tej samej regule remisu co dalsze: zamiana jest wyjaśniona
/// wtedy, gdy błąd TEGO przebiegu na TYCH DWÓCH logitach wystarcza, żeby je
/// odwrócić. Token naprawdę inny tego nie przejdzie: dzieli go od sąsiada
/// wielokrotność błędu na obu końcach.
fn same_arithmetic(what: &str, got: &[f32], want: &[f32]) {
    assert_eq!(got.len(), want.len());
    let err = common::spread_error(got, want);
    let ours = common::top_k(got, 5);
    let theirs = common::top_k(want, 5);
    for (rank, (a, b)) in ours.iter().zip(&theirs).enumerate() {
        if a == b {
            continue;
        }
        let separation = (want[*a] - want[*b]).abs() as f64;
        let slack = ((got[*a] - want[*a]).abs() + (got[*b] - want[*b]).abs()) as f64;
        assert!(
            separation <= slack,
            "{what}: miejsce {rank} zamienione, a druga droga dzieli je o \
             {separation:.4} przy błędzie {slack:.4} na tej parze - to nie jest remis"
        );
    }
    assert!(
        err < 0.05,
        "{what}: {:.3}% rozpiętości to nie jest ta sama arytmetyka",
        err * 100.0
    );
}

/// Każdy lane wsadu musi liczyć to, co ta sama sekwencja liczy sama.
///
/// To jest cały kontrakt lane'ów. Sekwencje dzielą jedno mnożenie i jedną
/// tablicę stron, więc każda pomyłka w adresowaniu - wiersz aktywacji, strona
/// cache'u, długość kontekstu - objawia się tym, że lane odpowiada na cudzy
/// prompt. Odpowiedź na cudzy prompt jest poprawną polszczyzną, więc nic poza
/// porównaniem z przebiegiem samotnym tego nie złapie.
///
/// Porównywane są LOGITY kroku, a wsad dostaje na wejściu token przebiegu
/// samotnego. Samotny liczy innym kernelem niż wsad, więc oba zaokrąglają
/// inaczej; przy porównaniu samych ciągów tokenów jeden remis rozjeżdża resztę
/// przebiegu i test przestaje mówić o adresowaniu, a zaczyna o tym, czy dobrano
/// szczęśliwy prompt - zmierzone: na wersji, na której ten test przechodził,
/// zmiana jednego identyfikatora w promptach wystarczała, żeby przestał.
/// Karmienie wsadu tokenem samotnego zamyka tę pętlę: każdy krok liczy się z
/// tego samego stanu, więc różnica może być tylko zaokrągleniem TEGO kroku - a
/// lane czytający cudze strony rozjeżdża się o całą rozpiętość, nie o
/// zaokrąglenie (podstawiony cudzy token daje tu 14,7% wobec 1,6% zgodnych).
///
/// Prompty mają RÓŻNE długości: przy równych każda pomyłka w pozycji bazowej i
/// w liczbie widocznych tokenów daje ten sam wynik co jej brak.
fn lanes_match_solo<E>(model: &mut Dense<E>, prompts: &[Vec<u32>], steps: usize)
where
    E: forge_graph::Executor + forge_graph::WeightStore,
{
    let mut solo: Vec<Vec<u32>> = Vec::with_capacity(prompts.len());
    let mut solo_logits: Vec<Vec<Vec<f32>>> = Vec::with_capacity(prompts.len());
    for prompt in prompts {
        model.reset(SLOT).expect("reset");
        let mut tokens = vec![model.prefill(SLOT, prompt).expect("prefill samotny")];
        let mut rows = vec![model.logits(0).expect("logity promptu")];
        for _ in 1..steps {
            let token = *tokens.last().expect("krok samotny ma poprzednika");
            tokens.push(
                model
                    .decode(&[Feed { slot: SLOT, token }])
                    .expect("krok samotny")[0],
            );
            rows.push(model.logits(0).expect("logity kroku samotnego"));
        }
        solo.push(tokens);
        solo_logits.push(rows);
    }

    for (slot, prompt) in prompts.iter().enumerate() {
        model.reset(slot).expect("reset");
        model.prefill(slot, prompt).expect("prefill lane'a");
    }
    let mut worst = 0f64;
    for step in 1..steps {
        let feed: Vec<Feed> = (0..prompts.len())
            .map(|slot| Feed {
                slot,
                token: solo[slot][step - 1],
            })
            .collect();
        let next = model.decode(&feed).expect("krok wsadowy");
        for (lane, &token) in next.iter().enumerate() {
            let got = model.logits(lane).expect("logity lane'a");
            let want = &solo_logits[lane][step];
            worst = worst.max(common::spread_error(&got, want));
            assert_eq!(
                token,
                common::top_k(&got, 1)[0] as u32,
                "lane {lane}, krok {step}: oddany token to nie argmax tego lane'a"
            );
            same_arithmetic(&format!("lane {lane}, krok {step}"), &got, want);
        }
    }
    eprintln!(
        "wsad wobec samotności: najgorsze {:.3}% rozpiętości",
        worst * 100.0
    );

    // Ta sama sekwencja na innym miejscu we wsadzie musi dać DOKŁADNIE to samo.
    //
    // To jest ostrzejsze niż porównanie z przebiegiem samotnym i z innego
    // powodu: samotny liczy innym kernelem, więc różni się o zaokrąglenie, a
    // dwa ustawienia tego samego wsadu liczą tym samym kernelem i muszą wyjść
    // co do bitu. Każda pomyłka w adresowaniu - wiersz aktywacji, wiersz
    // tablicy stron, długość kontekstu - jedzie z permutacją i wychodzi tutaj.
    let order: Vec<usize> = (0..prompts.len()).collect();
    let logits = |model: &mut Dense<E>, order: &[usize]| -> Vec<Vec<f32>> {
        for (slot, prompt) in prompts.iter().enumerate() {
            model.reset(slot).expect("reset");
            model.prefill(slot, prompt).expect("prefill lane'a");
        }
        let feed: Vec<Feed> = order
            .iter()
            .map(|&slot| Feed {
                slot,
                token: solo[slot][0],
            })
            .collect();
        model.decode(&feed).expect("krok permutacji");
        // Slot `order[lane]` siedzi w wierszu `lane`, więc wynik wraca na
        // miejsce slotu - inaczej porównywalibyśmy permutację z permutacją.
        let mut by_slot = vec![Vec::new(); order.len()];
        for (lane, &slot) in order.iter().enumerate() {
            by_slot[slot] = model.logits(lane).expect("logity lane'a");
        }
        by_slot
    };
    let straight = logits(model, &order);
    let reversed: Vec<usize> = order.iter().rev().copied().collect();
    let flipped = logits(model, &reversed);
    for (slot, (a, b)) in straight.iter().zip(&flipped).enumerate() {
        assert_eq!(
            a, b,
            "slot {slot} dostał inne logity po przestawieniu lane'ów we wsadzie"
        );
    }
}

#[test]
#[ignore = "wymaga karty NVIDIA i checkpointu GGUF"]
fn cuda_lanes_match_solo_runs() {
    let Some(path) = checkpoint() else {
        eprintln!("pomijam: brak checkpointu GGUF");
        return;
    };
    let Some(device) = device() else { return };
    let mut model = Dense::load(&path, |spec| CudaExec::new(device.clone() as Arc<_>, spec))
        .expect("wczytanie modelu na CUDA");
    assert!(model.max_lanes() >= 4, "wykonawca trzyma za mało lane'ów");

    // Cztery, bo tyle trzyma wykonawca, i o RÓŻNYCH długościach: przy równych
    // każda pomyłka w pozycji bazowej i w liczbie widocznych tokenów daje ten
    // sam wynik co jej brak.
    let prompts = vec![
        vec![1u32, 4234, 8123],
        vec![1u32, 991, 302, 15, 4234, 77, 2001],
        vec![1u32, 15],
        vec![1u32, 77, 2001, 302],
    ];
    let t = std::time::Instant::now();
    lanes_match_solo(&mut model, &prompts, 8);
    eprintln!(
        "{} lane'ów, 8 kroków, w {:.2} s",
        prompts.len(),
        t.elapsed().as_secs_f64()
    );

    // Ile to daje. Dekodowanie czyta całą macierz na krok, więc lane'y dzielą
    // ten odczyt - i to jest jedyny powód, dla którego istnieją. Liczba, a nie
    // założenie: gdyby wsad nic nie dawał, ta linia by to powiedziała.
    for lanes in [1usize, prompts.len()] {
        let feed: Vec<Feed> = (0..lanes).map(|slot| Feed { slot, token: 991 }).collect();
        let mut feed = feed;
        let t = std::time::Instant::now();
        for _ in 0..16 {
            let next = model.decode(&feed).expect("krok pomiaru");
            for (lane, &token) in next.iter().enumerate() {
                feed[lane].token = token;
            }
        }
        let secs = t.elapsed().as_secs_f64();
        eprintln!(
            "{lanes} lane: {:.1} tok/s łącznie, {:.1} tok/s na sekwencję",
            (16 * lanes) as f64 / secs,
            16.0 / secs
        );
    }
}
