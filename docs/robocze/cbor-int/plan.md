# Plan: kompaktowy CBOR z kluczami całkowitymi i dyskryminatorami liczbowymi dla formatów addonów

## Podsumowanie

Przeprowadzamy protokół UI addonów v1, komunikaty kontrolne, host functions i eksporty addonów na CBOR z kluczami całkowitymi i dyskryminatorami liczbowymi. Robimy to bez trybu zgodności, bez nazw `_v2` i bez fallbacków. Core, przeglądarka, SDK Rust, SDK C# i wszystkie addony z repozytorium zmieniają się razem, a węzły mesh aktualizujemy jednocześnie. Celem jest mniejszy rozmiar komunikatów (edytor Notatek: z 7 350 B do około 3 000-3 600 B) i szybszy dekod w przeglądarce, czyli cel N3a.

## Stan realizacji (2026-12-11)

| Porcja | Stan |
|--------|------|
| 0 (`serde_bytes` na polach bajtowych `tentaflow-protocol`, `SCHEMA_VERSION` 34) | zrobione |
| 1.0 pomiar bazowy | zrobione: 6 327 B, dekod z rzutowaniem około 540 µs (p95 około 555 µs) |
| 1.1 enumy liczbowe (`wire_enum!`) | zrobione |
| 1.2a, 1.2b, 1.2c unie `{0: d, 1..n}` (`wire_union.rs`, `wire_union_meta!`), `wire-numbers.lock` | zrobione |
| 1.3 wektory golden | zrobione |
| 1.4 sdk-gen | zrobione |
| 1.5 SDK C# | zrobione |
| 1.6 codec wasm (plany rzutowania, nazwy internowane) | zrobione: 3 437 B (-2 890 B, -45,7%), dekod około 344 µs (-36%), wasm 1 299 KB / 358 KB gzip (budżet 1 536 / 420) |
| 1.7 Core | zrobione |
| 1.8 addony, bramka ABI `tentaflow_wire_rev` (`ADDON_WIRE_REV` = 1) | zrobione |
| 1.9 dokumentacja | zrobione; pomiar końcowy to wynik z 1.6 w `pomiary.md` (komunikat i stanowisko jak w 1.0) |
| 1.10 E2E | zrobione: 32/32 przypadków w 11 przebiegach na czystej instalacji, w tym konflikt edycji zatrzymanej (CR-002); budżety N3a p95: open 18,8/19,0, switch 19,0/19,3, fts 11,4/11,7, zapis 11,9/11,5 ms, `local_ui` = bazowa |
| 2.0 moduł `Value <-> JSON` (`tentaflow-sdk-spec/src/protocol/value_json.rs`, cecha `json`) | zrobione; `spec_value_to_json` usunięte, parametry akcji bez postaci JSON odrzucane `TypeMismatch`; konwersja flow (TOML) przesunięta do 2.4 |
| 2.1 LLM, HTTP, web research (`protocol/{inference,http,web_research}.rs`), `ADDON_WIRE_REV` = 2 | zrobione; martwe opcje LLM (`graph_enabled`, `entity_*`, `adapter`) usunięte; `user_id` w web research ustawia host; mesh `WebResearch` nadal JSON (krok 3) |
| 2.2 zdarzenia (publish/subscribe), `storage_list`, `sync_acl`/`sync_share` | zrobione; dostarczenie do eksportu `on_event` przeniesione do 2.5 (dokument JSON jest całym wejściem eksportu); naprawiony błąd SDK (`user_id` jako i64 zamiast tekstu) |
| 2.3 narzędzia, zadania, tożsamość, aliasy, OAuth, `service_request` | zrobione; `tool_register` zgłasza błędy; naprawione w SDK C# `CheckPermission` (kod 0 = zgoda) i w SDK Rust `CurrentUser` (`id` tekstowe) |
| 2.4 kamery, nagrania, robot, flow (TOML na granicy), ingest, pola statusów | zrobione; `json_to_toml`/`toml_to_json` bez cichych koercji; `gate.role` zostaje tekstem (otwarta dziedzina z manifestu); UFP/2 nie przenosi zmienionych typów, `SCHEMA_VERSION` bez zmian; `tests/flow_e2e_full.rs` ma zepsutą fiksturę (brak `addon.wasm`, sprzed tych zmian) |
| 2.5 eksporty (`ToolRequest`, akcje UI jako `CborMap`, blok jako `Value`, `EventDelivery`) + enumy kamer z 2.4 (`CameraVendor`, `RetentionClass`, `CameraGrantLevel`, `PixelFormat`) | zrobione; naprawione zwracanie kodu 3 przy za małym buforze w go2, phone, contacts, tentavision |
| 2.6 dokumentacja i E2E | zrobione: zestaw 1.10 32/32 (run13, run14), budżety p95 open 19,6/19,0, switch 19,6/18,9, fts 11,6/11,3, zapis 11,0/11,6 ms, `local_ui` = bazowa; specyfikacje eksportów addonów 4/4 (`flows-system-readonly` nieaktualny od v217, poza zakresem) |
| Przegląd kroku 2 | zrobione: limit zagnieżdżenia 64 przy dekodowaniu wejścia addonu, wywołania jednorazowe w SDK C#, limit odpowiedzi `on_request`, jeden system kodów błędów, timeout HTTP maks. 120 s, usunięte martwe `render_panel*` (outlook, sharepoint-rag, teams bez martwego panelu), `ui_notify` i `service_request` bez tekstu; `build.rs` przerywa build przy błędzie addonu Rust; E2E run15 19/19; `BusConsumeOpenInput.commit_mode` (TentaBus) zostaje innej sesji |

Bramka ABI `tentaflow_wire_rev` działa przy włączaniu i przy każdym starcie instancji; opis w protokole §4 i `CLAUDE.md`.

## Ustalenia z kodu, które kształtują plan

- `Component` już używa kluczy całkowitych (`component.rs:190-217`, `#[cbor(map)]`), a `FieldMap` ma klucze `u8` (`component.rs:21-70`). Około 305 struktur w `tentaflow-sdk-spec` używa `#[cbor(map)]` z `#[n(i)]`. Tekst na drucie biorą się z dwóch źródeł:
  - ręcznie pisane unie z kluczem `"kind"`: 396 wywołań `e.str("...")` w 13 plikach. Najwięcej w `inline.rs` (97), `handler.rs` (67), `command.rs` (52) i `bind.rs` (43);
  - 157 wywołań `string_enum!`, w tym 138 w `tokens.rs`. Kodowane są jako tstr przez `macros.rs:41-50`.
- Metadane unii są dziś wyciągane wyrażeniami regularnymi z treści `Encode` (`tentaflow-sdk-spec/scripts/gen_unions.py:1-22`, nadpisania w 47-80). Nowej postaci nie da się tak parsować, więc generator trzeba zastąpić.
- Z metadanych unii korzysta więcej miejsc niż SDK:
  - walidator Core (`walk.rs:303-337` i `walk.rs:560-575`) szuka `discriminator_key` i kluczy `Value::Text`;
  - generator próbek showcase (`addons/sdk-showcase/src/catalog.rs:784-830`) sam składa unie z tekstem.
