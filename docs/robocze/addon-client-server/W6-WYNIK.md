# W6 - SDK i build: wynik

Zakres: SPEC rev 27, §3.1-§3.3 i §3.8 (pakiet W6 z §13). Nic nie jest skomitowane.
Krok budowy `client.wasm` jest podpięty w `tentaflow-core/build.rs` (po zakończeniu W4, za jego
zgodą); sekcja "Podpięcie w build.rs" opisuje stan końcowy, a poprawki po przeglądzie są w sekcji
"Pierwsza runda przeglądu".

## Co zrobione

### Kontrakt w `tentaflow-sdk-spec` (`protocol/ui/client_module.rs`, nowy)

Jedno miejsce stałych i typów, z których korzystają makra, SDK, walidator W4 i build:

- nazwy sekcji i plików (`tentaflow.server_fns`, `tentaflow.client_fns`, `server_fns.cbor`,
  `client_fns.cbor`, `client.wasm`), prefiksy eksportów `tf_srv__`, `tf_auth__`, `tf_cli__`;
- domyślne i graniczne rozmiary funkcji serwera (16 KiB / 32 KiB, do 512 KiB / 64 KiB),
  stos 262144 B, domyślne `max_memory_mb = 16`;
- kody powrotu eksportów (`FN_RC_OK/BAD_INPUT/FAILED/OUTPUT_TOO_SMALL`,
  `AUTH_REPLAY_ALLOW/DENY`) i importów klienta (`CLIENT_IMPORT_*`);
- sygnatury: `SERVER_FN_EXPORT_SIG`, `AUTH_REPLAY_EXPORT_SIG`, `CLIENT_FN_EXPORT_SIG`,
  `CLIENT_FIXED_EXPORTS` (`tentaflow_client_alloc/free/init/wake`), pełna tabela
  `CLIENT_IMPORTS` modułu `tentaflow_client` (state_read, state_write, collection_query,
  render, run_local, server_call, server_call_drop, timer, timer_drop, now_ms, random_bytes,
  watch, unwatch, i18n, log, fuel_exhausted) oraz `CALL_CONTEXT_IMPORT`;
- `ServerFnDescriptor` / `ClientFnDescriptor` ze ścisłym dekodowaniem (`UnionReader`), walidacją
  i `export_name` / `auth_export_name`; `decode_server_fns` / `decode_client_fns` czytają
  sklejony ciąg elementów (kanoniczny, unikalne nazwy, najwyżej 256);
- `ClientCollectionQuery` / `ClientCollectionResult` (wejście i wyjście `collection_query`).

Walidator W4 (`tentaflow-core/addon-wasm-check`) i `bundled.rs` już używają tych definicji.

### Makra (`tentaflow-core/addon-sdk/macros`, nowy crate proc-macro)

- `#[server(lane, max_arg_bytes, max_reply_bytes, mutates, replay = fn, rate = "N/s")]` na
  `fn name(cx: &ServerCx, args: A) -> Result<T, E>`: w buildzie serwera funkcja zostaje, dochodzi
  eksport `tf_srv__<name>` (5 x i32 -> i32) i przy `mutates` `tf_auth__<name>` (2 x i32 -> i32),
  który uruchamia funkcję `replay`; w buildzie klienta ciało znika, a w jego miejscu powstaje
  `async fn name(args: A) -> Result<Result<T, E>, ServerError>` (stub `ServerCall`).
- `#[client(lane = "serial" | "latest")]` na `async fn name(cx: &ClientCx, ev: EventDetail) ->
  Result<(), ClientError>`: tylko w buildzie klienta, eksport `tf_cli__<name>` (2 x i32 -> i32).
  W obu buildach powstaje stała `NAME: ClientHandlerRef`, z której serwer buduje
  `Handler::Client` w powłoce.
- Element deskryptora (`#[used] #[link_section]`) emitowany w crate addonu, kodowany ręcznie
  kanonicznie (bez zależności od minicbor w czasie rozwinięcia). Gramatyka nazwy
  `[a-z0-9_]{1,64}`, brak generyków, `mutates` wymaga `replay`, `replay` bez `mutates` to błąd.
- `cfg(feature = "client")` jest oceniane w crate addonu, więc addon deklaruje
  `client = ["tentaflow-addon-sdk/client"]`.

### SDK Rust (`addon-sdk/sdk`)

- `server_fn.rs`: forma wyniku `{0: 0, 1: T}` / `{0: 1, 1: E}`, ścisłe dekodowanie (kanoniczne,
  bez nadmiarowych bajtów), `ServerCx` z `call_context_v1` (bufor 512 B, jedna ponowna próba),
  `run_server_fn` (BAD_INPUT, FAILED gdy rodzaj wywołania nie jest `ServerCall`,
  OUTPUT_TOO_SMALL z długością) i `run_auth_replay` (ALLOW tylko przy `AuthReplay` i `Ok`).
- `client/executor.rs`: jednowątkowy executor (zadania, kolejka gotowych, tory `latest`
  z wywłaszczeniem i `serial` z kolejką do 16), budzenie przez `wake_id` (odpowiedź, timer,
  watch), porzucenie zadania zwalnia jego oczekiwania (`server_call_drop`, `timer_drop`,
  `unwatch`).
- `client/runtime.rs`: importy `tentaflow_client`, `ClientCx` (state_read/write,
  collection_query, render/render_slot/clear_slot, run_local, i18n, now_ms, random_bytes,
  sleep, watch), `ServerError` z mapowaniem `ServerOutcome` i `RetryOf`, `server_call`,
  `retry`, `dispatch`, `log`, eksporty `tentaflow_client_alloc/free/init/wake`, backend
  `getrandom` custom (`__getrandom_v03_custom`, losowość z `random_bytes`), prelude klienta.
- `client/mod.rs`: `ClientHandlerRef`.
- `lib.rs` (tylko własne fragmenty): moduły `client` i `server_fn`, eksport makr,
  `compile_error!` dla złej pary target/feature, prelude serwera pod `not(client)`, `alloc` i
  `dealloc` pod `not(client)`. `ui_v1/mod.rs`: blok importów `tentaflow` oraz `render`,
  `render_to`, `render_state_patch` pod `not(client)`.
- `Cargo.toml`: `tentaflow-addon-macros`, opcjonalny `getrandom` tylko dla
  `wasm32-unknown-unknown`, feature `client`.

### Addon szablonowy (`addon-sdk/template`)

