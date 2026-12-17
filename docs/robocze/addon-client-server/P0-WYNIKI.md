# P0 - sprawdzenie łańcucha narzędzi: wyniki (2026-12-16)

Dotyczy: `SPEC.md` rewizja 26, §9 (P0), §3.3, §3.4, §3.6, §4.4, §5.5, K10, decyzje domyślne §14 nr 1, 6 i 12.

Charakter: sonda wykonalności, nie kod produkcyjny. Żaden plik drzewa produkcyjnego nie został zmieniony
(poza tym dokumentem). Kod sondy leży poza repozytorium, w scratchpadzie sesji
(`/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/p0-client/`;
`scratchpad/` w repo nie jest w `.gitignore`, więc nie został użyty). Katalog jest ulotny - zawiera:
`client/` (szkielet `client.wasm`), `server/` (szkielet `addon.wasm` z eksportami per funkcja), `desc/` i
`descunref/` (deskryptory w zależnościach), `tool/` (`wasmparser` 0.251 + `wasm-encoder` 0.251 + `wasmi`
1.1.0: inspect / stamp / readrev / instrument / wasmi), `js/` (ten sam harness w Node, Chromium i WebKit
przez Playwright), `out/` (artefakty i wyniki JSON).

Środowisko: macOS (Apple Silicon), rustc 1.100.1, Node 26.13.1, Playwright: Chromium 149.0.7827.55
(headless shell), WebKit 26.5 (desktop JSC). Profil `release-wasm` skopiowany 1:1 z `Cargo.toml:424-429`
(`opt-level = "s"`, `lto = "thin"`, `codegen-units = 1`, `strip = true`).

## Podsumowanie

| # | Pozycja P0 | Status |
|---|---|---|
| 1 | Build `client.wasm` (`wasm32-unknown-unknown`) z `--max-memory` | potwierdzone |
| 2 | Lista globali eksportowanych automatycznie przez linker (lista dozwolona walidatora) | potwierdzone: lista PUSTA |
| 3 | Zbiór rozszerzeń przypiętego rustc | potwierdzone |
| 4 | Eksporty per funkcja `tf_srv__` / `tf_auth__` / `tf_cli__` | potwierdzone (Rust); C# nie sprawdzone |
| 5 | Sekcje deskryptora sklejane przez wasm-ld i przeżywające `strip = true` | potwierdzone (z pułapką, niżej) |
| 6 | Stempel `tentaflow.wire_rev` po linkowaniu + odczyt statyczny (wasmparser, przeglądarka) | potwierdzone, także na artefaktach C# |
| 7 | wasmi: instancja z importami-pułapkami, rewizja przed `_initialize` | potwierdzone |
| 8 | Instrumentacja paliwa własnym przebiegiem wasmparser + wasm-encoder | potwierdzone; wariant ze specyfikacji za drogi w rozmiarze |
| 9 | `compile` / `instantiate` w Chromium i WebKit | potwierdzone (desktop) |
| 10 | Kalibracja: 20 M paliwa na odcinek, 16 MB, 8 instancji | potwierdzone jako wartości startowe |
| 11 | Kalibracja kosztu `collection_query` (1k / 10k) | obalone: 20 na element jest za tanie o 2-3 rzędy |
| 12 | Koszt importu na bajt (`+1 / B`) | nie sprawdzone |
| 13 | iOS: fizyczne urządzenie, WKWebView, wasmi w procesie | nie sprawdzone (otwarte dla właściciela) |
| 14 | Prawdziwy podział Notatek (`show_ctx` / `note_ctx`) z featurem `client` w SDK | nie sprawdzone |
| 15 | WebKitGTK bez JIT | nie sprawdzone |

## 1. Build `client.wasm` z maksimum pamięci - potwierdzone