- Codec wasm dekoduje typowane `UiPayload`, a pola komponentów rzutuje na JS według schematu (`tentaflow-protocol-wasm/src/lib.rs:1499-1570`). Dwie rzeczy zależą tam od tekstu na drucie:
  - wartości enumów i unii w `FieldMap` przechodzą przez `value_to_js` w postaci surowej;
  - `typed_bind_ref_from_value` (`lib.rs:2557-2579`) rozpoznaje rodzaj `BindRef` po `"kind"`.
- Nie ma bramki wersji ABI addonu: nie znaleziono `abi_version`, `sdk_abi` ani podobnych. Pakiety wbudowane trafiają do `packages/{id}/{version}/` (`bundled.rs:200-218`), a instancje przypinają wersję.
- Na macOS addony .NET są pomijane przy budowie (`tentaflow-core/build.rs:198-203`, NativeAOT-LLVM). Lokalna binarka nie zawiera więc `translator` ani `hello-dotnet`.

---

## 1. Projekt kodowania

### 1.1 Unie: mapa `{0: dyskryminator, 1..n: pola wariantu}`

Każda unia jest mapą CBOR o kluczach całkowitych:

```
{ 0: <dyskryminator uint>, 1: <pole 1 wariantu>, 2: <pole 2>, ... }
```

- Dyskryminator to uint o minimalnej szerokości, nadany jawnie w źródle i stały.
- Klucze pól liczymy osobno dla każdego wariantu, od 1, w kolejności deklaracji. Klucz 1-23 zajmuje 1 bajt.
- Warianty krotkowe trzymają ładunek pod kluczem 1: `BindRef::Literal(Value)`, `BindRef::Bound(StatePath)`, `Handler::Local(LocalAction)`, `PathSegment::Key/Index`, `SelectValue::*`.
- Wariant jednostkowy to `{0: d}`, czyli `a1 00 d`.
- Pole opcjonalne, gdy go nie ma, nie ma też klucza. Jawny `null` jest odrzucany, zgodnie z regułą z `ADDON_BINARY_PROTOCOL_v1.md:134`.
- Nowe pole opcjonalne dopisujemy z kolejnym wolnym kluczem. Kluczy i dyskryminatorów nigdy nie przenumerowujemy ani nie używamy ponownie.

Uzasadnienie:

1. To ta sama konwencja co Envelope i wszystkie struktury z §4 (`ADDON_BINARY_PROTOCOL_v1.md:130-132`). Jedna reguła obejmuje struktury i unie.
2. W porządku kanonicznym (§2.1, bajtowo) klucz `0x00` jest najmniejszy, więc dyskryminator zawsze stoi pierwszy. Dekoder najpierw czyta wariant, a potem pola z właściwym typem, w jednym przebiegu. Znikają obejścia dla kolejności "wartość przed rodzajem":
   - `handler.rs:635-641`, odczyt `value` listy jako `Value` przed `kind`;
   - `inline.rs:3769-3772`, buforowanie `Value` w `SpaceValue`;
   - heurystyka `typed_bind_ref_from_value`.
3. Odrzucone alternatywy:
   - tablica `[d, f1, f2...]`: pola opcjonalne w środku wymagają pozycyjnego `null`, co łamie §134, a zysk to tylko 1 B na pole;
   - mapa zewnętrznie tagowana `{d: ładunek}`: wymaga zagnieżdżonej mapy, dokłada 1 B, a typ wartości zależy od klucza;
   - pochodna `minicbor` dla enumów, postać `[idx, {pola}]`: ten sam rozmiar, ale dodatkowe zagnieżdżenie (szczegóły w 1.4).

Przykład `Handler::Local(LocalAction::Toggle{path})`:
- dziś: `a2 64"kind" 65"local" 66"action" a2 64"kind" 66"toggle" 64"path" <path>`, czyli 37 B plus ścieżka;
- po zmianie: `a2 00 00 01 a2 00 05 01 <path>`, czyli 8 B plus ścieżka.

`HandlerMap` (`component.rs:72-126`) ma klucze `EventKind` jako uint. Kanoniczne kodowanie uint o minimalnej szerokości sortuje się bajtowo tak samo jak liczbowo (`0x00-0x17 < 0x18 xx < 0x19 xxxx`). Obecne sortowanie po bajtach (`component.rs:82-92`) zostaje poprawne i można je uprościć do sortowania po numerze.

Unie objęte krokiem 1:

| Plik | Unie |
|------|------|
| `ui/handler.rs` | `FailurePolicy` :64, `LocalAction` :251, `Handler` :1027 |
| `ui/bind.rs` | `PathSegment` :96, `BindRef` :335, `BindSpec` :899 |
| `ui/command.rs` | `Command` :100 |
| `ui/validation.rs` | `ValidationRule` :55, `StateCondition` :384 |
| `ui/value_format.rs` | `ValueFormat` :71 |
| `ui/action.rs`, `ui/patch.rs` | `ActionStatus` :142, `PatchOpKind` :39 |
| `ui/event.rs`, `ui/ui_payload.rs` | `TopicSegment` :20, `Batch` :223 |
| `ui/slot.rs` | `SlotDefault` :37, `CachePolicy` :123, `SlotVisibility` :206 |
| `ui/form/wrappers.rs` | `FormValidator` :55 |
| `control.rs` | `ResumeStatus` :158, `RejectReason` :346, `RateLimitScope` :617 |
| `ui/inline.rs` | `IconRef` :86, `AvatarRef` :248, `SelectValue` :433, `DimensionToken` :1811, `AspectRatio` :2022, `TableColumnWidth` :2137, `HeatmapScale` :2273, `DatePresetResolve` :2462, `BorderToken` :3200, `SplitSize` :3335, `GridCol` :3471, `GridTrack` :3606, `SpaceValue` :3741, `RadiusValue` :3833, `ContainerWidth` :3924 |

Wyjątki, które zostają tekstem: `CborMap` (`control.rs:31`, wolne parametry), `TextTable` i i18n (`panel.rs:261`), `FormFieldMap` (`action.rs:30`, identyfikatory pól formularza), wartości stanu (`Value`) oraz literały `BindRef::Literal`.

### 1.2 `string_enum!` staje się enumem liczbowym o jawnych, stałych numerach

Makro z `macros.rs:13-66` zmieniamy w miejscu. Nowa nazwa to `wire_enum!`, bo nazwa "string" przestaje być prawdziwa. To nie jest wersja `_v2`, tylko jedno makro. Składnia:

```rust
wire_enum! {
    pub enum ActionLane {
        Serial = 0 => "serial",
        Latest = 1 => "latest",
        Stream = 2 => "stream",
    }
}
```

