# SPLADE (Bielik-SPLADE) a BM25 w RAG TentaFlow - analiza

Stan na 2026-12-01. Dokument badawczy, bez zmian w kodzie. Źródła: karty modeli i pliki
konfiguracyjne w repozytoriach Hugging Face (pobrane 2026-12-01), publikacja PIRB, kod repozytorium
(ścieżka:linia). Liczby z kart modeli to pomiary autorów, nie nasze, chyba że napisano inaczej
(sekcja 2.4 to nasza sonda).

## 0. Wniosek w skrócie

- **Licencja: Gemma Terms of Use, nie Apache/MIT.** Oba modele (i cała kolekcja Bielik-SPLADE
  v1.0) są traktowane przez autorów jako "Gemma Model Derivative". Komercyjne użycie jest
  dozwolone, ale z warunkami: obowiązkowe przeniesienie zakazów z Gemma Prohibited Use Policy do
  umowy z użytkownikami, plik `NOTICE`, kopia warunków, prawo Google do ograniczenia użycia,
  prawo kalifornijskie. Udostępnianie modelu "jako usługi przez API" jest w tej licencji
  "Distribution". Nie wolno go więc **wbudować w binarkę ani domyślnie włączyć** bez decyzji
  prawnej; można go oferować jako model instalowany przez administratora, tak jak dziś
  `polish-rerank` (też Gemma).
- **Jakość:** na 32 publicznych zadaniach PIRB Bielik-SPLADE-82M ma nDCG@10 55,01 wobec 40,32
  dla BM25 (pyserini), wariant static 52,37. Na zadaniach prawnych PolEval-2022 ok. 84,6 wobec
  67,7-69,4 dla BM25. To duży zysk dla wyszukiwania słownego **samego w sobie**. Zysk w
  hybrydzie z dobrym modelem dense jest dużo mniejszy: w PIRB (inna fuzja niż nasza - LTR, nie
  RRF) dense+SPLADE bije dense+BM25 o 0,2-2,1 pkt, mniej przy większym modelu dense. Nikt nie
  zmierzył dense + BM25 + SPLADE + reranker po polsku ani na naszych dokumentach.
- **Rekomendacja:** **nie zastępować BM25.** Dodać SPLADE jako **opcjonalny trzeci sygnał**
  (wariant: dokumenty przez 82M ONNX int8, zapytania przez tabelę static), wyłączony domyślnie,
  uruchamiany jako usługa instalowana przez admina, i włączyć go dopiero po pomiarze na naszym
  zestawie pytań prawnych. BM25 zostaje, bo jest zawsze dostępny (slim, iOS, Android, brak
  modelu, licencja), trzyma literały (numery przepisów, kwoty) i kosztuje zero. Szczegóły i plan:
  sekcja 5.

## 1. Czym się różnią oba modele

### 1.1 Bielik-SPLADE-82M-v1.0 (pełny model)