- `CARGO_ENCODED_RUSTFLAGS="-Clink-arg=--max-memory=16777216"`, osobny `CARGO_TARGET_DIR`, cdylib, std
  (dlmalloc), profil `release-wasm`. Wynik: pamięć `min = 17 stron (1088 KiB), max = 256 stron (16 MiB)`,
  bez `memory64`, bez `shared`. Ten sam build bez flagi: `max = None` (zgodnie z §3.3: dzisiejsze artefakty
  nie mają maksimum; `notes.wasm` z `target-addon-wasm` też `max = None`).
- Polecenie linkera, które rustc 1.100 buduje dla tego celu: `rust-lld -flavor wasm --export <każda
  #[no_mangle] fn> -z stack-size=1048576 --stack-first --no-entry --gc-sections -O2 --strip-all
  --max-memory=...`. Flaga użytkownika stoi na końcu, więc wygrywa.
- Ograniczenia wasm-ld (zmierzone):
  - `--max-memory` musi być wielokrotnością 64 KiB (`16777217` → `maximum memory must be aligned to the page size`);
  - maksimum < pamięci początkowej = błąd linkowania (`--max-memory=1048576` → `maximum memory too small, 1114112 bytes needed`).
    Pamięć początkowa to głównie domyślny stos Rust 1 MiB. Wniosek: `max_memory_mb = 1` jest
    niewykonalne bez zmniejszenia stosu.
  - `-Clink-arg=-zstack-size=262144` (256 KiB) zmniejsza pamięć początkową do 5 stron (320 KiB).
- `memory.grow` ponad maksimum zwraca -1 (`tf_cli__grow(300)` → -1 we wszystkich silnikach), `memory.grow`
  z JS → `RangeError`.
- Brak sekcji `start`, brak eksportu `_initialize` (cel `wasm32-unknown-unknown` nie ma konstruktorów WASI).
- Eksporty `alloc` / `dealloc` SDK nie występują, jeśli kod ich nie definiuje (linker eksportuje wyłącznie
  jawne `--export`); w sondzie obecne są tylko `tentaflow_client_alloc` / `_free` / `_init` / `_wake` i `tf_cli__*`.

**Zmiana w spec (§3.3, manifest):** dolna granica `max_memory_mb` (≥ 2 przy domyślnym stosie) albo jawny
`-zstack-size` dla builda klienta. Rekomendacja: `-Clink-arg=-zstack-size=262144` w tych samych
`CARGO_ENCODED_RUSTFLAGS` co `--max-memory` (pamięć startowa 320 KiB zamiast 1088 KiB na instancję), walidacja
manifestu `2 ≤ max_memory_mb ≤ 64`. Decyzja o rozmiarze stosu należy do właściciela (głęboka rekurencja
w dekoderze CBOR potrzebuje zapasu; 256 KiB to propozycja, nie pomiar).

## 2. Globale eksportowane automatycznie - potwierdzone: lista pusta

Wszystkie sprawdzone artefakty eksportują wyłącznie `memory` i funkcje zadeklarowane w kodzie:

| artefakt | eksporty globali | tabela | `start` |
|---|---|---|---|
| `client.wasm` (sonda, `wasm32-unknown-unknown`, `strip = true`) | brak | `funcref min = max = 23`, nieeksportowana | brak |
| ten sam z `strip = "debuginfo"` | brak | jw. | brak |
| `server.wasm` (sonda, `wasm32-wasip1`) | brak (eksport `_initialize`) | `min = max = 63` | brak |
| `tentaflow_addon_notes.wasm` (prawdziwy) | brak | `min = max = 248` | brak |
| `HelloDotnet.wasm`, `Translator.wasm` (NativeAOT) | brak | `min = max = 1140 / 1444` | brak |

rustc 1.100 nie przekazuje `--export-dynamic` ani `--export=__heap_base` / `__data_end`, a
`__indirect_function_table` nie jest eksportowana. Tabela ma zawsze maksimum równe minimum (wasm-ld bez
`--growable-table`), więc wymóg §3.4 "tabela z obowiązkowym maksimum ≤ 10 000" jest spełniony z urzędu.