- Na drucie: `e.u16(n)`. Minicbor zapisuje minimalną szerokość, więc numer poniżej 24 zajmuje 1 B. Duże enumy (`IconName`) zajmują 2 B od numeru 24.
- Dekod: `d.u16()`, a nieznany numer daje błąd. Tekst (`d.u16()` trafiający na tstr) jest odrzucany sam z siebie.
- Nazwa zostaje w `as_str()` do logów, rzutowania na JS i C#. `from_wire(&str)` zmieniamy na `from_name`, bo "wire" oznacza teraz liczbę. Dochodzą `number()` i `from_number()`. Wywołujących trzeba zaktualizować:
  - `walk.rs:333` (`ActionLane::from_wire` na `Value::Text`, teraz `Value::U64`);
  - `inline.rs`, `value_format.rs` i pozostałe wywołania wskazane przez `grep from_wire(` w `tentaflow-sdk-spec`.
- Makro emituje też `pub const META: EnumMeta`, więc numery i nazwy mają jedno źródło.
- Numer początkowy to obecna kolejność deklaracji (0..n-1) we wszystkich 157 wywołaniach. Od tej chwili obowiązuje zasada append-only: nowy wariant dostaje następny wolny numer, a usunięty zostawia numer zarezerwowany.

### 1.3 Metadane schematu niosą numery, `sdk-gen` generuje z nich C#

Zmiany w `schema/types.rs:63-101`:
- `EnumMeta { name, variants: &[EnumVariantMeta { rust_name, name, number: u16 }] }`;
- `VariantMeta { rust_name, name, discriminant: u16, fields }`;
- znika `UnionMeta.discriminator_key`, bo dyskryminator zawsze leży pod kluczem 0;
- `FieldMeta.key` w polach unii oznacza klucz na drucie (1..n). Dziś w `data_unions.rs` jest tam indeks liczony od 0 (np. `ResumeStatus` :22-33).

Źródło prawdy:
- Enumy: `wire_enum!` emituje `META`. `gen_schema.py` przestaje generować stałe `*_ENUM`, a `ALL_ENUMS` w `schema/data.rs:9383` wylicza `&X::META`. Format `ComponentMeta` w `data.rs` się nie zmienia, bo parsuje go `renderer-field-keys-parity.test.js:15,73`.
- Unie: nowe makro deklaratywne `wire_union_meta!` stoi obok typu. Deklaruje dla każdego wariantu `rust_name`, `name`, `discriminant` oraz pola (klucz, nazwa, typ drutu jako string, czy wymagane). Emituje `pub const META: UnionMeta` i moduł stałych (`D_SHOW_MODAL`, `show_modal::SLOT_ID`). Ręczne `Encode`/`Decode` używają wyłącznie tych stałych, więc kod i metadane nie mogą się rozjechać (pilnuje tego kompilator). `gen_unions.py` usuwamy, a `data_unions.rs` zostaje tylko z listą `ALL_TAGGED_UNIONS` wskazującą na `X::META`.
- Append-only: commitowany plik `tentaflow-sdk-spec/wire-numbers.lock` z liniami `Typ.Wariant = numer` (enumy i dyskryminatory unii) oraz `Typ.Wariant.pole = klucz`. Test kontraktu porównuje go z `ALL_ENUMS` i `ALL_TAGGED_UNIONS`:
  - zmieniony albo usunięty numer to błąd;
  - nowy wpis spoza pliku też jest błędem, z instrukcją dopisania. Tryb drukowania działa jak `TENTAFLOW_PRINT_DOTNET_GOLDEN`.
- C#: `gen_csharp.rs` czyta numery z manifestu (`manifest.rs:35-47, 209-245`), więc C# dostaje te same liczby co Rust. Wspólne wektory golden dowodzą zgodności bajt w bajt.

### 1.4 Pochodne minicbor (`#[cbor(map)]`, `#[n(i)]`)

- Struktury: tak, wszędzie. Dotyczy to także wszystkich nowych struktur kroku 2. Większość już jest pochodna.
- Enumy jednostkowe: nie przez `#[cbor(index_only)]`, tylko przez `wire_enum!`. Makro i tak musi emitować nazwy i `META`, a ręczny zapis numeru to dwie linie.
- Unie: nie. Kodujemy je ręcznie przez wspólny pomocnik `protocol/wire_union.rs`:
  - `UnionWriter`: nagłówek mapy, `0: d`;
  - `UnionReader`: wymaga klucza 0 jako pierwszego, ściśle rosnących kluczy (to od razu wyklucza duplikaty i zły porządek), odrzuca nieznane klucze i jawny `null`.

  Powody rezygnacji z pochodnej:
  1. pochodna koduje enum jako `[idx, {pola}]`, czyli inny kształt niż konwencja §4, bez zysku w bajtach;
  2. dekoder pochodnej w minicbor 2.x (root `Cargo.toml:202`) pomija nieznane klucze i przyjmuje `null` jako `None`, a obecne dekodery są ściślejsze. Agent potwierdza to na przypiętej wersji w porcji 1.1;
  3. reguły międzypolowe i tak zostają w kodzie, np. `value` operacji listy jako `BindRef` czy gałąź `else` w `Conditional`.

  Pomocnik usuwa przy tym kod w stylu `Allow`/`check_extras` (`handler.rs:642-721`): po odczycie dyskryminatora czytamy dokładnie pola wariantu.

### 1.5 Porządek kanoniczny (§2.1)

- Mapy unii i struktur mają wyłącznie klucze uint, więc porządek bajtowy równa się liczbowemu, a dyskryminator stoi pierwszy.
- `CborMap`, i18n i mapy pól formularza mają wyłącznie klucze tekstowe, porządek bajtowy jak dziś.
- Map mieszanych nie wprowadzamy. Założenie z `canonical.rs:13-16` zostaje prawdziwe, a walidator (`canonical.rs:207-238`) nie wymaga zmian.
- Enkodery emitują klucze w kolejności z konstrukcji. `Value` po stronie C# i tak sortuje.
- `ADDON_BINARY_PROTOCOL_v1.md` §2.1 i §4 (130-134) dostają akapit o uniach: klucz 0 to dyskryminator, pola wariantu od 1, wariant jednostkowy to `{0: d}`, enumy to uint, plus lista wyjątków tekstowych.

### 1.6 Krok 2: host functions i eksporty

- Każda funkcja dostaje typowaną strukturę wejścia i wyjścia w `tentaflow-sdk-spec/src/protocol/*.rs` (`#[cbor(map)]`). Host czyta ją przez `read_input_cbor` i zapisuje przez `write_cbor_capped` (`addon/host_functions/cbor_io.rs:23, 64`).
- Treść dowolna zostaje mapą z kluczami tekstowymi (`Value`/`CborMap`), co jest uprawnionym wyjątkiem:
  - parametry narzędzia i wynik narzędzia;
  - ładunek zdarzenia;
  - nagłówki HTTP;
  - JSON Schema narzędzia;
  - opcje ingestu;
  - wejście i wynik flow.
- Pola `String` ze statusem lub rodzajem zamieniamy na `wire_enum!`:
  - `bus.rs:202 kind`;
  - `camera.rs:198, 222, 455 status`;
  - `camera_metadata.rs:34 status`;
  - `flow.rs:64 status`;
  - `gate.rs:39 role`;
  - `robot.rs:26 kind`;
  - `services.rs:41 kind`, `services.rs:43 status`;
  - `streaming.rs:108 kind`;
  - pola statusu i rodzaju w `webrtc.rs`.

  Zostają tekstem pola o otwartej dziedzinie: nazwy ról RBAC (`directory.rs:40`) oraz `reason` jako tekst dla człowieka (`control.rs:96`, `stream.rs:119`, `panel.rs:375`).