Dotychczasowy kod cyklu życia przeniesiony do `src/lifecycle.rs` (tylko build serwera). Nowy
`src/lib.rs` pokazuje cały kontrakt: `#[server(lane = "latest", max_arg_bytes = 256)] greet`,
`#[server(mutates, replay = may_set_greeting, rate = "2/s")] set_greeting` i
`#[client(lane = "latest")] show_greeting` (renderuje "…", woła `greet`, renderuje wynik).
`manifest.toml` ma `[client] max_memory_mb = 16`, `Cargo.toml` feature `client`.

### Krok budowy klienta (`tentaflow-core/build_client_wasm.rs`, nowy)

Plik włączany przez `#[path]` (do `build.rs` i do testu SDK, więc oba wykonują ten sam kod).
`build_client_wasm(addon_dir, crate_name, max_memory_mb, target_dir)`: `cargo build --locked
--target wasm32-unknown-unknown --features client --profile release-wasm` w osobnym katalogu
celu, `CARGO_ENCODED_RUSTFLAGS` = `-Clink-arg=--max-memory=<mb * 1 MiB>`,
`-Clink-arg=-zstack-size=262144`, `--cfg getrandom_backend="custom"`; środowisko czyszczone
jak przy buildzie serwera; po linkowaniu usuwa eksport `__getrandom_v03_custom` (przepisuje
tylko sekcję eksportów, reszta bajt w bajt). Odczyt `[client]`, stempel, wyciąganie sekcji i
walidację robi `tentaflow-addon-wasm-check` (W4), bez duplikatu.

### C# (`tentaflow-sdk-dotnet/TentaFlow.Sdk`)

- `ServerFn.cs`: `[ServerFn(Lane, MaxArgBytes, MaxReplyBytes, Mutates, Replay, RatePerSecond)]`,
  `ServerCx` (dekodowanie `CallContext`, odczyt przez `call_context_v1`), `CallContextKind`,
  `ServerFnResult` (`Ok`/`Err`, ta sama unia `{0: tag, 1: value}`), `ServerFnRuntime.Run` /
  `AuthReplay` (te same kody i reguły co Rust; argumenty kanoniczne, sprawdzane przez
  ponowne zakodowanie, bo koder SDK jest kanoniczny).
- `HostImports.cs`: import `call_context_v1`.
- `Generators/` (nowy projekt `TentaFlow.Sdk.Generators`, netstandard2.0, Roslyn 4.14):
  `IIncrementalGenerator` dla `[ServerFn]`; dla każdej metody
  `[UnmanagedCallersOnly(EntryPoint = "tf_srv__<name>")]` i przy `Mutates`
  `tf_auth__<name>`; nazwa = nazwa metody w snake_case; błędy kompilacji TFSF001-TFSF004
  (sygnatura, granice, replay, nazwa, duplikaty, więcej niż 256).
- `build/TentaFlow.ServerFns.targets`: dołącza generator jako analizator (z usunięciem RID
  `wasi-wasm` dla niego), włącza `EmitCompilerGeneratedFiles` i po buildzie zapisuje
  `server_fns.cbor` do `$(OutDir)`, po publikacji kopiuje go do `$(PublishDir)`. Importowany z
  `tentaflow-core/addons/Directory.Build.props`, więc każdy addon C# dostaje go bez zmian w
  `.csproj`. `build.rs` (W4) już kopiuje `server_fns.cbor` z wyniku publikacji, również z
  kontenera macOS.

## Odstępstwa i uzasadnienia

1. **Blok importów serwera w `lib.rs` SDK nie jest wycięty z buildu klienta.** Kod serwera w
   `lib.rs` (setki funkcji) zostaje skompilowany także z `--features client`; przeniesienie go
   pod `cfg` kolidowałoby z równoległymi zmianami W4 w tym samym pliku i przeformatowało cały
   plik. Nieużywane funkcje i ich importy usuwa linker (gc sekcji), a walidator W4 odrzuca
   każdy import spoza `tentaflow_client`, więc kontrakt §4.2 jest egzekwowany na artefakcie.
   Test `template_builds_to_a_valid_server_and_client_module` to potwierdza. Wycięte są:
   `ui_v1` (import i `render*`), prelude serwera, `alloc`/`dealloc`.
2. **Eksport `__getrandom_v03_custom` usuwany po linkowaniu.** rustc eksportuje w cdylib wasm
   każdy symbol `#[no_mangle]`, także `extern "Rust"` (sprawdzone sondą). getrandom 0.3 i 0.4
   linkują backend po tej nazwie, więc symbol musi istnieć; `build_client_wasm.rs` usuwa tylko
   wpis eksportu, funkcja zostaje.
3. **Brak haka inicjalizacji użytkownika.** `tentaflow_client_init` należy do SDK (zapisuje
   kontekst panelu); obserwacje i timery tworzy handler. Spec nie przewiduje osobnego haka.
4. **Forma wyniku funkcji serwera** `Result<T, E>` jako unia `{0: 0, 1: T}` / `{0: 1, 1: E}`
   (kanoniczna, jak każda unia drutu) - spec mówi tylko o "zakodowanym `Result<T, E>`".
5. **Sygnatury i kody importów klienta** zdefiniowane tu, w `client_module.rs` (spec §4.2 podaje
   nazwy i znaczenie, nie typy wasm). To nowy kontrakt dla W8 (`client-host.js`).
6. **C#: deskryptor przez wygenerowane źródło.** C# nie ma sekcji linkera; generator zapisuje
   elementy jako hex w pierwszej linii `TentaflowServerFns.g.cs`, a target MSBuild zamienia ją na
   `server_fns.cbor`. Odczyt atrybutu z zestawu wymagałby `System.Reflection.Metadata`, którego
   `RoslynCodeTaskFactory` nie widzi. Plik jest emitowany zawsze (także pusty), więc stary plik
   nie zostaje po usunięciu ostatniej funkcji.
7. **C#: nazwa drutu = nazwa metody w snake_case** (`SetGreeting` -> `set_greeting`); atrybut ze
   spec nie ma pola nazwy. Dodane `RatePerSecond` (0 = brak), żeby C# mógł ustawić klucz 5
   deskryptora jak Rust (`rate = "N/s"`).
8. **Test na szablonie zamiast sdk-showcase.** sdk-showcase jest bundlowany i równolegle
   edytowany; szablon nie jest bundlowany, więc `[client]` w jego manifeście nie zmienia buildu
   Core przed podpięciem.