**Zmiana w spec (§3.4):** lista dozwolonych globali eksportowanych automatycznie = zbiór pusty. Walidator
odrzuca KAŻDY eksport rodzaju `global` i `table` w `client.wasm`; eksport `memory` jest jedynym eksportem
niefunkcyjnym. Gdy kiedyś pojawi się nowy rustc, który zacznie coś eksportować, build się wyłoży i lista
zostanie rozszerzona świadomie.

## 3. Zbiór rozszerzeń - potwierdzone

`rustc --print cfg --target wasm32-unknown-unknown`: `bulk-memory`, `multivalue`, `mutable-globals`,
`nontrapping-fptoint`, `reference-types`, `sign-ext` - dokładnie lista §3.4 (`wasm32-wasip1`: to samo plus
`crt-static`). Walidator `wasmparser` 0.251 z `WasmFeatures::WASM1 | BULK_MEMORY | REFERENCE_TYPES |
SIGN_EXTENSION | SATURATING_FLOAT_TO_INT | MULTI_VALUE` przyjmuje wszystkie artefakty: oba szkielety, Notatki
i oba artefakty C#. Faktycznie użyte w `client.wasm`: `memory.copy` ×5, `memory.fill` ×2, `memory.grow` ×2,
`call_indirect` ×25, `i32.extend8_s` ×1. Moduł niestripowany ma sekcję `target_features` (132 B) - walidator
nie powinien jej ufać (stripowany jej nie ma), decyduje walidacja z ograniczonym zbiorem.

## 4. Eksporty per funkcja - potwierdzone (Rust), C# nie sprawdzone

`#[no_mangle] pub extern "C" fn tf_srv__note_ctx(i32 ×5) -> i32`, `tf_srv__set_pinned`,
`tf_auth__set_pinned(i32, i32) -> i32`, `tf_cli__show_ctx(i32, i32) -> i32` dają eksporty o dokładnie tych
nazwach i sygnaturach (rustc dodaje `--export <nazwa>` dla każdej). Import `tentaflow.call_context_v1`
linkuje się bez problemu w `wasm32-wasip1`.

C#: generator `[ServerFn]` nie istnieje, więc `tf_srv__*` z NativeAOT nie zostało zbudowane. Pośredni
dowód: istniejące artefakty eksportują nazwy z `UnmanagedCallersOnly(EntryPoint = ...)` dokładnie
(`tentaflow_on_request`, `tentaflow_on_panel_open`, ...). Do sprawdzenia w W-pakiecie C#.

## 5. Sekcje deskryptora i `strip = true` - potwierdzone, z pułapką

- `#[used] #[link_section = "tentaflow.client_fns"] static X: [u8; N]` w crate addonu i w zależności rlib:
  wasm-ld skleja elementy w jedną sekcję własną (42 B = 3 elementy CBOR, kolejność: obiekty linkowania).
- `strip = true` (rustc → `--strip-all`) usuwa `name`, `producers`, `target_features`, ale ZOSTAWIA sekcje
  `tentaflow.*` - identyczna treść przy `strip = true` i `strip = "debuginfo"`. To samo w `wasm32-wasip1`
  (`tentaflow.server_fns`, 48 B, 2 elementy).
- **Pułapka:** element deskryptora w zależności rlib, do której nic się nie odwołuje (`descunref`), NIE
  trafia do modułu - wasm-ld nie dociąga obiektu (cargo ostrzega nawet "unused dependency"). Makra
  `#[server]` / `#[client]` rozwijają się w crate addonu, więc w docelowym układzie problemu nie ma, a
  walidator i tak odrzuci eksport bez wpisu w deskryptorze.