- Kolumny JSON w bazie zostają bez zmian, a konwersję robimy na granicy ABI:
  - `camera_cv_pipelines.pipeline_json`, replikowane przez sync (`sync/core_registry.rs:718`);
  - `cameras.zones_json`;
  - `addon_tools.parameters_schema_json`;
  - `scheduled_jobs.payload_json` (`db/migrations.rs:13511`).

  Służy do tego jeden wspólny moduł `Value <-> serde_json::Value`, który zastępuje `spec_value_to_json` z `dispatch/ui_channel.rs:937-963`. Obecna funkcja zamienia bajty na tablicę JSON, a klucze nietekstowe na `Debug`, więc nowy moduł musi jawnie odrzucać bajty tam, gdzie wynik trafia do kolumny JSON.

---

## 2. Kolejność prac i porcje

Ograniczenia: maszyna 16 GB, `CARGO_BUILD_JOBS=4`, jedna ciężka kompilacja naraz. Do testów `-p tentaflow-core --lib`, które nie potrzebują wasm, używamy `TENTAFLOW_FAST_BUILD=1` (`tentaflow-core/build.rs:34`). Pełny build (codec wasm i addony) robimy tylko w porcjach, które go wymagają.

Skróty komend:
- `B` = `CARGO_BUILD_JOBS=4 ./scripts/build.sh`
- `FB` = `TENTAFLOW_FAST_BUILD=1 CARGO_BUILD_JOBS=4 ./scripts/build.sh`

### Krok 0: `UiChannelCbor` jako ciąg bajtów (jedna porcja)

**0.1** (S, programista-rust) - **zrobione** (zakres rozszerzony decyzją (c) na wszystkie pola `Vec<u8>`; `SCHEMA_VERSION` 34)
- `tentaflow-protocol/src/message_body.rs:8698`: zmienić na `UiChannelCbor(#[serde(with = "serde_bytes")] Vec<u8>)`, tak jak w `:8938`.
- Schemat codec w przeglądarce sam to przejmie, bo `tentaflow-codec-core/build.rs:434, 547` rozpoznaje `serde_bytes`, więc `Ty::Bytes`.
- `encode_ui_channel_body_native` (`tentaflow-protocol-wasm/src/lib.rs:222-230`) już przekazuje `{"$bytes": 0}`. Trafi teraz do `encode.rs:153-154` (`Value::Bytes`) zamiast do `encode.rs:166-168` (tablica liczb).
- Ścieżka 166-168 zostaje dla pozostałych pól `Vec<u8>` bez `serde_bytes`.
- `www/js/protocol/requests.js` nie koduje tego wariantu, więc JS się nie zmienia. `tests/e2e/helpers/n2-panel.js:103-106` dostanie `Uint8Array` zamiast tablicy, co działa.
- `ws_binary.rs:756` bez zmian.
- Nie podbijamy `SCHEMA_VERSION`. Wariant płynie tylko z przeglądarki do Core, a deserializacja `serde_bytes` przyjmuje też tablicę (wizytor `ByteBuf::visit_seq`). To nie jest obiecana zgodność, tylko zachowanie biblioteki, i nie piszemy pod nie testu.
- Test: rozszerzyć istniejący `ui_channel_envelope_is_a_named_byte_string` (`message_body.rs:9175-9185`) o `UiChannelCbor` (jedna asercja bajtów) oraz test codec `encode.rs:510-513` o ten wariant.
- Weryfikacja:
  - `B test -p tentaflow-protocol --lib message_body`
  - `B test -p tentaflow-codec-core`
  - `B build -p tentaflow-core`, potem `cd tentaflow-core/www && npm test`
  - `cd tests/e2e && npx playwright test addon-action-budget.spec.js --workers=1`

Uwaga poza zakresem: około 40 pól `Vec<u8>` w `tentaflow-protocol` nie ma `serde_bytes` (91 wystąpień `: Vec<u8>,` wobec 47 `serde_bytes`), np. bajty w żądaniach `*UploadChunk*` z `requests.js`. To osobny kandydat na tę samą poprawkę i nie wchodzi w ten plan.

### Krok 1: protokół UI v1 i komunikaty kontrolne

**1.0 Pomiar bazowy** (S, optymalizator-rust) - **zrobione**: 6 327 B, około 540 µs
- Pomocniczy test lub przykład (usunięty przed zamknięciem zgodnie z regułą 10) liczy bajty komunikatu edytora Notatek (7 350 B) w podziale na klucze tekstowe, wartości enumów i dyskryminatorów oraz identyfikatory.
- Pomiar czasu dekodu wasm i rzutowania na JS na tym samym komunikacie.
- Wynik trafia do `docs/robocze/cbor-int/pomiary.md`.

**1.1 Enumy liczbowe** (L, programista-rust; zależy od 1.0) - **zrobione**
- `macros.rs` przechodzi na `wire_enum!`, a wszystkie 157 wywołań dostaje numery równe obecnej kolejności.
- Zmiany w `schema/types.rs` (EnumMeta i VariantMeta), `ALL_ENUMS` przez `META`, poprawka `gen_schema.py`, utworzenie `wire-numbers.lock` (część enumowa).
- `walk.rs:333`, aktualizacja przypiętych bajtów w testach jednostkowych modułów z enumami. Unie nadal emitują tekstowy `kind`, ale ich wartości enumowe są już liczbami. To stan przejściowy, więc wektory golden są czerwone do 1.3.
- Weryfikacja: `B test -p tentaflow-sdk-spec --lib`. Test `--test dotnet_golden` będzie czerwony do 1.3.

**1.2a Unie zachowania** (L, programista-rust; zależy od 1.1) - **zrobione**
- `wire_union.rs` (UnionWriter i UnionReader) oraz makro `wire_union_meta!`.
- Przepisanie `handler.rs`, `bind.rs`, `validation.rs`, `value_format.rs`, `command.rs`, `patch.rs`, `component.rs` (`HandlerMap`).
- `walk.rs:303-337` i `:560-575` (dyskryminator i klucze liczbowe z `FieldMeta`).
- Weryfikacja: `B test -p tentaflow-sdk-spec --lib handler bind validation value_format command patch walk component`.

**1.2b Tokeny i referencje inline** (M, programista-rust; zależy od 1.2a) - **zrobione**
- `inline.rs`: `IconRef`, `AvatarRef`, `SelectValue` i 12 unii tokenów z tabeli w 1.1. Usunięcie dwuprzebiegowego buforowania `Value`.
- Weryfikacja: `B test -p tentaflow-sdk-spec --lib inline`.