## Testy

Po jednym reprezentatywnym teście na kontrakt (reguła 10):

- `tentaflow-sdk-spec` `client_module::tests::descriptor_files_decode_strictly` - sklejone
  elementy deskryptora dekodują się ściśle, duplikat i forma niekanoniczna odrzucone.
- `tentaflow-addon-macros` `descriptor_elements_are_the_spec_elements` - bajty elementów z makra
  = koder `ServerFnDescriptor` / `ClientFnDescriptor` ze spec.
- `tentaflow-addon-sdk` `server_fn::tests::fn_result_round_trips_strictly` - unia wyniku, odrzucenie
  nadmiarowych bajtów i nieznanego znacznika.
- `tentaflow-addon-sdk` `tests/client_build.rs`:
  - `template_builds_to_a_valid_server_and_client_module` - szablon zbudowany jako
    `addon.wasm` (wasip1) i `client.wasm` (tym samym `build_client_wasm.rs` co `build.rs`),
    oba ostemplowane i przepuszczone przez walidator W4 (`validate_server`, `validate_client`:
    zbiór i sygnatury eksportów §4.2, importy tylko `tentaflow_client`, `memory` jedynym
    eksportem nie-funkcją, brak `alloc`/`dealloc`, maksimum pamięci); dodatkowo: maksimum
    pamięci dokładnie 256 stron (16 MiB), wskaźnik stosu startuje od 262144 (stos 256 KiB,
    stack-first), tekst występujący tylko w ciele `greet` jest w `addon.wasm` i nie ma go w
    `client.wasm`, w kliencie brak sekcji `tentaflow.server_fns`, deskryptor serwera ma
    `greet` (latest, 256 B) i `set_greeting` (mutates, z `tf_auth__`).
  - `client_executor_supersedes_and_resumes_on_a_server_reply` - `client.wasm` w wasmi z
    nagrywającym hostem: init, zdarzenie (render "…", `server_call("greet")` z argumentami),
    drugie zdarzenie na torze `latest` porzuca pierwsze zadanie (`server_call_drop(1)`),
    odpowiedź na drugie wywołanie wznawia handler do renderu wyniku, bez logu błędu.
- `tentaflow-sdk-spec` `tests/dotnet_golden.rs`: nowe wektory `server_fn_greet`,
  `server_fn_set_greeting` (wygenerowane `TENTAFLOW_PRINT_DOTNET_GOLDEN=1`, dopisane do
  `vectors.txt`).
- C# `ServerFnTests` (2): `server_fns.cbor` wypisany przez generator i target MSBuild = złote
  wektory Rust sklejone w kolejności nazw; `ServerCx` dekoduje złoty `call_context`, a
  `ServerFnResult.Ok` daje bajty unii z testu Rust.

Wyniki: makra 1/1, SDK lib 9/9, `client_build` 2/2, `ui_v1_roundtrip` 10/10, spec
`dotnet_golden` 7/7 (tryb wypisania i porównania), C# całość 111/111.
`check -p tentaflow-core`: skrypt `build.rs` z podpięciem kompiluje się i wykonuje (bundlowanie
addonów przeszło); kompilacja samego crate zatrzymuje się na jednym błędzie w
`src/addon/host_functions/ui.rs:293` (`panel_client` dostaje `code_generation` zamiast
`Option<u64>`), czyli w pracy innego pakietu w toku, nie w plikach W6.

## Czego nie dało się sprawdzić

- **Publikacja NativeAOT-LLVM addonu C#**: Colima (Docker) nie działa na tej maszynie, a macOS
  nie ma pakietu hosta NativeAOT-LLVM, więc `dotnet publish -r wasi-wasm` nie był uruchomiony.
  Nie wiadomo więc jeszcze, czy eksporty `tf_srv__*` z zestawu addonu trafiają do modułu bez
  dopisania `<UnmanagedEntryPointsAssembly Include="$(AssemblyName)" />` (domyślnie NativeAOT
  eksportuje wejścia głównego zestawu, `HelloDotnet.csproj` dopisuje tylko `TentaFlow.Sdk`) i
  czy analizator przechodzi przez restore z `-r wasi-wasm` w kontenerze. Sprawdzone natywnie:
  generator, kod generowany, `server_fns.cbor` z targetu i zgodność bajtów z Rust.

## Zmienione pliki

Nowe:
- `tentaflow-sdk-spec/src/protocol/ui/client_module.rs`
- `tentaflow-core/addon-sdk/macros/{Cargo.toml,src/lib.rs}`
- `tentaflow-core/addon-sdk/sdk/src/server_fn.rs`, `src/client/{mod.rs,executor.rs,runtime.rs}`,
  `tests/client_build.rs`
- `tentaflow-core/addon-sdk/template/src/lib.rs` (nowy), `src/lifecycle.rs` (dawny `lib.rs`, `git mv`)
- `tentaflow-core/build_client_wasm.rs`
- `tentaflow-sdk-dotnet/TentaFlow.Sdk/ServerFn.cs`, `Generators/{TentaFlow.Sdk.Generators.csproj,ServerFnGenerator.cs}`,
  `build/TentaFlow.ServerFns.targets`
- `tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/ServerFnTests.cs`

Zmienione:
- `Cargo.toml` (członek `tentaflow-core/addon-sdk/macros`, zależność `tentaflow-addon-macros`), `Cargo.lock`
- `tentaflow-sdk-spec/src/protocol/ui/mod.rs` (`pub mod client_module`)
- `tentaflow-sdk-spec/tests/dotnet_golden.rs` (dwa wektory deskryptora)
- `tentaflow-core/addon-sdk/sdk/{Cargo.toml,src/lib.rs,src/ui_v1/mod.rs}` (tylko fragmenty W6)
- `tentaflow-core/addon-sdk/template/{Cargo.toml,manifest.toml}`
- `tentaflow-core/build.rs` (podpięcie, niżej)
- `tentaflow-core/addons/Directory.Build.props` (import targetu `[ServerFn]`)
- `tentaflow-sdk-dotnet/TentaFlow.Sdk/{HostImports.cs,TentaFlow.Sdk.csproj}`
- `tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/{TentaFlow.Sdk.Tests.csproj,golden/vectors.txt}`

## Podpięcie w build.rs

Zrobione po zakończeniu W4 (zmiany W4 nienaruszone):

- `#[path = "build_client_wasm.rs"] mod build_client_wasm;` obok `i18n_tables` i
  `cargo:rerun-if-changed=build_client_wasm.rs`.