**Zmiana w spec (§9, §3.3):** warunek "jeśli nie, build addonów ustawia `CARGO_PROFILE_RELEASE_WASM_STRIP=debuginfo`"
jest zbędny - usunąć. Dopisać w §3.1: element deskryptora musi powstać w crate, którego obiekt jest
linkowany (makro w crate addonu); deskryptor nie może pochodzić wyłącznie z biblioteki pomocniczej.

## 6. Stempel `tentaflow.wire_rev` i odczyt statyczny - potwierdzone

Stempel: podział modułu na sekcje bez interpretacji treści, usunięcie wszystkich istniejących sekcji
`tentaflow.wire_rev`, kopia pozostałych bajt w bajt, dopisanie jednej sekcji (u32 LE). Plik zapisywany tylko
przy zmianie treści.

| moduł | rozmiar | po stemplu | czas stempla | drugi stempel | odczyt (wasmparser) |
|---|---|---|---|---|---|
| `client.wasm` (Rust) | 22 585 B | +25 B | 38 µs | bez zmian, nie zapisany | 3, 12 µs |
| `server.wasm` (Rust wasip1) | 43 830 B | +25 B | 12 µs | jw. | 3, 10 µs |
| `notes.wasm` (Rust, prawdziwy) | 1 982 948 B | +25 B | 0,28 ms | jw. | 3, 9 µs |
| `HelloDotnet.wasm` (NativeAOT) | 3 475 331 B | +25 B | 0,43 ms | jw. | 3, 11 µs |
| `Translator.wasm` (NativeAOT) | 4 347 558 B | +25 B | 0,44 ms | jw. | 3, 11 µs |

- Deterministyczny: dwa niezależne stemple tego samego wejścia dają identyczny SHA-256; przestemplowanie
  3 → 4 zmienia wyłącznie 4 bajty na końcu.
- Odczyt przez `wasmparser::Parser` z `skip_section()` na sekcji kodu (żadne ciało funkcji nie jest
  czytane): 9-20 µs niezależnie od rozmiaru modułu. Brak sekcji → `missing`, dwie sekcje → `missing (2
  sections)`, 5 bajtów → `missing (bad size 5)`.
- Przeglądarka: `WebAssembly.compile` + `WebAssembly.Module.customSections(m, "tentaflow.wire_rev")` bez
  instancji daje 3 dla wszystkich stemplowanych modułów (Rust i C#) w Node, Chromium 149 i WebKit 26.5;
  moduły niestemplowane dają 0 sekcji.
- Instrumentacja (§3.6) zachowuje sekcję: rewizja przed i po = 3 dla wszystkich wariantów.
- Desktop (wasmtime): odczyt jest kodem `wasmparser`, niezależnym od runtime'u, więc ścieżka jest ta sama;
  wasmtime nie był instancjonowany w sondzie (K10 i tak zakazuje instancji przed odczytem).

Uwaga poboczna: artefakty C# zawierają ~1,9 MB sekcji DWARF (`.debug_*`, `name`; HelloDotnet 3,47 MB
łącznie) i maksimum pamięci 2 GiB.

## 7. wasmi z importami-pułapkami - potwierdzone

Rewizja czytana statycznie ZANIM powstanie jakikolwiek obiekt wasmi; potem `Linker` z każdym importem
zdefiniowanym jako funkcja zwracająca pułapkę i zapisująca nazwę.

| moduł | importów | `Module::new` | instancjonowanie | wywołania hosta przy instancji | `_initialize` |
|---|---|---|---|---|---|
| `client.wasm` | 4 | 1,0 ms | 0,15 ms | 0 | brak eksportu |
| `server.wasm` | 6 | 0,6 ms | 0,13 ms | 0 | OK, 0 wywołań hosta |
| `notes.wasm` | 35 | 10,8 ms | 0,14 ms | 0 | OK, 0 wywołań hosta |
| `HelloDotnet.wasm` | 19 | 10,8 ms | 0,09 ms | 0 | pułapka w `wasi_snapshot_preview1.environ_sizes_get` |
| `Translator.wasm` | 28 | 11,2 ms | 0,13 ms | 0 | pułapka w `wasi_snapshot_preview1.environ_sizes_get` |