**1.2c Kontrola, sloty, zdarzenia** (M, programista-rust; zależy od 1.2a) - **zrobione**
- `control.rs`, `slot.rs`, `event.rs`, `ui_payload.rs` (`Batch`), `action.rs`, `form/wrappers.rs`.
- Usunięcie `gen_unions.py`, odchudzenie `data_unions.rs` i domknięcie `wire-numbers.lock`.
- Weryfikacja: `B test -p tentaflow-sdk-spec --lib`, w całości zielone.

**1.3 Wektory golden** (M, tester-jednostkowy; zależy od 1.2b i 1.2c) - **zrobione**
- Regeneracja: `TENTAFLOW_PRINT_DOTNET_GOLDEN=1 B test -p tentaflow-sdk-spec --test dotnet_golden -- --nocapture`. Linie zastępują wpisy w `tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt`. Bez ręcznej edycji hex.
- Do `dotnet_golden.rs:533-583` dochodzi po jednym wektorze na rodzinę, której jeszcze nie ma:
  - `IconRef` w polu komponentu;
  - `ValueFormat`;
  - `Command`;
  - `ResumeStatus` w `ProtocolWelcome`;
  - `ValidationRule`.
- Test kontraktu `wire-numbers.lock`.
- Weryfikacja: `B test -p tentaflow-sdk-spec`.

**1.4 sdk-gen** (M, programista-rust; zależy od 1.3) - **zrobione**
- `manifest.rs` i `lib.rs:15-19` (układ manifestu z numerami).
- `gen_csharp.rs:41-83`: `public enum X : ushort { A = 0, ... }`, `ToWire => TfValue.UInt(...)`. `WireName` usuwamy, jeśli zostanie nieużywane (reguła 5).
- `gen_csharp.rs:157-209`: `entries.Add(new(TfValue.UInt(0), TfValue.UInt(d)))`, pola przez `TfValue.UInt(f.key)`.
- `gen_rust.rs:301` (test zgodności numerów), `gen_python.rs:37-96`.
- `message.rs:258, 407-485` (walidacja wartości po numerach).
- `validation.rs:225-271`: unikalność numerów zamiast `wire_kind`, oraz testy 542-667.
- Regeneracja: `./scripts/gen-rust.sh && ./scripts/gen-csharp.sh`.
- Weryfikacja: `B test -p tentaflow-sdk-gen`, `B test -p tentaflow-addon-sdk` (`tests/ui_v1_roundtrip.rs` ma przypięte bajty, aktualizujemy je).

**1.5 SDK C#** (M, programista-dotnet; zależy od 1.4) - **zrobione**
- `Components.g.cs` z generatora.
- Ręcznie: `Ui/Messages.cs:114-201` (unie slotów i cache), `Ui/StatePath.cs:114` (PathSegment i BindRef, także dekod), `Ui/EventKind.cs`, `Ui/A11y.cs`, `Ui/Palette.cs`, `Ui/Collections.cs` (enumy).
- Testy `GoldenWireTests.cs`, `N3FeatureTests.cs`, `PanelOpenContextTests.cs`.
- Weryfikacja: `dotnet test tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests` oraz ponownie `B test -p tentaflow-sdk-spec --test dotnet_golden`.

**1.6 Codec wasm** (L, programista-rust i optymalizator-frontend; zależy od 1.3). Szczegóły w sekcji 3. **Zrobione**: 3 437 B, dekod około 344 µs (z 540 µs), wasm 1 299 KB / 358 KB gzip.
- Zmiany w `value_to_js_with_wire` (`lib.rs:1499-1570`), `inline_value_to_js` (1453-1481) i `component_to_js` (1572-1637).
- Ogólne rzutowanie unii z `UnionMeta`, `BindRef` zawsze typowany. Usuwamy `typed_bind_ref_from_value` (2557-2579) i `encode_decode_to_js` (1704-1710, wywołania 1857, 2084, 2099) na rzecz typowanych `validation_rule_to_js`, `patch_op_to_js` i `value_format_to_js`.
- Skompilowane plany rzutowania i internowane nazwy.
- Weryfikacja: `B build -p tentaflow-core`, `scripts/check-wasm-size.sh`, `cd tentaflow-core/www && npm test` (testy `protocol/*` i `sdk-runtime/*`; `ui-envelope-wire.test.js` ma przypięty hex do aktualizacji), pomiar dekodu z 1.0 powtórzony.

**1.7 Core** (M, programista-rust; zależy od 1.2c) - **zrobione**
- Miejsca w `tentaflow-core/src` używające nazw lub `Value::Text` dla typów UI (grep `tokens::`, `from_wire(`, `"kind"` w `addon/`, `dispatch/ui_*`).
- Test odrzucenia starej postaci (sekcja 6).
- `SCHEMA_VERSION` jest już 34 od kroku 0 (zmiana bajtów między węzłami). Krok 1 nie podbija go ponownie, dopóki 34 nie trafi do wydania.
- Weryfikacja: `FB test -p tentaflow-core --lib dispatch::ui_channel addon::ui_session addon::host_functions::ui`.

**1.8 Addony** (M, programista-rust; zależy od 1.6 i 1.7)
- `sdk-showcase/src/catalog.rs:784-830` (próbki enumów i unii z `META`).
- Przebudowa wszystkich addonów Rust. Kodują przez enkodery specyfikacji, więc poza showcase zmiany są mechaniczne: test `notes/src/feed.rs:1543` i ewentualne przypięte rozmiary.
- Podbicie `version` w manifestach wszystkich addonów wbudowanych (ryzyko R4).
- C#: `translator/Program.cs`, `hello-dotnet/Program.cs`, tylko jeśli używają nazw enumów lub `WireName`. Kompilacja wasm niemożliwa na tym Macu, oznaczyć jako niezweryfikowane lokalnie.
- Weryfikacja: `B build -p tentaflow-core` (build.rs kompiluje addony Rust).

**1.9 Dokumentacja i pomiar końcowy** (S, dokumentator; zależy od 1.6) - **zrobione** (pomiar: wynik 1.6 w `pomiary.md`)
- `ADDON_BINARY_PROTOCOL_v1.md` §2.1, §4 (130-134).
- `ADDON_UI_COMPONENT_CATALOG_v1.md`: tabele enumów i unii z numerami, opis `{0: d, 1..}`.
- `tentaflow-sdk-spec/README.md`, krótka adnotacja w `CLAUDE.md` (sekcja Addon UI channel: wire unii i enumów, plik lock).
- Pomiar bajtów i dekodu z 1.0 powtórzony, wynik do `docs/robocze/cbor-int/pomiary.md`.

**1.10 E2E** (M, tester-e2e; zależy od 1.8)
- Budowa: `./scripts/build.sh --profile release-fast`.
- Testy, każdy osobno: `cd tests/e2e && npx playwright test <spec> --workers=1`, gdzie `<spec>` to `notes-workspace`, `notes-folders-trash`, `notes-wikilinks-fts`, `sdk-showcase-panel`, `sdk-showcase-components`, `addon-ordering`, `addon-local-ui`, `addon-collections`, `addon-action-budget`.
- Porównanie z budżetami N3a (`docs/robocze/notatki-n3/wyniki-e2e.md:49-62`).