- W gałęzi addonu Rust, zaraz po `bundle_server(...)`: `client_memory_mb` z
  `tentaflow-addon-wasm-check` na `manifest.toml`; przy tabeli `[client]` wymagany target
  `wasm32-unknown-unknown` (brak = panic, jak przy nieudanym buildzie serwera: inaczej addon
  wyszedłby bez klienta), `build_client_wasm(&addon_dir, &wasm_crate_name, mb,
  shared_wasm_target("target-addon-client-wasm")/<ADDON_WIRE_REV>)` i zapis ostemplowanego
  `client.wasm` do katalogu paczki przez `write_if_changed`. Stempel jest nakładany już tu, bo
  generator `BundledAddon` (W4) stempluje go ponownie: stempel jest idempotentny, więc plik nie
  zmienia bajtów ani mtime i `include_bytes!` nie wymusza przebudowy.
- Dalej działa kod W4: walidacja `validate_client`, zapis `client_fns.cbor`, pola
  `client_wasm_bytes` / `client_fns_cbor` / `server_fns_cbor` i `compute_bundle_hash`. Dla C#
  `server_fns.cbor` przychodzi z `dotnet publish` (target z `build/TentaFlow.ServerFns.targets`),
  co W4 już kopiuje, także z kontenera macOS.
- Żaden bundlowany addon nie ma dziś `[client]`, więc build Core nie buduje jeszcze żadnego
  `client.wasm`; pierwszy addon z tabelą (W8/W9) uruchomi tę ścieżkę.

## Pierwsza runda przeglądu

Poprawki do wszystkich uwag przeglądu (werdykt "W6 gotowy: nie").

### Blokery

1. **Ścisłe dekodowanie A, T, E.** `client_module::decode_exact` (spec) dekoduje wartość
   kanonicznie, bez bajtów po wartości, a potem koduje ją ponownie i wymaga identycznych
   bajtów. Klucz, którego typ nie ma (`{0:"A",1:1}`, `{0:"A",32:null}`), daje więc odmowę.
   Używają go `run_server_fn` i `run_auth_replay` (argumenty i `CallContext`) oraz runtime
   klienta (odpowiedź serwera `ServerFnResult<T,E>`, `ClientInit`, `ClientWake`,
   `ClientEvent`, odczyt stanu). Test regresji
   `server_exports_refuse_arguments_with_unknown_keys` (`sdk/tests/client_build.rs`) uruchamia
   prawdziwy `addon.wasm` szablonu w wasmi: `tf_srv__set_greeting` z obiema postaciami daje
   `FN_RC_BAD_INPUT` i zero zapisów do storage, `tf_auth__set_greeting` daje
   `AUTH_REPLAY_DENY`, a poprawne `{0:"A"}` daje `FN_RC_OK` z zapisem oraz `AUTH_REPLAY_ALLOW`.
   Strona klienta jest w `client_executor_supersedes_and_resumes_on_a_server_reply`: odpowiedź
   `Greeting` z dodatkowym kluczem kończy handler błędem (jeden log) i tekst nie trafia do
   żadnego renderu.
2. **getrandom bez UB.** `fill_random(dest: *mut u8, len)` pisze przez surowy wskaźnik
   kawałkami; `__getrandom_v03_custom` nie tworzy już `&mut [u8]` nad `MaybeUninit`.
3. **Makro.** Eksport autoryzacji generuje `run_auth_replay::<#arg_ty, _>(...)`, więc funkcja
   `replay` z innym typem argumentu nie kompiluje się.
4. **Cięcie importów `tentaflow` w kliencie (§3.3).** W `sdk/src/lib.rs` blok
   `extern "C"` z `wasm_import_module = "tentaflow"` i każdy wrapper zależny od niego (także
   przechodnio, z prywatnymi helperami i stałymi używanymi tylko przez nie, `mod log`,
   `LlmStream` z jego `impl` i `Drop`) mają `#[cfg(not(feature = "client"))]`. Listę dał
   analizator na `syn` (zależności identyfikatorów od funkcji bloku extern, domknięcie
   przechodnie), wstawki zrobione tuż po ponownym odczycie pliku, bez naruszania zmian W4.
   Typy współdzielone i helpery pamięci gościa zostają w obu buildach. Drugi blok
   (`ui_v1/mod.rs`) był już odcięty. Build klienta szablonu nie ma ostrzeżeń.
5. **build.rs śledzi SDK.** `Cargo.toml` i `src/` z `addon-sdk/sdk` i `addon-sdk/macros` są
   rejestrowane przez istniejące `rerun_if_changed_recursive` (bez katalogów wyjściowych).
6. **Numery ABI w kontrakcie.** Unia wyniku jest typem spec `ServerFnResult<T = Value,
   E = Value>` (`wire_union_meta!`, `{0: 0, 1: T}` / `{0: 1, 1: E}`), `ClientLogLevel` jest
   `wire_enum!`. Oba są w `ALL_WIRE_UNIONS` / `ALL_WIRE_ENUMS`, a ich numery dopisane na
   końcu `wire-numbers.lock` (osiem linii z `TENTAFLOW_PRINT_WIRE_NUMBERS=1`). Lokalne
   `encode_fn_result` / `decode_fn_result` w SDK usunięte. Wektory złote z generatora
   (`TENTAFLOW_PRINT_DOTNET_GOLDEN=1`): `server_fn_result_ok`, `server_fn_result_err`,
   `client_collection_query`, `client_collection_result`, dopisane do `vectors.txt`. C#
   porównuje kodowanie wyniku Ok i Err z tymi wektorami.
7. **Dowód eksportów NativeAOT.** W jednym wywołaniu `build-queue.py` (lock budowania):
   `colima start --cpu 4 --memory 4`, `dotnet publish -c Release -r wasi-wasm` w obrazie
   `scripts/dotnet-addons/Dockerfile` (ten sam, którego używa build.rs) dla kopii
   `hello-dotnet` z dwiema funkcjami `[ServerFn]` (zwykła `Greet` z `Lane = Latest,
   MaxArgBytes = 256` i `SetGreeting` z `Mutates`, `Replay`, `RatePerSecond = 2`), walidacja,
   `colima stop`. Wynik: publish tworzy `HelloDotnet.wasm` i `server_fns.cbor` (49 B, oba
   deskryptory zgodne z atrybutami), moduł eksportuje `tf_srv__greet`,
   `tf_srv__set_greeting`, `tf_auth__set_greeting`, a `validate_server` na ostemplowanym
   module z tym deskryptorem przechodzi. Decyzja: `UnmanagedEntryPointsAssembly` dla zestawu
   addonu NIE jest potrzebne (NativeAOT eksportuje wejścia głównego zestawu sam);
   `HelloDotnet.csproj` zostaje bez zmian, z wpisem tylko dla `TentaFlow.Sdk`. Kopia robocza
   była poza repozytorium i została usunięta.