Potwierdza K10 i §5.5: eksportu NativeAOT nie da się wywołać przed `_initialize` (konstruktory WASI), a
odczyt sekcji nie potrzebuje ani instancji, ani paliwa. Żaden moduł nie ma sekcji `start`, więc samo
instancjonowanie nie wykonuje kodu gościa.

## 8. Instrumentacja paliwa - wykonalna; wariant ze specyfikacji za drogi

Implementacja w sondzie (~300 linii): `wasm_encoder::reencode::Reencode` z nadpisanym `function_index`
(nowy import `tentaflow_client.fuel_exhausted` na końcu importów przesuwa indeksy funkcji zdefiniowanych o 1;
wywołania, `ref.func`, eksporty, segmenty elementów i `start` przemapowuje reencoder), trzy typy dopisane na
końcu sekcji typów, globalny `i64` na końcu sekcji globali, eksporty `__tf_fuel_set(i64)` / `__tf_fuel_get() -> i64`.
Koszt dynamiczny: operand przez lokalną `i32`, `i64.extend_i32_u`, `>> 6` (`memory.copy/fill/init`,
`table.copy/fill/init`), `<< 10` (`memory.grow`), `<< 4` (`table.grow`). Wynik przechodzi walidację
ograniczonym zbiorem rozszerzeń, wyniki benchmarków są identyczne z modułem nieinstrumentowanym, nieskończona
pętla z 20 M kończy się pułapką paliwa, `memory.grow(100)` przy 50 000 paliwa → pułapka.

Porównane trzy warianty:
- **spec** - dokładnie §3.6: nowy blok po każdym `block/loop/if/else/end/br/br_if/br_table/call/call_indirect/return/unreachable`, kontrola wpisana w miejscu (11 instrukcji);
- **merged** - nowy blok tylko na wejściu funkcji i po `loop`, `if`, `else`, `end` (cele skoków i wejścia
  warunkowe); reszta bloku pobierana z góry, więc wykonany `br`/`br_if` albo pułapka w wywołaniu zawyża koszt,
  nigdy go nie zaniża;
- **merged-call** - jak merged, ale kontrola w funkcji pomocniczej (`i64.const c; call $charge`).

Rozmiar (raw / gzip -9):

| moduł | bez paliwa | spec | merged | merged-call |
|---|---|---|---|---|
| `client.wasm` (sonda) | 22 610 / 9 528 | 49 765 (+120%) / 11 590 (+22%) | 30 776 (+36%) / 10 716 (+12%) | 23 683 (+5%) / 10 354 (+9%) |
| `notes.wasm` (prawdziwy, jako zastępstwo modułu rozmiaru Notatek) | 1 982 973 / 602 011 | 4 324 049 (+118%) / 728 439 (+21%) | 2 602 110 (+31%) / 665 012 (+10%) | 2 146 501 (+8%) / 643 590 (+7%) |
| `Translator.wasm` | 4 347 583 | +48% | +10% | +1% |

Liczba bloków liczonych: client 1 563 (spec) vs 508 (merged); notes 130 826 vs 35 033. Czas instrumentacji:
notes 26-69 ms, client 0,5-2,6 ms (natywnie, release).

Narzut czasu (Chromium 149 / WebKit 26.5 / wasmi 1.1; najlepszy z powtórzeń, każdy pomiar ≥ 60 ms):