Kolejność kroku 1:
- 1.0 → 1.1 → 1.2a → (1.2b ∥ 1.2c) → 1.3 → (1.4 → 1.5) ∥ 1.6 ∥ 1.7 → 1.8 → 1.9 → 1.10
- "∥" oznacza tylko równoległość logiczną. Ciężkie buildy robimy szeregowo.

### Krok 2: host functions i eksporty addonów

Każda porcja zmienia razem typy w specyfikacji, host function, opakowanie w SDK Rust (`addon-sdk/sdk/src/lib.rs`), opakowanie w SDK C# (`Host.cs`, `HostImports.cs`) i wszystkich wywołujących w addonach. Niektóre addony deklarują własne importy zamiast SDK, np. `notes/src/analysis.rs`, `contacts`, `tentavision`, `rag` i `embeddings-chunker` dla `llm_generate`. Zostaje też `malicious-addon`, który musi dalej ćwiczyć ścieżki bezpieczeństwa.

**2.0 Moduł konwersji i decyzje** (S, programista-rust)
- Wspólny `Value <-> JSON` (sekcja 1.6), przeniesiony z `ui_channel.rs:937-963`.
- Decyzja dla `flow_invoke`: `input_toml`/`result_toml` (`flow.rs:9-76`) stają się `Value`. Konsument TOML (`OperatorContext.input_toml`) albo przechodzi na `Value`, albo Core konwertuje na granicy. Planer zaleca to drugie (mniejszy zasięg), do potwierdzenia przez PM.

**2.1 LLM, web, HTTP** (L)
- `llm.rs` (250-453, 911-1061), `llm_generate_stream_start`, `web_research.rs`, `http.rs` (118-283, 413-537, 712-810).

**2.2 Zdarzenia i dane** (M)
- `events.rs:27-159` (filtr i ładunek), dostarczenie `on_event` (`event_bus.rs`), wyjście `storage.rs` (`storage_list`).
- `sync_acl.rs:236`: ciborium z kluczami tekstowymi zamieniamy na pochodną minicbor (także `sync_share_*`).

**2.3 Narzędzia, zadania, tożsamość** (L)
- `mod.rs:1089-1131` (`tool_register`, schema jako `Value`, w bazie nadal JSON), `background.rs:3-36`.
- `jobs.rs:79` i `addon/background/jobs.rs:159, 475` (`params: Value`).
- `user.rs`, `aliases.rs:121-551`, `oauth.rs:111`, `service.rs:29-53`.

**2.4 Kamera, nagrania, robot, flow, ingest i pola statusów** (L)
- `camera.rs:2743-2999` i `3095-3467`, `event_meta` w `recording`, `robot.rs:59`, flow, `ingest_invoke.rs:101-110`.
- Pola statusów jako `wire_enum!`. Część z nich płynie przez mesh (`mesh/robot_control.rs`, `mesh/ufp2/*`), więc agent sprawdza, czy handshake UFP/2 porównuje `SCHEMA_VERSION`. Jeśli nie, dokłada porównanie w tej samej porcji.

**2.5 Eksporty** (L)
- `on_request`: żądanie `{0: tool, 1: params Value, 2: user_id, 3?: idempotency_key}` (`addon/mod.rs:859-874`), odpowiedź jako `Value`. Core konwertuje odpowiedź na JSON tylko dla konsumentów JSON: wynik narzędzia dla LLM i bloki flow.
- Akcje UI dostają `CborMap` wprost z `Action.params` z dopisanym `__panel_epoch`. Znika podwójna konwersja z `ui_channel.rs:974-989`.
- Wywołanie bloku (`mod.rs:4315-4324`): `FlowEnvelope` jako `Value`.
- `on_event`. Harness testowy `host_functions/ui.rs:4024-4033`.
- SDK Rust: dekod do `ToolRequest { tool, params: CborMap, user_id, idempotency_key }` plus pomocnik `cbor_to_json` dla addonów, które wewnętrznie pracują na `serde_json::Value` (go2, tentavision). To konwersja w pamięci addonu, nie fallback na drucie.
- SDK C#: `AddonRuntime.cs:29-37, 181-211`, czyli `OnRequest(ToolRequest)` i `OnEvent(EventDelivery)`.
- Wszystkie `on_request` w addonach: `template`, `company-lookup`, `contacts`, `deep-research`, `embeddings-chunker`, `eureka`, `go2`, `ibm-mcp`, `malicious-addon`, `mcp-core` (`on_request_raw`), `mcp`, `notes`, `outlook`, `phone`, `rag`, `sdk-showcase`, `sharepoint-rag`, `teams`, `tentavision` oraz `translator/Program.cs:124-131` i `hello-dotnet`.

**2.6 Dokumentacja i E2E kroku 2** (M)
- `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md`, `ADDON_ARCHITECTURE.md`.
- E2E jak w 1.10 oraz specyfikacje addonów korzystających z LLM i HTTP (rag, deep-research).

Weryfikacja każdej porcji kroku 2:
- `B test -p tentaflow-sdk-spec --lib <moduł>`
- `FB test -p tentaflow-core --lib addon::host_functions::<moduł>`
- `dotnet test tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests`
- `B build -p tentaflow-core` (kompiluje addony Rust)

---

## 3. Strona JS: rekomendacja

**Rekomendacja: codec wasm zamienia liczbowy drut na obecne kształty obiektów JS (nazwy `kind` i nazwy enumów jako stringi), a runtime JS się nie zmienia.**

Uzasadnienie:

1. Koszt rzutowania (około 28% pozostałego czasu dekodu) nie bierze się głównie z nazw enumów. Składa się z budowy obiektów i tablic `[klucz, wartość]`, z parsowania stringów typu przy każdym polu (`strip_prefix`, `find` w `lib.rs:1509-1533` i `1440-1448`) oraz z liniowego `fields.iter().find` (`lib.rs:1468-1473`, `1584-1587`). Przejście JS na liczby usunęłoby tylko krok "numer na nazwę", czyli małą część tych 28%.
2. Dziś każda wartość enuma to tstr: walidacja UTF-8 w minicbor plus nowy string JS przy przejściu granicy. Po zmianie dekod czyta 1 bajt, a nazwę bierze z internowanej tablicy `JsValue` (`thread_local`, jedna kopia na wariant). Klon `JsValue` jest tańszy niż tworzenie stringu z UTF-8. Wariant "nazwy w JS" może więc być szybszy niż obecny stan, a nie tylko neutralny.
3. Przyspieszenia, które dokładamy w 1.6:
   - przy starcie (`OnceLock`) kompilujemy `FieldMeta.wire` każdego komponentu, struktury inline i unii do drzewa `WireTy` (Enum(id), Union(id), Inline(id), Component, Array, BindRef, Value) z indeksem po kluczu (tablica `[Option<&WireTy>; N]`);
   - unia rzutowana z `UnionMeta` daje `{kind: nazwa, <pole>: ...}`, czyli dokładnie dzisiejszy kształt dla JS;
   - ponieważ dyskryminator jest pierwszy, rzutowanie unii idzie w jednym przebiegu;
   - stałe nazwy w typowanych `*_to_js` (`"kind"`, `"local"`, `"backend"`) internujemy tak samo.