### Uwagi nieblokujące

- `build_client_wasm.rs` zwraca bajty: artefakt Cargo zostaje nietknięty, eksporty linkera
  usuwa `remove_exports` na `wasmparser` + `wasm-encoder` (zależności build Core), a build.rs
  zapisuje ostemplowany wynik do paczki przez `write_if_changed`.
- `scripts/config/build-cache.toml`: `target-addon-client-wasm = 5` w `[nested_targets]`;
  katalogi są per `ADDON_WIRE_REV`, a `ensure_cachedir_tag` zakłada `CACHEDIR.TAG` w korzeniu
  (wymóg wrappera retencji), także dla `target-addon-wasm`.
- `ClientCollectionQuery` przy dekodowaniu wywołuje `CollectionQuery::validate()`.
- `ServerCx.Decode` (C#) koduje odczytane pola ponownie i wymaga identycznych bajtów, więc
  nagłówek szerszy niż minimalny jest odrzucany (asercja w `ServerFnTests`).
- Szablon: nagłówek `lib.rs` po angielsku; `on_panel_open("main")` wysyła powłokę z polem
  `Input` (bind `__ui.name`) i `Inspector`, którego przycisk ma `Handler::Client` przez
  `SHOW_GREETING.handler(...)` z `include_state` na `__ui.name`, a ciało (`content_slot`) jest
  slotem `greeting` z `owner = client`. Manifest ma `[application] entry_panel = "main"`.

### Rozmiar wasm kodeka przeglądarki

Zlecenie koordynatora: `wasm_glue_bg.wasm` 1500/1536 KB, 422/420 KB gzip. Pomiar (build
`tentaflow-protocol-wasm` z symbolami w osobnym katalogu docelowym, pod lockiem):

- bieżące drzewo kontra to samo drzewo bez dwóch wpisów W6 (`ClientLogLevel::META`,
  `ServerFnResult::META`): **+192 B**, wyłącznie dane, zero kodu. Żaden kod
  `client_module.rs` (dekodery, `decode_exact`, typy `collection_query`) nie jest linkowany do
  kodeka. Wpisy muszą być w `ALL_WIRE_*` dla blokady numerów (§5.4), więc zostają.
- bieżące drzewo kontra HEAD (`9c92269e4`), kod funkcji według modułu: `protocol::collab`
  +71,9 KB (CollabFrame, VersionEntry, `tentaflow-protocol-wasm/src/collab.rs`),
  `ui::panel` +23,2 KB, `ui::walk` +17,2 KB, `client_module` 0. Z tego po porannym pomiarze
  1481 KB zmieniły się tylko `ui/walk.rs` (19:46) i nowy `ui/limits.rs` (19:45, `FIELD_LIMITS`
  i `check_limits` w walidatorze powłoki); `wasm_glue_bg.wasm` zbudowano o 19:51. Wzrost
  +19 KB pochodzi więc z limitów pól w walidatorze powłoki, nie z W6. Zgodnie z poleceniem nie
  zmieniałem tego kodu ani budżetu.

### Testy tej rundy

- `tentaflow-sdk-spec`: `wire_numbers_are_append_only` (z nowymi liniami), `dotnet_golden`
  7/7 (z czterema nowymi wektorami i ich `back`), testy `client_module`.
- `tentaflow-addon-sdk` `client_build` 3/3: walidacja obu modułów szablonu, executor klienta
  z odrzuceniem nadmiarowego klucza, eksporty serwera w wasmi.
- `tentaflow-addon-macros`, testy biblioteki SDK.
- C# `dotnet test` 111/111.
- Publikacja C# i `validate_server` jak w punkcie 7.
- `check -p tentaflow-core`: build.rs (z klientem i śledzeniem SDK) przechodzi; kompilacja
  zatrzymuje się na dwóch błędach w pracy innych pakietów (`addon/mod.rs:5762`
  `bundled::matches_server`, `addon/host_functions/ui.rs:293` `code_generation`), nie w
  plikach W6.
- Brak U+2014 we wszystkich plikach W6.

## Druga runda przeglądu

Poprawki do werdyktu "W6 gotowy: nie" z drugiej rundy.

### Blokery

1. **Null w unii wyniku.** `UnionReader` (spec, `wire_union.rs`) ma `present(key, name, ctx)`:
   klucz jest wymagany, a o nullu pod nim decyduje dekoder typu ładunku (`Value::Null`,
   `Option::None`). `value()` jest teraz jego przypadkiem dla `Value`, bez osobnej kopii logiki.
   `ServerFnResult` dekoduje `Ok` i `Err` przez `present`; brak klucza nadal jest odmową, a
   `decode_exact` zostaje. Test `result_union_takes_null_payloads` (spec) sprawdza
   `Ok(Value::Null)`, `Ok(None)` dla `Option<String>`, `Err(Value::Null)` i odmowę bez klucza.
   Wspólny wektor z generatora: `server_fn_result_ok_null a2000001f6`; C# porównuje z nim
   `ServerFnResult.Ok(Value.Null()).Encode()`.
2. **`write_response_raw` bez referencji do niezainicjalizowanej pamięci.** Długość i bajty idą
   przez `ptr::copy_nonoverlapping` na surowych wskaźnikach; obsługa za małego bufora bez
   zmian. Test w wasmi nie zeruje już bufora odpowiedzi: dostaje go prosto z `alloc`.
3. **Zapis hosta przez wskaźnik tylko do odczytu.** `read()` w `client/runtime.rs` podaje
   `buf.as_mut_ptr()` przy każdej próbie (jak `ServerCx::current`); `ptr()` jest opisany jako
   wejście, które host tylko czyta.
4. **Śledzenie C# SDK na każdej platformie.** build.rs rejestruje `DOTNET_SDK_DIR`
   (`../tentaflow-sdk-dotnet/TentaFlow.Sdk`, czyli projekt, generator `[ServerFn]`,
   `ServerFn.cs` i `build/TentaFlow.ServerFns.targets`) przez `rerun_if_changed_recursive`,
   który dla katalogów .NET (`addons` i SDK) pomija `bin`/`obj` na każdym poziomie.

### Przeszukanie tej samej klasy błędów

- `slice::from_raw_parts(_mut)` w SDK, makrach, szablonie, spec, `addon-wasm-check` i
  addonach Rust: `from_raw_parts_mut` nie ma już nigdzie; zostały tylko `from_raw_parts` nad
  wejściem, które host zapisał przed wywołaniem eksportu (`read_string`, `guest_input`,
  `panel_open_context`), więc pamięć jest zainicjalizowana.
- `as_ptr()` podane hostowi: wszystkie pozostałe wystąpienia w `lib.rs`, `ui_v1` i runtime
  klienta to wejścia (klucze, ładunki, ścieżki); każdy bufor wyjściowy idzie przez
  `as_mut_ptr()`.
- Wymagane klucze unii odrzucające null: po zmianie jedynym przypadkiem ładunku, który może
  być nullem, jest `ServiceRequestInput::Body { body: Value }` (`protocol/services.rs:199`,
  `r.req`), czyli null jako treść żądania do usługi. To nie jest kod W6; zgłaszam bez zmiany.
  Pozostałe pola `Value` w uniach (`PatchOpKind`, `StateCondition`, `SetState`,
  `SetFormFieldValue`) już używają `value()`.

### Uwagi nieblokujące

- `template/manifest.toml` w formacie kanonicznym: `[[permission]]` (`ui`, `storage.read`,
  `storage.write`), `[[tool]]` `hello` z `[[tool.parameter]]`, `[addon]` z `runtime`,
  `platforms`, `wasm_file`, oraz `[visibility]`, `[resources]`, `[lifecycle]`; zostają
  `[client]` i `[application]`. Test `sdk_template_manifest_is_accepted`
  (`addon/lifecycle.rs`) przepuszcza manifest przez `parse_manifest_toml` i
  `validate_manifest`.
- Helpery eksportów serwera mają `#[cfg(not(feature = "client"))]`: `read_string`,
  `read_tool_request`, `JsonToolRequest`, `read_json_tool_request`, `read_event_delivery`,
  `decode_export_input`, `write_response`, `write_json_response`, `write_response_raw`,
  `read_collab_materialize`, `read_collab_access`, `write_collab_access`, `read_file_access`,
  `write_file_access` i `ui_v1::panel_open_context`. W obu buildach zostają `guest_input`
  (wejścia eksportów klienta) i czyste konwersje (`cbor_to_json`,
  `decode_panel_open_context`, `panel_ui_value`).
- rustfmt na plikach W6: `client_module.rs`, `dotnet_golden.rs` (różnica była tylko w
  wpisach W6), makra, `server_fn.rs`, `client/{mod,executor,runtime}.rs`, `client_build.rs`,
  szablon (`lib.rs`, `lifecycle.rs`), `build_client_wasm.rs`. Wspólnych `lib.rs` SDK i
  `build.rs` nie formatowałem w całości (cudze fragmenty).
- Nagłówek `template/src/lifecycle.rs` po angielsku.

### Testy tej rundy

- `tentaflow-sdk-spec` `--tests`: lib 722/722 z `result_union_takes_null_payloads`,
  `dotnet_golden` 7/7 z nowym wektorem.
- `tentaflow-addon-sdk` lib 8/8, `client_build` 3/3 (bufor odpowiedzi niezerowany, build
  klienta bez ostrzeżeń), `ui_v1_roundtrip` 10/10; `tentaflow-addon-macros` 1/1.
- `tentaflow-core` `sdk_template_manifest_is_accepted` przechodzi (biblioteka Core i build.rs
  kompilują się w tym przebiegu).
- C# `dotnet test` 111/111.
- Brak U+2014 w plikach W6.

## Trzecia runda przeglądu

### Blokada: dodane pliki C# nie wyzwalały przebudowy

- `rerun_if_changed_recursive` (`tentaflow-core/build.rs`) dla drzew .NET (`addons/` i
  `tentaflow-sdk-dotnet/TentaFlow.Sdk` razem z `Generators/`) rejestruje teraz także katalogi,
  na każdym poziomie poza `bin/` i `obj/`. Projekty kompilują każdy `*.cs` pod sobą
  (EnableDefaultCompileItems), a dodanie lub usunięcie pliku zmienia tylko wpis katalogu.
- Zmierzone na osobnym crate (cargo 1.100.1): Cargo skanuje zarejestrowany katalog
  rekurencyjnie (maksymalny mtime poddrzewa). Korzeń projektu obejmuje więc też jego `bin/` i
  `obj/`. Żeby to nie powodowało ponownego uruchamiania skryptu przy każdym buildzie, natywna
  ścieżka `dotnet publish` (Linux, Windows) dostała ten sam stempel wejść co ścieżka
  kontenerowa (`obj/tentaflow-native/inputs.sha256`; hash źródeł bez `bin/obj`, props,
  `versions.env`, wersji dotnet i WASI SDK). Przy niezmienionych wejściach skrypt nic nie
  zapisuje.
- Koszt (świadomy): po rzeczywistym publish C# albo po ręcznym `dotnet build`/`dotnet test` SDK
  następny build uruchamia skrypt jeszcze raz (stempel się zgadza, nic nie jest zapisywane),
  co rekompiluje `tentaflow-core`; kolejny build jest już świeży. Uniknięcie tego wymagałoby
  wyniesienia wyjść MSBuild poza drzewo źródeł (`--artifacts-path`), co zmienia ścieżki CI
  Windows i Linux. Nie robiłem tego w W6.
- Weryfikacja (macOS, Colima, pod blokadą builda): bazowy `check -p tentaflow-core --lib`
  zielony, `server_fns.cbor` hello-dotnet 0 B. Dodany samodzielny plik
  `hello-dotnet/W6ProbeServerFns.cs` z jedną `[ServerFn]`: Cargo zgłosiło
  "the file `tentaflow-core/addons` has changed", skrypt wykonał publish w kontenerze, a
  deskryptor urósł do 24 B z nazwą `w6_probe1`. Plik usunąłem (tylko ten). Opublikowany
  deskryptor zostaje nieaktualny do najbliższego buildu, który z tego samego powodu
  wykona ponowny publish.

### Pozostałe uwagi

- `#[client]` generuje zawsze `pub const` (SPEC §3.1, `SHOW_CTX`), niezależnie od
  widoczności funkcji; nieużywane `vis` usunięte.
- `ServiceRequestInput::Body` (`tentaflow-sdk-spec/src/protocol/services.rs`) dekoduje
  `body` przez `r.value(...)`, więc jawny null, który kodują Rust i C#, wraca bez błędu.
  Test `body_input_round_trips_a_null_value`: bajty `a2 00 01 01 f6` w obie strony, brak klucza
  odrzucony.
- Opcjonalne: C# `Value.Decode` odrzuca zagnieżdżenie powyżej `MaxNestingDepth = 64`, tak samo
  jak `MAX_NESTING_DEPTH` w Rust (dotyczy każdego dekodowania `Value`, także argumentów
  `[ServerFn]`). Test `NestingDepthMatchesRustBound`: 64 kontenery przechodzą, 65 nie.

### Testy tej rundy

- `tentaflow-sdk-spec` lib 723/723, `tentaflow-addon-macros` 1/1, `tentaflow-addon-sdk`
  `client_build` 3/3, C# `dotnet test` 112/112.
- `check -p tentaflow-core --lib` zielony (build.rs z tą zmianą).
- Brak U+2014 w zmienionych plikach.

## Czwarta runda przeglądu

Wszystkie trzy blokady dotyczyły stempla wejść publikacji C# w `tentaflow-core/build.rs`.

### 1. Filtr źródeł .NET

- Nowe `dotnet_tree` / `register_dotnet_tree` / `is_dotnet_output`: drzewo .NET obejmuje
  wszystkie katalogi i pliki poza `bin/` i `obj/` leżącymi obok `.csproj` (domyślne
  BaseOutputPath i BaseIntermediateOutputPath, jedyne katalogi wyłączone przez domyślne globy
  MSBuild). Ogólne wyjątki dla innych technologii (`hash_should_skip`: `target-*`,
  `node_modules`, `.venv` itd.) nie dotyczą już C#, więc np. `hello-dotnet/target_api.cs`
  trafia do hasha i do rejestracji. Linki symboliczne są śledzone jak w MSBuild. Zbiór jest
  nadzbiorem wejść kompilacji: nadmiar kosztuje co najwyżej dodatkowy publish.
- `dotnet_addon_inputs_hash` liczy hash z tego samego drzewa i niczego nie rejestruje.
  Rejestracja (katalogi i pliki) odbywa się bezwarunkowo w pętli addonów dla każdego projektu
  C# oraz dla `TentaFlow.Sdk` (z `Generators/`), przed każdym wczesnym wyjściem.
- Uwaga nieblokująca: rejestracja katalogów jest zawężona do projektów C# i SDK. Ogólny
  `rerun_if_changed_recursive` znów rejestruje same pliki, a w `addons/` pomija tylko wyjścia
  projektów .NET. `list_cs_sources` usunięte.

### 2. Toolchain w stemplu i w rejestracji

- `build_dotnet_addon` na początku rejestruje `WASI_SDK_PATH`, `TENTAFLOW_NATIVE_CACHE`,
  `DOTNET_ROOT`, `PATH`, `scripts/versions.env` (w tym przypięty
  `DOTNET_ILCOMPILER_LLVM_VERSION`) i `addons/Directory.Build.props`. `resolve_wasi_sdk`
  rejestruje swoje zmienne przed sprawdzeniem `WASI_SDK_PATH`.
- `wasi_sdk_identity`: hash zawiera ścieżkę i treść pliku `VERSION` WASI SDK (wersja,
  rewizje wasi-libc i LLVM), plik jest zarejestrowany. Brak `VERSION` pomija addon z
  ostrzeżeniem.
- `dotnet_sdk_identity`: `dotnet --version` i `dotnet --list-sdks` uruchamiane w katalogu
  addonu (tam rozwiązuje się `global.json`, tak jak przy `publish`). Hash zawiera wersję i
  katalog `sdk` instalacji, a ten katalog jest zarejestrowany, więc instalacja lub usunięcie
  SDK wywołuje ponowne uruchomienie.
- Ścieżka kontenerowa (macOS): toolchain to tag obrazu, który jest hashem Dockerfile i pinów
  (digest obrazu .NET SDK, wersja i suma WASI SDK).

### 3. Stempel dowodzi wyników

- Wybrałem osobny katalog kontrolowany przez build: `target-addon-dotnet/<addon>/publish`
  (`dotnet publish -o`, w kontenerze jako osobny zapisywalny mount) ze stemplem
  `target-addon-dotnet/<addon>/inputs.sha256` obok. Katalog leży poza drzewami źródeł i
  zapisuje go tylko build.rs; ręczny `dotnet publish` (README) trafia do `bin/` projektu i nie
  jest czytany. Katalog jest ignorowany przez `.gitignore` (`target[-_]*/`).
- `dotnet_publish_begin` usuwa stempel i poprzednie wyniki przed publikacją,
  `dotnet_publish_finish` zapisuje stempel dopiero po sprawdzeniu, że jest dokładnie jeden
  `.wasm` i `server_fns.cbor`. `dotnet_publish_is_current` wymaga zgodnego stempla i obu
  plików. Przerwany lub nieudany publish nie zostawia więc ważnego stempla. Usunięte
  kopiowanie wyników kontenera do `bin/Release/<tfm>/wasi-wasm/publish`.
- Koszt opisany w trzeciej rundzie bez zmian: publish zapisuje `bin/obj` projektu, więc
  następny build uruchamia skrypt raz, stempel się zgadza i kolejny build jest świeży.

### Weryfikacja

- Jeden `check -p tentaflow-core --lib -v` z Colimą pod blokadą: zielony, skrypt budowy bez
  ostrzeżeń, oba addony C# (`hello-dotnet`, `translator`) opublikowane w kontenerze do
  `target-addon-dotnet/<addon>/publish` (`.wasm`, `server_fns.cbor`) ze stemplem obok.
  Colima zatrzymana po przebiegu.
- Scenariuszy "dodany `target_api.cs`" i "ręczny publish B" nie uruchamiałem osobno (limit
  jednego przebiegu Core); pierwszy wynika z braku wyjątków nazw w `dotnet_tree`, drugi z
  tego, że build nie czyta już `bin/` projektu.
- Stare `obj/tentaflow-docker` w addonach C# to pozostałość poprzedniej wersji w ignorowanym
  `obj/`; nikt jej już nie czyta, nie usuwałem jej, żeby nie wymuszać kolejnej przebudowy.
- Brak U+2014 w `build.rs` i w tym raporcie.

## Piąta runda przeglądu

### 1. Publikacja przy braku stempla zaczyna od czystych artefaktów MSBuild

- Cele ILCompiler (`CompileWasmObjects`, `LinkNativeLlvm`) nie mają WASI SDK w wejściach
  przyrostowych, więc wspólne `bin/obj` projektu mogły dać stary moduł. Teraz obie ścieżki
  publikują z `--artifacts-path target-addon-dotnet/<addon>/artifacts`; `dotnet_publish_begin`
  usuwa stempel, `publish/` i `artifacts/` przed każdą publikacją. Właściwość globalna
  przechodzi na ProjectReference, więc SDK i generator też budują się do tego katalogu
  (`artifacts/obj/{HelloDotnet,TentaFlow.Sdk,TentaFlow.Sdk.Generators}`). W trybie artifacts
  .NET SDK sam wyłącza z globów stare `bin/**` i `obj/**` projektu
  (`Microsoft.NET.DefaultOutputPaths.targets`), więc pozostałości nie są kompilowane.
- W kontenerze zapisywalny jest cały `target-addon-dotnet/<addon>` (publish i artifacts).
- Argumenty publikacji są w jednej stałej `DOTNET_PUBLISH_ARGS` i wchodzą do hasha wejść, więc
  zmiana sposobu budowania unieważnia każdy stary stempel (tak było tu: stemple z czwartej
  rundy przestały pasować).
- Build.rs nie pisze już nic do drzew źródeł C#: w przebiegu weryfikacyjnym `find -newer` po
  `hello-dotnet`, `translator` i `TentaFlow.Sdk` nie zwrócił żadnego pliku. Dodatkowe
  ponowne uruchomienie skryptu po publikacji opisane w rundach 3 i 4 zniknęło; zostaje tylko
  po ręcznym `dotnet build` w drzewie źródeł.

### 2. Dostępność toolchainu

- `resolve_wasi_sdk` najpierw rejestruje każdą czytaną zmienną (`WASI_SDK_PATH`,
  `TENTAFLOW_NATIVE_CACHE`, `XDG_CACHE_HOME`, `HOME`, `SystemDrive`), potem wyznacza dokładnie
  ten katalog, który instaluje `scripts/setup.sh` / `setup.ps1`:
  `<cache>/wasi-sdk-<WASI_SDK_VERSION>-<arch>-<os>` (koniec niedeterministycznego wyboru przez
  `read_dir`). Zwraca ścieżkę razem z tożsamością (ścieżka + treść `VERSION`).
- Brak SDK: obserwowany jest istniejący znacznik `target-addon-dotnet/wasi-sdk-installed`
  (build.rs tworzy go pusty, gdy go nie ma); `scripts/setup.sh` i `scripts/setup.ps1` dotykają
  go po instalacji WASI SDK. Nieistniejąca ścieżka nie jest nigdy rejestrowana, więc build
  się stabilizuje. Ręczna instalacja poza setupem wymaga `WASI_SDK_PATH` albo dotknięcia
  znacznika.
- Uszkodzona instalacja (brak `share/wasi-sysroot` lub `VERSION`): ostrzeżenie z instrukcją
  (usunąć katalog i uruchomić setup) i obserwacja istniejącego katalogu SDK.
- WASI SDK jest sprawdzany przed dotnet, więc jego rejestracje zawsze się wykonują.
  `build_dotnet_addon` rejestruje dodatkowo `DOTNET_ROOT`, `PATH`, `versions.env` i
  `addons/Directory.Build.props`.
- Komentarz w `setup.sh` o "najnowszym wasi-sdk-*" poprawiony.

### Uwagi nieblokujące

- `published_dotnet_wasm` wymaga `is_file()`.
- `dotnet_publish_finish` przed zapisem stempla nakłada `tentaflow_addon_wasm_check::stamp` i
  `validate_server` na moduł z jego `server_fns.cbor`; błąd pomija addon bez stempla.

### Weryfikacja

- Pierwszy przebieg Core się zmarnował: inny agent uruchomił build.rs z tą zmianą bez Dockera
  (addony C# pominięte), a start Colimy nie jest wejściem builda, więc mój przebieg był
  świeży (ostrzeżenia były tylko powtórzone z cache). To znana luka "Docker" poza W6. Drugi
  przebieg (z `touch scripts/dotnet-addons/Dockerfile`, Colima pod blokadą, jedno
  uruchomienie Colimy na przebieg): `check -p tentaflow-core --lib` zielony, oba addony
  opublikowane od zera o 00:50 (także `Translator.wasm`, wcześniej z 23:34), stemple
  zapisane po walidacji, artefakty SDK i generatora w `artifacts/obj`, brak zapisów w źródłach.
- Ścieżki natywnej (Linux, Windows) i resolvera WASI SDK nie da się uruchomić na macOS; oba
  kompilują się w tym przebiegu. `setup.ps1` zachowuje BOM i ASCII, `setup.sh` przechodzi
  `bash -n`.
- Brak U+2014 w zmienionych plikach. `release.yml` bez zmian.

## Szósta runda przeglądu

- Blokada: przy niekompletnym WASI SDK (brak `VERSION` lub `share/wasi-sysroot`)
  `resolve_wasi_sdk` rejestruje teraz także znacznik `target-addon-dotnet/wasi-sdk-installed`,
  tą samą funkcją (`watch_install_marker`) co przy braku SDK. Ponowna instalacja przez setup
  (archiwum rozpakowane ze starymi mtime) jest więc wykryta przez znacznik, a ręczna naprawa
  dalej przez obserwację istniejącego katalogu SDK.
- Puste `WASI_SDK_PATH`, `TENTAFLOW_NATIVE_CACHE`, `XDG_CACHE_HOME` i `SystemDrive` są
  traktowane jak nieustawione, tak jak `${VAR:-...}` w `setup.sh`.
- Opcjonalne: katalogi `addons/` są sortowane przed pętlą, więc kolejność `BUNDLED_ADDONS` jest
  deterministyczna. Hash paczki liczony jest per addon z jego zawartości, więc kolejność go nie
  zmienia.
- Weryfikacja: jeden `check -p tentaflow-core --lib` przez kolejkę, zielony, bez Colimy
  (oba addony C# wzięte z `target-addon-dotnet` po zgodnym stemplu, bez kontenera).
  Brak U+2014.