| benchmark | spec | merged | merged-call |
|---|---|---|---|
| pętla arytmetyczna 10 M | 0% / 0% / +80% | 0% / 0% / +80% | 0% / 0% / +151% |
| sortowanie 100k `u32` | +17% / +9% / +59% | +7% / +7% / +38% | +20% / +13% / +75% |
| `memory.copy` 64 KiB × 2000 | +5% / +2% / +2% | +2% / -1% / +2% | 0% / 0% / +28% |
| wywołania pośrednie 5 M | +64% / +50% / +98% | +44% / +15% / +65% | +44% / +15% / +127% |
| pętla do pułapki 20 M (WebKit) | 1,3 ms | 1,28 ms | 2,73 ms |

(Pętla arytmetyczna jest ograniczona łańcuchem zależności mnożenia, więc w JIT narzut chowa się w
równoległości; to nie jest najgorszy przypadek.)

**Zmiana w spec (§3.6):** granice bloków liczonych = wejście funkcji oraz instrukcja po `loop`, `if`, `else`,
`end` (nie po `br`, `br_if`, `br_table`, `call`). Uzasadnienie: wariant ze specyfikacji podwaja raw rozmiar
modułu (+118-120%) i przy budżecie §3.7 (≤ 768 KB raw po instrumentacji) zostawia na kod tylko ~350 KB;
wariant merged daje +31-36% raw / +10-12% gzip i jest szybszy we wszystkich silnikach, a zawyżanie kosztu
jest bezpieczne (paliwo jest limitem, nie rozliczeniem). Kontrola wpisana w miejscu, nie w funkcji pomocniczej
(merged-call jest najmniejszy, ale na WebKit pętla do pułapki trwa 2,1× dłużej, a w wasmi narzut rośnie do
+151%). Przy merged budżet §3.7 oznacza ≤ ~565 KB raw przed instrumentacją.

**Do dopisania w §3.6** (sonda tego nie obsługuje, produkcja musi): moduł bez sekcji importów albo globali
(trzeba ją utworzyć we właściwym miejscu kolejności sekcji); sekcje `name` i `.debug_*` po instrumentacji
mają nieaktualne indeksy/offsety - plik pochodny powinien je usuwać, a zachowywać tylko `tentaflow.*`.

## 9. compile / instantiate w przeglądarkach (desktop) - potwierdzone

Node 26 (V8), Chromium 149 i WebKit 26.5 (Playwright, macOS): wszystkie warianty `client.wasm` i artefakty
C# kompilują się (`WebAssembly.compile`: client 0,1-1 ms, C# 2-4 ms, instrumentowane Notatki 4,1-6,7 ms -
V8 kompiluje leniwie), `customSections` działa przed instancją, instancja z importami `tentaflow_client.*`
działa, pułapka z `fuel_exhausted` (wyjątek JS) przechodzi przez granicę wasm i jest łapana przez host.

## 10. Kalibracja stałych instancji - potwierdzone jako wartości startowe

**Paliwo 20 M na odcinek.** Szybkość wykonania kodu instrumentowanego (merged), w milionach jednostek
paliwa na ms:

| silnik | pętla | sort | wywołania pośrednie | pętla do pułapki 20 M |
|---|---|---|---|---|
| Node 26 / Chromium 149 (V8) | 11,5 | 36,7-36,9 | 23,7-26,3 | 1,26-1,30 ms |
| WebKit 26.5 (JSC) | 11,6 | 35,2-35,5 | 26,7-27,1 | 1,25-1,28 ms |
| wasmi 1.1 (interpreter, zastępstwo silnika bez JIT) | 0,71 | 1,12 | 0,59 | ≈ 18-34 ms |

20 M paliwa to ~1,3 ms ciasnej pętli w JIT na desktopie i ~18-34 ms w interpreterze. Rekomendacja:
**zostawić 20 M** - ogranicza zamrożenie wątku głównego do ~1-2 ms z JIT, a nawet silnik bez JIT mieści się
około progu 50 ms. Skutek uboczny do świadomego przyjęcia: reguła "trzy odcinki > 50 ms" (§4.4) na desktopie z
JIT może zadziałać praktycznie tylko przez koszt importów (niżej), nie przez kod modułu. Budżet obliczeń
wewnątrz modułu jest ciasny: sortowanie 10k `u32` ≈ 4-5 M paliwa, 100k ≈ 53 M (nie mieści się w odcinku).