4. Rozmiar zmiany: JS zostaje bez zmian (299 odczytów `.kind`, porównania nazw w 126 plikach `sdk-runtime`). Testy rendererów budują obiekty JS, nie drut, więc też zostają. Zmieniają się tylko testy z przypiętym drutem: `protocol/ui-envelope-wire.test.js` i nowy test wektorów golden.
5. Spójność ze stanem: wartości stanu są dowolnymi `Value`. Pole związane ze ścieżką stanu (`BindRef::Bound`) czyta tekst zapisany przez addon lub `SetState`. Gdyby JS przeszedł na numery, wartość enuma przychodząca z pola i ta sama wartość przychodząca ze stanu miałyby dwie reprezentacje. Przy nazwach w JS reguła jest prosta: numer obowiązuje tylko na drucie dla typów `Enum<X>`.

Odrzucony wariant "JS na liczbach" przeniósłby wszystkie porównania na stałe generowane dla JS i wymagał przepisania rendererów z ich testami. Zysk to ułamek z tych 28%, a w zamian rozjazd reprezentacji ze stanem.

Na później, poza planem: rzutowanie bezpośrednio z bajtów do JS bez pośredniego `Value`. To osobny pomiar po 1.9.

---

## 4. Oczekiwane oszczędności: komunikat edytora Notatek, 7 350 B

| Składnik | Dziś | Po zmianie | Zysk |
|----------|------|------------|------|
| Klucze tekstowe, 2 175 B (około 330 kluczy po średnio 6,5 B: `"kind"` 5, `"path"` 5, `"action_id"` 10, `"on_failure"` 11) | 2 175 B | około 330 B (1 B na klucz) | około 1 845 B |
| Tekst enumów i dyskryminatorów, około 2 600 z 3 100 B (około 330 wartości po średnio 8 B: `"backend"` 8, `"set_state"` 10, `"compact"` 8, nazwy ikon około 12) | około 2 600 B | około 350-400 B (1 B, ikony 2 B) | około 2 200-2 250 B |
| Pozostała część "nazw", około 500 B: identyfikatory akcji, klucze i18n, ścieżki `__ui` | około 500 B | bez zmian | 0 |
| Reszta komunikatu: treść, liczby, struktura | około 2 075 B | bez zmian | 0 |

**Szacunek: około 3 250 B, zakres 2 900-3 600 B, czyli 51-60% mniej.**

Zakres wynika z niepewnego podziału 3 100 B na enumy i identyfikatory. Dokładny podział mierzy porcja 1.0. Krok 0 nie wpływa na ten komunikat (płynie z Core do przeglądarki w `UiChannelEnvelope`, który już jest bajtami). Wpływa na każdą akcję wysyłaną z przeglądarki, gdzie znika narzut tablicy liczb (około 1-2 B na bajt ładunku).

---

## 5. Ryzyka

| # | Ryzyko | Prawdop. | Wpływ | Mitygacja |
|---|--------|----------|-------|-----------|
| R1 | Węzły mesh na różnych wersjach (typy sdk-spec płyną w UFP/2: `mesh/robot_control.rs`, `mesh/ufp2/*`) | Średnie | Wysoki | `SCHEMA_VERSION` 33 na 34 (`envelope.rs:307`) w 1.7. W 2.4 sprawdzenie, że UFP/2 porównuje wersję przy handshake. Wdrożenie wszystkich węzłów razem, zgodnie z decyzją właściciela |
| R2 | Addony C# (`translator`, `hello-dotnet`) nie budują się na tym Macu (`build.rs:198-203` pomija je bez NativeAOT-LLVM), a lokalna binarka ich nie zawiera | Pewne | Średni | Weryfikacja przez `dotnet test` SDK i wspólne golden. Kompilacja wasm i smoke na runnerze z NativeAOT-LLVM (`build-windows.yml` lub Linux). Raport z porcji 1.8 i 2.5 oznacza je jako niezweryfikowane lokalnie |
| R3 | Wektory golden edytowane ręcznie albo uzgodnione "pod wynik" | Niskie | Wysoki | Linie wyłącznie z `TENTAFLOW_PRINT_DOTNET_GOLDEN=1`. C# i przeglądarka czytają ten sam `vectors.txt`. Code review sprawdza, że diff `vectors.txt` pochodzi z wydruku |
| R4 | Instancje przypięte do starszej wersji pakietu (`bundled.rs:202-218`) uruchamiają stary wasm ze starym formatem. Po przebudowie hash pakietu się zmienia | Wysokie | Wysoki | Podbicie `version` wszystkich addonów wbudowanych (1.8, 2.5). W procedurze wdrożenia aktualizacja i zatwierdzenie instancji. E2E 1.10 i 2.6 zaczyna od czystej instalacji i sprawdza też ścieżkę aktualizacji jednej instancji |
| R5 | Addony spoza repozytorium (zbudowane starym SDK) psują się dopiero w czasie działania, bo nie ma bramki ABI | Średnie | Średni | Decyzja właściciela: proponuję bramkę fail-fast, czyli wymagany eksport `tentaflow_wire_rev() -> i32` sprawdzany przy włączaniu z czytelnym komunikatem. To odmowa, nie tryb zgodności |
| R6 | Ręczne unie nie zgadzają się z metadanymi | Niskie | Średni | Stałe kluczy i dyskryminatorów wyłącznie z `wire_union_meta!`, plus `wire-numbers.lock` i golden |
| R7 | Rozmiar codec wasm (`check-wasm-size.sh`: 1 536 KB surowe, 420 KB gzip) | Niskie | Niski | Plany rzutowania budowane z istniejących `META`, bez nowych typowanych `Deserialize`. Pomiar w 1.6 |
| R8 | Pamięć przy buildach (16 GB) | Średnie | Niski | `-j 4`, `TENTAFLOW_FAST_BUILD=1` dla testów lib, pełny build tylko w 1.6, 1.8, 1.10 i krokach 2.x, nigdy dwa naraz |
| R9 | Gałąź przejściowa: dotnet golden jest czerwony między 1.1 a 1.5 | Pewne | Niski | Kolejność porcji i jeden PR lub commit końcowy dla kroku 1. Nie wdrażamy stanu pośredniego |

### Formaty utrwalone: przegląd i wnioski