| cecha | wartość | źródło |
|---|---|---|
| architektura | `RobertaForMaskedLM`, 6 warstw, hidden 768, 12 głów, FFN 3072 | [config.json](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0/blob/main/config.json) |
| model bazowy | `sdadas/polish-splade` (82M, ta sama architektura i tokenizer), ten z kolei z `polish-distilroberta` | [karta](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0), [karta polish-splade](https://huggingface.co/sdadas/polish-splade) |
| słownik / wymiar sparse | 50 001 tokenów = 50 001 wymiarów | config.json `vocab_size`, karta "50,001 dimensions" |
| pooling | `max` po tokenach z `relu`, w ONNX `max_t log1p(relu(logits))` | [1_SpladePooling/config.json](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0/blob/main/1_SpladePooling/config.json), [onnx_splade.json](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0-ONNX-INT8/blob/main/onnx_splade.json) |
| max długość | 512 tokenów, dłuższe ucinane | [sentence_bert_config.json](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0/blob/main/sentence_bert_config.json), karta "Limitations" |
| prefiks/instrukcja | brak | karta "No query prefix" |
| format wag | `model.safetensors` fp32, 328 MB; osobne repo [ONNX INT8](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0-ONNX-INT8) `model.onnx` 227 MiB (opset 17) | lista plików API HF |
| biblioteki | `sentence-transformers >= 5.0` (`SparseEncoder`); ONNX: tylko `onnxruntime` + `tokenizers` | karta "Usage", karta ONNX |
| kalibracja rzadkości | przesunięty bias głowicy MLM, cel <= 410 wymiarów/dok., bez progu w czasie inferencji | karta "Sparsification" |
| licencja | Gemma Terms of Use | karta "License", API `license:gemma` |

Wyjście ONNX to **gotowy wektor** `[batch, 50001]` (pooling w grafie), nie logity MLM, więc nie
jest to backend ONNX `SparseEncoder` ([karta ONNX](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0-ONNX-INT8)).

### 1.2 Bielik-SPLADE-static-v1.0 ("static" = inference-free po stronie ZAPYTANIA)

- **Zapytanie bez sieci, dokument przez model.** Strona zapytania to tabela: tokenizer +
  lookup, bez transformera i GPU. Dokumenty koduje pełny model 82M. Karta: "The query side is a
  lookup table, not a neural network ... Documents are encoded by the full model"
  ([karta](https://huggingface.co/speakleash/Bielik-SPLADE-static-v1.0)).
- Repo to `SparseEncoder` z routerem dwóch ścieżek
  ([config.json](https://huggingface.co/speakleash/Bielik-SPLADE-static-v1.0/blob/main/config.json)):
  `query` -> `SparseStaticExpansion`, `document` -> `MLMTransformer` + `SpladePooling`.
  Waga dokumentowa ma identyczny SHA-256 jak 82M (karta), więc indeks z 82M jest zgodny bez
  ponownego indeksowania.
- Tabela: 250 001 wierszy (50 001 tokenów + 200 000 wierszy dla całych słów i par sąsiednich
  słów), 6 slotów `(wymiar, waga)` na wiersz, 1 346 293 aktywnych slotów; wektor zapytania =
  max po trafionych wierszach. Plik `static_query.safetensors` 16,2 MB
  ([static_query.json](https://huggingface.co/speakleash/Bielik-SPLADE-static-v1.0/blob/main/query_0_SparseStaticExpansion/static_query.json),
  lista plików API HF).
- Zapytanie czyta tylko **128 tokenów**
  ([query_0_SparseStaticExpansion/config.json](https://huggingface.co/speakleash/Bielik-SPLADE-static-v1.0/blob/main/query_0_SparseStaticExpansion/config.json)).
- Działa **tylko** nad indeksem z Bielik-SPLADE-82M lub -50M (karta "Requirements and limits").
- Wymaga `trust_remote_code=True` (moduł `static_query_expansion.py`, 227 linii; logika to jedno
  gather + scatter-max, łatwa do przepisania w Rust - zob. 4.4).
- Brak kontekstu: to samo słowo zawsze rozwija się tak samo (karta "Limitations").
- Licencja: Gemma (tabela uczona na wynikach modelu 82M, repo zawiera też jego wagi).

## 2. Jakość

### 2.1 PIRB, 32 publiczne zadania (z 41), nDCG@10

Źródło: tabele w kartach [82M](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0#results) i
[static](https://huggingface.co/speakleash/Bielik-SPLADE-static-v1.0#results). Wyniki BM25 i
`sdadas/polish-splade` autorzy wzięli z [tablicy PIRB](https://huggingface.co/spaces/sdadas/pirb)
i uśrednili po tych samych 32 zadaniach; sami ich nie uruchamiali. Średnich nie da się porównać
ze średnimi z 41 zadań na tablicy PIRB (9 zadań Web Datasets jest niepublicznych).

| zadanie | 82M | static (zapyt.) nad indeksem 82M | polish-splade (Apache-2.0) | BM25 |
|---|---:|---:|---:|---:|
| **średnia 32 zadań** | **55,01** | **52,37** | 51,34 | 40,32 |
| poleval-2022-test-A-legal-questions | 84,58 | 81,47 | 80,44 | 67,70 |
| poleval-2022-test-B-legal-questions | 84,70 | 81,19 | 78,39 | 69,37 |
| msmarco-pl | 32,07 | 28,74 | 30,69 | 10,16 |
| nq-pl | 43,17 | 39,25 | 40,42 | 15,74 |
| scifact-pl | 68,86 | 67,66 | 64,70 | 61,49 |
| nfcorpus-pl (jedyne, gdzie BM25 wygrywa) | 32,76 | 33,12 | 29,84 | **41,12** |

Wariant 50M: 53,81 ([karta 50M](https://huggingface.co/speakleash/Bielik-SPLADE-50M-v1.0)).

### 2.2 Hybryda z dense - co jest zmierzone

Jedyne polskie pomiary to PIRB ([arXiv 2402.13350](https://arxiv.org/abs/2402.13350), Tabela 3,
sekcja 6.2), dla starego `polish-splade` (SPLADE++), nie dla Bielik-SPLADE. **Fuzja to nie RRF**,
tylko wyuczony LambdaMART (XGBoost) na wynikach obu list, 100 kandydatów z każdego indeksu
(sekcja 6.1). Wybrane wiersze (średnia 41 zadań, nDCG@10):

| model dense (po fine-tuningu) | sam dense | + BM25 | + SPLADE |
|---|---:|---:|---:|
| multilingual-e5-small | 51,38 | 53,56 | 55,63 |
| multilingual-e5-base | 54,13 | 55,59 | 56,79 |
| multilingual-e5-large | 57,44 | 58,47 | 58,66 |
| polish-roberta-v2-large (destylowany) | 58,06 | 58,82 | 59,23 |

Wniosek z tych liczb: przewaga SPLADE nad BM25 **w hybrydzie** maleje z jakością modelu dense:
2,07 pkt dla małego, 0,19-0,41 pkt dla dużych. Sam zysk hybrydy nad czystym dense to 0,8-4,3 pkt.
PIRB nie raportuje jakości hybrydy z rerankerem cross-encoder (porównuje tylko szybkość:
LTR ~1500 zapytań/s wobec 2-5 zapytań/s dla rerankera).

**Brakuje (nikt tego nie zmierzył, o ile udało się ustalić):**
- Bielik-SPLADE w hybrydzie z dense, z jakąkolwiek fuzją;
- trzy listy (dense + BM25 + SPLADE) z RRF;
- wpływ na końcową jakość po rerankerze (u nas `polish-rerank` / Qwen3-Reranker);
- dokumenty dłuższe niż fragment PIRB i polskie akty prawne pocięte jak u nas (`outline::split`).

Ostrożność ogólna: [The Fusion Tax (arXiv 2610.30612)](https://arxiv.org/abs/2610.30612) pokazuje
na korpusach angielskich, że hybryda wygrywa w średniej, ale pogarsza 13-48% pojedynczych
zapytań względem lepszego składnika; RRF płaci najwięcej, gdy dense jest wyraźnie silniejszy;
podmiana BM25 na SPLADE tego nie usuwa; cross-encoder odzyskuje część strat.

### 2.3 Słabe strony (z kart i z budowy modelu)

- **512 tokenów dokumentu, 128 tokenów zapytania static** - reszta ucinana (karty). Nasze
  fragmenty muszą więc mieścić się w 512 tokenach tokenizera Bielik-SPLADE, inaczej koniec
  fragmentu nie ma wektora SPLADE (BM25 widzi cały tekst).
- **Tłumaczone dane treningowe**, domena: QA, Wikipedia, FAQ, prawo (PolEval legal-questions).
  Brak ewaluacji na pełnych tekstach ustaw/umów.
- **Static bez kontekstu** (karta static).
- **Literały**: SPLADE to rozkład na wagi tokenów podsłowowych; numer "27" czy kwota "120 000"
  to kilka tokenów, które model może osłabić albo rozszerzyć o tokeny podobne. Karty nie
  raportują testu dokładnych dopasowań; własna sonda w 2.4.
- **int8**: wektory int8 mają 0,88x aktywnych wymiarów fp32, Jaccard aktywnych wymiarów 0,693;
  jakość zapytań int8 nad indeksem PyTorch -0,18 pkt; **indeks zbudowany int8 nie był
  ewaluowany** ([karta ONNX](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0-ONNX-INT8#index-and-queries)).

### 2.4 Nasza sonda: literały prawne (ONNX int8 82M + tabela static, Apple M1, CPU)

Własny, mały test (nie benchmark): 6 sztucznych fragmentów w stylu ustawy o PIT, 8 zapytań,
`onnxruntime` 1.19.2 CPU, Apple M1 (8 rdzeni), model
[Bielik-SPLADE-82M-v1.0-ONNX-INT8](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0-ONNX-INT8)
dla dokumentów i zapytań "full", tabela static odtworzona 1:1 z `static_query_expansion.py`.
Skrypt: scratchpad sesji (`probe.py`), nie jest w repo. Fragmenty: [0] "Art. 27 ... do kwoty
120 000 zł - 12% minus ... 3600 zł", [1] "Art. 28 ... 85 528 zł - 17%", [2] "Art. 27a ...",
[3] "Art. 30ca. Ulga na powrót ...", [4] "Art. 30c ... 19%", [5] "Wynagrodzenie ... 120 000 zł
rocznie".

Tokenizacja literałów (tokenizer Bielik-SPLADE): `art. 27` -> `▁art . ▁27`; `art. 27a` ->
`▁art . ▁27 a`; `art. 30ca` -> `▁art . ▁30 ca`; `120 000 zł` -> `▁120 ▁000 ▁zł`; `120000 zł` ->
`▁12 0000 ▁zł`; `3600 zł` -> `▁3 600 ▁zł`; `Dz.U. 2022 poz. 1265` -> `... ▁20 22 ▁poz . ▁12 65`.

| zapytanie | full: najlepszy | static: najlepszy | uwagi |
|---|---|---|---|
| `art. 27` | **[2] Art. 27a** (18,43 vs 16,91 dla [0]) | **[2] Art. 27a** (11,69 vs 11,63) | **błąd**: "27a" zawiera token `▁27`, a model rozwija zapytanie do `▁26`, `▁28`; BM25 w `lexical.rs` traktuje "27" i "27a" jako różne termy (`lexical.rs:94`) i wskaże [0] |
| `co mówi art. 27 ustawy` | [2] Art. 27a | [2] Art. 27a | ten sam błąd |
| `art. 30ca` | [3] poprawnie (17,03 vs 15,56 dla 30c) | [3] poprawnie | margines mały |
| `art. 30c` | [4] poprawnie (17,50 vs 15,24) | [4] poprawnie | |
| `próg 120 000 zł` | [5] pensja (9,53 vs 9,03 dla [0]) | [5] | oba zawierają kwotę; rozstrzyga szum rozwinięć |
| `kwota 3600 zł` | [0] poprawnie | [0] poprawnie | |
| `ulga na powrót` | [3] poprawnie, wyraźnie | [3] | tu SPLADE jest mocny (odmiana `powrotu`, `ulgę`) |

Dryf terminów widoczny w rozwinięciach: zapytanie o kwotę dostaje `▁VAT`, `▁850`, `▁honor`; o
`art. 27` dostaje `▁Ash`, `▁263`; static dla "co mówi" dodaje `▁mówienie`, `▁synonim`.
Wymiary niezerowe na fragment (int8, krótkie fragmenty ~40-70 tokenów): 116-221.

Czasy na M1 (CPU EP, int8): zapytanie p50 **20,7 ms** na 1 wątku, **6,2 ms** na wszystkich;
fragmenty ~194 tokeny: **1,8 fragm./s** na 1 wątku, **6,3 fragm./s** na wszystkich (batch 8).
Tabela static w czystym Pythonie (z tokenizacją): **0,018 ms** p50. Szczytu pamięci nie
mierzono. Wniosek: ingest projektu z 400 fragmentami to ~1 min CPU M1 na sam SPLADE; zapytanie
static jest darmowe.

Wniosek z sondy: SPLADE **nie zastępuje** BM25 dla numerów przepisów z literą (27 vs 27a) i
kwot, bo dzieli je na podsłowa i rozwija do sąsiednich liczb; jest lepszy w odmianie i
parafrazie. To argument za uzupełnieniem, nie zamianą.

## 3. Koszt

| wariant | wymiary/dok. | wymiary/zapytanie (śr./med.) | postingi/zapytanie (śr.) | kodowanie zapytania, CPU | źródło |
|---|---:|---:|---:|---|---|
| 82M (zapyt. i dok.) | 378,5 | 123,0 / 70 | 13 945 | 44,9 ms PyTorch fp32; 3,7 ms ONNX int8 (6 wątków); 10,5 ms (1 wątek) | [karta 82M](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0#cost), [ONNX](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0-ONNX-INT8#speed) |
| static nad indeksem 82M | 378,5 | 71,0 / 41 | 9 046 | 0,56 ms (1 wątek, z narzutem ST; sam lookup 0,05 ms + tokenizacja 0,19 ms) | [karta static](https://huggingface.co/speakleash/Bielik-SPLADE-static-v1.0#cost) |
| 50M | 346,4 | 120,7 / 76 | 12 725 | 16,0 ms fp32; 2,2 ms ONNX int8 (6 wątków) | [karta 50M](https://huggingface.co/speakleash/Bielik-SPLADE-50M-v1.0) |
| polish-splade | 424,5 | 132,4 / 74 | 16 807 | - | karta 82M |

- **Dokumenty (ingest), CPU Ryzen 5 5600X:** ONNX int8 27,6 fragmentu/s na 6 wątkach (7,3 na
  1 wątku), PyTorch fp32 15,0/3,9; średnio 87 tokenów na fragment. **Szczyt pamięci ok. 4 GB**
  przy batchu 8, bo graf buduje logity MLM `[batch, len, 50001]` fp32 (~200 kB na token);
  po załadowaniu 332 MiB ([karta ONNX](https://huggingface.co/speakleash/Bielik-SPLADE-82M-v1.0-ONNX-INT8#speed)).
  Zalecane <= 4096 tokenów na przebieg.
- **GPU / Apple:** autorzy nie podają pomiarów na GPU ani na Apple Silicon; ONNX int8 jest
  przeznaczony na CPU ("on a GPU use the PyTorch model"). Nasze pomiary na M1 (CPU) w 2.4.
- **Rozmiar indeksu:** ~378 niezerowych par `(u32, f32)` = ok. 3 kB surowych danych na fragment
  (bez narzutu indeksu). BM25 w `lexical.rs` ma tyle termów, ile różnych słów fragmentu plus
  ich rdzenie (`lexical.rs:89-100`) - dla fragmentu 87 tokenów to rząd kilkudziesięciu do ~150
  termów; dokładnej liczby u nas nie mierzono.
- **Latencja zapytania**: static to praktycznie koszt tokenizacji; pełny model to 3,7-10,5 ms
  CPU plus 332 MiB pamięci stale. Postingi static są o 35% tańsze od pełnego modelu.

## 4. Integracja w TentaFlow - stan kodu

### 4.1 Jak dziś liczymy BM25 (`tentaflow-core/src/services/vector/lexical.rs`)

- `encode_passages` liczy BM25 (k1=1,2, b=0,75) z **IDF po fragmentach jednego dokumentu** i
  wypieka wagi w wektorze, bo backend nie trzyma statystyk korpusu (`lexical.rs:8-13`, `:34-64`).
- Zapytanie: każdy term z wagą 1 (`lexical.rs:68-75`).
- Termy: małe litery, polskie znaki złożone do ASCII, liczba dziesiętna "4,9" w jednym słowie,
  słowa jednoliterowe odrzucane poza cyframi (`lexical.rs:106-142`); słowo > 5 liter dodaje
  rdzeń `xxxxx*` z wagą 0,5; **słowo z cyfrą zostaje całe** ("30c" != "30ca") (`lexical.rs:86-100`).
- Termy z linii kontekstu fragmentu (`# A › B › C`) mają podłogę wagi 0,5, bo IDF per dokument
  zeruje tytuł (`lexical.rs:27-31`, `:51-58`).
- Id termu = FNV-1a 32-bit (`lexical.rs:146-153`), więc pole sparse przyjmuje dowolne `u32`.
- Użycie: zapis w bloku `store` (`flow_engine/node_adapters/store.rs:350-354`), zapytanie w
  bloku `vector` (`flow_engine/node_adapters/vector.rs:462`) i w Projektach
  (`project_studio/knowledge.rs:169`). Dokładne miejsca w aktach (`art. 31`, `§ 5`) obsługuje
  osobny lookup miejsc, niezależny od BM25 (`vector.rs:471-475`).

### 4.2 zvec: pole sparse

- Kolekcja ma **jedno** pole sparse o stałej nazwie `"sparse"` (`tentaflow-zvec/src/lib.rs:106-108`),
  typ `SPARSE_VECTOR_FP32`, indeks HNSW z metryką IP (`lib.rs:412-440`).
- Wymiar SPLADE (indeksy 0..50000) mieści się w `u32`; zvec nie deklaruje wymiaru pola sparse
  (`zvec_field_schema_create(..., 0)`, `lib.rs:428-433`). Limit warstwy zdalnej: 65 536 termów
  na wektor (`services/vector/remote.rs:435-446`) - SPLADE (~380) go nie dotyka.
- `hybrid_search` buduje multi-query z **dwoma** sub-query (dense `vec` + `sparse`) i fuzją RRF
  albo ważoną (`lib.rs:841-934`); C API przyjmuje dowolną liczbę sub-query i tablicę wag
  (`tentaflow-zvec-sys/vendor/include/zvec/c_api.h:2559-2591`), ale fuzji trzech list u nas nie
  testowano.
- Reguła "sparse od założenia albo nigdy": przestrzeń bez pola sparse jest zastępowana dopiero
  gdy jest pusta (`store.rs:317-349`). To samo dotknie drugiego pola sparse dla SPLADE: dodanie
  go wymaga przebudowy przestrzeni (ponowny ingest).
- RRF k=60 i zamiana wyniku na pseudo-odległość: `services/vector/doc_vectors.rs:17-20`, `:58-109`.
- zvec v0.7.0 (`scripts/versions.env:32`) ma też typy indeksu `INVERT` i `FTS`
  (`c_api.h:883-884`); nie badano, czy dają lepsze wyszukiwanie słowne niż obecne HNSW po sparse.

**Wniosek:** wektor SPLADE technicznie zmieści się w istniejącym polu, ale **zastąpienie** BM25
w tym polu zabiera BM25. Trzeci sygnał wymaga drugiego pola sparse (np. `"splade"`) i
rozszerzenia `Collection::create_or_open`/`hybrid_search` o listę pól, albo osobnej przestrzeni
i fuzji w Rust.

### 4.3 Silniki inferencji, które mamy

| silnik | gdzie | czy uruchomi SPLADE | uwagi |
|---|---|---|---|
| `ort` 2.0.0-rc.12, load-dynamic (`Cargo.toml:215`, `tentaflow-core/Cargo.toml:345`) | desktop, **tylko** z `inference-supertonic` lub `vision-ort` (`tentaflow-core/Cargo.toml:39`, `:42`) | **tak** - eksport ONNX INT8 to dokładnie `input_ids` + `attention_mask` -> `sparse_vector` | edycja `full` ma `inference-supertonic` (`tentaflow/Cargo.toml:16-23`); slim nie. Na Linux jeden ORT w procesie (`inference/onnxruntime.rs`) |
| `tokenizers` 0.23 (`Cargo.toml:294`) | dziś tylko `forge-tokenize` w tentaflow-infer | tak, do `tokenizer.json` | do core trzeba dodać zależność |
| llama.cpp (`inference/llama_aux.rs`) | wszędzie poza slim | **nie** - pooling tylko NONE/MEAN/CLS/LAST/RANK, brak max po logitach MLM (`~/.cache/tentaflow-native-libs/src/llama.cpp/include/llama.h:179-184`, ref v1.1.0) | |
| MLX Swift bridge (`inference/mlx_swift_bridge.rs`) | macOS/iOS | nie ma ścieżki SPLADE; jest embedded reranker (`mlx_swift_bridge.rs:168`) | wymagałoby portu RoBERTa-MLM do Swift |
| candle | **brak** w workspace | - | |
| usługi python-bundle/docker (`tentaflow-containers/`) | Linux/Windows/macOS | tak, `sentence-transformers` | wzorzec: `embeddings/_services/*.toml`, `reranker/_services/*.toml` |
| TentaForge (`reranker/_services/tentaforge-rerank.toml`) | Linux/macOS | nie obsługuje SPLADE | osobny silnik |

Mobile: iOS/Android budują core z `inference-llamacpp` (+ MLX na iOS, sherpa na Android), bez
`ort` (`tentaflow-mobile/core/Cargo.toml:17`, `:34`, `:41`). sherpa-onnx na iOS/Android linkuje
**własny statyczny ORT**, niedostępny przez crate `ort` (CLAUDE.md, sekcja "one ONNX Runtime").

Podobne usługi: surface `embeddings` (6 manifestów) i `rerank` (9); brak surface dla wektorów
sparse. Precedens licencyjny: `polish-rerank` jest Gemma
(`tentaflow-containers/reranker/_services/polish-rerank.toml:9`, `:20`), instalowany przez
admina, tylko macOS python-bundle.

### 4.4 Gdzie można by uruchomić SPLADE

1. **Zapytanie static w Rust, w core** - tabela 16 MB + tokenizer 3,3 MB, logika: tokenizacja,
   wiersze słów/par, max po slotach (`static_query_expansion.py`). Bez ORT, działa wszędzie,
   także na iOS/Android/slim. Ale dalej wymaga dokumentów zakodowanych pełnym modelem.
2. **Dokumenty przez ONNX INT8 w core** (`ort`, CPU), tylko edycja full na desktopie.
   Ryzyko: szczyt ~4 GB przy batchu 8 - trzeba ciąć do <= 4096 tokenów na przebieg i liczyć się z
   tym przy równoległym ingeście (dziś semafor 2 ingestów, CLAUDE.md "Knowledge").
3. **Usługa "sparse-embeddings" (python-bundle/docker)**, nowy surface, alias np.
   `rag-sparse`; mesh pozwala kodować dokumenty na innym węźle (jak dziś embeddings).

### 4.5 Slim, iOS, Android

- **Slim** (bez silników lokalnych): BM25 musi zostać jedynym sygnałem słownym, chyba że
  w meshu jest węzeł z usługą SPLADE. Tabela static w core nic nie da bez indeksu SPLADE.
- **iOS/Android**: brak ORT dla crate `ort`; kodowanie dokumentów lokalnie niemożliwe bez nowej
  ścieżki (MLX/CoreML/llama.cpp nie mają SPLADE). Zapytanie static działa lokalnie (Rust).
  Dokumenty mogłyby przyjść już z wektorami SPLADE przez sync/mesh, ale dziś wektory nie są
  synchronizowane, tylko liczone na węźle (do sprawdzenia przy projekcie).
- **Brak usługi lub brak licencji** = BM25 + dense jak dziś.

## 5. Rekomendacja

### 5.1 Decyzja

**Zostawić BM25 i dodać SPLADE jako opcjonalny, wyłączony domyślnie trzeci sygnał.** Nie
zastępować BM25, bo:

1. **Licencja Gemma** wyklucza domyślne/wbudowane użycie bez decyzji prawnej; BM25 musi
   działać bez tej zgody.
2. **Dostępność:** slim, iOS, Android i węzły bez usługi nie mają jak kodować dokumentów.
3. **Literały:** BM25 u nas świadomie trzyma "30ca" != "30c", kwoty z przecinkiem i tytuł
   aktu przez podłogę wagi kontekstu (4.1). SPLADE tego nie gwarantuje (2.3, 2.4).
4. **Zysk w hybrydzie jest niepewny**: w PIRB z silnym dense różnica SPLADE vs BM25 to 0,2-0,4
   pkt (2.2), a my mamy jeszcze reranker i lookup miejsc.
5. Mocne strony SPLADE (rozwinięcie słownictwa, synonimy, odmiana) częściowo pokrywa już dense.

Gdzie SPLADE może realnie pomóc: pytania sformułowane innymi słowami niż przepis, przy słabym
modelu `rag-embeddings` (mały/kwantyzowany na telefonie) - tam PIRB pokazuje największy zysk.

### 5.2 Wariant modelu

- **Dokumenty:** Bielik-SPLADE-82M (ONNX INT8 na CPU lub PyTorch na GPU w usłudze). 50M jako
  tańsza alternatywa (53,81, ~57% czasu 82M); tabela static działa też nad indeksem 50M
  (52,33 na 31 zadaniach, karta static).
- **Zapytania:** tabela static w Rust (0,05 ms lookup, bez modelu w pamięci, działa na każdym
  węźle, także slim/mobile, jeśli indeks istnieje). Koszt: -2,64 pkt wobec pełnego modelu.
  Dla zapytań > 128 tokenów (plan wyszukiwania generuje krótkie) - bez znaczenia.
- **Alternatywa licencyjna:** `sdadas/polish-splade` (Apache-2.0, 51,34) - czysta komercyjnie,
  ale bez wariantu static (tabela działa tylko z indeksem Bielik) i bez gotowego ONNX.

### 5.3 Fuzja przy 3 (i 4) listach

- RRF jest bezparametrowy względem skal, więc pasuje do różnych list:
  `score(d) = sum_i w_i / (k + rank_i(d))`, k = 60 jak dziś (`doc_vectors.rs:20`), d spoza listy
  i nie dostaje składnika.
- **Wagi list**: zacząć od dense 1,0, BM25 1,0, SPLADE 0,5. Powód: SPLADE i dense są silnie
  skorelowane (oba "po znaczeniu"); z wagą 1,0 dwa sygnały semantyczne przegłosują BM25 i
  literał spadnie w rankingu - dokładnie przypadek, dla którego BM25 dodano. Wagi do
  ustalenia pomiarem, nie ręcznie.
- Głębokość każdej listy równa puli rerankera (dziś top_k 100), RRF przed rerankerem; lookup
  miejsc dalej wstawia trafione przepisy na początek (`vector.rs:471`).
- **TentaGraf (HippoRAG2) jako 4. lista**: nie wrzucać go do tej samej RRF z wagą 1 - graf daje
  krótką listę fragmentów osiągniętych spacerem (PPR), których ranking ma inną naturę. Lepiej:
  osobna lista z wagą (np. 0,5) albo "gwarantowane miejsca" (top-N grafu zawsze do puli
  rerankera), podobnie jak lookup miejsc. Każdy nowy sygnał zwiększa "fusion tax" (2.2), więc
  reranker jest obowiązkowy przy 3-4 listach.
- zvec: albo drugie pole sparse + multi-query z 3 sub-query i `set_rerank_weighted`/RRF
  (`c_api.h:2566`), albo osobne zapytania i fuzja w Rust w `doc_vectors::search_namespace`.
  Fuzja w Rust jest prostsza do dołączenia grafu (który nie jest w zvec) - jedna funkcja RRF
  dla wszystkich list.

### 5.4 Plan (etapy, każdy z bramką pomiarową)

1. **Pomiar bez integracji** (1-2 dni): zbiór pytań z naszych projektów (akty prawne, w tym
   pytania o numery artykułów i kwoty, oraz parafrazy), offline: dense, dense+BM25 (stan
   obecny), dense+SPLADE, dense+BM25+SPLADE, każdy z rerankerem i bez; Recall@50/100 przed
   rerankerem i nDCG@10 po. Bramka: SPLADE dodaje > ~2 pkt Recall@100 przed rerankerem i nie
   pogarsza pytań o literały.
2. **Decyzja licencyjna** (prawnik): czy oferujemy model Gemma jako usługę instalowaną przez
   admina (jak `polish-rerank`), z warunkami Gemma w EULA, i czy hostowanie przez nasze `/v1/*`
   dla zewnętrznych aplikacji (Hosted Service = Distribution) jest akceptowalne.
3. **Usługa `sparse-embeddings`** (python-bundle/docker, ONNX INT8 lub PyTorch na GPU), alias
   `rag-sparse`, wyłączona domyślnie; bez aliasu = brak SPLADE, zero zmian zachowania.
4. **Core:** drugie pole sparse (`splade`) przy zakładaniu przestrzeni, gdy alias istnieje;
   blok `store` zapisuje oba; zapytanie static w Rust (tabela pobierana z usługą, nie w binarce,
   bo licencja); fuzja ważona RRF w Rust. Przestrzenie istniejące: SPLADE dopiero po ponownym
   ingeście (reguła z `store.rs:317-349`).
5. **TentaGraf** jako czwarta lista tą samą funkcją fuzji, po zmierzeniu (5.3).

Fallback na każdym etapie: brak aliasu, brak usługi, slim, mobile, przestrzeń bez pola
`splade` -> dense + BM25 jak dziś.

## 6. Czego nie ustalono

- Wyników Bielik-SPLADE w hybrydzie z dense (jakąkolwiek fuzją) - brak publikacji.
- Wyników na pełnych polskich aktach prawnych i dokumentach firmowych poza PIRB.
- Czasów na GPU i Apple Silicon od autorów; nasze M1 CPU w 2.4.
- Jakości indeksu zbudowanego w int8 (autorzy: nie ewaluowano).
- Czy zvec RRF poprawnie fuzjuje > 2 sub-query (API to przyjmuje, nie testowano).
- Blogu/publikacji SpeakLeash o tym modelu poza kartami HF - nie znaleziono
  (wyszukiwanie 2026-12-01).
- Ostatecznej interpretacji Gemma ToU dla naszego modelu dystrybucji - to kwestia prawna, nie
  techniczna.