**16 MB pamięci, 8 instancji.** 8 instancji tworzy się w 0,1-3 ms. Każda zajmuje od startu 1088 KiB
(domyślny stos 1 MiB), czyli 8,7 MB na 8 instancji; najgorszy przypadek 8 × 16 MiB = 128 MiB. Rekomendacja:
zostawić 8 i 16 MB, zmniejszyć stos (pkt 1) - wtedy start 320 KiB na instancję (2,5 MB na 8).

## 11. Koszt `collection_query` - obalone

Zmierzone na prawdziwym `collection-query.js` (`sortIds` z dwoma kluczami `pinned desc, title`, `filterIds` z
wyszukiwaniem tekstu po `title`, pamięć podręczna złożonego tekstu):

| silnik | `sortIds` 1k | `sortIds` 10k | `filterIds` 1k | `filterIds` 10k |
|---|---|---|---|---|
| Node 26 | 0,68 ms (677 ns/el.) | 9,17 ms (917 ns/el.) | 0,17 ms | 1,78 ms (178 ns/el.) |
| Chromium 149 | 0,66 ms | 8,93 ms (893 ns/el.) | 0,16 ms | 1,65 ms (165 ns/el.) |
| WebKit 26.5 | 0,61 ms | 8,40-8,50 ms (840-850 ns/el.) | 0,12 ms | 1,07 ms (107 ns/el.) |

Przy najwolniejszej zmierzonej szybkości kodu instrumentowanego w JIT (~11,5 paliwa/ns) jeden element
kosztuje w czasie odpowiednik ~7 000-10 500 paliwa przy sortowaniu i ~1 200-2 000 przy filtrowaniu. Stała
§4.4 "+20 na element" jest więc tańsza o 2-3 rzędy wielkości: 8 zapytań × 10k elementów to 1,6 M paliwa (8%
budżetu odcinka), ale ~85 ms pracy wątku głównego w JS - paliwo tego nie ogranicza, łapie to dopiero reguła 50
ms po fakcie.

**Zmiana w spec (§4.4, `client-limits.js`):** koszt `collection_query` = **500 na element** przeszukiwanej
kolekcji (zamiast 20). Wtedy jeden mechanizm (paliwo) ogranicza pracę hosta w odcinku do ~40 000 elementów:
~4-7 ms przy filtrowaniu po gotowym porządku (sortIds jest buforowane per wersja danych) i najwyżej ~36 ms
przy czterech sortowaniach bez bufora, czyli łącznie z 20 M kodu modułu poniżej 50 ms na desktopie.
Alternatywa: zostawić 20 i dodać osobny limit elementów na odcinek - dodatkowa stała bez zysku. Decyzja
właściciela; rekomendowane 500.

## 12. Koszt importu na bajt - nie sprawdzone

`client-imports.js` nie istnieje, więc nie ma czego zmierzyć (dekodowanie CBOR wejścia/wyjścia po stronie JS).
Rząd wielkości bazowego kosztu 1 000 jest zgodny z kosztem wywołania importu JS (dziesiątki ns ≈ setki
jednostek), ale "+1 na bajt" jest prawdopodobnie zaniżone tak jak koszt na element. Do skalibrowania w
pakiecie, który dostarczy `client-imports.js`, tym samym harnessem.

## 13. iOS - nie sprawdzone (otwarte dla właściciela)

Sonda nie ma dostępu do fizycznego urządzenia iOS. Otwarte pozycje §9:
- `compile` / `instantiate` `client.wasm` (instrumentowanego) w WKWebView aplikacji TentaFlow na urządzeniu,
  szybkość paliwa (Mfuel/ms) i czas pętli do pułapki 20 M - dla potwierdzenia, że 20 M mieści się w progu 50 ms
  także na telefonie;