| Miejsce | Co przechowuje | Wniosek |
|---------|----------------|---------|
| Sync Ledger (Fjall, `sync/*`) | Operacje `tentaflow-protocol` (serde i ciborium, tagi po nazwie wariantu). `grep tentaflow_sdk_spec` w `tentaflow-core/src/sync` daje 0 trafień | Kodowań UI ani host fn tu nie ma. Migracja niepotrzebna |
| Przechwycenie SQL addonów (`addon/storage_sql_exec.rs:1427-1482`, hash z `params_json`) | Parametry ABI `sql_*`, które już są CBOR (`protocol/sql.rs`), w ledgerze jako JSON | Poza zakresem i bez zmian. Nie ruszać, bo hash jest częścią replikacji |
| `camera_cv_pipelines.pipeline_json` (replikowane, `core_registry.rs:718`), `cameras.zones_json`, `addon_tools.*_json`, `scheduled_jobs.payload_json` | JSON w kolumnach SQLite | Kolumny bez zmian, konwersja na granicy ABI (moduł z 2.0). Migracja niepotrzebna |
| `__ui` w `localStorage` (`www/js/sdk-runtime/state-store.js:395-417`) | JSON dowolnych wartości stanu, klucz to ścieżka z kropkami. Przy wznowieniu trafia do `parse_ui_state` (`tentaflow-protocol-wasm/src/lib.rs:674-692`), które samo buduje `PathSegment::Key` | Przechowuje wartości stanu, nie kodowania protokołu. Przy rekomendacji z sekcji 3 kształty w pamięci się nie zmieniają. Migracja niepotrzebna. Dowód w teście: wznowienie panelu Notatek po przeładowaniu w `notes-workspace` (1.10) |
| KV i SQLite addonów (`addon_storage`, replikowane `sync/runtime.rs:4209-4275`) | Bajty addonu | `grep minicbor::to_vec` w addonach znajduje tylko parametry SQL (`contacts/src/lib.rs:1600`, `go2/src/db.rs:81, 350-356`) i test rozmiaru (`notes/src/feed.rs:1543`). Żaden addon wbudowany nie utrwala `Handler`, `Component` ani enumów UI. `translator` trzyma w Storage własne wiersze JSON (`Program.cs:539-624`), co jest jego formatem. Migracja niepotrzebna |
| Subskrypcje zdarzeń (`events.rs:101`, `event_filter_json`) | Filtr, którego host i tak nie używa (`events.rs:47` `_filter`) | Kolumna bez zmian. Konwersja na granicy, jeśli filtr zacznie działać |

---

## 6. Plan testów zgodny z regułą 10 `CLAUDE.md`

Zostają wyłącznie testy kontraktu binarnego, odrzucenia wejścia i regresji. Testy pomocnicze z porcji 1.0 i 1.9 usuwamy przed zamknięciem.

1. **Wspólne wektory golden** (Rust, C#, przeglądarka):
   - `tentaflow-sdk-spec/tests/dotnet_golden.rs` produkuje i sprawdza kanoniczność (`validate_canonical`);
   - `GoldenWireTests.cs` i `N3FeatureTests.cs` budują te same bajty z SDK C#;
   - nowy `tentaflow-core/www/js/protocol/ui-golden-vectors.test.js` czyta ten sam `vectors.txt` (ścieżka względna jak w `renderer-field-keys-parity.test.js:15`), dekoduje przez wasm (`decodeUiPayload`, `decodeComponentCbor`) i sprawdza rzutowanie nazw: `kind` handlera i akcji lokalnej, nazwę enuma w polu, `kind` unii inline.
   - Nowe linie: po jednej na brakującą rodzinę (1.3).
2. **Kontrakt numerów**: test `wire-numbers.lock` (append-only, sekcja 1.3).
3. **Odrzucenie starej postaci tekstowej**, po jednym reprezentatywnym przypadku na stronę:
   - spec Rust: stara linia `handler_include_state` (hex sprzed zmiany wklejony jako stała testu) daje `Err` przy dekodzie `Handler`;
   - Core: `handle_ui_frame` z `PanelOpen`, którego `ui_state` ma `PathSegment` w starej postaci, kończy się `bad_request` bez wejścia do lane;
   - C#: dekod `PanelOpenContext` ze starym `PathSegment` rzuca wyjątek.
4. **Reguły dekodera unii**: jeden test w `wire_union.rs` z czterema asercjami odrzucenia: dyskryminator niepierwszy, duplikat klucza, nieznany klucz, jawny `null`. To walidacja wejścia.
5. **Krok 0**: rozszerzony test bajtów `UiChannelCbor` (`message_body.rs:9175`) oraz test codec (`encode.rs:510`).
6. **Krok 2**: na rodzinę funkcji jeden test hosta z dekodem typowanego wejścia i odrzuceniem wejścia JSON (bezpieczeństwo ABI). Istniejące testy `llm.rs:1368-1427` i `jobs.rs:1128-1297` przepisujemy na CBOR, nie mnożymy wariantów.
7. **E2E** (1.10, 2.6):
   - `notes-workspace` (otwieranie, karty, wznowienie `__ui` po przeładowaniu, paleta, budżety N3a);
   - `notes-folders-trash`, `notes-wikilinks-fts`;
   - `sdk-showcase-panel` i `sdk-showcase-components` (każdy komponent katalogu renderuje się z próbek opartych na `META`);
   - `addon-ordering`, `addon-local-ui`, `addon-collections`, `addon-action-budget` (ramki `UiChannelCbor` jako bajty).
   - Bez wydłużania timeoutów i bez retry.

## Kryteria akceptacji

- [ ] Brak `e.str("kind")` i tekstowych dyskryminatorów w `tentaflow-sdk-spec/src/protocol/**` (poza wyjątkami z 1.1)
- [ ] Wszystkie 157 enumów kodowane jako uint z `META`, `wire-numbers.lock` zacommitowany
- [ ] `vectors.txt` zregenerowany, zielony w Rust, C# i JS
- [x] Rozmiar komunikatu edytora Notatek zmierzony, w zakresie 2 900-3 600 B (3 437 B)
- [x] Dekod wasm z rzutowaniem nie wolniejszy niż w 1.0, wynik w `docs/robocze/cbor-int/pomiary.md` (około 344 µs wobec 540 µs)
- [x] `check-wasm-size.sh` w budżecie (1 299 KB / 358 KB gzip)
- [ ] Brak JSON w ABI host functions z listy kroku 2 i w eksportach `on_request`, `on_event` i bloków
- [ ] E2E z sekcji 6 zielone, budżety N3a nie gorsze
- [ ] Addony C# skompilowane na runnerze z NativeAOT-LLVM (do tego czasu oznaczone jako niezweryfikowane lokalnie)
- [ ] Code review (OWASP: walidacja wejścia ABI, brak nowych ścieżek wycieku treści do logów)

---

Do potwierdzenia przez PM przed delegowaniem:
- (a) bramka `tentaflow_wire_rev` z R5;
- (b) konwersja TOML na granicy dla `flow_invoke` z 2.0;
- (c) czy pozostałe pola `Vec<u8>` bez `serde_bytes` z kroku 0 dostają osobne zadanie.
---

## Decyzje właściciela (2026-12-11)

- Zakres: kroki 0, 1 i 2 teraz; krok 3 (`MessageBody` dashboardu) później, osobnym planem.
- N3a zamykamy przed startem kroku 1.
- (a) Bramka `tentaflow_wire_rev`: TAK. Addon z inną rewizją ABI jest odrzucany przy włączaniu z czytelnym komunikatem (odmowa, nie tryb zgodności).
- (b) `flow_invoke_v1`: konwersja TOML na granicy w Core; ABI addonu jest czystym CBOR (`Value`).
- (c) Krok 0 obejmuje wszystkie pola `Vec<u8>` bez `serde_bytes` w `tentaflow-protocol`, nie tylko `UiChannelCbor`.