- odczyt `tentaflow.wire_rev` przez Core na urządzeniu (wasmi w procesie) dla artefaktów C# - kod ścieżki jest
  ten sam co na desktopie (`wasmparser`, bez instancji), więc ryzyko jest niskie, ale pomiaru nie ma;
- `customSections` w WKWebView przed instancją.
Gotowe do użycia: `js/harness.js` z katalogu sondy działa w każdej stronie bez zmian (wejście: bajty modułów
i tekst `collection-query.js`).

## 14. Prawdziwy podział Notatek z featurem `client` - nie sprawdzone

SDK nie ma jeszcze featura `client`, a `tentaflow-sdk-spec` w chwili sondy nie kompilował się (zmiany w toku
innego pakietu: `expected one of ... found ','`), więc `cargo check -p tentaflow-addon-sdk --target
wasm32-unknown-unknown` nie dał wyniku. Sonda użyła syntetycznego szkieletu (te same nazwy `show_ctx` /
`note_ctx`, te same kształty eksportów i deskryptorów). Do sprawdzenia w W6 / pakiecie SDK: kompilacja
zależności SDK (`serde_json`, `base64`, `minicbor`, `tentaflow-sdk-spec`) dla `wasm32-unknown-unknown` i
backend `getrandom` "custom" (§3.3).

## 15. WebKitGTK bez JIT - nie sprawdzone

Próba wyłączenia JIT w WebKit z Playwright przez zmienne `JSC_useJIT=false` itp. nie zadziałała (wyniki
identyczne z JIT). Jedyną liczbą dla silnika bez JIT jest wasmi (tabela w pkt 10).

## Zmiany w SPEC.md wynikające z P0 (do naniesienia przez autora specyfikacji)

1. §3.4: lista globali eksportowanych automatycznie przez linker = pusta; `client.wasm` nie może eksportować
   żadnego globalu ani tabeli, jedyny eksport niefunkcyjny to `memory`.
2. §3.4: zbiór rozszerzeń potwierdzony bez zmian (rustc 1.100.1).
3. §9 / §3.3: usunąć warunkowe `CARGO_PROFILE_RELEASE_WASM_STRIP=debuginfo` - sekcje `tentaflow.*` przeżywają
   `strip = true`.
4. §3.1: element deskryptora musi powstać w crate addonu (obiekt linkowany); element w nieużywanej
   zależności rlib znika bez błędu linkera.
5. §3.3 / manifest: `--max-memory` musi być wielokrotnością 64 KiB i ≥ pamięci początkowej; dolna granica
   `max_memory_mb ≥ 2` albo jawny `-zstack-size` (rekomendacja 256 KiB).
6. §3.6: bloki liczone zaczynają się tylko na wejściu funkcji i po `loop` / `if` / `else` / `end`; kontrola w
   miejscu; plik pochodny usuwa `name` i `.debug_*`; obsługa modułu bez sekcji importów/globali.
7. §3.7: przy wariancie z pkt 6 instrumentacja dodaje ~31-36% raw / ~10-12% gzip; limit 768 KB raw po
   instrumentacji = ~565 KB przed.
8. §4.4: `CLIENT_FUEL_PER_SEGMENT = 20 000 000` potwierdzone (~1,3 ms ciasnej pętli w V8 i JSC, ~18-34 ms w
   interpreterze); koszt `collection_query` na element 20 → 500; koszt na bajt do kalibracji z
   `client-imports.js`.
9. §4.1 / §14 nr 6: 8 instancji i 16 MB zostają; przy domyślnym stosie każda instancja zajmuje od startu
   1088 KiB.
10. §14 nr 1 i nr 12: potwierdzone (własny instrumentator na `wasmparser` + `wasm-encoder` 0.251 jest wykonalny;
    sekcja rewizji działa dla Rust i C# bez instancjonowania).
