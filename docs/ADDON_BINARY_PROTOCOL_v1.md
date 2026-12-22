# Addon Binary Protocol v1 - Design Document

> Status: **v1.0 - zaakceptowany przez codex review (7 rund)** (2026-05-21)
> Owner: addon platform team
> Wire format: **CBOR - Core Deterministic Encoding** (RFC 8949 §4.2.1 + §4.2.2)
> Replaces: `ui_render_binary` ABI (deprecated, no backward compat)
> Companion: `ADDON_UI_COMPONENT_CATALOG_v1.md` (lista i schemy komponentów; pisany równolegle)

## ⚠ Implementation Directives - MUST be followed

**Te wytyczne obowiązują WSZYSTKICH (ludzi i agentów AI) implementujących ten protokół. Brak wyjątków.**

1. **Production-ready, not MVP.** To jest **docelowe produkcyjne** rozwiązanie. Każda linia kodu musi być gotowa do uruchomienia w produkcji od pierwszego commita. Brak skrótów, brak "naprawimy później", brak placeholder logic.

2. **Zero stubów.** Forbidden: `todo!()`, `unimplemented!()`, `// TODO: implement`, empty function bodies returning defaults, mock responses, `panic!("not yet implemented")`, fake values, scaffolded `Ok(())` bez logiki, "we'll wire this up later" struct stubs. Jeśli brakuje zależności - powiedz o tym i przerwij, nie udawaj implementacji.

3. **Zero backward compatibility.** Stare SDK (`tentaflow-ui-schema`, `tentaflow-addon-sdk` w obecnej formie, `ui_render_binary` ABI, obecny `addon-app.js` rendering) zostają **usunięte** podczas implementacji. Brak aliasów, brak deprecated wrappers, brak `if old { old_path } else { new_path }`, brak feature flag dla starego zachowania. Czysta nowa implementacja, koniec.

4. **Usuwaj stary kod jako idziesz.** Każdy commit przepisujący moduł na nową architekturę MUSI usunąć stary kod tego modułu w tym samym commicie. Brak martwych funkcji, zakomentowanego kodu, "in case we need it" wariantów. Stary TentaVision/Eureka/Contacts/Company Lookup do przepisania w miejscu (nie obok).

5. **Single source of truth.** Wszystkie typy/enumy/schemas pochodzą z `tentaflow-sdk-spec`. Brak ręcznie utrzymywanych odpowiedników w innych miejscach kodu. Brak duplikatów. SDK dla innych języków (C#, Python) są **wyłącznie** generowane przez `tentaflow-sdk-gen`.

6. **Brak parallel-stack scaffolding.** Nie ma "starej ścieżki" i "nowej ścieżki" istniejących obok siebie nawet tymczasowo. Każda zmiana przepisuje w miejscu. Code review odrzuca PRs które wprowadzają duplikację.

7. **Jeśli nie pasuje do tych dokumentów - fix dokument przed implementacją.** Nie improvizuj odstępstw "bo tak wygodniej". Każda zmiana w protokole/katalogu wymaga update tych docs + ewentualnie regeneracji manifestu.

Jeśli którakolwiek z tych dyrektyw jest naruszona w PR - PR jest odrzucany. To są twarde reguły, nie sugestie.

---

## 0. Cel dokumentu

Specyfikacja binary protokołu komunikacji **addon (WASM/WASI) ↔ TentaFlow core ↔ frontend (browser/mobile)**, zaprojektowanego dla:

- **Granular UI updates** (slot fragments + reactive state patches, zero pełnych re-renderów)
- **Slot-level sandboxing** (addon pisze tylko do swoich slotów + state namespace)
- **Multi-language SDK** (Rust/C#/Python/…) - wszystkie produkują **bit-identical** wire encoding (CBOR canonical)
- **Multi-platform hosting** (WASM/WASI dla wszystkich języków, działa na Linux/macOS/Windows/iOS/Android)
- **Production-ready** od dnia 1 (no MVP shortcuts, no backward compat)

Protokół jest binarny, używa **CBOR (RFC 8949)** z **deterministic encoding** (§4.2.1) jako wire format. Frontend mówi po nim do core przez WebTransport/WebSocket, addon przez WASM ABI (host functions + callbacks), mesh peers przez QUIC.

## 1. Zasady projektowe

1. **Single source of truth dla typów:** Rust crate `tentaflow-sdk-spec`. Inne języki dostają codegen.
2. **CBOR deterministic everywhere** - nie JSON, nie msgpack, nie protobuf.
3. **Stable identity:** każdy komponent w UI ma `id` deterministyczny w obrębie panelu, frontend trzyma DOM keyed by `id`.
4. **Slot-as-first-class:** addon NIGDY nie wysyła "całego tree", tylko fragmenty do nazwanych slotów + state patches.
5. **State patches before component patches:** dane są oddzielone od struktury UI. Zmiana wartości komórki = state patch, nie nowy fragment.
6. **Local-first interakcje:** modale, drafty inputów, conditional rendering robi frontend bez round-tripu.
7. **Owner-based sandboxing:** każda struktura wisząca w runtime ma `owner_addon_id`, weryfikowany po stronie hosta autorytatywnie + frontend defense-in-depth.
8. **Channel separation:** różne klasy komunikacji (UI, host functions, streams, mesh, control) mają osobne tag spaces i polityki.
9. **Trust boundaries explicit:** trzy granice - Frontend↔Core, Core↔Addon, Core↔Core (mesh). Każda ma osobne validation/audit.
10. **Strict limits:** wszystkie kolekcje, stringi, drzewa mają maksymalne rozmiary. Brak runtime DoS przez gigantyczne payloady.
11. **Hard versioning:** klient i serwer muszą zgadzać się co do `protocol_version`. Brak forward/backward compatibility w v1.

## 2. CBOR encoding profile

### 2.1 Obowiązkowy profil - RFC 8949 Core Deterministic Encoding

Wszystkie wiadomości MUSZĄ być encoded zgodnie z **RFC 8949 §4.2.1 (Core Deterministic Encoding Requirements)** plus **§4.2.2 (preferred serialization for floating-point)**:

- **Integer encoding (§4.2.1):** najmniejsza możliwa reprezentacja (preferred serialization). Wartości `0..=23` → embed w initial byte (1 bajt), `24..=255` → 1+1 bajt, `256..=65535` → 1+2 bajty, itd.
- **Float encoding (§4.2.2 - shortest-form preferred):** float MUSI być encoded w najmniejszej szerokości która zachowuje wartość bez utraty precyzji. Wartość reprezentowalna bez utraty jako half-precision (16-bit) → `0xf9 XXXX`. W przeciwnym razie próbujemy single (32-bit) → `0xfa XXXXXXXX`. W ostateczności double (64-bit) → `0xfb XXXXXXXXXXXXXXXX`. **`+inf`, `-inf` i `NaN` MUSZĄ być encoded jako half-precision** (`0xf9 7c00`, `0xf9 fc00`, `0xf9 7e00` - canonical NaN bit pattern z RFC 8949 §4.2.2).
- **Map key ordering (§4.2.1 bytewise lexicographic):** klucze map sortowane rosnąco po bajtach **ich własnego CBOR encoding** (nie po raw bytes klucza). Tj. integer klucz `5` encodowany jako `0x05` posortuje się przed text string `"a"` encodowanym jako `0x61 0x61`, bo `0x05 < 0x61`.
  - Mapa ma albo wyłącznie klucze uint (struktury, unie, `HandlerMap`), albo wyłącznie klucze tstr (mapy wolne z §4). **Map mieszanych nie ma.**
  - Dla kluczy uint w preferred serialization porządek bajtowy równa się liczbowemu (`0x00-0x17 < 0x18 xx < 0x19 xxxx`), więc encoder sortuje po numerze. Dyskryminator unii (klucz 0) zawsze stoi pierwszy.
  - Klucze tstr sortowane bajtowo jak wyżej.
- **No indefinite-length items:** wyłącznie definite-length arrays, maps, byte strings, text strings. Encoder NIE może użyć `0x9f`, `0xbf`, `0x5f`, `0x7f`.
- **No duplicate map keys.**
- **Semantic tags:** dozwolone tylko wymienione explicit w §2.3. Wszystkie inne tagi → reject.
- **No Unicode normalization. Byte-exact text:** SDK NIE wykonuje żadnej formy normalizacji (no NFC, no NFD, no case folding) na żadnym `tstr`. Strings są przekazywane byte-exact od addona do hosta. Konsekwencja: jeśli addon napisze `"café"` w jednym SDK jako NFC (4 codepoints) a w innym SDK jako NFD (5 codepoints), to są **dwie różne wartości** - addon-author odpowiada za consistency. Contract tests używają explicit fixed byte sequences.
- **Byte strings vs text strings:** binary data (hashes, signatures, UUID, NodeId) → `bstr`. Tekst readable (ids, paths components, messages, action_id) → `tstr`. SDK MUSI walidować że text strings są valid UTF-8 (reject invalid sequences).

### 2.2 Walidacja determinizmu

Każde SDK MUSI implementować encoder zgodny z §2.1 + standalone validator (no-op pass detection). Contract test suite zawiera ~80 reprezentatywnych payloadów (handshake, panel shells, state patches, batches, commands, edge cases dla floats/ints/strings). Test: każdy SDK encode'uje, wynikowe bajty MUSZĄ być bit-identical między językami (verified SHA-256 hash equality).

Walidacja po stronie hosta (decode):
- Reject indefinite-length item → `Error{ProtocolViolation, IndefiniteLengthForbidden}`
- Reject niesortowane klucze → `NonCanonicalKeyOrder`
- Reject integer nie w preferred serialization → `NonCanonicalIntegerWidth`
- Reject float nie w shortest-form → `NonCanonicalFloatWidth`
- Reject duplicate keys → `DuplicateMapKey`
- Reject invalid UTF-8 w `tstr` → `InvalidTextString`
- Reject unknown semantic tag → `UnknownSemanticTag`

### 2.3 Allowed semantic tags

**Brak semantic tagów dozwolonych w v1.** Wszystkie semantic tagi (0, 1, decimal, bigint, base64, …) są **rejected**. UUID/NodeId/binary IDs są raw `bstr` o ustalonej długości. Timestampy są raw `i64` ms (epoch). Decimals nie istnieją - używamy integer (np. kwoty w groszach jako i64).

Powód: semantic tagi w hot path zwiększają cost decode + komplikują canonical equality (różne reprezentacje tej samej wartości). Eliminacja tagów = jeden encoding per wartość.

### 2.4 Wire size profile (orientacyjne)

| Field type | Bytes (typowo) |
|------------|----------------|
| `u8` flag  | 1-2            |
| `u16` tag  | 2-3            |
| `u32` id   | 1-5 (zmienne)  |
| `u64` timestamp ms | 5-9    |
| Short string (≤23 chars) | 1 + N |
| String 24-255 chars | 2 + N  |
| Empty array | 1 byte         |
| Map with 5 keys | ~ keys × (key_bytes + value_bytes) + 1 |

Typowy Action message: 200-500 B. Typowy PanelShell: 3-10 KB. State patch (10 ops): 500-2000 B.

## 3. Channel architecture

Protokół jest podzielony na **5 kanałów logicznych**. Każdy kanał ma własny tag space, własne reguły walidacji, własne polityki rate limit/audit.

| Channel | Code | Direction(s) | Purpose |
|---------|------|--------------|---------|
| `ui`       | 0x01 | Frontend↔Core, Core→Addon, Addon→Core | UI rendering, slots, state, actions, commands |
| `host_fn`  | 0x02 | Addon→Core | Addon woła host services (SQL, LLM, HTTP, vision, ...) |
| `stream`   | 0x03 | Bidirectional | Long-lived streamy (LLM tokens, file upload, video frames) |
| `mesh`     | 0x04 | Core↔Core | Inter-node mesh komunikacja (trust sync, frame proxy, etc.) |
| `control`  | 0x05 | Frontend↔Core | Handshake, lifecycle, auth, capabilities, heartbeat |

Kanały są **enforced**: tag z innego kanału w niewłaściwym envelope = `ProtocolViolation`. Każdy connection negotiates jakie kanały są otwarte podczas handshake (sekcja 5).

**Scope tego dokumentu:** kanały `ui` (§6), `stream` (§7), `control` (§5). Trust boundary: Frontend↔Core, oraz Core↔Addon dla UI dispatch.

**Out of scope tego dokumentu** (są w osobnych specyfikacjach, NIE blokują implementacji UI):
- Kanał `host_fn` (addon woła `sql.query`, `llm.chat`, `http.request`, `vision.frame_get`, …) - osobny dokument `ADDON_HOST_FUNCTIONS_v1.md`.
- Kanał `mesh` (inter-node komunikacja TentaFlow peers) - już istniejące `MESH_MSG_*` protocols, do redokumentowania pod CBOR profile w `MESH_PROTOCOL_v1.md`.

UI channel jest stand-alone - implementacja może iść do produkcji bez finalizacji host_fn/mesh specs. Reservacje tag space dla nich w envelope.channel zapobiegają kolizjom.

## 4. Envelope

Każda wiadomość ma envelope. Reprezentacja CBOR: **map z integer keys** (zwarte, deterministyczne).

**Konwencja struktur:** wszystkie struktury CBOR w tym dokumencie (Envelope, Capability, ProtocolHello, ProtocolWelcome, SessionEnd, …) są encodowane jako CBOR maps z **integer keys** (nie tstr). Mapowanie nazwa-pola → integer key jest **źródłowo zdefiniowane w `tentaflow-sdk-spec`** (Rust crate) i automatycznie propagowane do generated SDK przez `tentaflow-sdk-gen`. Doc używa nazw pól dla czytelności; concrete integer assignments są w `src/protocol/*.rs`. Wyjątek: free-form `map<tstr, Value>` (np. `Capability.params`, `Event.payload`) - używa tstr keys, sortowanych bytewise canonical (§2.1).

**Konwencja opcjonalnych pól:** napis "or null" / "or absent" w schematach pól (`foo: Tstr or null`, `bar: BindRef or null` itd.) oznacza **opcjonalne pole encodowane jako klucz nieobecny w CBOR mapie gdy wartość = None**. **CBOR `null` (major type 7, simple value 22, `0xf6`) NIE jest emitowany** dla optional-absent. Decoder odrzuca explicit `null` w polach mapy. Powód: canonical encoding minimal-size (§2.1 - preferred serialization) + brak dwóch reprezentacji "brak wartości". Wybór binarny: jest klucz / nie ma klucza. Ta sama reguła obowiązuje katalog komponentów (`ADDON_UI_COMPONENT_CATALOG_v1.md`).

**Konwencja enumów:** enum jednostkowy (np. `ActionLane`, `Tone`, `IconName`, `EventKind`) jest na drucie **uint** o stałym numerze, nie tekstem. Definicja: makro `wire_enum!` (`tentaflow-sdk-spec/src/protocol/macros.rs`), np. `Serial = 0 => "serial"`. Nazwa służy logom, rzutowaniu w przeglądarce i generowanym SDK; na drucie jest tylko numer. Dekoder odrzuca nieznany numer i postać tekstową.

**Konwencja unii (discriminated union):** każda unia jest mapą z kluczami uint:

```
{ 0: dyskryminator (uint), 1: pole 1 wariantu, 2: pole 2, ... }
```

- Klucz 0 to dyskryminator wariantu. Klucze pól liczone osobno dla każdego wariantu, od 1.
- Wariant krotkowy trzyma ładunek pod kluczem 1 (np. `BindRef::Literal(Value)` = `{0: 0, 1: value}`).
- Wariant jednostkowy to `{0: d}`, czyli `a1 00 d`.
- Pole opcjonalne nieobecne = brak klucza. Jawny `null` jest odrzucany. Wyjątek: pole typu `Value` (wartość stanu), gdzie `null` jest wartością, nie brakiem pola.
- Dekoder wymaga klucza 0 jako pierwszego i ściśle rosnących kluczy (wyklucza duplikaty i zły porządek), odrzuca nieznany klucz i nieznany dyskryminator.
- Implementacja: `tentaflow-sdk-spec/src/protocol/wire_union.rs` (`UnionWriter`, `UnionReader`) oraz makro `wire_union_meta!`, które obok typu deklaruje dyskryminatory i klucze pól oraz emituje `META`.

Zapis `{ kind: "x", pole: ... }` w schematach tego dokumentu i katalogu jest **logiczny**: `kind` to nazwa wariantu (dyskryminator pod kluczem 0), a nazwy pól to klucze 1..n. Przykład `Handler::Local(LocalAction::Toggle { path })`: `a2 00 00 01 a2 00 05 01 <path>`.

Typy o szczególnym kształcie:
- `PathSegment` jest goły: klucz mapy stanu to `tstr`, indeks tablicy to `uint`. `StatePath` to tablica takich segmentów.
- `HandlerMap` (`map<EventKind, Handler>`) ma klucze uint z numerów `EventKind`.

**Wyjątki tekstowe** (tylko tu klucze lub wartości pozostają tekstem):
- mapy wolne `map<tstr, Value>`: `CborMap` (np. `Action.params`, `Capability.params`), tablice i18n (`TextTable`), mapy identyfikatorów pól formularza (`FormFieldMap`);
- wartości stanu (`Value`) oraz literały `BindRef::Literal`;
- pola o otwartej dziedzinie (identyfikatory, `action_id`, komunikaty, `reason` dla człowieka).

**Plik numerów:** `tentaflow-sdk-spec/wire-numbers.lock` przypina każdy numer: `Typ.Wariant = n` (warianty `wire_enum!` i dyskryminatory unii) oraz `Typ.Wariant.pole = klucz` (pola unii). Plik jest **append-only**: nowy wariant lub pole dostaje następny wolny numer i nową linię, usunięty zostaje z dopiskiem ` reserved`, numerów nigdy nie zmieniamy ani nie używamy ponownie. Pilnuje tego test `wire_numbers_are_append_only`; linie do dopisania drukuje `TENTAFLOW_PRINT_WIRE_NUMBERS=1`.

**Wektory golden:** `tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt` sprawdzają Rust (`tentaflow-sdk-spec/tests/dotnet_golden.rs`), C# i przeglądarka (`www/js/protocol/ui-golden-vectors.test.js`). Plik regeneruje się wyłącznie przez `TENTAFLOW_PRINT_DOTNET_GOLDEN=1`, nigdy ręcznie.

**Rzutowanie w przeglądarce:** codec wasm (`tentaflow-protocol-wasm/src/ui_plan.rs`) zamienia numery z powrotem na nazwy (`kind` unii, nazwy enumów jako stringi), więc runtime JS widzi te same obiekty co przy zapisie tekstowym. Numer obowiązuje tylko na drucie.

**Bramka ABI**. Każdy moduł addonu zawiera jedną sekcję własną `tentaflow.wire_rev`. Jej cztery bajty kodują `ADDON_WIRE_REV` jako u32 LE (obecnie 3). Regułę podbicia określa `tentaflow-sdk-spec/src/lib.rs`. Rewizja rośnie o 1 przy zmianie kodowania istniejącego elementu w dowolnym kierunku oraz przy dopisaniu klucza, wariantu lub dyskryminatora do czegokolwiek, co Core wysyła, a addon dekoduje (`ActionStatus`, `ResumeStatus`, odpowiedzi funkcji hosta): stary addon odrzuciłby nieznaną wartość. Bez podbicia zostaje tylko dopisanie w kierunku addon → Core, którego stary addon nigdy nie wyśle, oraz nowa funkcja hosta.
- Core sprawdza sekcję przed utworzeniem instancji przy włączaniu (przed zapisem flagi), przy każdym starcie instancji (restart serwera, start usługi, otwarcie panelu włączonej instancji) oraz przed rejestracją narzędzi i bloków przy starcie węzła i przy synchronizacji instancji.
- Brak sekcji, duplikat, wadliwa długość lub inna wartość powodują `AddonWireRevRefused`. Dashboard pokazuje `addon_wire_rev.missing` lub `addon_wire_rev.mismatch`. Włączenie wymaga też udanego linkowania i rozruchu.
- Węzeł, który przy rejestracji odmówił instancji, zapisuje status `wire_rev_refused` w rejestrze `__node_status/<węzeł>` tej instancji; karta addonu pokazuje go jako plakietkę węzłów. Udana rejestracja usuwa ten wpis.
- `tentaflow-core/build.rs` stempluje moduły po linkowaniu i sprawdza wynik. Dla SDK C# sprawdza również zgodność wygenerowanego `AddonWire.Rev`.

**Funkcje hosta i eksporty addonu** mają ten sam profil co kanał UI: wejścia i wyjścia to CBOR z kluczami liczbowymi i enumami `wire_enum!` (typy w `tentaflow-sdk-spec/src/protocol/`), bez trybu JSON ani TOML. Treść dowolna (parametry narzędzi i akcji, ładunki zdarzeń, schematy, wejście i wynik flow) to `Value` / `CborMap`. Core zamienia ją na JSON tylko na własnej granicy (kolumny JSON, bus zdarzeń, LLM) przez `protocol/value_json.rs`, a na TOML runtime'u flow w `host_functions/flow.rs`; wartość, której cel nie zmieści, jest odrzucana, nie zmieniana.
- `on_request(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32` dostaje `ToolRequest {0: tool, 1: params (CborMap), 2: user_id, 3?: idempotency_key}` i odpowiada jedną wartością CBOR; kod 3 z wymaganą długością w `out_len_ptr` = za mały bufor, Core ponawia. Akcja panelu (`tool = ui.<panel>.<akcja>`) dostaje `Action.params` bez kluczy `__` (poza `__ui`) i z `__panel_epoch` dopisanym przez Core; blok flow (`block.<typ>`) dostaje pola `FlowEnvelope`.
- `on_event(in_ptr, in_len) -> i32` dostaje `EventDelivery {0: event_type, 1: payload, 2?: source_addon, 3?: source_user, 4: timestamp_ms}`.
- Szczegóły poszczególnych funkcji: `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md`.

```
Envelope (CBOR map):
  0: protocol_version (u16, MUST = 1)
  1: channel          (u8, see §3 table)
  2: msg_id           (u64, monotonic per connection)
  3: correlation_id   (u64 or null, jeśli response/event do msg_id)
  4: ts_ms            (i64, unix epoch ms - server clock truth)
  5: session_id       (bstr 16 - UUID v4, stabilny przez całe życie sesji włącznie z resume)
  6: trace_id         (bstr 16 or null, dla distributed tracing)
  7: deadline_ms      (u32 or null, soft TTL od ts_ms do unieważnienia)
  8: priority         (u8: 0=bulk, 1=normal, 2=interactive, 3=control. Default 1.)
  9: flags            (u32 bitset, see §4.1)
  10: payload         (array [tag: u16, body: any])
  11: basis_seq       (u64 or null, stempel świeżości: numer intencji klienta, na której opiera się komunikat; §4.3)
```

Wszystkie pola wymagane chyba że "or null". Klucz 11 doszedł później: koperta bez `basis_seq` koduje się bajt w bajt jak przed jego wprowadzeniem.

### 4.1 Flags bitset

| Bit  | Name                       | Meaning |
|------|----------------------------|---------|
| 0    | `FLAG_RELIABLE`            | Wymaga reliable delivery (sesja nie może zgubić). Default ON dla `ui` + `control`. |
| 1    | `FLAG_IDEMPOTENT`          | Bezpieczne retry. Frontend może powtórzyć przy timeout. |
| 2    | `FLAG_REJECT_ON_OVERLOAD`  | Jeśli queue overflowed → reject ten message zamiast drop najstarszego. |
| 3    | `FLAG_AUDIT_REQUIRED`      | Sensitive operation, audit log obowiązkowy. Set przez host, nie addon. |
| 4-31 | reserved                   | MUST be zero. |

Batch nie używa flag - `Batch` payload (tag 0x0160) ma jeden envelope dla wszystkich members; per-member granice idą przez `members[].tag` array, nie przez flags.

### 4.2 ID monotonicity i namespacing

- `msg_id`: unique per (connection, direction). Frontend ma własną sekwencję wysyłanych msg_id, core ma swoją. Brak global ordering.
- `session_id`: stabilny przez resume. Pierwsza wiadomość po reconnect ma ten sam `session_id`.
- `correlation_id`: zawsze referuje `msg_id` z **przeciwnego** kierunku.
- Klient nie generuje msg_id przypisywanych do core'a (i odwrotnie).

### 4.3 Kanał UI w dashboardzie: kolejka, intencja i `basis_seq`

Stan implementacji (Notatki N1). Dashboard przenosi kanał UI w ramkach binarnego WebSocketu (`MessageBody`), bez handshake z §5.1:

- **Przeglądarka → Core**: `MessageBody::UiChannelCbor` niesie sam `UiPayload` (`PanelOpen`, `PanelClose`, `PanelReady`, `Action`, `ServerCall`, `CancelRead`) bez koperty. **Intencją** żądania jest `correlation_id` ramki transportu. To jeden licznik strony, monotoniczny przez całe jej życie, także po ponownym połączeniu. Inny tag od przeglądarki jest błędem protokołu.
- **Core → przeglądarka**: każdy komunikat UI to `MessageBody::UiChannelEnvelope` z pełną kopertą `Envelope<UiPayload>` (wariant przesyłany jako bajty, bez podbicia `SCHEMA_VERSION`). Wszystkie komunikaty jednego połączenia idą jedną uporządkowaną kolejką (`UiOutbox`). `msg_id` jest nadawany przy wyjściu z kolejki, więc numeracja jest ciągła od 1 na każde połączenie. Komunikat odrzucony przy przepełnieniu nie zostawia luki.
- **`correlation_id`** = intencja żądania, na które komunikat odpowiada (akcja, `PanelOpen`). Komunikaty pracy w tle go nie mają.
- **`basis_seq`** nadaje wyłącznie host, nigdy addon:

| Źródło wywołania addonu | `correlation_id` | `basis_seq` | Adresaci |
|---|---|---|---|
| `Action`, `ServerCall`, `PanelOpen` (także `ActionAck` / `ServerReply` / `PanelError` hosta) | intencja żądania | ta sama intencja | tylko połączenie ze stempla wywołania |
| Strumień związany przez akcję (`ui_stream_bind_llm_v1`) | brak | intencja akcji wiążącej | połączenie wiązania |
| Akcja `on_complete` strumienia | brak | max(intencja wiązania, ostatnia intencja zakończona przez połączenie w chwili startu akcji) | połączenie wiązania |
| Tick usługi, zdarzenie, inna praca w tle | brak | per połączenie: ostatnia intencja zakończona **przed startem** wywołania (`None`, gdy żadna) | połączenia użytkownika tożsamości instancji, które mają panel otwarty |
| `PanelReset` po przepełnieniu kolejki | brak | brak | połączenie, którego kolejka się przepełniła |

Intencja jest „zakończona”, gdy host wstawił do kolejki jej `ActionAck`, `ServerReply` albo `PanelError`, albo gdy panel z `PanelOpen` dostał powłokę. Intencja, która zakończyła się w trakcie pracy w tle, nie jest jej podstawą, bo wywołanie mogło przeczytać dane przed zapisem tej akcji. Core pamięta 64 ostatnie zakończenia na połączenie. Komunikat pracy w tle starszy niż ta historia nie trafia do danego połączenia.

Komunikat UI nigdy nie jest rozgłaszany. Wywołanie bez użytkownika albo bez adresata nie dostarcza nic. Tożsamość pracy w tle jest stała dla instancji: to użytkownik, dla którego addon uruchomiono, albo system przy starcie z bootu. Nie jest to ostatni wołający, którego obsłużył współdzielony worker.

## 5. Control channel (handshake, lifecycle)

Tag space: `0x0500–0x05FF`.

### 5.1 Handshake (`ProtocolHello`, `ProtocolWelcome`)

**`ProtocolHello`** (tag `0x0501`, Frontend→Core, pierwsza wiadomość):

```
ProtocolHello:
  protocol_version: u16          (MUST = 1)
  client_version: tstr           ("tentaflow-web/1.0.0")
  capabilities_requested: array<Capability>
  auth: AuthContext              (token + signed metadata)
  resume: Resume or null
  client_credit_budget: CreditBudget  (initial credits klient ma zarezerwowane dla peer)

CreditBudget:
  ui: u32                        (default 256)
  stream_per_open: u32           (default 32)
  # control channel exempt - unlimited
```

```
Capability (CBOR map):
  0: name: tstr                  (np. "ui_v1", "streams_v1", "webtransport_datagrams", "compression_zstd")
  1: version: u32                (capability-specific version, np. catalog_version dla "ui_v1")
  2: hash: bstr 32 or null       (jeśli capability wymaga hash agreement, np. component catalog SHA-256)
  3: params: map<tstr, Value> or null  (capability-specific extra params)

Capability names zdefiniowane w v1:
  - "ui_v1"                      (UI channel; version = catalog_version, hash = catalog SHA-256)
  - "streams_v1"                 (stream channel; version = stream protocol revision)
  - "webtransport_datagrams"     (opcjonalne, tylko jeśli WT dostępny)
  - "compression_zstd"           (opcjonalne)
  - "audio_capture_passthrough"  (per-platform)

AuthContext:
  bearer_token: tstr or null     (JWT lub opaque session token)
  client_cert_fingerprint: bstr or null  (mTLS, jeśli używane)
  device_id: bstr 16 or null     (mobile, dla session pinning)
  origin: tstr                   ("https://app.tentaflow.io" lub package id)

Resume:
  prior_session_id: bstr 16
  last_received_msg_id: u64      (last msg_id otrzymany przez klienta od core)
```

**`ProtocolWelcome`** (tag `0x0502`, Core→Frontend):

```
ProtocolWelcome:
  protocol_version: u16          (MUST = 1)
  server_version: tstr           ("tentaflow-core/0.5.0")
  session_id: bstr 16            (nowe UUID jeśli no-resume, prior_session_id jeśli resume accepted)
  capabilities_granted: array<Capability>
  capabilities_rejected: array<{ capability: tstr, reason: tstr }>
  resume_status: ResumeStatus
  server_limits: ServerLimits
  server_time_ms: i64            (clock sync hint)

ResumeStatus (enum):
  - { kind: "fresh" }                                                       (new session, no prior state)
  - { kind: "resumed", mode: ResumeMode, next_msg_id: u64 }                 (state retained, see §14)
  - { kind: "rejected", reason: tstr }                                      (klient musi zacząć od zera)

ResumeMode (enum):
  - "replay"     (Tier A: core re-sends buffered messages from last_received_msg_id+1; DOM and stores unchanged)
  - "snapshot"   (Tier B: core sends StateSnapshot per open panel; sloty zachowują pre-disconnect DOM content niezależnie od tego co było w buforze - addon może re-issue SlotContent w dowolnym momencie po snapshot; patrz §14.2)

ServerLimits:
  max_message_bytes: u32             (np. 1 MB)
  max_state_path_segments: u16       (np. 32)
  max_components_per_fragment: u16   (np. 1000)
  max_component_depth: u16           (np. 64)
  max_state_patch_ops: u16           (np. 256)
  max_concurrent_streams: u16        (np. 32)
  max_queue_per_channel: u32         (np. 1024 - buffer dla flow-controlled messages gdy peer credit = 0)
  default_rate_limit_actions_per_sec: u16
  server_credit_budget: CreditBudget (initial credits które core daje klientowi)
```

**`ProtocolReject`** (tag `0x0503`, Core→Frontend, wysyłany przed close jeśli handshake fails):

```
ProtocolReject:
  reason: RejectReason
  message: tstr                  (developer-facing, ≤ 256 chars)
  retry_after_ms: u32 or null    (jeśli ratelimit/maintenance)

RejectReason (enum):
  - { kind: "version_mismatch", supported: array<u16> }
  - { kind: "auth_required", method: tstr }
  - { kind: "auth_invalid" }
  - { kind: "auth_expired" }
  - { kind: "origin_blocked" }
  - { kind: "capability_required", capability: tstr }
  - { kind: "rate_limited" }
  - { kind: "maintenance" }
  - { kind: "server_overloaded" }
```

Po wysłaniu `ProtocolReject` core zamyka transport. Klient nie może wysłać nic dalej na tej sesji.

### 5.2 Lifecycle messages

| Tag | Name | Direction | Description |
|-----|------|-----------|-------------|
| 0x0510 | `Heartbeat` | bidirectional | Co 30s; brak 90s → drop |
| 0x0511 | `SessionEnd` | bidirectional | Graceful close z reason |
| 0x0512 | `CapabilityRevoked` | Core→Frontend | Server zwija capability w trakcie sesji (np. utracone permissions) |
| 0x0513 | `RateLimitUpdate` | Core→Frontend | Nowe limity (np. po wypełnieniu kwoty) |

```
Heartbeat:
  (empty payload - timing source = envelope.ts_ms)

SessionEnd:
  code: SessionEndCode
  reason: tstr                   (developer-facing, ≤ 256 chars)

SessionEndCode (enum):
  - "user_initiated"             (klient zamyka świadomie)
  - "server_shutdown"             (planowy shutdown)
  - "idle_timeout"
  - "protocol_error"             (peer naruszył protokół)
  - "auth_expired"
  - "replaced"                    (otwarto nową sesję dla tego device_id / user)

CapabilityRevoked:
  capability: tstr                (capability name z handshake, np. "ui_v1")
  reason: tstr                    (≤ 256 chars)

RateLimitUpdate:
  scope: RateLimitScope
  actions_per_sec: u16            (nowy limit; 0 = pełna blokada)
  retry_after_ms: u32 or null     (sugerowane opóźnienie zanim peer próbuje dalej)

RateLimitScope (enum):
  - { kind: "global" }
  - { kind: "channel", channel: u8 }
  - { kind: "action", action_id: tstr }
```

### 5.3 Flow control (bidirectional credit-based)

| Tag | Name | Direction | Description |
|-----|------|-----------|-------------|
| 0x0520 | `CreditGrant` | bidirectional | Sender grants peer N credits for channel X |
| 0x0521 | `Backpressure` | bidirectional | Peer signals queue near full; sender should slow |
| 0x0522 | `QueueDepth` | bidirectional | Diagnostic snapshot (per stream/channel) |

```
CreditGrant:
  channel: u8                    (which channel credits apply to; 0xFF = all channels)
  credits: u32                   (amount granted; cumulative - peer adds to local credit balance)
  rationale: GrantRationale      (enum: InitialAdvertise | Refill | Recovery)

GrantRationale (enum):
  - "initial_advertise"          (pierwszy grant w sesji, ustawia baseline)
  - "refill"                     (regularne uzupełnienie po konsumpcji)
  - "recovery"                   (po stallu / overload, peer wraca do normalnego flow)

Backpressure:
  channel: u8                    (0xFF = all channels)
  queue_depth: u32               (bieżąca głębokość kolejki sendera)
  queue_capacity: u32            (configured limit; queue_depth/queue_capacity to fill ratio)
  severity: BackpressureSeverity

BackpressureSeverity (enum):
  - "warn"                       (≥ 75% capacity, slow down)
  - "critical"                   (≥ 95% capacity, halt non-essential traffic)

QueueDepth:
  channel: u8                    (0xFF = aggregated across all channels)
  outbound_pending: u32          (messages waiting to send)
  inbound_pending: u32           (messages waiting to process)
  credits_available: u32         (current credit balance for this channel)
  sampled_at_ms: i64             (clock źródło: nadawca QueueDepth)
```

**Symmetric model:** każda strona (Frontend, Core, Addon-through-Core) ma własny credit pool dla każdego kanału. Sender konsumuje 1 credit per reliable message wysłany; receiver grant'uje credits w miarę konsumowania.

**Initial credits (advertised w ProtocolWelcome.server_limits + analogiczne pole w Hello):**
- `ui` channel: 256 credits initial, refill on consume
- `stream` channel: 32 credits per active stream
- `control` channel: **unlimited** (no flow control - control messages bypass credits, ale są subject to rate limit)

**Refill pattern:** receiver grant'uje gdy ≥ 50% credits spent w bieżącym oknie (typowo co kilkadziesiąt messages).

**Credit exhaustion:** sender z `credits = 0` na danym kanale MUSI buforować lokalnie do limitu (typowo `max_queue_per_channel = 1024` messages, advertised w server_limits). Overflow → `Error{QueueOverflowed}` lub drop oldest (z `FLAG_REJECT_ON_OVERLOAD` → reject the new message).

**Po resume:** credits są **resetowane** do initial values. Counters credit są per-session, nie persisted.

**Control channel exemption:** Heartbeat, CapabilityRevoked, RateLimitUpdate, Backpressure, QueueDepth, CreditGrant SAME są poza flow control accounting (nie konsumują credits) - inaczej deadlock przy zerowych credits.

## 6. UI channel - wiadomości

Tag space: `0x0100–0x01FF`.

### 6.1 Tag table

| Tag | Name | Direction | Description |
|-----|------|-----------|-------------|
| 0x0101 | `PanelOpen` | Frontend→Core→Addon | User otwiera panel addona |
| 0x0102 | `PanelShell` | Addon→Core→Frontend | Addon zwraca shell panelu (initial layout + sloty + initial state) |
| 0x0103 | `PanelReady` | Frontend→Core | Frontend zbudował DOM, gotowy na patche |
| 0x0104 | `PanelError` | Core→Frontend | Core nie mógł otworzyć panelu (addon error, timeout, permission deny, addon crashed) |
| 0x0105 | `PanelClose` | Frontend→Core | User opuszcza panel (Core zamyka panel sesji, addon nie jest wołany; §6.2) |
| 0x0106 | `PanelReset` | Core→Frontend | Pełen refresh panelu - nowy epoch (przydzielony przez core), frontend re-builds shell |
| 0x0110 | `SlotContent` | Addon→Frontend | Wypełnij/zamień slot fragmentem |
| 0x0111 | `SlotClear` | Addon→Frontend | Zresetuj slot do default |
| 0x0112 | `SlotShow` | Addon→Frontend | Pokaż slot (np. modal) - bez podmiany content |
| 0x0113 | `SlotHide` | Addon→Frontend | Ukryj slot (np. modal) |
| 0x0120 | `StateSnapshot` | Addon→Frontend | Pełen snapshot state namespace (po resume / reset) |
| 0x0121 | `StatePatch` | Addon→Frontend | Granular state mutation (lista ops) |
| 0x0122 | `StateReset` | Addon→Frontend | Wyczyść namespace, future patches zaczynają od pustego |
| 0x0123 | `PatchRejected` | Frontend→Core | Frontend nie mógł zaaplikować patcha (z reason). W dashboardzie (N1) nie jest wysyłany: przeglądarka robi resynchronizację (§6.5.2) |
| 0x0124 | `CollectionDelta` | Addon→Core→Frontend | Porcja zmian kolekcji panelu (§6.9), poza łańcuchem rewizji stanu |
| 0x0130 | `Action` | Frontend→Core→Addon | User wykonał akcję |
| 0x0131 | `ActionAck` | Core→Frontend | Confirmation/rejection akcji (wyłącznie host, po komunikatach akcji; §6.5) |
| 0x0132 | `ServerCall` | Frontend→Core | Wywołanie funkcji serwera addonu przez jego kod klienta (§22.5) |
| 0x0133 | `ServerReply` | Core→Frontend | Wynik `ServerCall` (wyłącznie host): `ActionStatus` + `result` tylko przy `ok` (§22.5) |
| 0x0134 | `CancelRead` | Frontend→Core | Przerwanie odczytu `latest` w tej samej sesji i epoce panelu (§22.5) |
| 0x0140 | `Command` | Addon→Frontend | Side-effect (modal, toast, navigate, focus, ...) |
| 0x0150 | `Event` | bidirectional | Pub/sub event (live updates, system signals) |
| 0x0160 | `Batch` | bidirectional | Atomic/non-atomic batch wielu wiadomości |

### 6.2 Panel lifecycle messages

**`PanelOpen`** (0x0101, Frontend→Core; Core→Addon dispatch carries assigned_epoch):

```
PanelOpen (frontend→core):
  addon_id: tstr
  panel_id: tstr
  ctx: PanelOpenContext

PanelOpenContext (core→addon enriches with assigned_epoch):
  user_id: tstr
  locale: tstr                   (BCP 47, np. "pl-PL")
  theme: tstr                    ("dark" | "light")
  viewport:
    width_px: u32
    height_px: u32
    density: f32                 (devicePixelRatio)
  deep_link: tstr or null
  prefers_reduced_motion: bool
  prefers_high_contrast: bool
  assigned_epoch: u64            (set by core, NOT by frontend; addon MUST echo in PanelShell)
  collection_cursors: array<CollectionCursor>   (klucz 8; pomijany gdy pusty, §6.9)
  ui_state: array<StateEntry>    (klucz 9; pomijany gdy pusty; zachowane wartości `__ui` strony)

CollectionCursor:
  0: collection_id: tstr
  1: seq: u64                    (ostatni zatwierdzony numer kolekcji u klienta)
  2: origin: u64?                (identyfikator magazynu otrzymany razem z sekwencją)
```

**Panel epoch ownership:** epoch jest przydzielany **wyłącznie przez core**. Frontend NIE wysyła epoch w `PanelOpen` (envelope nie ma tego pola dla tego message type). Addon NIE generuje epoch sam - używa `assigned_epoch` z dispatchowanego `PanelOpenContext`. `PanelReset` jest **wyłącznie inicjowany przez core** (np. po addon crash, po fatal protocol error, po explicit admin trigger). Addon który chce zresetować panel używa innych mechanizmów (StateReset + SlotClear sequences).

Klucze 7-14 `PanelShell` oraz klucze 8 i 9 `PanelOpenContext` są kodowane tylko wtedy, gdy niosą treść, więc powłoka bez nich ma te same bajty co przed N2 (§12).

Frontend wysyła gdy user nawiguje do panelu addona. Core przydziela epoch i wywołuje eksport addonu `on_panel_open`. Jedyna sygnatura eksportu to `on_panel_open(panel_ptr, panel_len, epoch, ctx_ptr, ctx_len) -> i32`: dostaje kanoniczne CBOR `PanelOpenContext` z przeglądarki, w którym Core nadpisuje `user_id` (uwierzytelniony użytkownik) i `assigned_epoch`; `ctx_len = 0` oznacza brak kontekstu. Eksport o innej sygnaturze (np. trzyargumentowy bez kontekstu) nie jest wywoływany: strona dostaje `PanelError` z powodem `panel_open_signature_unsupported`, a addon nie jest restartowany. Addon bez eksportu renderuje panel z `on_start`. Addon pomija nieznane klucze kontekstu. Dzięki kluczowi 8 addon po resynchronizacji może odpowiedzieć `CollectionDelta` od kursora strony zamiast resetu. Rust SDK: `ui_v1::panel_open_context(ctx_ptr, ctx_len)`, C# SDK: `PanelOpenContext.Decode(byte[])`.

**`ui_state` (klucz 9).** Przeglądarka wysyła tu wartości `__ui`, które panel oznaczył w `UiDecl.persist` i które ta strona zachowała (po przeładowaniu z magazynu przeglądarki, po resynchronizacji z pamięci), żeby addon mógł w tej samej odpowiedzi na otwarcie wyrenderować widok, który one opisują (np. aktywną kartę), zamiast pustego stanu i drugiego kroku użytkownika. To wejście przeglądarki, nie stan zaufany: Core przed wywołaniem eksportu zostawia tylko wpisy ze ścieżką `__ui` o co najmniej dwóch segmentach, pierwsze wystąpienie każdej ścieżki, najwyżej 64 wpisy (`UI_STATE_MAX_ENTRIES`) i 16 384 B zakodowanych wartości (`UI_STATE_MAX_BYTES`), w kolejności przysłanej; resztę odrzuca bez błędu (`panel::retain_client_ui_state`). Addon traktuje każdą wartość jak parametr akcji: sprawdza typ i format, a uprawnienia do wskazanego zasobu ocenia sam. Rust SDK: `ui_v1::panel_ui_value(ctx, "__ui.active_tab")`, C# SDK: `PanelOpenContext.UiValue("__ui.active_tab")`. Czas `on_panel_open` jest mierzony względem budżetu 2 s, ale nie jest przerywany (§6.5.1).

**`PanelShell`** (0x0102):

```
PanelShell:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64               (echo z PanelOpenContext.assigned_epoch; addon nie generuje sam)
  layout: Component              (root, typowo structured molecule)
  slots: array<SlotDecl>
  initial_state: array<StateEntry>    (lista tuples zamiast map<StatePath,V> bo StatePath jest złożony)
  initial_commands: array<Command>
  ui: UiDecl or absent                       (klucz 7; korzeń `__ui`, §8.3)
  templates: array<TemplateDecl>             (klucz 8; pomijany gdy pusty, §10.5)
  collections: array<CollectionDecl>         (klucz 9; pomijany gdy pusty, §6.9)
  i18n: I18nTable or absent                  (klucz 10; wypełnia Core, §10.6)
  shortcuts: array<ShortcutDecl>             (klucz 11; pomijany gdy pusty, §10.8)
  palette: PaletteDecl or absent             (klucz 12; wkład panelu do palety poleceń, §10.10)
  client: ClientModuleRef or absent          (klucz 13; wypełnia wyłącznie Core, §22.2)
  client_unavailable: ClientUnavailable or absent   (klucz 14; wypełnia wyłącznie Core: 0 not_admitted, §22.2)

UiDecl:
  defaults: array<StateEntry>    (wartości startowe; każda ścieżka zaczyna się od `__ui`)
  persist: array<StatePath>      (ścieżki `__ui`, które klient zachowuje między przeładowaniami)
  persist_shapes: array<PersistShape>   (klucz 2; zawsze obecny, jeden kształt na ścieżkę `persist`)

PersistShape (unia): Bool 0 | Int 1 {min, max} | Enum 2 {values} | Id 3
  | List 4 {max_len, element} | Records 5 {max_len, fields} | Record 6 {fields} | OneOf 7 {shapes}
PersistField: {0: key, 1: shape, 2: optional}

StateEntry:
  path: StatePath
  value: Value

SlotDecl:
  id: tstr                       (unique within panel)
  semantics: SlotSemantics       (enum: MainContent | Modal | Drawer | Toast | SidePanel | TabPane | Popover | Custom)
  default_state: SlotDefault     (enum: Empty | Loading | Static(Fragment))
  cache_policy: CachePolicy      (enum: None | OnNavigateBack | TTLSeconds(u32))
  visibility: SlotVisibility     (enum: Always | Hidden | Conditional(StatePath))
  max_payload_bytes: u32 or null (per-slot limit, default = server_limits.max_message_bytes)
  owner: SlotOwner               (klucz 6; server 0 | client 1; brak klucza = server; §22.6)
```

**Co wolno utrwalić.** Przeglądarka zapisuje wartość ścieżki `persist` tylko wtedy, gdy pasuje ona do kształtu z `persist_shapes`; tak samo sprawdza ją przy odczycie, więc w `localStorage` nie może stać tekst wpisany przez użytkownika. `Id` to gramatyka `^[a-z][a-z0-9]{0,15}_[0-9a-f]{32}(_[0-9a-f]{8}_[0-9a-f]{16})?$`, `List` to tablica unikalnych skalarów, `Records` / `Record` to mapy z dokładnie zadeklarowanymi kluczami. Limity: 64 ścieżki, 256 elementów listy, 64 wartości `Enum` po 64 B, `OneOf` z 2-8 kształtów skalarnych. Id w innym kształcie jest po przeładowaniu pomijane bez błędu.

**`PanelError`** (0x0104, Core→Frontend):

```
PanelError:
  addon_id: tstr
  panel_id: tstr
  code: ErrorCode                (u16; whitelist from §16)
  message: tstr                  (developer-facing, ≤ 256 chars; not localised - UI renders i18n by code)
```

**`PanelReady`** (0x0103, Frontend→Core):

```
PanelReady:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64
  first_paint_ms: u32            (telemetry: czas od PanelOpen do first paint)
```

Frontend sygnalizuje że DOM zbudowany, subscribers podpięci, gotowy na patche. Patche przed `PanelReady` są **buforowane** po stronie core'a (do limit 1000 ops) i flush'owane po `PanelReady`. *Stan implementacji (N1)*: nie ma takiego bufora. `PanelReady` służy tylko telemetrii, a granicą jest zarejestrowana powłoka (§6.4).

**`PanelReset`** (0x0106):

```
PanelReset:
  addon_id: tstr
  panel_id: tstr
  new_panel_epoch: u64           (MUST be > current epoch)
  reason: tstr
```

Pełen refresh - frontend tear-down obecny shell i czeka na nowy `PanelShell`. Używane gdy addon zmienia layout fundamentalnie (rzadkie).

*Stan implementacji (N1)*: Core wysyła `PanelReset` tylko po przepełnieniu kolejki UI połączenia (§6.5.2). Panel jest już wtedy zamknięty, a `new_panel_epoch` nie należy do żadnego otwartego panelu. Przeglądarka odpowiada resynchronizacją (`PanelClose` + `PanelOpen`) i dostaje nową epokę z `PanelOpen`.

**`PanelClose`** (0x0105):

```
PanelClose:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64
  reason: CloseReason            (enum: UserNavigated | ConnectionDropped | AddonUnloaded | ServerInitiated)
  open_intent?: u64              (klucz 4; correlation_id porzucanego PanelOpen przy panel_epoch = 0; brak = brak klucza, jawny null odrzucany)
```

*Stan implementacji (N1)*: `PanelClose` nie trafia do addonu. Core zamyka panel w sesji połączenia, jeśli jest otwarty w podanej epoce. Kończy przy tym związane z nim strumienie i zwalnia klucze stanu ulotnego, które zapisały jego wywołania (chyba że ten sam klucz zapisał inny otwarty panel addonu). Nieznany panel albo stara epoka to strona doganiająca reset lub ponowne połączenie i są pomijane bez odpowiedzi. Strona, która odchodzi przed powłoką, nie zna jeszcze epoki: wysyła `panel_epoch = 0` i `open_intent` = intencja swojego `PanelOpen`, a Core zamyka panel otwarty przez to żądanie (albo anuluje je, gdy czeka w torze). Późniejsze otwarcie tego samego panelu ma inną intencję i nie jest dotykane.

### 6.3 Slot messages

**`SlotContent`** (0x0110):

```
SlotContent:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64                       (MUST match current epoch - stale rejected)
  slot_id: tstr
  fragment: Component                    (typed tree, root może być dowolny komponent)
  state_overlay: array<StateEntry> or null  (atomic state + fragment update; sortowane po canonical StatePath bytes)
```

**Replace strategy:** zawsze REPLACE. Slot ma jedną zawartość naraz. Listy/append idą **wyłącznie** przez `StatePatch` na bound state path. Brak `Append`/`Prepend` w SlotContent - codex caught this, intentional removal.

Host walidacja przed forward do frontend:
1. `(addon_id, panel_id, panel_epoch)` matches aktywny panel
2. `slot_id` ∈ declared slots tego panelu
3. fragment passes component validation (depth, count, schema)
4. `state_overlay` paths ∈ declared state namespace

**`SlotClear`** (0x0111), **`SlotShow`** (0x0112), **`SlotHide`** (0x0113): proste, z `addon_id + panel_id + panel_epoch + slot_id`.

### 6.4 State messages

**`StatePath`** - jeden format wszędzie (strukturalny, typed segments). Brak alternatywnego "string form" - eliminuje ambiguity escape character.

```
StatePath = array<PathSegment>          (max 32 segmenty - patrz §9)

PathSegment (goły, bez mapy i dyskryminatora):
  - tstr                                (klucz mapy; dowolne znaki - protokół nie escape'uje)
  - uint                                (indeks tablicy, u32)
```

W miejscach gdzie potrzebny path-keyed lookup w CBOR (np. `StateSnapshot`), używamy **array of `StateEntry { path, value }`**, nigdy `map<StatePath, V>`. CBOR map keys jako złożone struktury są legalne ale problematyczne dla canonical sortowania - eliminujemy.

**`StateSnapshot`** (0x0120):

```
StateSnapshot:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64
  state_revision: u64                     (każdy snapshot/patch zwiększa)
  entries: array<StateEntry>              (full namespace as tuples; sortowane po canonical StatePath bytes dla deterministycznego encoding)
  truncated: bool                         (true jeśli snapshot przekraczał max_message_bytes i był podzielony - patrz §6.4.1)
```

Używane po resume jeśli core nie mógł odtworzyć patch history. Frontend nadpisuje swój store atomicznie.

#### 6.4.1 Snapshot chunking

Jeśli pełen snapshot przekracza `max_message_bytes`, core wysyła sekwencję `StateSnapshot` messages z `truncated: true` w każdym poza ostatnim. Frontend buforuje, aplikuje atomicznie po otrzymaniu ostatniego (`truncated: false`). Wszystkie chunki mają ten sam `state_revision`. Frontend rzuca chunky jeśli przyjdzie wiadomość z innego revision - czeka na fresh snapshot.

*Stan implementacji (N1)*: host odrzuca `StateSnapshot` z `truncated: true` (`snapshot_truncated`). Rewizję nadaje każdej wiadomości osobno, więc chunki nie mogłyby mieć wspólnej rewizji i żaden nie zostałby zatwierdzony. Snapshot musi się zmieścić w jednej wiadomości.

**`StatePatch`** (0x0121):

```
StatePatch:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64
  base_revision: u64             (state_revision które addon zakłada)
  new_revision: u64              (po zaaplikowaniu)
  ops: array<PatchOp>

PatchOp:
  path: StatePath
  op: PatchOpKind

PatchOpKind (enum):
  - { kind: "set", value: Value }
  - { kind: "delete" }
  - { kind: "append_array", value: Value }
  - { kind: "prepend_array", value: Value }
  - { kind: "insert_array", index: u32, value: Value }
  - { kind: "remove_array", index: u32 }
  - { kind: "merge_map", value: map }
  - { kind: "increment", delta: i64 }
```

**Reconciliation rules:**
- Frontend MUST track `state_revision` per panel.
- Patch z `base_revision != current_revision` → **reject** with `PatchRejected{ reason: "revision_mismatch", current_revision }`.
- Core po `PatchRejected` może: re-send `StateSnapshot` (full sync), albo retry patch (jeśli intermediate revisions były tylko local optimistic - rare).
- Patch ops aplikują się **atomically** w obrębie jednej wiadomości (all-or-nothing).

**Rewizje nadaje Core (stan implementacji N1).** Addon wysyła `base_revision` / `new_revision` / `state_revision` = 0. Wartości od addonu są ignorowane. Host nadaje je pod blokadą sesji, osobno dla każdego połączenia-adresata: `StatePatch` dostaje `base = bieżąca`, `new = bieżąca + 1`, a `StateSnapshot` i `StateReset` biorą następną rewizję. Dzięki temu łańcuch każdego połączenia jest bez luk, także gdy jeden komunikat pracy w tle trafia do kilku kart. Addon nie trzyma własnego licznika rewizji ani generacji. Licznik w zmiennej statycznej i tak byłby błędny przy puli instancji i wielu kartach.

**Stan czeka na powłokę.** `StatePatch`, `StateSnapshot` i `StateReset` są odrzucane (`shell_not_registered`), dopóki panel na danym połączeniu nie ma zarejestrowanego `PanelShell`. Przeglądarka i tak by je pominęła, a rewizja zużyta przed powłoką byłaby luką. Odrzucona wiadomość nie zużywa rewizji. Nie ma buforowania przed `PanelReady`.

**`PatchRejected` nie jest wysyłany do Core (stan implementacji N1).** Przeglądarka, która nie może zastosować patcha (np. niezgodna rewizja), sama robi resynchronizację panelu (§6.5.2). Core przyjmuje od przeglądarki tylko `PanelOpen`, `PanelClose`, `PanelReady` i `Action`.

**`StateReset`** (0x0122):

```
StateReset:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64
  new_revision: u64              (= 0 lub explicit value)
```

Czyści state namespace addona dla panelu. Komponenty z bindings widzą undefined values (default rendering).

**`PatchRejected`** (0x0123, Frontend→Core):

```
PatchRejected:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64
  rejected_msg_id: u64
  reason: PatchRejectReason
  current_revision: u64 or null

PatchRejectReason (enum):
  - "revision_mismatch"
  - "path_ownership_violation"
  - "path_out_of_namespace"
  - "type_mismatch"
  - "array_bounds"
  - "depth_exceeded"
  - "structural_limit"
```

### 6.5 Action messages

**`Action`** (0x0130):

```
Action:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64
  action_id: tstr                (declared by addon, validated against panel manifest)
  params: map<tstr, Value>
  form_values: map<tstr, FormFieldValue> or null
  user_gesture: bool             (true jeśli wynik direct user click/keystroke, false jeśli automated)
  client_action_id: bstr 16      (idempotency key - retry same client_action_id == replay-safe)

FormFieldValue:
  value: Value
  validated_locally: bool        (frontend wykonał validators z deklaracji)
```

`user_gesture` jest wymagany TRUE dla actions które wywołują `Command::Copy`, `Command::NavigateExternal`, `Command::Download` (browser security model wymaga user activation).

**`ActionAck`** (0x0131):

```
ActionAck:
  addon_id: tstr
  panel_id: tstr
  panel_epoch: u64
  action_id: tstr                (echo z Action; weryfikowane przez frontend i validator)
  client_action_id: bstr 16      (echo z Action - idempotency key)
  status: ActionStatus

ActionStatus (enum):
  - { kind: "ok" }
  - { kind: "rejected", reason: tstr, error_code: u16 }
  - { kind: "permission_denied", required_permission: tstr }
  - { kind: "rate_limited", retry_after_ms: u32 }
  - { kind: "validation_failed", field_errors: array<FieldError> }
  - { kind: "error", error_code: u16, message: tstr }
  - { kind: "redirected", to_action_id: tstr, params: array<ParamEntry> }   (np. wymaga MFA)

FieldError:
  field_id: tstr
  error_code: u16
  message: tstr

ParamEntry:
  key: tstr
  value: Value
```

**Correlation strategy:**
- Envelope `correlation_id: u64` = `Action.msg_id`. Wszystkie wiadomości generowane w odpowiedzi na konkretną Action (StatePatch, SlotContent, Command, ActionAck) MUSZĄ ustawić `correlation_id` w envelope na `Action.msg_id`. Frontend grupuje efekty per correlation_id.
- `client_action_id` (bstr 16) jest **idempotency key** - używany do dedup retry. Pojawia się **tylko** w Action (request) i ActionAck (response). Inne messages w response chain (StatePatch/SlotContent/Command) **nie** zawierają client_action_id - ich powiązanie z Action idzie wyłącznie przez envelope.correlation_id.

*Stan implementacji (N1, dashboard)*: `correlation_id` i `basis_seq` komunikatów akcji to intencja akcji, czyli `correlation_id` ramki transportu, którą przeglądarka wysłała `Action` (§4.3). Nie jest to `msg_id` koperty. `ActionAck` wysyła wyłącznie host. Addon nie może wysłać `ActionAck`, `PanelError` ani `PanelReset` (`host_only_tag`). `ActionAck` idzie tą samą kolejką połączenia co komunikaty akcji i zawsze **po nich**: host wstawia go dopiero po powrocie handlera. Core tylko odsyła `client_action_id` w ack i nie deduplikuje po nim. Akcje nie są ponawiane.

#### 6.5.1 Tory wykonania i wypieranie

Każde wywołanie addonu z przeglądarki (`Action`, `PanelOpen`) trafia do **toru** o kluczu (addon, użytkownik, panel). Wszystkie karty użytkownika dzielą tor tego panelu. Tor jest kolejką FIFO, obsługiwaną przez jednego wykonawcę naraz, więc handlery panelu wykonują się w kolejności wysłania. Panele innych addonów i użytkowników nie czekają na siebie. Tor akcji pochodzi z jej deklaracji (`Handler.lane` albo pole `lane` komponentu, §10.3; brak = `serial`). Deklaracja odczytana jako ostatnia decyduje. `PanelOpen` zawsze jedzie torem `serial`.

- **`serial`**: kolejno, bez wypierania.
- **`latest`** / **`stream`**: przyjęte wywołanie wypiera wywołania **tej samej akcji z tego samego połączenia**, zarówno czekające w torze, jak i trwające. Inne akcje i inne połączenia nie są dotykane. Czekające wywołanie wyparte nigdy się nie uruchomi. Trwające dostaje od tej chwili `ABI_ERR_OPERATION` z `ui_render_cbor` (sygnał do przerwania pracy), a jego zapisy stanu ulotnego są odrzucane. W obu przypadkach przeglądarka dostaje `ActionAck { rejected, error_code: ActionSuperseded (0x1207) }`. Przyjęte wywołanie `latest` / `stream` kończy też strumienie związane przez wcześniejsze wywołania tej akcji na tym połączeniu. Wywołanie `serial` ich nie kończy.
- Wywołanie, które nie zostało przyjęte (pełny tor), niczego nie wypiera.

Limity (przekroczenie odrzuca od razu, bez blokowania gniazda):

| Limit | Wartość | Odpowiedź |
|---|---|---|
| Zadania czekające w jednym torze (oprócz trwającego) | 16 | `ActionAck { rate_limited, retry_after_ms: 250 }`; dla `PanelOpen` `PanelError { RateLimited }` |
| Tory z pracą jednego połączenia | 32 | jak wyżej |
| Otwarte panele jednego połączenia | 16 | `PanelError { RateLimited }` |

**Termin w kolejce.** Zadanie z przeglądarki czeka w torze najwyżej 10 s (`LANE_QUEUE_WAIT_MAX`). Po tym czasie Core wyjmuje je bez uruchomienia i odmawia `QueueWaitExpired` (0x120A): `ActionAck { rejected }`, `ServerReply { rejected }` albo `PanelError`. Odpowiedź nie czeka więc na długie wywołanie stojące przed nią. Zakończenia strumieni i zadań nie mają tego terminu.

Czas każdego handlera UI (akcja na dowolnym torze, `PanelOpen`) jest mierzony względem budżetu 2 s; przekroczenie jest liczone i logowane.

**Twardy limit akcji.** Akcja ma limit czasu swojego toru: `serial` i `latest` 2 s, `stream` 120 s. Na desktopie (wasmtime, przerwanie epoki z tickiem 10 ms) akcja, której kod gościa nadal działa po limicie, jest przerywana pułapką:

- przeglądarka dostaje `ActionAck { status: error, error_code: AddonTimeout (0x1F03) }`;
- instancja WASM jest usuwana i nigdy nie wraca do puli (jej pamięć może być w połowie zapisu); gdy była ostatnią, Core buduje nową z tą samą organizacją;
- tor przechodzi do następnego zadania dopiero po powrocie wywołania.

Przerwanie epoki nie przerywa blokującej funkcji hosta (HTTP, LLM, SQL, sen WASI). Epoka jest sprawdzana tylko przy wejściu do funkcji i na końcu iteracji pętli kodu gościa. Akcja blokująca 3 s w funkcji hosta zajmuje więc tor przez pełne 3 s, a jeśli po powrocie nie wykona już pętli ani wywołania, kończy się normalnie, bez `AddonTimeout` (zmierzone testem `a_blocking_host_call_is_not_interrupted_by_the_deadline`). Na mobile (wasmi) nie ma przerwania epoki: limit jest tylko mierzony, akcja nie jest przerywana. `PanelOpen` nie ma twardego limitu.

**Rezerwa dla zakończeń strumieni.** Zakończenie strumienia (zadanie Core, nie przeglądarki) ma w torze własną pulę 16 miejsc poza limitem 16 zadań z przeglądarki i nie podlega limitowi torów połączenia. Tor pełny wywołań z przeglądarki nie gubi więc zakończenia.

**Dostęp do panelu.** `PanelOpen` addonu, który nie istnieje, jest wyłączony albo jest ukryty przed użytkownikiem, dostaje tę samą odpowiedź `PanelError { UnknownPanel, "panel not available" }`. Strona nie dowiaduje się więc, czy addon istnieje. Administrator omija tylko widoczność, nie wyłączenie. Akcja wymaga panelu otwartego w bieżącej epoce, więc ta sama bramka obejmuje akcje. Akcja do nieotwartego panelu, w starej epoce albo niezadeklarowana dostaje od razu `ActionAck { rejected }` z `UnknownPanel` / `StalePanelEpoch` / `UnknownAction`. Panel ponownie otwarty w czasie, gdy akcja czekała w torze, daje ten sam wynik.

**Epoki** są unikalne w procesie, więc nie powtarzają się między połączeniami ani kartami. Komunikat akcji albo `PanelOpen` z inną epoką niż bieżąca epoka panelu na połączeniu ze stempla jest odrzucany. Praca w tle przyjmuje epokę, którą panel ma u danego adresata.

#### 6.5.2 Kolejka połączenia, przepełnienie i resynchronizacja

- Kolejka UI połączenia (`UiOutbox`) mieści 1024 komunikaty i 8 MiB zakodowanych kopert, z czego ostatni 1 MiB jest zarezerwowany dla odpowiedzi hosta (`ActionAck`, `ServerReply`, `PanelError`, `PanelReset`): zwykła treść przepełnia kolejkę już przy 7 MiB. Przy przepełnieniu Core zamyka wszystkie panele połączenia, odrzuca zaległość i wstawia dokładnie jeden `PanelReset` (`reason: "ui_queue_overflow"`, bez `correlation_id` i `basis_seq`) na każdy otwarty panel. `ActionAck` i `PanelError`, które już czekały (i oferowany komunikat, jeśli sam jest jednym z nich), zostają w kolejności, bo strona czeka na każdy z nich. Strumienie związane z zamkniętymi panelami kończą się. `ServerReply`, którego `result` przepadł, dociera jako `QueueOverflowed` (0x1602): wynik jest nieznany, mutacja mogła się wykonać.
- Po przepełnieniu zostaje poza pojemnością najwyżej 64 odpowiedzi hosta (`UI_RETAINED_MAX`). Sześćdziesiąta piąta zamyka połączenie kodem **4010** `ui_retained_overflow`, a wyczerpanie rezerwy 1 MiB kodem **4008** `ui_outbox_overflow`. Przeglądarka łączy się ponownie i resynchronizuje panele. Trzeci kod tej rodziny, **4009** `collab_control_overflow`, należy do kanału współedycji (§20.1).
- Core nie trzyma treści slotów ani stanu panelu, więc resynchronizacja to zawsze nowe wywołanie addonu. Przeglądarka wysyła `PanelClose` (gdy ma epokę) i `PanelOpen`, a do nadejścia nowej powłoki zostawia bieżący DOM. Wyzwalacze: luka w `msg_id`, patch, którego magazyn stanu nie mógł zastosować (lokalny `PatchRejected`), `PanelReset` dla tego panelu (obsługiwany także w trakcie oczekiwania na powłokę) oraz ponowne połączenie.
- Przy resynchronizacji akcje czekające na ack są porzucane, a nie odtwarzane, bo ich epoki już nie ma. Akcja wywołana bez połączenia albo w trakcie oczekiwania na powłokę nie jest wysyłana ani kolejkowana. Strona pokazuje wtedy toast `addon.action_not_sent`. Wyjątek: akcja z `Debounce`, która jeszcze nie wyszła, czeka na nową powłokę (najnowsza zmiana każdego handlera, z wartościami `include_state` z chwili jej wywołania) i idzie raz w nowej epoce, o czym mówi toast `addon.edit_held`. Opuszczany panel nic nie przetrzymuje: zmiana, której nie da się już wysłać, przepada z toastem `addon.edit_not_saved`.
- **Bramka świeżości** (`www/js/sdk-runtime/ui-freshness.js`) pamięta dla każdego slotu i każdej ścieżki stanu ostatnie dotknięcie (`lastTouch`). Wysłana akcja dotyka slotu kontrolki, która ją wywołała, i ścieżek zapisanych optymistycznie. Każdy przyjęty komunikat podnosi dotknięcie tego, co zapisał, do swojej bazy. Komunikat z `basis_seq` niższym niż dotknięcie slotu albo nakładającej się ścieżki (ta sama, przodek, potomek) jest pomijany. `StatePatch` jest filtrowany operacja po operacji, a łańcuch rewizji nadal się przesuwa. `StateSnapshot` jest scalany: wpisy pod świeższym dotknięciem zastępuje bieżąca wartość serwerowa. Nowa powłoka zeruje dotknięcia. Komunikat bez `basis_seq` przechodzi bez zmian. `Command` celowo nie przechodzi przez bramkę: przychodzi w kolejności toru, przed komunikatami późniejszych wywołań, a komunikaty wywołania wypartego Core odrzuca.

### 6.6 Commands

**`Command`** (0x0140) - discriminated union, side-effecty dla frontendu.

```
Command (variants):
  - ShowModal { slot_id: tstr }                                  (slot MUST be SlotSemantics::Modal owned by this addon)
  - HideModal { slot_id: tstr }
  - ShowDrawer { slot_id: tstr, side: DrawerSide }
  - HideDrawer { slot_id: tstr }
  - Toast {
      tone: Tone,
      title: tstr,
      body: tstr or null,
      duration_ms: u32 or null,
      action_label: tstr or null,
      action_id: tstr or null                                    (jeśli user kliknie action w toast)
    }
  - Navigate { panel_id: tstr, deep_link: tstr or null }         (w obrębie tego addona)
  - NavigateAddon { addon_id: tstr, panel_id: tstr }             (cross-addon - requires permission "navigation.cross_addon")
  - NavigateExternal {
      url: tstr,                                                 (MUST be https:// scheme; other schemes rejected)
      target: NavigateTarget                                     (enum: NewTab | SameTab; mobile: SystemBrowser)
    }                                                            (requires permission "navigation.external" + user_gesture=true)
  - Focus { component_id: tstr }
  - Scroll { component_id: tstr, behavior: ScrollBehavior }
  - Copy { value: tstr }                                         (requires user_gesture=true)
  - Download {
      signed_url_ref: tstr,                                      (binary file or archive grant)
      filename: tstr                                             (MUST match [a-zA-Z0-9._-]+ regex; max 128 chars)
    }                                                            (requires user_gesture=true)
  - SetTitle { value: tstr }                                     (window/tab title; max 256 chars)
  - Confirm {
      title: tstr,
      message: tstr,
      confirm_label: tstr,
      cancel_label: tstr,
      destructive: bool,                                         (visual emphasis)
      on_confirm_action: tstr or null,                           (sends Action with this id if user confirms)
      on_confirm_params: map<tstr, Value> or null,
    }
  - ResetForm { component_id: tstr }
  - SetFormFieldValue { component_id: tstr, value: Value }
  - DismissToasts { tag: tstr or null }                          (null = all)
```

### 6.7 Events

**`Event`** (0x0150):

```
Event:
  source_addon_id: tstr
  topic: Topic                   (compiled, structured)
  payload: Value
  ts_ms: i64                     (event source time, może != envelope.ts_ms)

Topic:
  segments: array<TopicSegment>

TopicSegment (enum):
  - { kind: "literal", value: tstr }
  - { kind: "id", value: tstr }                                  (np. camera_id)
```

Klient subscribes przez (oddzielne) host_fn API z compiled patterns (no glob strings z addonów). Topic permissions są **compiled przez admin UI** - addon manifest deklaruje `[[event_publish]] pattern = ["tentavision.alert", "{level}"]`, admin approve'uje. Brak runtime glob escalation.

### 6.8 Batch

**`Batch`** (0x0160) - wielokrotne payloady w jednym envelope (jeden msg_id, jeden correlation_id, jeden ts_ms). NIE zagnieżdżone envelopes.

```
Batch:
  atomic: bool                   (true = all-or-nothing, false = best-effort)
  members: array<BatchMember>

BatchMember:
  tag: u16                       (payload tag, np. 0x0121 dla StatePatch)
  body: Value                    (payload body matching tag schema)
```

Wszystkie members dziedziczą metadata z outer envelope: `channel`, `msg_id`, `correlation_id`, `ts_ms`, `session_id`, `trace_id`, `priority`, `flags`. Nie ma per-member metadata.

**Atomic batch:** jeśli któryś member fails validation lub aplikacji, **wszystkie są dropped**, frontend zostaje w stanie pre-batch. Core wysyła `Error{...}` z `correlation_id` = batch envelope `msg_id` i `failed_member_index: u32` w details.

**Non-atomic batch:** każdy member validate'owany niezależnie. Failures logged + `Error{...}` per failed member (z indices). Successful members są aplikowane.

**Limity:**
- max 64 members per batch
- total CBOR bytes po encode ≤ `max_message_bytes`
- batch nie może zawierać `Batch` jako member (no nesting)
- batch nie może zawierać control channel messages (Heartbeat, etc.)

### 6.9 Collections

Kolekcja to zbiór elementów (map CBOR z tekstowym `id`) trzymany przez klienta osobno od stanu panelu. Lista renderuje ją przez `List.collection_id` i szablon elementu. Kolekcja nie wchodzi do łańcucha rewizji stanu: `StateSnapshot`, `StateReset`, ponowne `PanelShell` i resynchronizacja jej nie czyszczą, tak jak korzenia `__ui`.

```
CollectionDecl (PanelShell.collections):
  0: id: tstr                    ([a-z0-9_-]{1,64}, unikalny w panelu)
  1: max_items: u32              (1..=10000)
  2: derive: CollectionDerive or absent   (kolekcja pochodna; brak = zwykła)

CollectionDerive:
  0: source: tstr                (zwykła, niepochodna kolekcja tego samego panelu)
  1: field: tstr                 (pole elementu źródła, 1..64 B)
  2: conditions: array<QueryCondition>    (pomijane gdy puste; wartości tylko literal/bound)

CollectionDelta (0x0124, Addon→Core→Frontend):
  0: addon_id: tstr
  1: panel_id: tstr
  2: panel_epoch: u64            (stemplowany przez Core per odbiorca, §8.2)
  3: collection_id: tstr
  4: base_seq: u64
  5: seq: u64                    (> base_seq)
  6: upserts: array<Value>       (całe elementy; mapa z tekstowym "id" 1..128 B)
  7: removes: array<tstr>        (id elementów do usunięcia; nieznane id nie jest błędem)
  8: reset: bool                 (klient najpierw usuwa wszystkie elementy; removes musi być puste)
  9: final_chunk: bool           (ostatnia porcja aktualizacji)
  10: origin: u64?               (nadawany przez Core dla paneli z magazynem dokumentów)
```

Reguły:
- `seq` to wersja danych kolekcji po stronie addonu (monotoniczna i trwała, np. licznik zmian w jego bazie), dlatego kursor klienta zachowuje sens po ponownym połączeniu.
- Delta obejmuje okno zmian `(base_seq, seq]`: niesie stan z chwili `seq` każdego elementu zmienionego w tym oknie (całe elementy, `removes` dla elementów, których w `seq` już nie ma).
- `origin` rozróżnia niezależne liczniki magazynów. Core wpisuje własną wartość do każdej delty, także w paczce. Bez deklaracji magazynu to pole jest pomijane. Odbiorca zapamiętuje ją dopiero po zatwierdzeniu całego okna i odsyła z `seq` w `PanelOpen`. Inne pochodzenie wymaga resetu niezależnie od relacji numerów. Pierwsza porcja resetu może wtedy zacząć od niższego numeru. Sam identyfikator nie przyznaje dostępu do danych.
- **Reguła ciągłości (N3, decyzja D1)** w obrębie jednego magazynu dla odbiorcy ze stanem `DeltaCursor { seq: c, resetting, reported, origin }`: poza resetem `seq <= c` - odbiorca już ją ma, pomija ją i nie zmienia kursora; `base_seq <= c < seq` - stosuje ją i przesuwa kursor na `seq`; `base_seq > c` - luka. Nakładające się okna są bezpieczne, bo element niesie pełny stan, a `remove` jest idempotentne: dwaj nadawcy jednej kolekcji (akcja i praca w tle) nie gubią zmiany, a spóźniona delta o niższym `seq` niczego nie nadpisuje. Jedna funkcja dla wszystkich: `CollectionDelta::continuity(DeltaCursor) -> DeltaContinuity { Apply, AlreadyHeld, Gap }`, stan po zastosowaniu daje `CollectionDelta::cursor_after`. Przy luce przeglądarka odpowiada resynchronizacją panelu (`PanelClose` + `PanelOpen` z kursorami).
- **Reset w porcjach jest transakcją.** Okno innego nadawcy niesie tylko elementy zmienione w tym oknie, a pozostałe porcje resetu niosą też niezmienione; gdyby okno przesunęło kursor, reszta porcji byłaby „już posiadana” i ich elementy zginęłyby na stałe. Dlatego po porcji z `reset` bez `final_chunk` odbiorca jest w stanie `resetting` aż do porcji z `final_chunk`. W tym stanie: `seq <= c` - `AlreadyHeld`; delta bez `reset` stosuje się tylko przy `base_seq == c` (następna porcja), każda inna jest luką. Reset z `seq <= c` (spóźniony, starszy, także kopia tego samego resetu od drugiego nadawcy) jest `AlreadyHeld` - poza pierwszą deltą po `PanelOpen` (`reported`: kursor zgłoszony przez przeglądarkę), gdzie addon może zacząć od niższego `seq`. Reset z `seq > c` zawsze się stosuje i zaczyna transakcję od nowa. Wieloporcjowa aktualizacja bez `reset` transakcji nie otwiera: okno sięgające kursora niesie wszystko, co niosą jej kolejne porcje.
- Duża aktualizacja idzie w kolejnych deltach, każda kontynuuje poprzednią. Porcja ma celować poniżej 960 KiB po zakodowaniu (`COLLECTION_CHUNK_TARGET_BYTES`) i mieć najwyżej 4096 elementów `upserts` + `removes`. Do `final_chunk` klient traktuje kolekcję jako ładowaną.
- Jedno id nie może wystąpić w jednej delcie dwa razy (ani jako upsert i remove).
- `PanelOpenContext.collection_cursors` mówi addonowi, od którego `seq` zacząć. Brak kursora albo kursor, którego addon nie umie kontynuować, kończy się deltą z `reset`.
- Kształt sprawdza `CollectionDelta::validate`, ciągłość `CollectionDelta::continuity(cursor)`.
- Każda delta (także każda porcja dużej aktualizacji) zaczyna się tam, gdzie skończyła poprzednia: `base_seq` = `seq` poprzedniej delty tej kolekcji. Porcje SDK (Rust i C#) przesuwają `seq` o 1 na porcję; `reset` niesie tylko pierwsza, `final_chunk` tylko ostatnia.
- Core nie przenumerowuje `seq`/`base_seq` (to wersje danych addonu, na których opiera się kursor z `PanelOpen`). Core pilnuje ciągłości per połączenie: pamięta `DeltaCursor` po ostatniej delcie dostarczonej temu połączeniu od otwarcia panelu (`seq` i trwający reset) i stosuje do niego regułę ciągłości. Pierwsza delta po otwarciu przechodzi (kontynuuje kursor przeglądarki, który sprawdza przeglądarka); `AlreadyHeld` jest pomijana dla tego połączenia (z partii jest usuwana); reset w porcjach należy do wywołania, które go zaczęło: okno innego nadawcy, które przyszło przed resetem otwieranego panelu albo między jego porcjami, Core zatrzymuje bez względu na jego `base_seq` (także w partii) i dostarcza zaraz za ostatnią porcją (do 4 MiB na kolekcję; ponad limit odpada najniższy `seq`, a jeśli reset go nie obejmie, jest to luka). Gdy wywołanie skończy się bez ostatniej porcji, albo `PanelOpen` bez pierwszego resetu kolekcji, na którą czekają zatrzymane okna, też jest to luka, najwyżej raz na kolekcję do czasu ukończonego resetu. Nadawcę zna tylko Core, więc reguła ciągłości SDK i przeglądarki się nie zmienia; każda inna `Gap` - Core jej nie wysyła, zamyka panel na tym połączeniu i wysyła `PanelReset` (`reason: "collection_gap"`), więc przeglądarka nigdy nie dostaje delty z luką. Delta przekraczająca `max_items` (liczone z tego, co połączenie trzyma od ostatniego `reset`) jest odrzucana i zatrzymuje kolekcję na tym połączeniu do ponownego otwarcia panelu. Zakodowana delta nie może przekroczyć `COLLECTION_CHUNK_TARGET_BYTES`.
- Delta wywołania akcji idzie tylko do połączenia ze stempla (jak każdy komunikat akcji). Żeby inne karty dostały tę samą zmianę, addon powtarza ją pracą w tle (z listą odbiorców albo dla swojego użytkownika); karta, która ją już ma, pominie ją.

- **Kolekcja pochodna** (`derive`): klient liczy ją sam z elementów `source` - jeden element na każdą odrębną wartość tekstową pola `field` (każdy element tablicy, np. tagi; albo sam tekst), w kształcie `{"id": <wartość>, "count": <liczba elementów źródła z tą wartością>}` (`DERIVED_COUNT_FIELD`). Liczą się tylko elementy spełniające wszystkie `conditions` (reguły jak w `CollectionQuery`). Wartości nietekstowe, puste i dłuższe niż 128 B są pomijane. Ponad `max_items` klient zostawia wartości o największym `count` (remis po `id`). Kolekcja pochodna nadąża za źródłem przy każdej zmianie i jest „ładowana”, dopóki ładowane jest źródło. Addon nie wysyła do niej delt: Core odrzuca `CollectionDelta` dla kolekcji z `CollectionDecl::is_derived()` z powodem `collection_derived` (wywołanie akcji dostaje `ABI_ERR_OPERATION`, praca w tle pomija takie połączenie; panel nie jest resetowany). `validate_shell` wymaga zadeklarowanego, niepochodnego źródła (bez łańcuchów).

*Stan implementacji*: specyfikacja i wire (N2 P0, N3 P1); routing w Core (N2 P1a, `host_functions/ui.rs`); reguła ciągłości N3 i odmowa delt kolekcji pochodnych w Core (N3 P2, `CollectionTrack::apply` przez `CollectionDelta::continuity`); przeglądarka i liczenie kolekcji pochodnych - N3 P3a.

## 7. Stream channel

Tag space: `0x0300–0x03FF`.

Dla long-running operations: LLM token streaming, file uploads, video frame streams, search results pagination.

### 7.1 Stream lifecycle

| Tag | Name | Direction | Description |
|-----|------|-----------|-------------|
| 0x0301 | `StreamOpen` | initiator → peer | Otwiera stream, deklaruje kind |
| 0x0302 | `StreamAccepted` | peer → initiator | Echo `stream_id` z `StreamOpen` (peer akceptuje negocjację - brak remappingu id) |
| 0x0303 | `StreamRejected` | peer → initiator | Z error code |
| 0x0310 | `StreamChunk` | bidirectional | Payload chunk |
| 0x0311 | `StreamProgress` | producer → consumer | Optional progress hint (bytes/items/percentage) |
| 0x0320 | `StreamEnd` | producer → consumer | Normal end |
| 0x0321 | `StreamCancel` | bidirectional | Abort z reason |
| 0x0322 | `StreamError` | producer → consumer | Fatal stream error |

```
StreamKind (enum, tstr):
  "llm_token_stream" | "file_upload" | "file_download"
  | "video_frame_preview" | "search_results" | "custom"

StreamOpen:
  stream_id: u32                 (initiator-side unique)
  kind: StreamKind
  metadata: map<tstr, Value>     (kind-specific; for "custom" the addon-defined name lives here, e.g. metadata.custom_name)
  expected_total_bytes: u64 or null
  reliable: bool                 (default true; false → datagram-mode if supported)

StreamAccepted:
  stream_id: u32                 (echoes StreamOpen.stream_id - peer confirms negotiation; no remapping)

StreamRejected:
  stream_id: u32
  code: ErrorCode                (§16 whitelist)
  message: tstr                  (developer-facing, ≤ 256 chars)

StreamChunk:
  stream_id: u32
  sequence: u32                  (chunk index, monotonic, starts at 0)
  data: bstr                     (binary payload OR UTF-8 text for token streams encoded as bstr)
  end_of_stream: bool            (terminal chunk - equivalent to StreamEnd inline)

StreamProgress:
  stream_id: u32
  bytes_processed: u64 or absent (producer hint; absent when N/A)
  items_processed: u64 or absent (producer hint for item-oriented streams)
  percent: u8 or absent          (0..=100; producer hint when total known)
  message: tstr or absent        (≤ 256 chars; e.g. "indexing 2/5")

StreamEnd:
  stream_id: u32                 (terminal; no payload after this for the stream)

StreamCancel:
  stream_id: u32
  reason: tstr                   (developer-facing, ≤ 256 chars; localised UI rendered by addon)

StreamError:
  stream_id: u32
  code: ErrorCode                (§16 whitelist - typically Resource-class or Internal-class)
  message: tstr                  (developer-facing, ≤ 256 chars)
```

Streams są reliable by default. Datagram mode tylko jeśli capability `webtransport_datagrams` negotiated + sender explicit opt-in.

### 7.2 Flow control per stream

Każdy stream ma własny credit pool (default 32 chunks). Consumer wysyła `CreditGrant` per `stream_id` po przetworzeniu.

## 8. Slot ownership & validation

### 8.1 Owner registry (per session)

Core trzyma per-session state:

```
SessionState:
  session_id: bstr 16
  open_panels: map<(addon_id, panel_id), PanelOwnership>
  open_streams: map<u32, StreamOwnership>           (key = stream_id)
  rate_limit_buckets: map<(addon_id, category), TokenBucket>
  credit_pools: map<(direction, channel), CreditPool>

PanelOwnership:
  panel_epoch: u64                                  (assigned przez core w PanelOpen)
  state_revision: u64
  declared_slots: set<tstr>                         (z PanelShell.slots[].id)
  declared_actions: set<tstr>                       (z addon manifest declared_actions[panel_id])
  declared_event_publish: set<TopicPattern>
  declared_event_subscribe: set<TopicPattern>
```

**State namespace addressing:** state path NIE jest prefixowane addon/panel - wszystkie state paths są **relative do panel scope**. Core zapamiętuje że `(addon_id, panel_id)` ↔ logiczny namespace. Pełen kwalifikowany path (jeśli kiedyś potrzebny do logów/storage) jest `<addon_id>::<panel_id>::<path_segments>`, ale **w wire nigdy się nie pojawia**. Addon nie może wpłynąć na inny namespace bo wszystkie wiadomości od niego są tagged jego `addon_id`+`panel_id` w payload, validator weryfikuje że match z open_panels.

### 8.2 Validation rules (per message od addona)

Przy odbiorze każdej wiadomości z UI channel od addona przez core:

1. **CBOR Core Deterministic encoding check:** sortowanie kluczy, integer/float width, no indefinite-length, valid UTF-8, no unknown tags.
2. **Channel match:** payload tag jest w deklarowanym channel space (envelope.channel = 0x01 → tag 0x01XX).
3. **Payload schema match:** body pasuje do schema z catalog dla danego tagu.
4. **Panel exists:** dla messages z `(addon_id, panel_id)` w payload - para musi być w `open_panels`.
5. **Panel epoch match:** komunikat wywołania z akcji, `PanelOpen`, strumienia związanego przez akcję albo jego `on_complete` musi mieć `panel_epoch` = `PanelOwnership.panel_epoch` na połączeniu ze stempla. Inna epoka → komunikat odrzucony (`epoch_mismatch`, `ABI_ERR_OPERATION`, audit). Praca w tle (tick, zdarzenie) nie zna epok poszczególnych kart: host wpisuje epokę, którą panel ma u danego adresata.
6. **Slot ownership:** dla SlotContent/SlotClear/SlotShow/SlotHide: `slot_id` ∈ `declared_slots`.
7. **Action declared:** dla ActionAck: `action_id` ∈ `declared_actions` (Handler oraz pola `*action_id` komponentów z ich `lane`, §10.3).
8. **State path validity:** dla StatePatch/StateReset/initial_state w PanelShell: każdy StatePath ma ≥ 1 segment, ≤ 32 segments, pierwszy segment ≠ reserved root keys (`__system`, `__user`).
9. **State revision continuity:** rewizje nadaje host, nie addon (§6.4). Pod blokadą sesji adresata `StatePatch` dostaje `base_revision` = `PanelOwnership.state_revision` i `new_revision` = `base + 1`, a `StateSnapshot` i `StateReset` biorą następną rewizję. Wartości od addonu (wysyła 0) są nadpisywane, więc addon nie może spowodować niezgodności. Wiadomość stanu przed zarejestrowaną powłoką albo snapshot z `truncated: true` jest odrzucany bez zużycia rewizji.
10. **Event topic permission:** dla Event publish: `topic` matches one of `declared_event_publish` patterns (compiled).
11. **Local capabilities:** każdy `LocalAction` w drzewie handlerów (komponenty, szablony, statyczne fragmenty slotów, skróty) musi należeć do zbioru dozwolonego dla addonu (patrz §10.3). Zbiór nie jest stanem panelu ani sesji: Core liczy go per addon z manifestu i zgód administratora (`addon::permissions::approved_local_capabilities`). Manifest bez tabeli `[local_capabilities]` dostaje wszystkie akcje niewymagające zgody; tabela `[local_capabilities] declarations = ["confirm", "copy", ...]` (nazwy wire `LocalAction`) zawęża zbiór do wymienionych. Akcja wymagająca zgody - dziś tylko `copy` (zapis do schowka) - jest dozwolona dopiero, gdy administrator zatwierdzi uprawnienie addonu `ui.local.copy` (wiersz domyślny addonu w macierzy uprawnień); `confirm` i pozostałe akcje są włączone domyślnie. Komunikat z akcją spoza zbioru jest odrzucany w całości (`local_action_not_approved:<kind>`, `ABI_ERR_OPERATION`, audit).
12. **Structural limits:** patrz §9.
13. **Rate limit:** odpowiedni bucket dla kategorii operation.
14. **Audit:** każda violation kategorii A/B → `audit_log` z full context.

Frontend wykonuje **defensive subset** (envelope canonical, panel_epoch match, slot ownership, structural limits) jako defense in depth. Authoritative validation jest jednak po stronie core.

### 8.3 Reserved root state keys (per panel namespace)

State path jest **strukturalny** (typed segments). Validator porównuje **segments[0]** strict equality, nie prefix matching:

| segments[0] (type, value) | Status | Notes |
|---------------------------|--------|-------|
| `{ kind: "key", value: "__system" }` | RESERVED - read-only przez core | viewport, locale, theme, prefers_reduced_motion |
| `{ kind: "key", value: "__user" }` | RESERVED - read-only z user.profile.read permission | user_id, display_name, avatar_ref |
| `{ kind: "key", value: "__draft" }` | Writable z LocalAction + StatePatch | UI scratch (form drafts, modal open flags) |
| `{ kind: "key", value: "__optimistic" }` | Writable z LocalAction + StatePatch | optimistic mutations czekające na backend confirm |
| `{ kind: "key", value: "__committed" }` | Writable **wyłącznie** z StatePatch (backend) | server-side truth |
| `{ kind: "key", value: "__ui" }` | Writable **wyłącznie** przez klienta (LocalAction, `BindSpec::TwoWay`, Split) | stan widoku: zakładka, filtr, rozmiar panelu; addon ustawia wartości startowe w `PanelShell.ui` i odczytuje je tylko przez `Handler.include_state` |
| `{ kind: "key", value: "__item" }` | Tylko do odczytu, tylko w szablonie (§10.5) | element renderowany przez szablon; poza szablonem odrzucany |
| `{ kind: "key", value: "<any other>" }` | Writable z StatePatch | addon custom domain state |
| `{ kind: "index", value: N }` | Forbidden as root segment | state root jest map, nie array |

**Klucz literal "__system" w kontekście nie-root** (np. segments[1].value="__system") jest **dozwolony** - tylko root segment ma znaczenie reserved. Klucz literal `"__system.foo"` jako single segment (segments[0] = `{ kind: "key", value: "__system.foo" }`) NIE jest reserved (różny string), ale jest legalny addon namespace key. Validator porównuje byte-exact string equality `value == "__system"`, NIE prefix matching.

Próba write/delete na zarezerwowanej top-level key z disallowed source → `Error{ReservedNamespace}` + audit (B class).

Nazwy korzeni są w `tentaflow_sdk_spec::protocol::ui::bind::roots`, a korzenie zapisywalne lokalnie w `LOCAL_WRITABLE_ROOTS` (`__draft`, `__optimistic`, `__ui`). `__ui` nie jest czyszczony przez `StateSnapshot`/`StateReset` ani przez ponowne `PanelShell`; ścieżki z `UiDecl.persist` klient zapisuje w `localStorage` (klucz: serwer, użytkownik, addon, panel).

### 8.4 Reserved slot ids

W global slot space (cross-panel):
- `__shell:*` - core's own UI chrome (sidebar, breadcrumbs, header). Addon NIGDY nie deklaruje slot z tym prefiksem. PanelShell z takim slot_id → reject w handshake.

## 9. Strukturalne limity

Limity są **enforce'owane po stronie core'a** dla każdej wiadomości od addona. Nadprzekroczenie → reject z `Error{StructuralLimit, limit_name: ...}`.

| Limit | Default | Notes |
|-------|---------|-------|
| `max_message_bytes` | 1 MB | po CBOR encode |
| `max_component_depth` | 64 | drzewo komponentów |
| `max_components_per_fragment` | 1000 | total nodes w jednym SlotContent |
| `max_string_bytes` | 16384 | dowolny pojedynczy string field |
| `max_array_length` | 4096 | dowolna array (poza state patches i list bindings) |
| `max_map_entries` | 1024 | dowolna map |
| `max_state_patch_ops` | 256 | per StatePatch |
| `max_state_path_segments` | 32 | depth w StatePath |
| `max_commands_per_message` | 32 | initial_commands lub ActionAck side-effects |
| `max_handlers_per_component` | 16 | event handlers na komponencie |
| `max_local_handler_depth` | 8 | zagnieżdżenie Confirm.then, Sequence, Debounce.then |
| `max_local_handler_steps` | 16 | total steps w jednym handler tree |
| `max_concurrent_streams_per_addon` | 16 | open streams |
| `max_stream_chunk_bytes` | 64 KB | per chunk |
| `max_open_panels_per_addon` | 8 | per session |

Server limits są **advertised w ProtocolWelcome**. SDK MUST respektować (validate przed wysłaniem) - addon dostaje błąd lokalnie zamiast remote rejection.

## 10. Komponenty (Component type)

`Component` to **discriminated union** wszystkich UI primitives. Reprezentacja CBOR: **map z fields** keyed by **integer** (compact):

```
Component (CBOR map):
  0: tag           (u16, stable component discriminant)
  1: id            (tstr, unique within panel - MUST be set)
  2: fields        (map<u8, Value>, type-specific schema)
  3: handlers      (map<EventKind, Handler> or absent)
  4: bind          (BindSpec or absent)
  5: a11y          (Accessibility or absent)
  6: visibility    (Visibility or absent)
  7: test_id       (tstr or absent - for e2e tests, NOT exposed to user)
```

Pełne schemy każdego komponentu w `ADDON_UI_COMPONENT_CATALOG_v1.md`.

### 10.1 Tag space (high byte = category)

| Range | Category |
|-------|----------|
| 0x0000–0x00FF | Structured molecules (Header, PageHeader, EmptyState, AppShell, ...) |
| 0x0100–0x01FF | Layout primitives (Flex, Grid, Stack, Cluster, Card, Divider, Spacer, ...) |
| 0x0200–0x02FF | Data display (Text, Heading, StatCard, Table, List, Tree, Timeline, Heatmap, Chart, ...) |
| 0x0300–0x03FF | Form (Input, Textarea, Select, Combobox, Toggle, Checkbox, DatePicker, FileInput, ...) |
| 0x0400–0x04FF | Action (Button, IconButton, MenuButton, ButtonGroup, Link, SegmentedControl, ...) |
| 0x0500–0x05FF | Feedback (Alert, Toast, Modal, Drawer, Popover, Tooltip, Banner, Skeleton, Spinner, ...) |
| 0x0600–0x06FF | Specialized (VideoStream, Canvas2D, WebGLSurface, WGPUSurface, MapView, CodeEditor, RichText, ...) |
| 0x0700–0x07FF | Domain-specific (PermissionMatrix, NetworkRuleEditor, RelationGraph, AlarmFeed, ...) |
| 0x0F00–0x0FFF | Reserved for future / experimental (private addons may use w/o stability guarantee) |

### 10.2 Accessibility, visibility, bindings

Canonical Accessibility i Visibility - patrz catalog §1.5. Wszystkie pola opcjonalne, używają `BindRef<...>` dla wartości które mogą być dynamiczne. Schemy:

```
Accessibility:
  role: tstr or null
  label: BindRef<tstr> or null
  label_for: tstr or null
  described_by: tstr or null
  live: LiveRegion or null
  expanded: BindRef<bool> or null
  disabled: BindRef<bool> or null
  required: BindRef<bool> or null
  invalid: BindRef<bool> or null
  pressed: BindRef<bool> or null
  selected: BindRef<bool> or null

Visibility:
  visible: BindRef<bool> or null     (default true)
  display_above_breakpoint: Breakpoint or null
  display_below_breakpoint: Breakpoint or null
  hidden_for_assistive: bool         (aria-hidden)

BindSpec (canonical definicja - wykorzystywana w obu dokumentach, patrz catalog §1.4):
  - { kind: "text", path: StatePath, format: ValueFormat or null }
  - { kind: "attr", name: tstr, path: StatePath }
  - { kind: "class_toggle", class_name: tstr, path: StatePath, negate: bool }
  - { kind: "show", path: StatePath, negate: bool }
  - { kind: "list", path: StatePath, item_template_id: tstr, key_field: tstr or null }
  - { kind: "two_way", path: StatePath }                         (form fields)

Wariant `formatted` z wcześniejszych draftów został scalony z `text { format }`.
```

### 10.3 Handlers

```
Handler (discriminated union):
  - Local(LocalAction)
  - Client {                                                     (dyskryminator 3; kod klienta addonu, §22)
      handler: tstr,                                             (nazwa `#[client]`, `[a-z0-9_]{1,64}`)
      params: map<tstr, Value>,
      include_state: array<StatePath> or absent                  (jak w Backend)
    }
  - Backend {
      action_id: tstr,
      params: map<tstr, Value>,
      optimistic: array<PatchOp> or absent,                      (subset of §6.4 StatePatch.ops; addon_id/panel_id/panel_epoch are implicit from the panel hosting the Component, not re-embedded)
      on_failure: FailurePolicy,
      lane: ActionLane or absent,                                (absent = "serial")
      include_state: array<StatePath> or absent                  (absent = []; only `__ui` paths, max 16)
    }
  - Both {
      action_id: tstr,
      params: map<tstr, Value>,
      optimistic: array<PatchOp>,                                (required; same shape as Backend.optimistic)
      on_failure: FailurePolicy,                                 (default RevertOptimistic)
      lane: ActionLane or absent,                                (absent = "serial")
      include_state: array<StatePath> or absent                  (absent = []; only `__ui` paths, max 16)
    }

include_state: klient dodaje do `params` akcji bieżące wartości tych ścieżek `__ui`
  (klucz = ścieżka), gdy ją wysyła - jedyna droga stanu widoku do addonu. Klucz
  "include_state" jest najdłuższy, więc w kanonicznej mapie stoi ostatni; encoder
  pomija go dla pustej listy (bajty handlera bez niego są identyczne jak przed N2),
  decoder przyjmuje jawną pustą tablicę i odrzuca klucz na handlerze "local".

optimistic (Backend i Both): wyłącznie `set`, `delete` i `merge_map`. Klient cofa
  przewidywanie, przywracając migawkę dotkniętej ścieżki, co jest dokładne tylko dla
  operacji, które podmieniają albo usuwają wartość pod ścieżką. Ścieżka nie może być
  pusta ani zaczynać się od `__system`, `__user`, `__ui`, `__item`.

ActionLane (tstr): "serial" | "latest" | "stream"
  Tor wykonania akcji jednego użytkownika na jednym panelu: "serial" kolejno,
  "latest" zostawia najnowsze wywołanie tej samej akcji z tego samego połączenia i wypiera
  starsze (ActionAck z ErrorCode ActionSuperseded), "stream" wypiera tak samo i jest torem
  długiej pracy prowadzonej przez Core. Szczegóły i limity: §6.5.1.
  Encoder pomija klucz dla "serial"; decoder przyjmuje jawne "serial", odrzuca nieznaną wartość.

Akcje w polach deklaratywnych komponentów. Osiem komponentów emituje akcję
backendową bez Handler, z pola `*action_id` (renderer wysyła ją sam). Każdy z nich
ma opcjonalne pole `lane: ActionLane` pod następnym wolnym kluczem; brak pola =
"serial" i klucz nie trafia na wire, jak przy Handler:

  Komponent            pole akcji             klucz lane
  FileInput    0x0318  upload_action_id (7)   10
  SearchBox    0x0307  on_search_action_id (5) 6
  MentionInput 0x0309  mention_action_id (3)  5
  Combobox     0x0305  remote_action_id (13)  14
  Autocomplete 0x0306  remote_action_id (1)   7
  Toast        0x0504  action_id (5)          6
  CodeEditor   0x0607  linting_action_id (12) 13
  AudioCapture 0x0612  action_id (0)          9

Core rejestruje taką akcję w `declared_actions` panelu z torem z pola `lane`. Ta sama
akcja zadeklarowana kilka razy (Handler, pole komponentu, kolejny SlotContent) ma tor
z deklaracji odczytanej jako ostatnia.

FailurePolicy (discriminated union):
  - { kind: "toast" }                                            (renderer shows Critical toast, addon-supplied default copy)
  - { kind: "revert_optimistic" }                                (rollback the optimistic patch)
  - { kind: "custom", action: LocalAction }                      (run a local action on failure)

StateCondition (discriminated union, non-recursive - keep simple so renderer evaluation stays branchless):
  - { kind: "is_truthy", path: StatePath }                       (non-null, non-zero, non-empty-string, non-empty-array)
  - { kind: "is_falsy",  path: StatePath }                       (null, 0, "", [], false)
  - { kind: "equals",     path: StatePath, value: Value }
  - { kind: "not_equals", path: StatePath, value: Value }
  - { kind: "equals_path",     path: StatePath, other: StatePath }   (porównuje dwie wartości stanu)
  - { kind: "not_equals_path", path: StatePath, other: StatePath }

LocalAction (discriminated union, capability-gated):
  - ShowModal(tstr)                                              (slot_id of Modal owned by this addon)
  - HideModal(tstr)
  - ToggleSlot(tstr)                                             (show if hidden / hide if shown)
  - SetState { path: StatePath, value: Value }                   (path MUST satisfy §10.3.1 restrictions)
  - DeleteState { path: StatePath }                              (path MUST satisfy §10.3.1 restrictions)
  - Toggle(StatePath)                                            (path MUST satisfy §10.3.1 restrictions; flips bool)
  - Increment { path: StatePath, delta: i64 }                    (path MUST satisfy §10.3.1 restrictions)
  - Navigate(tstr)                                               (panel_id within addon)
  - Focus(tstr)
  - Scroll { component_id: tstr, behavior: ScrollBehavior }
  - Copy(tstr)                                                   (literal value or "<bind:path>" templated; requires user_gesture)
  - Confirm {
      title: tstr,
      message: tstr,
      destructive: bool,
      then: Handler                                              (executed if user confirms; bounded depth)
    }
  - Validate {
      field_component_id: tstr,
      rules: array<ValidationRule>,
      on_invalid: LocalAction                                    (typically SetState marking error)
    }
  - Debounce { ms: u32, then: Handler }                          (ms ≤ 5000)
  - Sequence(array<Handler>)                                     (max 8 items)
  - Conditional {
      when: StateCondition,                                      (simple bool expr against state)
      then: Handler,
      else: Handler or null
    }
  - Noop
  - ListAdd {                                                    (kind "list_add")
      path: StatePath,                                           (tablica; ścieżka jak SetState)
      value: BindRef,                                            (literal albo bound, także `__item` w szablonie)
      max_len: u32,                                              (1..=256, LIST_MAX_LEN)
      select_path: StatePath or absent                           (po dodaniu zapisuje tam id wyboru `value`)
    }
  - ListRemove { path: StatePath, value: BindRef, select_path: StatePath or absent }   (kind "list_remove")
  - ListMove { path: StatePath, value: BindRef, delta: i64 }     (kind "list_move")
  - FlushDebounce                                                (kind "flush_debounce", bez pól)
  - ListReplace {                                                (kind "list_replace")
      path: StatePath,
      old: BindRef,                                              (element do zastąpienia, np. id aktywnej karty)
      value: BindRef,
      max_len: u32,                                              (1..=256, jak w ListAdd)
      select_path: StatePath or absent
    }
```

**`flush_debounce`** uruchamia od razu każdy `Debounce` panelu, który czeka na swój czas, zamiast po opóźnieniu; `Debounce`, który nie czeka, pozostaje bez zmian. Służy skrótowi zapisu (`Mod+S`): oczekująca zmiana pola idzie do backendu natychmiast, jednym wywołaniem, bez drugiego zapisu po upływie opóźnienia.

**Operacje na liście** (N3, karty notatek i podobne listy w `__ui`). Wartość to `BindRef` `literal`, `bound` albo `record` (§10.6.1); wartość null nic nie robi, tak samo rekord, którego pole `id` rozwiązuje się do null. Dwie mapy, z których każda ma tekstowe pole `id`, są tym samym elementem, gdy ich `id` są równe; wszystkie inne pary porównuje się głęboką równością CBOR. **Id wyboru** elementu to jego `id` (mapa z tekstowym `id`) albo sam element; tę wartość zapisuje `select_path` i tę porównuje `List.selected_path`. Ścieżka bez tablicy liczy się jako pusta tablica.
- `list_add`: dodaje na koniec, jeśli tego samego elementu jeszcze nie ma; gdy długość przekroczyłaby `max_len`, usuwa najstarsze elementy z początku. Z `select_path` zapisuje tam id wyboru także wtedy, gdy element już był (otwórz i aktywuj kartę).
- `list_remove`: usuwa każdy ten sam element. Z `select_path`: jeśli wskazywała id wyboru usuwanego elementu, przechodzi na element, który zajął jego miejsce, w przeciwnym razie na poprzedni, a przy pustej tablicy jest usuwana (zamknięcie aktywnej karty).
- `list_move`: przesuwa pierwszy równy element o `delta` pozycji, z obcięciem do końców tablicy; brak elementu nic nie robi.
- `list_replace` (otwórz w bieżącej karcie): gdy `value` już jest w tablicy, nic się nie przesuwa; w przeciwnym razie pierwszy element ten sam co `old` zostaje zastąpiony przez `value` na swojej pozycji; gdy `old` nie ma w tablicy albo rozwiązuje się do null, działa dokładnie jak `list_add` z `max_len`. Z `select_path` zapisuje tam id wyboru `value` w każdym z tych przypadków. Null `value` nic nie robi.
- Kanoniczna kolejność kluczy: `kind, path, value, max_len, select_path` (`list_add`), `kind, path, value, select_path` (`list_remove`), `kind, path, delta, value` (`list_move`), `kind, path, old, value, max_len, select_path` (`list_replace`); `select_path` pomijane, gdy brak.
- `path` i `select_path` podlegają regułom zapisu lokalnego (§10.3.1). `Handler::validate` odrzuca `max_len` spoza 1..=256 (`ListMaxLen`) i wartość (także `old`) innego rodzaju niż literal/bound/record (`ListValue`).

**Local handler limits (enforced w validator):**
- Total recursion depth ≤ 8 (Sequence/Confirm/Conditional/Debounce nesting)
- Total steps in tree ≤ 16
- `Copy` wymaga `user_gesture: true` at outermost handler invocation. Local handlers nie zawierają `NavigateExternal` - external navigation jest zawsze backend `Command::NavigateExternal` (security check w core).
- `Sequence` max 8 items; recursive Sequence prohibited (linear chains only - sticky check: a Sequence anywhere in the subtree of an outer Sequence is rejected, including across Confirm/Debounce/Conditional then/else)
- Cycles are structurally impossible (Handler is an owned tree of `Box` nodes, no shared references), so no runtime cycle detection is needed

**Reguły ścieżek** sprawdza `Handler::validate_paths()` (oraz `LocalAction::validate_paths()` dla pól `local_action`), rekurencyjnie przez Confirm, Debounce, Sequence, Conditional, `Validate.on_invalid` i `FailurePolicy::Custom`. Błędy: `HandlerPathError::{LocalWriteOutsideLocalRoots, IncludeStateOutsideUi, IncludeStateTooMany, OptimisticOpNotAllowed, OptimisticPathReserved}`. Limity rozmiaru zostają w `Handler::validate()`; Core wywołuje obie.

#### 10.3.1 Local handler capability matrix

Manifest addonu deklaruje na poziomie addonu, których wariantów `LocalAction` używa w handlerach. Nazwy to nazwy wire (snake_case):

```toml
[local_capabilities]
declarations = [
  "show_modal", "hide_modal", "toggle_slot",
  "set_state", "delete_state", "toggle", "increment",
  "navigate", "focus", "scroll",
  "validate", "debounce", "sequence", "conditional", "noop",
  "list_add", "list_remove", "list_move", "flush_debounce", "list_replace",
  "confirm",
  "copy",            # wymaga zgody administratora
]
```

- Nieznana nazwa, duplikat albo inny klucz w tabeli odrzuca manifest.
- Bez sekcji addon ma wszystkie warianty niewymagające zgody. Z sekcją: tylko wymienione.
- `confirm` jest dostępny bez zgody (decyzja właściciela N2).
- `copy` (zapis do schowka) wymaga zgody: deklaracja tworzy wpis `ui.local.copy` w katalogu uprawnień addonu, a zgodą jest wiersz domyślny addonu w macierzy uprawnień (`allow`). Bez zgody wariant jest niedozwolony.
- Core udostępnia wynik jako `approved_local_capabilities(addon_id) -> HashSet<LocalActionKind>` (brak danych = warianty niewymagające zgody, `copy` zamknięte).

Warianty spoza zbioru są **forbidden** dla paneli addonu. Validator odrzuca PanelShell/SlotContent zawierający fragment z niedozwoloną akcją lokalną.

**SetState/DeleteState/Toggle/Increment/ListAdd/ListRemove/ListMove path restrictions (strict segment[0] check, byte-exact; także `select_path`):**
- Allowed: `segments[0] == { kind: "key", value: "__draft" }` - UI scratch (form drafts, modal open flags, expand state)
- Allowed: `segments[0] == { kind: "key", value: "__optimistic" }` - optimistic state przed backend confirm
- Allowed: `segments[0] == { kind: "key", value: "__ui" }` - stan widoku należący do klienta (§8.3)
- Forbidden: any other `segments[0]` value (włącznie z addon-domain keys, `__committed` i `__item`)

Path do `__committed` jest writable **wyłącznie** przez StatePatch od backend (addon). LocalAction modyfikacja → `Error{PathOwnershipViolation}` w validatorze.

State convention per panel (recommended; validator enforce'uje tylko reserved keys z §8.3):
- root key `__draft` - local UI scratch (cleared on PanelClose)
- root key `__optimistic` - optimistic state (cleared after matching ActionAck arrives)
- root key `__committed` - authoritative state (mutated by StatePatch from addon backend)
- root key `__ui` - stan widoku klienta (nie czyszczony przez snapshot/reset; opcjonalnie trwały)
- root keys `__system`, `__user` - reserved (§8.3)
- inne root keys - addon custom domain (writable przez StatePatch only)

### 10.4 Tone, Variant, Density tokens

```
Tone (enum):                     Neutral | Primary | Success | Warning | Critical | Info | Muted
ButtonVariant (enum):            Primary | Secondary | Tertiary | Ghost | Destructive | Link
ButtonIconPosition (enum):       Leading | Top
BadgeVariant (enum):             Solid | Soft | Outline | Pulse | Dot
ChipVariant (enum):              Solid | Soft | Outline | Removable | Selectable | Toggle
Density (enum):                  Compact | Default | Comfortable
Spacing (enum):                  Zero | Xxs | Xs | Sm | Md | Lg | Xl | Xxl     (mapuje na 0/2/4/8/12/16/24/32 px)
TextStyle (enum):                Display | Title | H1 | H2 | H3 | H4 | BodyLg | Body | BodyStrong | Caption | Overline | Code | Mono | Quote
RadiusToken (enum):              None | Xs | Sm | Md | Lg | Xl | Pill | Circle
ShadowToken (enum):              None | Subtle | Medium | Elevated | Floating
BorderToken (enum):              None | Hairline | Thin | Strong | Accent(Tone)
Breakpoint (enum):                Xs | Sm | Md | Lg | Xl | Xxl                   (640/768/1024/1280/1536/1920 px)
IconName (enum):                  Camera | Cpu | AlertTriangle | Globe | ... (~200 named icons, exhaustive list w catalog)
IconSize (enum):                  Xs | Sm | Md | Lg | Xl                          (12/16/20/24/32 px)
ScrollBehavior (enum):            Auto | Smooth | Instant
DrawerSide (enum):                Left | Right | Top | Bottom
NavigateTarget (enum):            NewTab | SameTab | SystemBrowser                (mobile mapping)
LiveRegion (enum):                Off | Polite | Assertive
ValueFormat (discriminated union; authoritative schema in catalog §1.3):
  - { kind: "number",   decimals: u8, thousands_sep: bool }
  - { kind: "currency", code: tstr }                                             (ISO 4217)
  - { kind: "percent",  decimals: u8 }
  - { kind: "bytes",    base: BytesBase }                                        (BytesBase: "1000" | "1024")
  - { kind: "duration", style: DurationStyle }                                   ("short" | "long" | "stopwatch")
  - { kind: "date",     style: DateStyle }                                       ("short" | "medium" | "long" | "full")
  - { kind: "time",     style: TimeStyle }                                       ("short" | "medium" | "long")
  - { kind: "datetime", style: DateTimeStyle }                                   ("short" | "medium" | "long" | "full" | "compact")
  - { kind: "relative" }                                                         ("2 minutes ago")
  - { kind: "plain" }                                                            (no format)
```

### 10.5 Templates

`PanelShell.templates` (klucz 8) to rejestr drzew komponentów tworzonych per element:

```
TemplateDecl:
  id: tstr                       (unikalny w panelu)
  root: Component
```

Odwołują się do niego `List.item_template_id`, `TabItem.content_template_id`, `Table.expanded_row_template_id`, `TableColumn.template_id` (dla `render: "custom_template"`) i `BindSpec::List.item_template_id`. Każde odwołanie musi wskazywać zadeklarowany szablon (`validate_shell`). Wewnątrz szablonu ścieżki zaczynające się od `__item` są względne wobec renderowanego elementu i służą wyłącznie do odczytu; poza szablonem są odrzucane. Limit: 64 szablony na panel.

### 10.6 i18n

```
BindRef::I18n { kind: "i18n", key: tstr, args: array<I18nArg> or absent }
I18nArg: { 0: name: tstr, 1: value: BindRef }

I18nTable (PanelShell.i18n, klucz 10):
  locale: tstr                   (BCP 47; żądany albo wybrany przez Core fallback)
  texts: map<tstr, tstr>         (kanoniczny porządek kluczy, unikalne klucze, ≤ 4096 wpisów)
```

- Klucz: `[A-Za-z0-9_.-]{1,128}`; nazwa argumentu: `[a-z0-9_]{1,32}`, unikalna; najwyżej 8 argumentów. Argument jest literałem, ścieżką albo odwołaniem do kolekcji (§10.7, np. licznik w „Kosz {count}”), nigdy kolejną referencją i18n, więc rozwiązanie ma jeden poziom.
- Tekst używa `{name}` oraz form mnogich `{name|jeden|kilka|wiele}` (liczba form wg reguł języka).
- Tabelę wypełnia Core z pakietu addonu dla `PanelOpenContext.locale` i nadpisuje to, co przysłał addon. Encoder `BindRef` emituje `args` tylko dla niepustej listy.

#### 10.6.1 `match` i `record`

```
BindRef::Match  { on: BindRef, kind: "match", cases: array<MatchCase>, otherwise: BindRef }
MatchCase:      { 0: when: Value, 1: then: BindRef }
BindRef::Record { kind: "record", fields: array<RecordField> }
RecordField:    { 0: name: tstr, 1: value: BindRef }
```

- `match`: wynikiem jest `then` pierwszego przypadku, którego `when` równa się wartości `on`, a gdy żaden nie pasuje - `otherwise`. `when` to null, bool, liczba całkowita albo tekst (1..=16 przypadków, `MATCH_MAX_CASES`, bez powtórzeń); null pasuje także do wartości nieobecnej (ładująca się kolekcja, brak ścieżki), liczby całkowite porównuje się po wartości. `on` nie jest i18n ani kolejnym `match`; `then` i `otherwise` mogą być dowolnym `BindRef`, w tym `match` do głębokości 3 (`MATCH_MAX_DEPTH`). Przykład: etykieta karty według rodzaju - tekst i18n dla „Szukaj” i „Graf”, tytuł notatki z `collection_field`, a dla szkicu (tytuł null) osobny klucz. Także widoczność panelu według aktywnej karty.
- `record`: mapa `{name: wartość}` złożona przy rozwiązaniu, np. element karty `{id, kind}` dla `list_add`. 1..=16 pól (`RECORD_MAX_FIELDS`), nazwy jak nazwy argumentów i18n, unikalne i nie zaczynające się od `__` (np. `__proto__`; przeglądarka i tak buduje mapę bez prototypu), wartości tylko literal albo bound.
- Kanoniczna kolejność kluczy: `on, kind, cases, otherwise` oraz `kind, fields`. Argumenty i18n nie przyjmują `match` ani `record`. Walidacja: `BindRef::validate_collection_ref()`; odwołania do kolekcji wewnątrz `match` są zbierane jak każde inne.

**Tabele w pakiecie.** Pakiet niesie `i18n/<locale>.json`: płaski obiekt `{ "klucz": "tekst" }`, najwyżej 4096 wpisów, tekst ≤ 16 384 B, plik ≤ 256 KiB, bez duplikatów kluczy i wartości innych niż tekst; tag locale z małych liter i cyfr (subtagi 1-8 znaków łączone `-`, ≤ 35 B). Core wybiera kolejno dokładny tag, sam język (`pt-br` → `pt`) i `en`, a brakujące klucze uzupełnia z `en.json`. Addon wbudowany z katalogiem `i18n/` musi mieć wszystkie pięć języków dashboardu (`de`, `en`, `es`, `fr`, `pl`) z identycznym zbiorem kluczy, inaczej build się nie powiedzie. Addon zewnętrzny może mieć dowolny podzbiór. Tabele wchodzą do `bundle_hash`, więc zmiana tekstu w addonie wbudowanym wymaga ponownego zatwierdzenia addonu.

### 10.7 List query

`List` (0x0212) ma klucze 7-11: `collection_id`, `query`, `row_height_px`, `selected_path`, `orientation`. Elementy pochodzą dokładnie z jednego źródła: tablicy pod `items_path` albo kolekcji (wtedy `items_path` jest pustą ścieżką).

```
CollectionQuery:
  0: conditions: array<QueryCondition>      (≤ 16, łączone AND)
  1: sort: array<QuerySortKey>              (≤ 4; "id" zawsze dochodzi jako ostatni klucz rozstrzygający)
  2: text_fields: array<tstr>               (≤ 8; razem z `text`)
  3: text: BindRef or absent
  4: sort_presets: array<QuerySortPreset>   (N3; ≤ 8; pomijane gdy puste)
  5: sort_preset_path: StatePath or absent  (N3; ścieżka `__ui`; razem z `sort_presets`)
QueryCondition:  { 0: field: tstr, 1: op: QueryOp, 2: value: BindRef }
QuerySortKey:    { 0: field: tstr, 1: direction: SortDirection }
QuerySortPreset: { 0: id: tstr ([a-z0-9_-]{1,64}, unikalny), 1: sort: array<QuerySortKey> (1..=4) }
QueryOp: "eq" | "ne" | "lt" | "lte" | "gt" | "gte" | "in" | "contains" | "prefix"
```

**Presety sortowania**: klient stosuje preset, którego `id` jest wartością pod `sort_preset_path` (pisze ją np. menu listy przez `SetState`); gdy wartości brak, jest null albo nie wskazuje presetu, obowiązuje `sort`. Klucz `id` zawsze rozstrzyga remisy. Bez presetów zapytanie ma bajty sprzed N3.

**`List.selected_path`** (klucz 10, ścieżka `__ui`): id zaznaczonego elementu (`id` elementu-mapy albo sam element tekstowy). Klient podświetla ten wiersz; gdy lista ma fokus, ArrowUp / ArrowDown przesuwają zaznaczenie po kolejności wyświetlania (po `query`), a Enter wywołuje `item_click` (`{id, index}`) dla zaznaczonego elementu. Kliknięcie zapisuje ścieżkę przed `item_click`, więc handler może odczytać klikniętą wartość z `selected_path`. Wszystko dzieje się w przeglądarce, bez ramki do addonu.

**`List.orientation`** (klucz 11, `"vertical"` | `"horizontal"`, pomijany gdy brak = pionowa): lista pozioma układa wiersze w rząd, a z `selected_path` jest paskiem kart - kontener ma rolę `tablist` z `aria-orientation="horizontal"`, wiersze rolę `tab`, ArrowLeft / ArrowRight (odwrócone w RTL), Home i End przesuwają zaznaczenie. Karty aktywują się przy zaznaczeniu (automatyczna aktywacja WAI-ARIA): każde przesunięcie zapisuje `selected_path` i od razu wywołuje `item_click`, tak jak kliknięcie, więc otwarty widok zawsze należy do podświetlonej karty; Enter niczego nie dodaje. Lista pionowa bez zmian: strzałki tylko zaznaczają, Enter wywołuje `item_click`. Karta nie zawiera kontrolki osiągalnej Tabem: kontrolki w niej (przycisk zamknięcia) dostają `tabindex=-1` i `aria-hidden`, mysz nadal je klika, a Delete na zaznaczonej karcie klika jej jedyną kontrolkę (karta ma wtedy `aria-keyshortcuts="Delete"`). Lista pozioma nie jest wirtualizowana (`List::validate` odrzuca ją razem z `virtualize`).

**`item_aux_click`** (`EventKind` 80, tylko `List`): Ctrl+klik (Cmd+klik na macOS) albo klik środkowym przyciskiem (`auxclick`, `button == 1`) w wierszu. Tak jak kliknięcie najpierw zapisuje `selected_path`, potem wywołuje handler `item_aux_click` z `{id, index}`; zwykły klik dalej wywołuje `item_click`. Typowo zwykły klik otwiera element w bieżącej karcie (`list_replace`), a ten - w nowej (`list_add`). Lista bez handlera `item_aux_click` traktuje taki klik jak zwykły (`item_click`). Kontrolka w wierszu nie wywołuje go tak samo jak `item_click`. Klawiatura go nie wywołuje.

**Kontrolka w wierszu.** Kliknięcie przycisku albo innej interaktywnej kontrolki wewnątrz wiersza (np. zamknięcie karty) wywołuje wyłącznie jej własny handler: nie zmienia `selected_path` i nie wywołuje `item_click` listy, w obu orientacjach.

**Odwołania do kolekcji w `BindRef`** (N3):

```
BindRef::CollectionCount { kind: "collection_count", conditions: array<QueryCondition> or absent, collection_id: tstr }
BindRef::CollectionField { kind: "collection_field", field: tstr, id_path: StatePath, collection_id: tstr }
```

- `collection_count`: liczba elementów kolekcji spełniających wszystkie warunki (reguły jak w `CollectionQuery.conditions`, warunek z wartością null wyłączony). Null, dopóki kolekcja się ładuje, więc licznik nie pokazuje częściowej liczby. `conditions` pomijane, gdy puste (liczba wszystkich).
- `collection_field`: pole najwyższego poziomu `field` elementu kolekcji o `id` równym wartości pod `id_path` (ścieżka `__ui`, w szablonie także `__item`). Null, gdy id nie ma albo element nie jest trzymany. Przykład: tytuł karty z `__ui.tabs` przed odpowiedzią backendu.
- Kanoniczna kolejność kluczy: `kind, conditions, collection_id` oraz `kind, field, id_path, collection_id`. Walidacja: `BindRef::validate_collection_ref()` (id kolekcji `[a-z0-9_-]{1,64}`, pole 1..64 B, niepusta `id_path`, warunki ≤ 16 z wartościami literal/bound - odwołanie nie zagnieżdża innego odwołania ani i18n). Kolekcja musi być zadeklarowana (`validate_shell`, `RefKind::Collection`).

Wartość warunku (zapytanie listy, `collection_count`, `derive`, źródło palety; jedna reguła `validate_condition_value`) to literal, bound albo `collection_field` z `id_path` pod `__ui`, np. `folder_id in collection_field(folders, __ui.folder, "subtree")`; `text` zapytania to literal albo bound. Wartość rozwiązuje się raz na ewaluację, nie per element, a wynik zależny od `collection_field` liczy się od nowa przy zmianie kolekcji źródłowej, nie tylko ścieżki `__ui`. Lista `in` ma najwyżej 2048 wartości (`QUERY_MAX_IN_VALUES`) i jest dopasowywana przez zbiór haszujący; dłuższa nie dopasowuje niczego. Warunek, którego wartość rozwiązuje się do null, jest wyłączony. Porównania tekstu, `contains` i `prefix` działają na tekście złożonym tabelą `tentaflow_sdk_spec::fold::FOLD_TABLE` (w przeglądarce `foldTable()` z protocol-wasm): "Żółw" i "zolw" są równe.

### 10.8 Shortcuts

```
ShortcutDecl (PanelShell.shortcuts, klucz 11):
  0: chord: tstr                 ("[Mod+][Alt+][Shift+]<klawisz>")
  1: handler: Handler
  2: in_editable: bool           (N3; pomijane gdy false)
```

Skrót domyślnie nie działa, gdy fokus jest w polu edycyjnym (chyba że akord ma `Mod`). `in_editable = true` (N3) sprawia, że akord działa także w polu edycyjnym, np. `Escape` wychodzi z trybu skupienia z `Textarea`. Dozwolone tylko dla akordu, który nie pisze ani nie edytuje tekstu: z `Mod` (bez zmiany zachowania) albo z klawiszem `Escape` lub `F1`-`F12`; inne (`Shift+A`, `Alt+ArrowUp`) `ShortcutDecl::validate` odrzuca (`ChordError::TypesInEditable`, w Core `shortcut_chord`). Klient wywołuje `preventDefault` tylko wtedy, gdy handler coś zrobił (np. przełączenie zmieniło stan); inaczej klawisz zachowuje domyślne działanie pola.

`Mod` to Ctrl na Windows/Linux i Cmd na macOS. Klawisz: `A`-`Z`, `0`-`9` albo nazwa (`Enter`, `Escape`, `Space`, `Tab`, `Backspace`, `Delete`, strzałki, `Home`, `End`, `PageUp`, `PageDown`, `Slash`, `Comma`, `Period`, `BracketLeft`, `BracketRight`, `Backslash` (N3), `F1`-`F12`). Bez modyfikatora wolno użyć tylko `Escape` i `F1`-`F12`. Akordy dashboardu i przeglądarki (`RESERVED_CHORDS`, np. `Mod+K`) są odrzucane. Limit: 32 skróty na panel, bez powtórzeń. Handler podlega tym samym regułom co handler komponentu.

### 10.9 Walidacja drzewa

`tentaflow_sdk_spec::protocol::ui::walk` przechodzi drzewo według rejestru schematu (`ALL_COMPONENTS`, `ALL_INLINE_STRUCTS`, `ALL_TAGGED_UNIONS`) i odwiedza każdy handler zdarzenia, pola `Inline<Handler>` i `Inline<LocalAction>` (np. `SidebarItem.local_action`, `BreadcrumbItem.local_action`), ścieżki stanu z ich użyciem (`PathUse`), `BindRef`, odwołania do szablonów i kolekcji oraz akcje z pól `*action_id`.

- `walk_component(root, in_template, &mut visitor)` / `walk_handler` - trait `TreeVisitor` z pustymi domyślnymi metodami.
- `walk_shell(&PanelShell, &mut visitor)` (N3) - cała powłoka w jednym przejściu i w kolejności czytania przez Core: layout, statyczne fragmenty slotów, szablony (`__item` dozwolone), handlery skrótów, źródła kolekcji pochodnych, paleta (handlery źródeł i sekcji backendu jak treść szablonu, akcja sekcji backendu przez `declared_action` na torze `latest`). Odwołania `collection_count`/`collection_field` zgłasza jako `RefKind::Collection`, a ich ścieżki jako `PathUse::Read`; operacje na liście zgłaszają `path`/`select_path` jako `PathUse::LocalWrite`.
- `validate_tree(root, TreeScope)` - limity §9 (głębokość 64, 1000 komponentów), znane tagi i pola, unikalne id rodzeństwa w jednej liście dzieci, `Handler::validate` i `validate_paths`, `__item` tylko do odczytu i tylko w szablonie, reguły `List` między polami (dekodowanie typowane z `List::validate`: jedno źródło elementów, limity `CollectionQuery` i presety sortowania, `selected_path` i `sort_preset_path` pod `__ui`) - także dla drzewa złożonego wprost z pól wire. Zwraca `TreeReport` (akcje backendowe z torem, użyte warianty LocalAction, klucze i18n, odwołania).
- `validate_shell(&PanelShell)` - dodatkowo `UiDecl`, deklaracje kolekcji (źródło kolekcji pochodnej) i szablonów, skróty, `PaletteDecl::validate` oraz rozwiązywanie odwołań; drzewa i handlery przez `walk_shell`.

*Stan implementacji (P0)*: funkcje są w spec crate; Core zaczyna ich używać w P1a.

### 10.10 Palette

Wkład otwartego panelu do palety poleceń dashboardu (`Mod+K`, paleta należy do dashboardu, nie do panelu):

```
PaletteDecl (PanelShell.palette, klucz 12):
  0: sources: array<PaletteSource>          (≤ 8)
  1: commands: array<PaletteCommand>        (≤ 64)
  2: backend: PaletteBackend or absent

PaletteSource:
  0: id: tstr                    ([a-z0-9_-]{1,64}, unikalny wśród źródeł i komend)
  1: label: BindRef              (nagłówek sekcji, typowo i18n)
  2: collection_id: tstr         (zadeklarowana kolekcja)
  3: title_field: tstr
  4: subtitle_field: tstr or absent
  5: conditions: array<QueryCondition>      (literal/bound; np. trashed eq false)
  6: handler: Handler            (uruchamiany z `__item` = wybrany element)

PaletteCommand: { 0: id: tstr, 1: label: BindRef, 2: handler: Handler }   (bez `__item`)

PaletteBackend:
  0: label: BindRef
  1: action_id: tstr             (wysyłana na torze "latest" z params {"query": tekst})
  2: results_path: StatePath     (ścieżka pisana przez addon; nie `__ui`, `__item`, `__system`, `__user`)
  3: min_query_chars: u32        (0..=32; krótszy tekst nie wysyła akcji)
  4: handler: Handler            (uruchamiany z `__item` = wybrany wynik)
```

- Źródła: klient dopasowuje wpisany tekst (złożony jak `CollectionQuery.text`) do `title_field` i `subtitle_field` elementów spełniających `conditions`; wybór uruchamia `handler`, w którym ścieżki `__item` wskazują wybrany element (handler jest walidowany jak treść szablonu). Elementy idą od najnowszego po polu `updated_at` (malejąco, element bez pola na końcu): w tej kolejności pusty tekst pokazuje pierwsze elementy i w niej rozstrzygane są remisy dopasowania.
- Sekcja backendu: odpowiedź addonu to `StatePatch` pod `results_path` z wartością `{"query": tstr, "items": [{"id", "title", "subtitle"?}, ...]}` (≤ 50, `PALETTE_MAX_RESULTS`). Klient wysyła i porównuje tekst przycięty (trim) i obcięty do 256 znaków (punktów kodowych); addon odpowiada `query` w tej samej postaci. Klient pokazuje wyniki tylko, gdy `query` równa się bieżącemu tekstowi, więc spóźniona odpowiedź na starszy tekst się nie pojawi. Addon odpowiada na każde zapytanie, także przy błędzie (`{"query", "items": []}`). Ponieważ `ActionAck` przychodzi po komunikatach wywołania (§6.5), ack bez odpowiedzi dla bieżącego tekstu klient traktuje jako pustą listę, a nieudana akcja kończy sekcję błędem od razu, bez czekania na limit 10 s. Akcja jest zgłaszana przez `walk_shell` jako akcja zadeklarowana na torze `latest`.
- Walidacja: `PaletteDecl::validate` (limity, id, pola, warunki, `results_path`, `action_id`), a etykiety, handlery i odwołania do kolekcji przez `validate_shell`.

*Stan implementacji*: spec, wire i walidacja (N3 P1); Core dopuszcza akcje powłoki, w tym sekcji backendu palety, z jednego `walk_shell` (N3 P2); paleta dashboardu i dostawca panelu - P3c.

## 11. Action flow - pełny round-trip przykład

User klika "Zapisz" w formularzu dodawania kamery:

1. **Frontend zbiera form values** z DOM (komponenty z `bind: TwoWay`).
2. **Frontend wykonuje local validators** (`Validate` handlery z deklaracji formularza). Jeśli invalid → set error states, abort.
3. **Frontend emituje `Action`**:
   ```
   Envelope { v:1, channel:0x01, msg_id:42, payload: Action {
     addon_id:"tentavision", panel_id:"cameras", panel_epoch:7,
     action_id:"camera.create",
     params:{}, form_values:{name:"front-door", ip:"192.168.1.5", ...},
     user_gesture:true, client_action_id: bstr(uuid)
   }}
   ```
4. **Core** waliduje:
   - Envelope canonical CBOR
   - Action exists in panel manifest
   - Rate limit OK
   - Permission OK
   - Forward do addona przez WASM callback `on_action(...)`
5. **Addon** (WASM):
   - Deserialize params/form_values do typed struct (SDK robi pod spodem)
   - Mutuje SQLite (INSERT)
   - Buduje sekwencję odpowiedzi
   - Wywołuje host functions (SDK helper `ui.batch(...)` builds atomic Batch payload):
     ```
     Envelope {
       v:1, channel:0x01, msg_id:100, correlation_id:42, ts_ms:..., session_id:..., trace_id:..., 
       deadline_ms:null, priority:2, flags:FLAG_RELIABLE,
       payload: Batch {
         atomic: true,
         members: [
           { tag:0x0121, body: StatePatch {
               addon_id:"tentavision", panel_id:"cameras", panel_epoch:7,
               base_revision:41, new_revision:42,
               ops:[{
                 path: { segments:[{kind:"key",value:"__committed"},{kind:"key",value:"cameras"},{kind:"key",value:"list"}] },
                 op: { kind:"append_array", value: { id:"C-25", name:"front-door", ... } }
               }]
           }},
           { tag:0x0140, body: Command::HideModal{ slot_id:"camera-add" } },
           { tag:0x0140, body: Command::Toast{ tone:"success", title:"Kamera dodana", body:null, duration_ms:3000, action_label:null, action_id:null } },
           { tag:0x0131, body: ActionAck {
               addon_id:"tentavision", panel_id:"cameras", panel_epoch:7,
               action_id:"camera.create", client_action_id:<uuid bstr>,
               status:{ kind:"ok" }
           }}
         ]
       }
     }
     ```
6. **Core** forwarduje cały batch jako jedna envelope `Batch{atomic:true, members:[...]}`.
7. **Frontend** otrzymuje, dla każdego member:
   - StatePatch → reactive store appen'duje, table subscribers dodają wiersz (zero re-render, tylko jeden insert)
   - HideModal → frontend zamyka modal (exit animation, dom node removed po animacji)
   - Toast → frontend pokazuje toast w `tf-overlay-layer`
   - ActionAck → frontend usuwa loading state z buttona

**Total time:** ~30-80 ms typowo (localhost, in-process WASM). Brak full re-renderu, brak migotania.

## 12. Wersjonowanie i kompatybilność

- `protocol_version: u16` w envelope. v1 = 1.
- Hard requirement: klient i serwer muszą się zgadzać dokładnie. v2 nie rozmawia z v1. Connection rejected z `ProtocolReject{ supported:[1] }`.
- **Brak forward compatibility w fields:** SDK starszej wersji widzący nieznane pole → reject całej wiadomości (strict). Ewolucja przez bump `protocol_version`.
- Component catalog ma osobny `catalog_version: u32` - bumped niezależnie od protocol_version (ale rzadko). Negocjowane w `ProtocolHello.capabilities_requested`.

**Zgodność rozszerzeń N2** (bez zmiany `protocol_version`):
- Nowe pola są pomijane na wire, gdy są puste (`Handler.include_state`, `BindRef.args`, klucze 7-11 `PanelShell`, `PanelOpenContext.collection_cursors` i `ui_state`, `List` 7-11, `Split.size_path`, `TableColumn.template_id`), więc wiadomość, która ich nie używa, ma bajty identyczne jak wcześniej.
- Handler z `include_state` jest odrzucany przez starszy Core (ścisły decoder handlera nie zna klucza). Tak samo `BindRef::I18n`, nowe klucze `List`/`Split` i `CollectionDelta` (nieznany tag 0x0124). Addon używający tych pól wymaga Core z N2.
- `PanelShell` i `PanelOpenContext` mają pochodne dekodery map, które pomijają nieznane klucze: starszy dekoder przyjmie powłokę z kluczami 7-11 i je zgubi (bez szablonów, kolekcji, i18n i skrótów), a starszy addon zignoruje `collection_cursors` i `ui_state`. `BindRef` `match`/`record` i `List.orientation` są odrzucane przez starszy ścisły dekoder; addon, który ich używa, wymaga Core z N3.

## 13. Bezpieczeństwo

### 13.1 Trust boundaries

Trzy explicit granice:
1. **Frontend ↔ Core:** untrusted ↔ trusted. Frontend = browser/mobile, może być compromised. Wszystko z frontend jest validated po stronie core'a. mTLS dla mobile pinned device certs (opcjonalne).
2. **Core ↔ Addon:** trusted ↔ semi-trusted. Addon WASM jest sandboxed (wasmtime), ale może próbować escape przez malformed payloads. Każdy host fn call i każda UI message walidowana.
3. **Core ↔ Core (mesh):** trusted ↔ trusted (post-pairing). mTLS + node ID pinning + replay protection (jak obecnie).

### 13.2 URL safety policies

`NavigateExternal.url` jest validowany przez core przez **multi-step pipeline**:

1. **Scheme check:** MUST be `https://`. `http`, `javascript`, `data`, `file`, `vbscript`, `chrome-extension`, custom schemes → reject + audit (A class).
2. **Parse & IDNA canonicalize:** URL parsed wg RFC 3986. Hostname canonicalized przez **IDNA 2008** (Unicode → ASCII punycode). Mixed-script attack detection (np. `tеntaflow.io` z cyrillic 'е') - reject jeśli hostname zawiera mixed scripts poza dozwolonymi parami.
3. **IP literal check:** jeśli hostname jest IP literal (IPv4 lub IPv6), reject (only DNS names allowed). Implication: `https://192.168.1.5/` → blocked.
4. **Private/loopback block:** jeśli IDNA hostname resolves do reserved ranges (RFC 1918, RFC 6890 - `127.0.0.0/8`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `::1`, `fc00::/7`), reject. Walidacja przez DNS resolve **przed** wysłaniem do klienta - core ma DNS cache z TTL.
5. **Port policy:** dozwolone tylko `443` (default https) lub wymienione explicit w manifeście (`[external_navigation] allowed_ports = [443, 8443]`). Inne porty → reject.
6. **Allowlist matching:** manifest addona deklaruje patterns w `[[external_navigation_allowed]]`:
    - Exact match: `"docs.tentaflow.io"` - tylko ten host
    - Wildcard subdomain: `"*.gov.pl"` - matches `foo.gov.pl`, `bar.foo.gov.pl`, ale **NIE** `evilgov.pl` (label boundary enforced - `*` must match ≥1 full DNS label)
    - **Brak allowlist (empty) = ALL navigation external rejected.** v0.2 mówiła "any https" - to było złe. Default-deny.
7. **Redirect policy:** dla server-side fetched URLs (np. download proxy) - core może odpowiedzieć HTTP 3xx. Core MUSI follow redirects tylko jeśli destination hostname też przechodzi steps 1-6. Max 3 redirects. Cross-host redirects logowane (D class audit).

8. **DNS rebinding mitigation:** core's DNS check (step 4) ma znany TOCTOU window - browser może rozwiązać URL inaczej niż core. Dla high-risk navigation core MOŻE wymusić proxy mode (host-side fetch zamiast browser navigation) - flag w manifeście `[external_navigation] proxy_mode = "always"`. W proxy mode core fetcha content, pre-renderuje preview, klient otrzymuje signed URL do downloadu/inline view. Default proxy_mode = "off" - akceptujemy residual TOCTOU risk dla typowej nawigacji (browser sam robi resolution + ma własne anti-rebinding heuristics dla Private Network Access).

`Command::Download.filename`: MUST match `^[a-zA-Z0-9._-]{1,128}$`. No path separators, no shell metacharacters, no null bytes.

Pole `Command::Download.signed_url_ref` przyjmuje wyłącznie uchwyt pliku
`fg-` lub gotowego archiwum `az-` z 32 małymi cyframi szesnastkowymi.
Dla archiwum wymaga się końcówki `.zip`. Pobieranie odbywa się przez
`AddonFileReadRequest` na tym samym uwierzytelnionym połączeniu.

### 13.3 Clipboard / user activation

- `Command::Copy` i `LocalAction::Copy` wymagają flagi `user_gesture: true` w outermost Action (handler invoked via direct click/keypress). Programmatic invocation (np. po setTimeout) → frontend rejects + audit.
- Browser API `navigator.clipboard.writeText` wymaga user activation; SDK respektuje.

### 13.4 Form values trust model

- `form_values` z frontend są **always validated po stronie addona** przeciw deklaracji formularza w PanelShell.
- `validated_locally: bool` flag jest tylko **hint** - addon NIE może na nim polegać dla security checks.
- Walidacja po stronie addona zwraca `ActionStatus::ValidationFailed{ field_errors }` z error per field. Frontend mapuje na error badges przy odpowiednich komponentach.

### 13.5 Event topic permissions

- Topics są **compiled patterns**: `[publish] tentavision.alert.{level}` gdzie `{level}` jest typed segment.
- Brak runtime string matching glob z addonów.
- Manifest deklaruje patterns, admin approve'uje per addon (UI checkbox jak network rules).
- Subscribers wymagają `[event_subscribe]` permission z matching pattern.

### 13.6 Audit log entries

Każdy security-relevant event:

```
AuditEntry:
  ts_ms: i64
  session_id: bstr 16
  user_id: tstr or null
  addon_id: tstr
  panel_id: tstr or null
  action: tstr                   (np. "slot_ownership_violation", "rate_limit_exceeded", "url_blocked")
  outcome: AuditOutcome          (enum: Allowed | Denied | Rejected | RateLimited)
  details: map<tstr, Value>
  risk_class: RiskClass          (enum: A | B | C | D - A = highest)
```

Auditable:
- All `Error{...OwnershipViolation}` events (B class)
- Rate limit denials (collapsed per 60s window) (C class)
- URL blocked (NavigateExternal/Download) (B class)
- Permission denied (B class)
- Malformed CBOR (DoS attempt indicator) (B class)
- Oversized payload (B class)
- Unknown tag (A class - protocol attack indicator)
- Stream cancel from peer (D class)

### 13.7 Resource limits

- WASM addon: fuel limit (1G default per call) + epoch interrupt (1s preemption) + memory cap (256 MB).
- Per-addon max concurrent panels open: 8.
- Per-session max addons concurrently running: 32.
- Per-connection global limits w `ServerLimits` (advertised w `ProtocolWelcome`).

## 14. Reconnect, resume i recovery - unified model

Jeden spójny model recovery z 3 trybami w zależności od dostępnego state w core.

**Stan implementacji (N1, kanał UI dashboardu)**: z trzech trybów działa wyłącznie Tier C. Core nie ma bufora powtórek ani TTL sesji UI. Po rozłączeniu sesja połączenia jest usuwana od razu: kolejka zamknięta, panele zamknięte, stan ulotny zwolniony, czekające zadania torów porzucone bez odpowiedzi, trwające oznaczone jako wyparte, a związane strumienie zakończone. Nowe połączenie zaczyna `msg_id` od 1, a przeglądarka robi resynchronizację każdego otwartego panelu (`PanelOpen`, nowa epoka; §6.5.2). Akcje w locie nie są odtwarzane. Przeglądarka nie wysyła akcji bez połączenia, tylko pokazuje toast `addon.action_not_sent`. Opis Tierów A/B poniżej to projekt, nie zachowanie kodu.

### 14.1 Session state retention

`session_id` ma TTL **60 sekund** po disconnect (configurable, default 60s). Core trzyma per-session:
- `open_panels` snapshot (z bieżącym epoch, state_revision, declared_slots)
- Replay buffer: ostatnie messages wysłane do klienta, max 1000 messages **lub** 10 MB total bytes (whichever first)

Po TTL → session state usunięty, resume nie możliwy.

### 14.2 Three-tier recovery

Frontend reconnect → `ProtocolHello` z `resume: { prior_session_id, last_received_msg_id }`. Core wybiera **jeden z trzech trybów** based on availability:

**Tier A - full replay (zalecany happy path):**
- Warunek: session w TTL + replay buffer ma messages od `last_received_msg_id + 1`
- `ProtocolWelcome.resume_status: { kind: "resumed", next_msg_id, mode: "replay" }`
- Core re-wysyła buffered messages w kolejności od `last_received_msg_id + 1`
- Frontend stosuje normalnie - state continues unchanged

**Tier B - snapshot fallback:**
- Warunek: session w TTL + open_panels znane + replay buffer overflowed (more messages than buffered) ALE state_revisions znane
- `ProtocolWelcome.resume_status: { kind: "resumed", next_msg_id, mode: "snapshot" }`
- Core wysyła `StateSnapshot` per open panel (z current state_revision) zamiast individual patches
- Frontend nadpisuje stores atomicznie per panel
- Frontend NIE re-buildi DOM - komponenty z bindings re-render z nowych state values
- **Sloty zachowują pre-disconnect DOM content** (nie ma reset do default_state). Addon może wysłać `SlotContent` w dowolnym momencie po snapshot żeby zaktualizować slot.

**Tier C - reject (fresh start):**
- Warunek: session past TTL OR core lost session_state OR critical inconsistency
- `ProtocolWelcome.resume_status: { kind: "rejected", reason }`
- Frontend tear-down wszystkich open paneli, wysyła `PanelOpen` ponownie per panel które chce otworzyć
- Addon dispatched z fresh PanelOpenContext (nowy epoch z core)
- Pełen restart UI

### 14.3 Frontend strategy

Frontend MUSI być przygotowany na każdy z trzech tierów. Implementacja:

```
on ProtocolWelcome:
  match resume_status:
    "fresh" → mount initial UI, send PanelOpen for first panel
    "resumed", "replay" → continue from buffered state (DOM and stores unchanged)
    "resumed", "snapshot" → store_replace_per_panel(new_snapshots), DOM stays
    "rejected" → tear_down_all(), re-open required panels
```

Krytyczne: **NIE ma scenariusza** gdzie zarówno replay jak i snapshot fallback są używane jednocześnie. Tier B wyklucza Tier A.

### 14.4 Credits i flow control po resume

Po resume credits są **resetowane do initial values** advertised w `ProtocolWelcome.server_limits`. Stare credits z poprzedniej sesji są odrzucone. Klient i core wymieniają fresh `CreditGrant` jak na fresh connection.

## 15. Performance budget

| Metric | Target |
|--------|--------|
| Panel open → first paint (cached PanelShell) | <50 ms |
| Panel open → first paint (cold addon, in-process WASM) | <300 ms |
| Action click → DOM update visible (local handler) | <16 ms (one frame) |
| Action click → DOM update visible (backend, localhost) | <100 ms |
| Action click → DOM update visible (mesh peer) | <250 ms |
| StatePatch apply (10 ops, 100 subscribers) | <2 ms |
| WebSocket frame size (typical Action) | <500 B |
| WebSocket frame size (full panel shell) | 3-10 KB |
| Heartbeat overhead | <120 B/s per connection |
| CBOR encode/decode (typical Action, all 3 langs) | <20 µs |
| End-to-end action latency budget (frontend click → addon handle → frontend DOM updated) | p50 <80 ms, p99 <250 ms (in-process) |

## 16. Error codes (canonical enum)

Wszystkie błędy zwracają strukturalny `ErrorCode` (u16) plus optional human-readable `message: tstr` (English, ≤ 256 chars).

```
ErrorCode (u16):

# Protocol layer (0x1000–0x10FF)
0x1001 ProtocolVersionMismatch
0x1002 NonCanonicalEncoding
0x1003 NonCanonicalKeyOrder
0x1004 NonCanonicalIntegerWidth
0x1005 DuplicateMapKey
0x1006 IndefiniteLengthForbidden
0x1007 UnknownSemanticTag
0x1008 InvalidTextString               (e.g. non-UTF8)
0x1009 UnknownPayloadTag
0x100A WrongChannel
0x100B MissingRequiredField
0x100C TypeMismatch

# Structural limits (0x1100–0x11FF)
0x1101 MessageTooLarge
0x1102 ComponentDepthExceeded
0x1103 ComponentCountExceeded
0x1104 StringTooLong
0x1105 ArrayTooLong
0x1106 MapTooLarge
0x1107 StatePatchOpsExceeded
0x1108 PathDepthExceeded
0x1109 CommandsPerMessageExceeded
0x110A HandlerDepthExceeded
0x110B HandlerStepsExceeded
0x110C BatchMembersExceeded

# Lifecycle (0x1200–0x12FF)
0x1201 UnknownPanel
0x1202 StalePanelEpoch
0x1203 PanelAlreadyOpen
0x1204 PanelNotReady
0x1205 RevisionMismatch
0x1206 SnapshotRequired
0x1207 ActionSuperseded                (ActionAck rejected: nowsze wywołanie tej samej akcji z tego połączenia na torze latest/stream; §6.5.1)
0x1208 CallInProgress                  (ServerCall: pierwsze wykonanie z tym kluczem jeszcze trwa; §22.5)
0x1209 StaleIdempotencyKey             (ServerCall: klucz poza oknem przyjmowania albo o nieznanym wyniku; §22.5)
0x120A QueueWaitExpired                (zadanie czekało w torze ponad 10 s i nie zostało uruchomione; §6.5.1)

# Sandbox (0x1300–0x13FF)
0x1301 SlotOwnershipViolation
0x1302 PathOwnershipViolation
0x1303 ReservedNamespace
0x1304 UnknownSlot
0x1305 UnknownAction
0x1306 UnknownEventTopic
0x1307 TopicPatternViolation

# Authorization (0x1400–0x14FF)
0x1401 PermissionDenied
0x1402 CapabilityNotGranted
0x1403 AuthExpired
0x1404 AuthInvalid
0x1405 OriginNotAllowed
0x1406 UserGestureRequired

# Validation (0x1500–0x15FF)
0x1501 FieldValidationFailed
0x1502 InvalidUrl
0x1503 InvalidFilename
0x1504 InvalidIcon
0x1505 InvalidToneVariant
0x1506 InvalidLocale
0x1507 InvalidDuration
0x1508 InvalidColorToken             (jeśli ktoś próbuje wysłać raw color zamiast tokenu)
0x1509 InvalidStatePath
0x150A NonCanonicalFloatWidth
0x150B LocalCapabilityNotDeclared

# Resource (0x1600–0x16FF)
0x1601 RateLimited
0x1602 QueueOverflowed
0x1603 BackpressureBlocked
0x1604 StreamLimitExceeded
0x1605 FuelExhausted
0x1606 MemoryExhausted

# Internal (0x1F00–0x1FFF)
0x1F01 InternalError
0x1F02 AddonCrashed
0x1F03 AddonTimeout
0x1F04 AddonUnloaded
```

Klient renderuje user-friendly message z lokalizacji (i18n key per error code). `message` w wire jest dla developer/log.

Kody używane przez kanał UI dashboardu (N1): `UnknownPanel` (PanelOpen do niedostępnego addonu, akcja do nieotwartego panelu), `StalePanelEpoch`, `UnknownAction`, `ActionSuperseded` (w `ActionAck { rejected }`), `RateLimited` (`PanelError` przy pełnym torze, 32 torach albo 16 panelach połączenia; akcja dostaje wtedy status `rate_limited` z `retry_after_ms`), `InternalError` (błąd handlera albo otwarcia panelu), `AddonTimeout` (N2: akcja przerwana po limicie toru, `ActionAck { error }`, §6.5.1; tylko desktop), `QueueWaitExpired` (10 s w torze bez startu, §6.5.1). `CallInProgress` i `StaleIdempotencyKey` niesie tylko `ServerReply` (§22.5).

## 17. Multi-language SDK obligations

Każde SDK (Rust/C#/Python) musi:

- **Produkować bit-identical CBOR encoding** dla tej samej semantycznie wiadomości (verified contract test suite, SHA-256 equality).
- Mapować wszystkie typy/enumy 1:1 ze `tentaflow-sdk-spec`.
- **Walidować inputs po stronie addona** przed wysłaniem (krótszy round-trip dla błędów developer; soft check, host zawsze re-validates).
- Implementować ergonomic builders dla komponentów (idiomatyczne per język).
- Generować **canonical CBOR** zgodny z RFC 8949 §4.2.1 - biblioteki muszą być skonfigurowane do deterministic mode.
- Mieć contract test runner - uruchamia common test suite z `tentaflow-sdk-spec/contract-tests/` i sprawdza wynik z host validator binary (CLI).

## 18. Implementation notes (decisions finalized in v0.3)

Wszystkie krytyczne pytania zostały zaadresowane w treści. Decyzje finalized poniżej dla referencji implementacji:

1. **Cross-tab synchronization:** Per-tab connection. Core broadcasts identyczne patches do wszystkich tabów oglądających ten sam panel (każdy ma własną sesję). BroadcastChannel jest tylko optymalizacją intra-browser (avoid duplicate WS connections) i NIE jest źródłem prawdy.

2. **State patch coalescing:** Core MOŻE coalesce sekwencji `Set` ops na ten sam StatePath w oknie ≤16 ms (latest-wins). Inne PatchOpKind (append, insert, increment, merge) NIE są coalesce'owane (zmienia semantykę).

3. **Component catalog version negotiation:** `catalog_version: u32` jako część Capability w handshake. Frontend deklaruje supported max version, core negocjuje. Mismatch → reject w `ProtocolWelcome.capabilities_rejected`.

4. **Datagram opt-in:** `webtransport_datagrams` capability + per-message `FLAG_RELIABLE = 0` opt-in dla niskoryzykowych ephemerals (Heartbeat, StreamProgress). UI state messages MUSZĄ być reliable.

5. **Compression:** `compression_zstd` jako optional capability. Stream chunks > 4 KB rozważane do kompresji w v1.1. Nie blokuje v1.0 ship.

6. **Tier B vs Tier A boundary:** core decyduje based on `last_received_msg_id` - jeśli buffer ma wszystkie messages od tego punktu → Tier A. Jeśli był overflow → Tier B. Tier C tylko jeśli TTL minął lub session_state utracony.

## 19. Następne kroki

1. **Ten dokument** - review przez codex (drugi round) + akceptacja User.
2. **`ADDON_UI_COMPONENT_CATALOG_v1.md`** - pełny katalog ~150 komponentów ze schematami (osobny dokument, równolegle review).
3. **`tentaflow-sdk-spec` crate** - typed Rust definitions zgodne z protokołem.
4. **`tentaflow-sdk-gen`** - generator self-test (Rust → Rust).
5. **Frontend reactive store + slot manager** - `tentaflow-core/www/js/runtime/`.
6. **Host validator + dispatch** - `tentaflow-core/src/addon/protocol/`.
7. **End-to-end smoke test** - minimalny addon (1 panel, 1 action, 1 state patch).
8. **Generator backends C# + Python** - po stabilizacji Rust SDK.
9. **WASI hosting C# + Python** - wasmtime config dla .NET 10 i CPython 3.13.
10. **Przepisanie TentaVision, Eureka, Contacts, Company Lookup** - na nowy SDK.

## 20. Kanał współedycji (collab)

Dokument współedytowany (Notatki od N4) nie jedzie w stanie panelu. Addon
otwiera uchwyt funkcją hosta, przeglądarka wymienia z Core porcje Yjs na
osobnym kanale pokoju. Typy: `tentaflow-sdk-spec/src/protocol/collab.rs`,
numery w `wire-numbers.lock`, złote wektory `collab_*` w
`TentaFlow.Sdk.Tests/golden/vectors.txt`. Porcje Yjs (v1), wektory stanu i
pozycje względne są ciągami bajtów (bstr), nigdy base64 ani JSON.

### 20.1 Transport

- Przeglądarka -> Core: `MessageBody::CollabCbor(bstr)`, Core ->
  przeglądarka: `MessageBody::CollabEnvelope(bstr)`; oba warianty dopisane na
  końcu `MessageBody`, bajty to jedna kanoniczna `CollabFrame`. Ruch
  wyłącznie przeglądarka-Core, bez podbijania `SCHEMA_VERSION`.
- Kolejka Core -> przeglądarka to własna, ograniczona `CollabOutbox`
  połączenia, nie `UiOutbox`: przepełnienie porzuca zaległości i wysyła jedną
  ramkę `Resync` na uchwyt, a przeglądarka powtarza `Join`. Ramki, bez których
  uzgadnianie by stanęło (`Opened`, `OpenRefused`, `Hello`, `Closed`), stoją w
  księdze połączenia od zakolejkowania do wysłania: po przepełnieniu Core
  kolejkuje je ponownie (`Hello` buduje od nowa), zamiast `Resync` dla tego
  uchwytu. Więcej niż 64 takie ramki naraz (`COLLAB_CONTROL_MAX`) zamyka
  połączenie kodem **4009** `collab_control_overflow`. Odpowiedź na
  `Join` to jedna partia ramek przyjmowana do kolejki w całości albo wcale:
  różnica stanu dłuższa niż 1 MiB jedzie jako kilka samodzielnych
  `RemoteUpdate` po najwyżej 1 MiB. Struktura tekstu albo tablicy większa
  niż kawałek jest cięta na struktury tego samego klienta z kolejnymi
  zegarami (tak jak Yjs dzieli element), duży zbiór usunięć - po kliencie i
  zakresie. Kawałki jednej partii niosą wspólne `batch`, malejące `left`
  (0 = ostatni) i liczbę kawałków `total`; pierwszy kawałek ma
  `left = total - 1`, więc partia bez pierwszego kawałka nie udaje nowej.
  Przeglądarka zbiera je i stosuje wszystkie w jednej transakcji Yjs, więc
  edytor nigdy nie widzi połowy synchronizacji i nie wysyła z jej powodu
  żadnej zmiany. Partia przerwana inną ramką, luką w `left`, brakiem
  pierwszego kawałka, `Resync` albo zerwaniem połączenia jest porzucana w
  całości (i, poza `Resync`, przeglądarka dołącza ponownie); jej pozostałe
  kawałki są pomijane aż do tego z `left = 0`, a niepełna partia nie zeruje
  licznika strat. Tak samo wielokawałkowy zapis bez klienta
  (np. wklejenie) trafia do uczestników jako jedna partia. Partie (`Join`,
  duży zapis, `Source` w kawałkach) są liczone osobno od zwykłych ramek
  (12 MiB, 256 ramek): egzekwowana jest suma bajtów kolejkowanych partii
  połączenia, najwyżej `2 * 64 MiB + 8 MiB`; partia, która by ją przekroczyła,
  przepełnia kolejkę. Różnica powyżej 64 MiB albo pojedyncza nietnąca
  struktura (osadzenie, typ) większa niż budżet odbiorcy zamyka uchwyt
  (`Closed{too_large}`). Przeglądarka, która trzy razy z rzędu zgubiła
  wiadomość bez żadnej aktualizacji pomiędzy (brak pierwszej części, luka,
  przerwana wiadomość, części starsze niż 60 s, przekroczony budżet),
  przestaje dołączać i oddaje uchwyt zamiast pętli `Join`. `Resync` unieważnia
  niedokończone części i partie.
- Ramka ma najwyżej 256 KiB (`COLLAB_FRAME_MAX_BYTES`). Większa jedzie jako
  ramki `Part` jednej wiadomości `msg` (unikalnej na połączenie i kierunek):
  sklejone `data` części `0..total` to jedna zakodowana `CollabFrame`.
  Przeglądarka trzyma najwyżej 8 MiB niedokończonych części na połączenie
  (`COLLAB_PART_PENDING_MAX_BYTES`), a Core od przeglądarki - rozmiar
  notatki plus 4 MiB (`COLLAB_CORE_PART_PENDING_MAX_BYTES`), żeby zapis
  markdown notatki o maksymalnym rozmiarze przeszedł; `Part` z `total < 2`, `index >= total`
  albo pustym `data` jest odrzucana przez dekoder.
- `tentaflow-protocol-wasm`: `decodeCollabFrame(bytes)` (bajty z
  `CollabEnvelope`) daje `{kind, <pole camelCase>...}` z nazwami enumów;
  `encodeCollabFrame(frame, msg)` przyjmuje ten sam kształt, odrzuca ramki
  Core i zwraca tablicę gotowych ciał `CollabCbor` (z podziałem na `Part`).
  Liczby to Number (uchwyty i identyfikatory klientów < 2^53). Zagnieżdżona
  struktura (`VersionEntry`, `VersionAuthor`) staje się obiektem z nazwami
  pól w camelCase, tak jak pola samej ramki.

### 20.2 `CollabFrame` (unia `{0: dyskryminator, 1..n}`)

| d | Wariant (nazwa) | Kierunek | Pola |
|---|---|---|---|
| 0 | `Join` (`join`) | P -> C | 1: handle u64, 2: state_vector bstr, 3?: prior_client_id u64, 4: schema u32, 5?: prior_client_ids array<u64> (do 2), 6: epoch u64 |
| 1 | `Update` (`update`) | P -> C | 1: handle, 2: seq u64, 3: data bstr, 4: epoch u64 |
| 2 | `Presence` (`presence`) | P -> C | 1: handle, 2: clock u32, 3?: anchor bstr, 4?: head bstr |
| 3 | `Leave` (`leave`) | P -> C | 1: handle |
| 4 | `Flush` (`flush`) | P -> C | 1: handle |
| 5 | `ApplyMarkdown` (`apply_markdown`) | P -> C | 1: handle, 2: text tstr, 3: base_sha256 bstr(32), 4: seq u64 |
| 6 | `Transcribe` (`transcribe`) | P -> C | 1: handle, 2: upload_ref tstr, 3: seq u64, 4: final bool |
| 7 | `Part` (`part`) | oba | 1: msg u32, 2: index u16, 3: total u16, 4: data bstr |
| 8 | `Hello` (`hello`) | C -> P | 1: handle, 2: doc_id tstr, 3: access `CollabAccess`, 4: client_id u64, 5: state_vector bstr, 6?: state bstr, 7: epoch u64 |
| 9 | `RemoteUpdate` (`remote_update`) | C -> P | 1: handle, 2: data bstr, 3?: batch u32, 4?: left u32, 5?: total u32, 6: epoch u64, 7: sync bool |
| 10 | `Saved` (`saved`) | C -> P | 1: handle, 2: upto_seq u64 |
| 11 | `PeerPresence` (`peer_presence`) | C -> P | 1: handle, 2: client_id u64, 3: user_id tstr, 4: name tstr, 5: tone u8, 6: clock u32, 7?: anchor bstr, 8?: head bstr |
| 12 | `PresenceGone` (`presence_gone`) | C -> P | 1: handle, 2: client_ids [u64] (≤ 1024) |
| 13 | `Transcript` (`transcript`) | C -> P | 1: handle, 2: seq u64, 3: text tstr, 4: final bool, 5?: error `CollabTaskError` |
| 14 | `Closed` (`closed`) | C -> P | 1: handle, 2: reason `CollabCloseReason` |
| 15 | `Resync` (`resync`) | C -> P | 1: handle |
| 16 | `ReadAttachment` (`read_attachment`) | P -> C | 1: handle, 2: file_id tstr |
| 17 | `Attachment` (`attachment`) | C -> P | 1: handle, 2: file_id tstr, 3?: grant tstr, 4?: expires_ms i64, 5?: error `CollabTaskError`, 6?: name tstr (nazwa z magazynu tylko przy przyznanym odczycie) |
| 18 | `FetchImage` (`fetch_image`) | P -> C | 1: handle, 2: seq u64, 3: url tstr (do 4 KiB), 4: save bool |
| 19 | `FetchedImage` (`fetched_image`) | C -> P | 1: handle, 2: seq u64, 3?: error `CollabTaskError`, 4?: mime tstr, 5?: data bstr, 6?: file_id tstr |
| 20 | `GetSource` (`get_source`) | P -> C | 1: handle |
| 21 | `Source` (`source`) | C -> P | 1: handle, 2: text tstr, 3: sha256 bstr(32), 4?: batch u32, 5?: left u32, 6?: total u32, 7: epoch u64 |
| 22 | `InsertMarkdown` (`insert_markdown`) | P -> C | 1: handle, 2: text tstr, 3: at bstr, 4: seq u64, 5: dictated bool, 7?: anchor bstr, 8?: head bstr, 9?: seen bstr (klucz 6 zarezerwowany, nigdy ponownie użyty) |
| 23 | `Written` (`written`) | C -> P | 1: handle, 2: seq u64, 3?: error `CollabTaskError` |
| 24 | `ListVersions` (`list_versions`) | P -> C | 1: handle, 2: seq u64 |
| 25 | `GetVersion` (`get_version`) | P -> C | 1: handle, 2: seq u64, 3: version_id tstr |
| 26 | `MarkVersion` (`mark_version`) | P -> C | 1: handle, 2: seq u64, 3: name tstr |
| 27 | `RestoreVersion` (`restore_version`) | P -> C | 1: handle, 2: seq u64, 3: version_id tstr, 4: base bstr (Yjs v1 snapshot, `encodeSnapshot`: delete set + state vector of the copy restored from; any change since, a deletion or the title included = `Written{error: Stale}`) |
| 28 | `PreviewMarkdown` (`preview_markdown`) | P -> C | 1: handle, 2: seq u64, 3: text tstr |
| 29 | `Versions` (`versions`) | C -> P | 1: handle, 2: seq u64 (0 = bez prośby), 3: head u32, 4?: entries [`VersionEntry`] (≤ 4096, pusta lista = brak klucza) |
| 30 | `VersionState` (`version_state`) | C -> P | 1: handle, 2: seq u64, 3?: state bstr, 4?: error `CollabTaskError` |
| 31 | `Preview` (`preview`) | C -> P | 1: handle, 2: seq u64, 3?: state bstr, 4: block_lines [u32] (≤ 65536), 5?: error `CollabTaskError` |
| 32 | `Refused` (`refused`) | C -> P | 1: handle, 2: seq u64, 3: error `CollabTaskError` |
| 33 | `DocState` (`doc_state`) | C -> P | 1: handle, 2: full bool, 3: unindexed bool |
| 34 | `Reset` (`reset`) | C -> P | 1: handle |
| 35 | `Open` (`open`) | P -> C | 1: request_id u32, 2: addon_id tstr, 3: panel_id tstr, 4: panel_epoch u64, 5: doc_id tstr, 6: want `CollabAccess` |
| 36 | `Opened` (`opened`) | C -> P | 1: request_id u32, 2: handle u64, 3: access `CollabAccess` |
| 37 | `OpenRefused` (`open_refused`) | C -> P | 1: request_id u32, 2: reason `CollabOpenRefusal` |

Enumy: `CollabAccess` read=0, write=1; `CollabCloseReason` revoked=0,
expired=1, not_found=2, too_large=3, invalid=4, remote_storage=5, outdated=6,
unavailable=7.
`CollabTaskError` denied=0, private_address=1, not_image=2, too_large=3,
failed=4, rate_limited=5, not_found=6, stale=7, not_ready=8, note_full=9.
`VersionKind` session=0, restore=1, write=2.
`CollabOpenRefusal` unavailable=0, rate_limited=1, handle_limit=2, busy=3,
cancelled=4.

**Otwarcie z przeglądarki** (`Open`, ramki 35-37). Panel z gotową powłoką w
bieżącej epoce może sam poprosić o uchwyt dokumentu swojego addonu; addon nie
bierze w tym udziału poza potwierdzeniem dostępu (`on_collab_access`). Każde
rozpatrzone `Open` dostaje dokładnie jedną odpowiedź: `Opened` z przyznanym
dostępem (nigdy wyższym niż `want`), po którym przychodzi `Hello`, albo
`OpenRefused`. `request_id` rośnie w obrębie połączenia, powtórzony albo niższy
jest pomijany.
- `Unavailable` obejmuje jednakowo brak dokumentu, brak dostępu, brak
  uprawnienia, brak potwierdzenia w 15 s, nieudane wczytanie pokoju i zamknięty
  addon, więc odmowa nie zdradza, czy dokument istnieje. `Busy` (pełny pokój,
  64 uczestników) przychodzi dopiero po potwierdzeniu dostępu. `Cancelled` =
  panel albo epoka nie są już bieżące. `HandleLimit` = 32 uchwyty połączenia.
  `RateLimited` = ponad 20 `Open` na sekundę (zryw 40, odmowy też się liczą)
  albo 8 oczekujących naraz.
- Uchwyt przed `Opened` dla przeglądarki nie istnieje: jego zamknięcie daje
  `OpenRefused`, nigdy `Closed` ani `Resync`.
- Dokument spoza bazy (niezapisany szkic) nie otwiera się przez `Open`. Uchwyt
  wydaje wtedy addon z `collab_open_v1` i podaje go w stanie panelu
  (`RichEditor.handles_path`).
- Zamknięcie panelu, nowa epoka i przepełnienie `UiOutbox` zamykają wszystkie
  uchwyty panelu, obu pochodzeń (`Closed{expired}`), a oczekujące `Open`
  kończą `Cancelled`. `collab_open_v1` z wywołania, którego panel zdążył się
  zamknąć, odmawia.
Core odrzuca od przeglądarki warianty C -> P (`CollabFrame::from_client`).

Struktury historii (mapy z kluczami liczbowymi od 1, bez dyskryminatora;
opisane `InlineMeta` w `ALL_MESSAGE_STRUCTS`, poza wygenerowanymi SDK addonów):

```
VersionEntry:
  1: id             tstr                 // hex SHA-256 migawki
  2: number         u32                  // miejsce w historii, najstarsza = 1
  3: kind           VersionKind
  4: name           tstr or absent       // nazwa nadana przez MarkVersion
  5: created_ms     u64
  6: authors        [VersionAuthor]
  7: ins            u32                  // jednostki wstawione względem poprzedniej wersji
  8: del            u32                  // jednostki usunięte względem poprzedniej wersji
  9: restored_from  u32 or absent        // `number` wersji przywróconej (kind = restore)
VersionAuthor:
  1: user_id        tstr
  2: name           tstr
  3: tone           u8                   // ton koloru jak w PeerPresence
```

- `Closed{expired}` wysyła Core, gdy zwalnia pokój (zamknięcie węzła). Uchwyt
  przestaje istnieć, ale dokument pozostaje edytowalny: klient trzyma lokalne
  zmiany i wysyła je pod uchwytem, który dodatek otworzy po ponownym
  połączeniu - tak samo jak po utracie połączenia.
- `Closed{not_found}` znaczy tylko potwierdzony brak dokumentu (np. szkic,
  którego wiersz rodzica nie powstał). Wczytanie pokoju nigdy go nie wysyła:
  przejściowy błąd magazynu (zajęta albo zablokowana baza, limit puli) Core
  ponawia z rosnącym odstępem (200 ms do 3,2 s, około 6 s łącznie), a to, co
  dalej zawodzi, zamyka uchwyty `Closed{unavailable}` (`Closed{expired}`, gdy
  instancja się zatrzymuje). `unavailable` nie mówi nic o istnieniu notatki:
  karta pokazuje błąd wczytania z możliwością ponownego otwarcia.
- `Join.schema` to wersja schematu dokumentu, którą zna paczka edytora
  klienta. Core zamyka uchwyt `Write`, gdy `schema` jest niższe niż
  `meta.schema` dokumentu, ramką `Closed{outdated}`: karta ze starą paczką
  nie usunie innym nieznanych węzłów (y-prosemirror zapisuje to usunięcie).
  Klient niezależnie porównuje dokument ze swoim schematem przed związaniem
  edytora i przy nieznanych węzłach otwiera go tylko do odczytu.
- `prior_client_id` i `prior_client_ids` po ponownym połączeniu: Core
  przyjmuje każdy, gdy rejestr klientów wskazuje tego samego użytkownika i
  dokument. Klient wymienia wszystkie wcześniejsze id, których aktualizacje
  czekają na `Saved` (najnowsze w `prior_client_id`, starsze w
  `prior_client_ids`), więc kilka zerwań połączenia przed zapisem nie odcina
  zmian offline; uchwyt przyjmuje łącznie cztery id.
- `PeerPresence` niesie jednego uczestnika; Core dokłada tożsamość, nazwę i
  ton koloru z sesji, a obecność nigdy nie trafia do bazy (wygasa po 30 s).
- `Hello.state` jest obecne, gdy pełny stan mieści się w jednej ramce.
- Rozmiar notatki: kanoniczny markdown (z tytułem) ma najwyżej 20 MB
  (`COLLAB_NOTE_MAX_BYTES`), a jej pełny stan Yjs najwyżej 64 MiB. Core mierzy
  dokładnie (pełny markdown i stan), ale tylko wtedy, gdy zgrubne
  oszacowanie (ostatni pomiar + 16 bajtów markdown na bajt przyrostu + 1 KiB
  na porcję) może przekroczyć limit, więc zwykłe pisanie nic nie kosztuje.
  Porcja klienta, która wstawia treść i wyprowadza notatkę ponad limit, nie
  jest stosowana: jej uchwyt dostaje `Refused{seq, note_full}`, późniejsze
  porcje tego uchwytu (zbudowane na odrzuconej) są pomijane do ponownego
  `Join`, a przeglądarka odrzuca lokalne zmiany i dołącza od nowa. Zapis
  markdown, wklejenie, transkrypcja i zapis addonu
  (`collab_apply_v1`) ponad limit dają `note_full` (`Written{error}`,
  błąd funkcji hosta `PayloadTooLarge`). Zmiana, która notatki nie powiększa
  (usunięcie), przechodzi zawsze. `DocState{full, unindexed}` dostaje każdy
  uczestnik przy `Hello` (gdy któraś flaga jest ustawiona) i przy każdej
  zmianie: `full` - notatka osiągnęła limit (zwalnia się z zapasem 64 KiB),
  `unindexed` - widok addonu (treść, wyszukiwanie) nie nadąża za dokumentem,
  bo materializacja trzy razy z rzędu się nie powiodła albo dokument
  przekracza limit. Nieudana materializacja ponawia się z wykładniczym
  odstępem do 15 min, nie co 10 s.
- Kolejność zapisu: porcje wszystkich autorów pokoju czekają w jednej
  kolejce w kolejności, w jakiej pokój je zastosował, i cała pobrana
  kolejka jest zapisywana w jednej transakcji, każdy wiersz z autorem swojej
  porcji (sąsiednie porcje jednego autora w jednym wierszu do 4 MiB);
  porcja wstrzymana do nadejścia innej trafia do kolejki przed nią, więc
  tylko wspólna transakcja nie zostawi jej w bazie bez tamtej. `Saved`
  idzie dopiero po zatwierdzeniu transakcji. Zapis
  bez klienta (markdown, wklejenie, transkrypcja, przywrócenie wersji) jest
  liczony na migawce dokumentu poza blokadą pokoju, a przed własnym wierszem
  zapisuje całą kolejkę; nie zapisze jej - kończy się `Busy` bez zapisu.
  Wynik `unchanged` też zapada dopiero po zapisaniu kolejki i tylko na
  dokumencie, na którym był liczony (inaczej liczenie biegnie od nowa).
  Każdy prefiks wierszy w bazie jest więc kompletnym dokumentem. Trwała
  odmowa zapisu kolejki porzuca dalsze porcje jej autorów, od razu (pod
  blokadą pokoju) usuwa dokument z pamięci, więc żadna migawka ani zapis
  stanu nie zawiera odrzuconej treści, wysyła każdemu uczestnikowi `Reset` i
  odbudowuje pokój z bazy. Karta po `Reset` wyrzuca swój Y.Doc (może on
  trzymać odrzuconą zmianę, także usunięcie, którego Yjs nie cofa) i buduje
  nowy z następnego `Hello`; do tego czasu karta nic nie wysyła, a ramki
  uchwytu poza `Hello` i `Closed` pomija. `Reset` jest obsługiwany przed
  naprawą zgubionej porcji: przerwany nim wsad albo komunikat `Part` nie
  wywołuje ponownego `Join`. Własne niezapisane zmiany karty nie są do niego
  scalane: przeglądarka odkłada je do skopiowania albo odrzucenia (stan
  `sync_refused`, powód `reset`); odłożona wersja zostaje do decyzji
  użytkownika także po zamknięciu uchwytu, bez prawa edycji. Każde
  porzucenie porcji, które pokój już rozesłał (trwała odmowa partii, porcje
  wstrzymane `held` ponad budżet 1 MiB), jest odbudową z `Reset` i
  podnosi generację odbudowy dokumentu, zapisaną w węzłowej tabeli Core
  `__tentaflow_collab_epochs`, zanim jakikolwiek `Hello` ją pokaże: gdy baza
  jej nie przyjmie, pokój nie jest aktywowany, a jego uchwyty dostają
  `Closed{expired}` (karta zachowuje zmiany). Generacja przeżywa więc
  zwolnienie pokoju i restart. Pole `epoch` na drucie to jedna liczba u64:
  `(crash_gen << 32) | (doc_epoch & 0xFFFF_FFFF)`, gdzie `crash_gen` to
  licznik awarii instancji, a `doc_epoch` generacja dokumentu; porównanie
  liczb jest porównaniem leksykograficznym pary. Obie połówki mają limit
  2^32 - 1 i nigdy się nie zawijają: wyczerpany `crash_gen` to odmowa
  wczytania (`crash_gen_exhausted`), wyczerpana generacja dokumentu zamyka
  jego uchwyty (`Closed{expired}`), pokój nie jest już wczytywany ani
  zwalniany do zamknięcia procesu, a instancja zostaje ze znacznikiem, więc
  następny proces liczy awarię.
  Przeglądarka dostaje generację jako Number do 2^53 i jako BigInt powyżej,
  odsyła ją w tej samej postaci (koder przyjmuje oba w zakresie u64) i
  porównuje tylko równość. `Hello` niesie generację, a `Join` i
  `Update` generację kopii, na której karta pracuje (0 przed pierwszym
  `Hello`). Karta po `Hello` z inną generacją niż jej kopia zawsze wyrzuca
  Y.Doc i odkłada niezapisane zmiany, niezależnie od tego, czy dostała
  `Reset` (była offline, jej kolejka się przepełniła). Core na `Join` z inną
  generacją odpowiada nowym `Hello` zamiast różnicy, a `Update` z inną
  generacją pomija. `RemoteUpdate` (każda porcja wsadu) i `Source` niosą
  generację, z której je odczytano, a karta odrzuca te z innej generacji niż
  jej kopia, także gdy generacja zmieniła się w trakcie liczenia skrótu
  `Source`: różnica liczona przed odbudową i wysłana po nowym `Hello` nie
  trafia do odbudowanego dokumentu. Pozostałe ramki z treścią (`Preview`,
  `VersionState`, `Written`) są odpowiedziami na prośbę o numerze `seq`,
  której karta po `Reset` już nie czeka, i niczego w dokumencie nie zmieniają.
  Pokój jest zwalniany pod `first_write_lock` (tam też rejestruje się
  uchwyt i wykonuje zapis bez klienta, który po wzięciu blokady sprawdza, czy
  pokój nie został zwolniony): najpierw ostatnia partia, potem zapis
  generacji, i dopiero wtedy pokój znika z mapy; bezczynny pokój, którego
  generacji baza nie przyjęła, zostaje w pamięci. Bezczynny pokój bez
  dokumentu (nieudane wczytanie albo odbudowa) też jest zwalniany, gdy nikt
  na niego nie czeka i żadne wczytanie nie trwa. Proces przy pierwszym
  wczytaniu pokoju instancji w jednej trwałej transakcji
  (`synchronous=FULL`) zastaje albo nie zastaje znacznika
  `__tentaflow_collab_running`, zastany zwiększa `crash_gen` w lokalnej,
  niereplikowanej tabeli `__tentaflow_collab_crashes`, i zapisuje znacznik;
  gdy ten zapis się nie uda, żaden pokój instancji nie jest aktywowany.
  Każda awaria (także kilka z rzędu) podnosi więc generację wszystkich
  dokumentów instancji, również tych, których przerwany proces już nie
  otworzył. Uporządkowane zamknięcie instancji najpierw wstrzymuje przyjęcia
  (nowe otwarcie, `Join`, `Update`, zapis bez klienta), czeka na trwające
  operacje (`first_write_lock` każdego pokoju), zapisuje pokoje i usuwa
  znacznik tylko wtedy, gdy żaden pokój nie zostawił niezapisanej porcji
  (kolejka, porcje wstrzymane `held`; porcje do ponownego sprawdzenia nie
  liczą się, bo istnieją tylko po `Reset` do zapisanej już generacji) ani
  generacji i żaden nie ma wyczerpanej generacji; po takim restarcie generacje się nie zmieniają. Zwalniany pokój
  pod blokadą pokoju przestaje przyjmować `Update` przed ostatnim zapisem, a
  `Update` jest stosowany tylko dla uchwytu, który w tej chwili jest otwartym
  uczestnikiem. Wczytanie dokumentu niesie token pobrany przed odczytem:
  instalacja (pod `first_write_lock`, po zapisaniu generacji) odrzuca odczyt
  sprzed ponownego porzucenia dokumentu i czyta go jeszcze raz, a dokumentu
  z niezapisaną generacją nie instaluje. Odbudowa najpierw zapisuje porcje
  zakolejkowane przed nią (przejściowy błąd: ponowienie po przerwie jedną
  ścieżką odbudowy, pokój do tego czasu bez dokumentu), a dopiero potem czyta
  dokument; każda partia zapisana, gdy pokój nie ma dokumentu (także zwykłym
  zapisem kolejki), unieważnia wcześniejsze odczyty, a instalacja przy
  niezapisanej kolejce czeka. Lokalne porcje wstrzymane w `held` (dokument
  czeka na brakującego poprzednika) trafiają do kolejki i do zapisu, gdy tylko
  dokument przestaje czegokolwiek brakować, również gdy lukę wypełnił wiersz
  odczytany z bazy (`catch_up`), a nie kolejna porcja klienta. Po każdej
  instalacji dokumentu pokój od razu czyta wiersze zapisane po jego
  odczycie, bo powiadomienie o nich mogło przyjść, gdy pokój nie był jeszcze
  wczytany. Po każdej odbudowie kopii karty (`Reset`, `Refused{note_full}`,
  `Hello` innej generacji) Core wydaje uchwytowi NOWY id klienta i wysyła go
  w najbliższym `Hello`; uchwyt przejmuje id dopiero w tej samej sekcji
  krytycznej pokoju, która to `Hello` przygotowuje, więc instalacja
  odrzucona, przestarzała albo pominięta żadnego id nie zużywa: po `Reset` przy instalacji dokumentu (id spoza
  wczytanego wektora stanu, zarejestrowany jak przy otwarciu), po
  `note_full` w odpowiedzi na `Join` karty (zamiast różnicy przychodzi
  `Hello`, a obecność pod starym id znika u innych). Nowa kopia dostaje z
  powrotem struktury starego id, więc kontynuowanie go powtórzyłoby pary
  (klient, zegar), które Core już ma, a te Core bierze za duplikaty i
  porzuca edycję mimo `Saved`. Uchwyt nadal przyjmuje kilka ostatnich id
  (porcje już w drodze kontynuują ich własne zegary), ale karta pisze
  wyłącznie pod id z ostatniego `Hello`; id, którego nie udało się
  zarejestrować, zamyka uchwyt (`Closed{expired}`). Po `note_full` karta
  do tego `Hello` niczego nie przyjmuje. Gotowość (edycja i wysyłanie)
  liczy się od nowa przy każdym `Hello`, przed `Join` i ponowną wysyłką:
  `Hello` z pełnym `state` daje ją od razu, bez niego dopiero cała
  odpowiedź na `Join` (porcje `RemoteUpdate` z `sync`, ostatnia porcja
  wsadu); żadna inna aktualizacja, nawet zdalne usunięcie przed tą
  odpowiedzią, gotowości nie daje. Bezczynny pokój
  bez `force` jest zwalniany tylko wtedy, gdy zapisał wszystko (kolejka,
  `held`, generacja) i nadal nikt na niego nie czeka; inaczej zostaje.
  Porcje
  innych autorów czekające w kolejce nie są zapisywane ani potwierdzane,
  dopóki odbudowany dokument nie pokaże, że integrują się bez odrzuconej
  treści; sprawdzane są razem (porcja zależna od późniejszej porcji tej samej
  kolejki przechodzi), a wszystkie porcje autora, którego porcja się nie
  integruje, odpadają. Identyfikator klienta uczestnika, którego porcje pokój
  już zapisał, nie jest przy odbudowie kolizją. Odrzucony pierwszy zapis
  szkicu dodatkowo zamyka uchwyty jego autorów (`Closed{not_found}`).
  Przejściowa odmowa ponawia zapis po przerwie. `Join` sprawdza pod blokadą
  pokoju, że uchwyt jest otwartym uczestnikiem, a odpowiedź (różnica,
  obecność) trafia do kolejki połączenia tylko, gdy uchwyt nadal jest
  otwarty, więc cofnięcie dostępu w trakcie `Join` nie wysyła treści. Bufor
  ramek uchwytu, którego karta jeszcze nie przejęła, jest odtwarzany do
  `Closed` włącznie; późniejszy `Hello` tego uchwytu niczego nie otwiera.
- Załączniki: obraz i plik w dokumencie to węzeł `image{src: att:<file_id>}`
  albo link `att:`; bajty leżą w `[[file_store]]` deklaracji `[[collab_store]]`
  z `scope_id` = `doc_id`. Wysyłka idzie
  `AddonDocumentUploadChunkRequest.collab_handle` (otwarty uchwyt `Write` tego
  połączenia, użytkownika, addonu i organizacji; zamiast sprawdzenia panelu),
  wymaga `file.write`, a ostatni kawałek zwraca `doc_ref` = `file_id`
  zatwierdzonego pliku. Pierwszy załącznik szkicu najpierw tworzy notatkę (ta
  sama ścieżka pierwszego zapisu co porcje i zapis markdown). `ReadAttachment`
  z uchwytu `Read` albo `Write` i `file.read` dla pliku z tego samego
  dokumentu daje `Attachment` z nazwą pliku `name` i `grant` (`FileReadRequest`) związanym z
  połączeniem, użytkownikiem i uchwytem: zamknięcie uchwytu (`Leave`, cofnięcie,
  rozłączenie) unieważnia jego granty od razu. Plik innego dokumentu albo brak
  uprawnienia = `Attachment` bez `grant`, `name` i `error`; `error =
  rate_limited` tylko przy braku wolnego miejsca na zadanie.
- `FetchImage` pobiera obraz z publicznego adresu przez Core (strażnik SSRF
  `web_research/reader.rs`: przypięty DNS, sprawdzenie każdego przekierowania,
  najwyżej 3 MiB = `COLLAB_EXTERNAL_IMAGE_MAX_BYTES`). Typ z nagłówka musi być
  png/jpeg/gif/webp/bmp i zgadzać się z sygnaturą bajtów, a wymiary z nagłówka
  obrazu mieszczą się w 16384 px na bok i 64 Mpx (inaczej `not_image`). Adres
  prywatny, LAN, loopback, CGNAT, zarezerwowany, dokumentacyjny, multicast albo
  nierozwiązywalny = `private_address`. `save = false` zwraca `mime` + `data`
  tylko karcie, która pytała; `save = true` (uchwyt `Write` + `file.write`)
  zapisuje obraz jako załącznik i zwraca sam `file_id`, a klient przepisuje
  węzeł na `att:`.
- Dyktowanie: nagranie to wysyłka `AddonDocumentUploadChunkRequest` ze
  znacznikiem `audio_capture` i `collab_handle`. Core trzyma je wyłącznie w
  pamięci, związane z uchwytem (a więc z użytkownikiem i połączeniem) od
  pierwszego kawałka: kawałki po kolei, najwyżej 25 MiB (limit audio STT), 4
  nagrania na uchwyt, 2 min życia, usunięcie przy zamknięciu uchwytu (z
  wierszem audytu `discarded` dla nieprzepisanego). Wysyłka wymaga otwartego
  uchwytu `Write`, `audio.capture` i `stt` oraz `stt_alias`; ostatni kawałek
  zwraca `doc_ref` = odniesienie dla `Transcribe.upload_ref`. Nagranie nie
  trafia do magazynu dokumentów ani do trwałego magazynu blobów (STT dostaje je
  przez ulotny magazyn ramek, usuwany po przebiegu).
- `Transcribe`: Core sprawdza uchwyt `Write`, uprawnienia `audio.capture` i
  `stt` pary (addon, użytkownik), alias `stt_alias` aktywny i związany z
  celem oraz limit (hipoteza częściowa najwyżej co 1,5 s na uchwyt, 40
  transkrypcji na minutę na organizację, addon i użytkownika). Odmowa usuwa
  nagranie bez czytania. Każdy wynik zapisuje wiersz audytu
  `collab.transcribe`; odpowiedź to `Transcript{seq, text, final}` albo
  `Transcript` z `error`. Hipotezy częściowe: przeglądarka wysyła co 1,5 s cały
  rosnący bufor jako nowe nagranie z `final = false`. STT zawsze transkrybuje,
  nigdy nie tłumaczy: językiem jest język interfejsu wybrany przez
  użytkownika (`preferred_language`), a bez niego polski; Core nie zostawia
  wyboru języka silnikowi. Udany `Transcript` z `final = true` i niepustym tekstem wysyła
  addonowi-właścicielowi `collab.dictated` (przeglądarka wstawia tekst sama,
  jako zwykłą zmianę Yjs).
- `GetSource` -> `Source`: kanoniczny markdown dokumentu i jego sha256 (ta
  sama wartość co `base_sha256` dla `ApplyMarkdown`). Źródło dłuższe niż
  1 MiB jedzie jako partia ramek `Source` (kawałki tekstu cięte na granicy
  znaku, wspólne `batch`, malejące `left`, `total`, ten sam `sha256`), którą
  przeglądarka skleja; zasada partii jak dla `RemoteUpdate`. Reguła dla
  etapu P8e: odpowiedzi `VersionState` i `Preview` niosą stan całego
  dokumentu, więc stan większy niż 1 MiB musi jechać tak samo - jako partia
  kawałków z `batch`/`left` wysłana jako ruch hurtowy kolejki, nigdy jedna
  ramka w `Part` ponad budżet odbiorcy (8 MiB). `InsertMarkdown` (uchwyt
  `Write`) wstawia bloki fragmentu markdown przed blokiem najwyższego poziomu
  wskazanym pozycją względną `at` (`tentaflow-richdoc::body_index`); w pustym
  szkicu pozycja wskazuje korzeń `body`, który Core tworzy przed jej
  rozwiązaniem. `anchor`, `head` i `seen` (wszystkie trzy albo żadne) to
  zaznaczenie zastępowane wklejeniem: dwie pozycje względne Yjs jego końców
  (w dowolnej kolejności) i wektor stanu Yjs v1 tego, co przeglądarka widziała
  przy zaznaczaniu. Core rozwiązuje je na migawce dokumentu poza blokadą
  pokoju (`tentaflow-richdoc::delete_range`, koszt liniowy względem
  dokumentu, z limitem pracy 4 mln odwiedzonych węzłów i ciągów tekstu -
  przekroczenie daje `stale`); porcja
  innej karty, która przyjdzie w tym czasie, trafia do pokoju przed
  wklejeniem i łączy się z nim jak w Yjs, bo usuwana jest wyłącznie treść
  znana z `seen`. `seen` jest deklaracją przeglądarki i tylko zawęża
  usuwanie do struktur, które pokój i tak ma: zegar powyżej stanu pokoju nie
  jest stanem, który przeglądarka mogła widzieć, i daje `stale`. Usuwana jest
  tylko treść znana z `seen`: zaznaczone znaki, atomy i bloki-liście oraz
  bloki i kontenery, których cała struktura leży w zaznaczeniu. Wymagana
  struktura zostaje (wiersze i komórki tabeli, akapit komórki, pierwszy
  akapit elementu listy), a częściowo zaznaczony kontener nigdy nie znika, więc
  tabela z jedną zaznaczoną komórką zachowuje pozostałe, a element listy swój
  pierwszy akapit i niezaznaczone podlisty. Kontener o treści `block+`
  (cytat, element listy, komórka), z którego usunięcie zabrało wszystkie
  bloki, dostaje pusty akapit, a wynik przed zapisem jest sprawdzany ze
  schematem dokumentu. Częściowo zaznaczony akapit, który
  usunięcie opróżniło, znika tylko wtedy, gdy jest pusty w chwili zapisu:
  tekst dopisany w międzyczasie przez innego użytkownika zostaje. Przyjęta
  semantyka CRDT: treść współbieżna z usunięciem rodzica (porcja napisana
  bez wiedzy o wklejeniu, które usunęło cały jej akapit, także czekająca na
  koniec zapisu wklejenia) ginie razem z nim, jak w dwóch przeglądarkach na
  zwykłym y-prosemirror. Bloki nie są
  łączone; przeglądarka wskazuje `at` między blokiem początkowym a końcowym.
  Pozycja, której dokument nie rozwiązuje, daje `stale`, pozycja dłuższa niż
  1 KiB albo za duży `seen` - `too_large`, a niepełny komplet pól - `failed`;
  po rozpoznaniu uchwytu każda odmowa to `Written{seq, error}`.
  Każdy zapis markdown (`ApplyMarkdown`, `InsertMarkdown`)
  dostaje odpowiedź `Written` z tym samym `seq`: bez `error` = zapisany albo
  bez zmian; `stale` = dokument ma już inny sha256 niż `base_sha256` albo
  pozycja `at` leży w zmianach, których pokój nie zna (przeglądarka czyta
  źródło ponownie); `rate_limited` = brak miejsca na zadanie albo limit;
  `denied`, `too_large`, `failed` jak dla innych zadań. Ramka zapisu z uchwytu
  `Read` zamyka go (`Closed{invalid}`). Zapis przez zamknięty w międzyczasie
  uchwyt nie jest wykonywany. `InsertMarkdown.dictated = true` oznacza tekst
  z dyktowania: po jego zapisie (w nowym albo istniejącym dokumencie) addon
  dostaje `collab.dictated`, tak samo jak po finalnym `Transcript`.
- Historia wersji (ramki 24-31). `ListVersions` -> `Versions` z tym samym
  `seq`; Core wysyła też `Versions` z `seq = 0` do wszystkich uchwytów pokoju,
  gdy przybyła wersja. `head` to numer najnowszej wersji; `entries`
  (od najnowszej) dostaje tylko uchwyt `Write`, uchwyt `Read` widzi samo
  `head`. `GetVersion` -> `VersionState`: stan wersji jako aktualizacja Yjs v1
  świeżego dokumentu albo `error` (`not_ready`, gdy węzeł nie ma jeszcze
  wszystkich porcji, z których wersja powstaje; duży stan jedzie w `Part`).
  `MarkVersion` (ten sam stan co najnowsza wersja = zmiana jej nazwy, inaczej
  nowa wersja z nazwą) i `RestoreVersion` (zapis dawnej wersji do żywego
  dokumentu) odpowiadają `Written` z tym samym `seq`. `RestoreVersion.base`
  to migawka (Yjs v1 `encodeSnapshot`: zbiór usunięć i wektor stanu) kopii,
  z której użytkownik przywraca: dokument zmieniony od tego stanu (treść
  albo tytuł, także samo usunięcie) = `stale`, niezapisane zmiany
  w kolejce = `rate_limited`. `ins`/`del` liczą jednostki Yjs: znaki UTF-16 oraz po jednej na
  element bloku i zmianę formatowania. Uchwyt `Read` dostaje na `GetVersion`
  odpowiedź `denied`, a `MarkVersion`/`RestoreVersion` zamykają go
  (`Closed{invalid}`) jak każda ramka zapisu. Przywrócenie zapisuje najpierw
  bieżący stan dokumentu jako osobną wersję (błąd zapisu tej wersji =
  `failed`, nic nie jest przywracane), potem strukturę i tytuł wersji
  wprost z jej stanu Yjs, bez kroku przez markdown (puste akapity i twarde
  złamania zostają), jako nową porcję (`kind = 2`, historia nie jest
  przepisywana) i wersję `restore`. Id wersji i zapisana migawka używają
  kanonicznego kodowania (klienci rosnąco), więc ta sama migawka ma to samo
  id na każdym węźle; dwie nazwy z tym samym `(name_ms, name_by)` rozstrzyga
  porównanie bajtów nazwy. Pusta albo dłuższa niż 120 znaków nazwa
  daje `failed`; `not_found` = brak wersji tego dokumentu; stan większy niż
  limit `Part` przeglądarki albo porcje ponad 32 MiB = `too_large`. `PreviewMarkdown` -> `Preview`: dokument z markdownu trybu źródła
  jako aktualizacja Yjs v1 i, dla każdego bloku najwyższego poziomu, numer
  linii źródła (od 1), od której się zaczyna; przy `error` lista jest pusta.
- Zadania (`ReadAttachment`, `FetchImage`, `Transcribe`, `GetSource`,
  `ApplyMarkdown`, `InsertMarkdown`, `GetVersion`, `MarkVersion`,
  `RestoreVersion`, `PreviewMarkdown`) biegną poza pętlą odczytu w ograniczonej
  puli: 32 naraz w procesie, 4 na użytkownika i instancję addonu. Brak
  miejsca = natychmiastowa odpowiedź `rate_limited` (`Resync` dla `GetSource`),
  bez kolejki; `ListVersions` czyta same wiersze wersji (bez migawek) i
  odpowiada od razu, bez zadania; odmówione `Transcribe` usuwa nagranie z wierszem audytu.
  Odpowiedź jest publikowana pod tą samą blokadą co zamknięcie uchwytu: albo
  przed `Closed`, albo wcale. Załącznik zatwierdzony przez uchwyt zamknięty w
  trakcie zatwierdzania jest cofany pod blokadą instancji, i tylko ten zapis
  (plik istniejący wcześniej albo zapisany później zostaje). Wiersz rodzica
  szkicu i metadane pierwszego załącznika powstają w jednej transakcji.

### 20.3 Funkcje hosta (uprawnienie `collab`)

Nowe funkcje, bez podbicia `ADDON_WIRE_REV`. Wywołanie
`(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`, wejście i wyjście
CBOR z kluczami liczbowymi:

| Funkcja | Wejście | Wyjście |
|---|---|---|
| `collab_open_v1` | `CollabOpenInput {0: doc_id, 1: access CollabAccess, 2?: create_row SqlStatement {0: query, 1: params}}` | `CollabOpenOutput {0: handle u64, 1: client_id u64}` |
| `collab_apply_v1` | `CollabApplyInput {0: doc_id, 1: content CollabContent, 2: mode CollabApplyMode, 3?: base_sha256 bstr(32), 4?: create_row, 5?: title tstr}` | `CollabApplyOutput {0: status CollabApplyStatus, 1: content_sha256 bstr(32)}` |
| `collab_revoke_v1` | `CollabRevokeInput {0: doc_id, 1?: user_id}` | `CollabRevokeOutput {0: closed u32}` |

`CollabContent` to unia: `Markdown` d=0 `{1: text tstr}`, `Update` d=1
`{1: data bstr}`. `CollabApplyMode` create=0, append=1, replace=2
(`replace` wymaga `base_sha256`); `CollabApplyStatus` applied=0, stale=1,
unchanged=2. `collab_open_v1` działa tylko z wywołania UI ze stemplem
połączenia (nigdy z ticku, zadania, tła ani instancji usługowej). Uchwyt
startuje nieaktywny: nie dostaje `Hello`, treści ani ramek pokoju, a jego
ramki są pomijane, dopóki Core nie potwierdzi bieżącego dostępu eksportem
`on_collab_access` (świeży odczyt po rejestracji uchwytu). Dostęp co najmniej
taki, z jakim otwarto, aktywuje uchwyt i dopiero wtedy idzie `Hello`; niższy
albo brak odpowiedzi zamyka go `Closed{revoked}` bez żadnej treści; brak
potwierdzenia w ciągu 15 s (`CONFIRM_DEADLINE`, także gdy addon nie ma
eksportów) też. `Closed` może więc przyjść przed `Hello`, a przeglądarka dostarcza go
edytorowi, który przejmie uchwyt. Niezależnie od zapisów replikowanych Core
co 60 s pyta addon o dostęp do wszystkich otwartych uchwytów. `create_row` to `INSERT` do `parent_table`
deklaracji `[[collab_store]]`, wykonywany w transakcji pierwszej porcji.

`CollabMaterialized` niesie klucze `8: authored_here bool` i `10: edited
bool` (klucz 9 jest wycofany i nie wraca), oba o najnowszym zapisanym wierszu
aktualizacji dokumentu (`created_at DESC, id DESC`), odczytanym w tej samej
transakcji co tekst: `edited` = edycja albo zapis, nie porcja początkowa z
tekstu sprzed współedycji, `authored_here` = ten węzeł go zapisał (węzeł bez
runtime sync zawsze `true`). `authored_here` wybiera tylko właściciela pracy,
nie tożsamość wersji. Addon wykonuje zapisy aliasów i kolejkę analizy tylko
dla `authored_here`; Notatki zapisują w kolejce węzeł właściciela i
identyfikator zadania (`job`, dla treści skrót scalonego sha256 i tytułu),
pracę żywej notatki bierze tylko właściciel, a zakończenie, błąd i odroczenie
dotyczą tylko wiersza z tym samym `job`. Wiersz bez właściciela (sprzed
migracji, gdy notatka nie ma stempla zapisu) może być wykonany przez dowolny
węzeł wyłącznie jako idempotentne sprzątanie usuniętej notatki. Materializacja
czyta zawsze zapisane wiersze, a ta sama czwórka (sha256, tytuł,
`authored_here`, `edited`) nie jest wysyłana drugi raz. `created_at` wierszy aktualizacji jest w milisekundach Unix (wiersz
początkowy migracji bierze sekundy rodzica razy 1000).

Pierwsza zapisana porcja nowego dokumentu wysyła do eksportu `on_event`
TEGO addonu (nigdy innych, nigdy przez szynę) `EventDelivery` z
`event = "collab.created"` (`COLLAB_CREATED_EVENT`), `payload` =
`CollabCreatedEvent {0: store tstr, 1: doc_id tstr}` i `source_user` = autor;
po zapisie tekstu z dyktowania (`InsertMarkdown.dictated`) i po udanym
finalnym `Transcript` z niepustym tekstem tak samo
`event = "collab.dictated"` (`COLLAB_DICTATED_EVENT`) z `CollabDictatedEvent
{0: store tstr, 1: doc_id tstr}` (SDK: `collab_dictated(&delivery)`);
SDK: `collab_created(&delivery)`.

Eksporty, którymi Core woła addon (materializacja i ponowne sprawdzenie
dostępu, decyzja D3 b): `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md`,
"Eksporty addonu".

## 21. Magazyn plików addonu (`[[file_store]]`)

Funkcje hosta (nowe, bez podbicia `ADDON_WIRE_REV`), wejście i wyjście CBOR
z kluczami liczbowymi; opis zasad: `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md`
sekcja 6d.

| Funkcja | Wejście | Wyjście |
|---|---|---|
| `file_put_v1` (+ bajty kawałka osobnym ptr/len) | `FilePutInput {0: store, 1: upload_id, 2: seq u32, 3: total u32, 4: mime}` | `FilePutOutput {0?: staged_ref}` |
| `file_commit_v1` | `FileCommitInput {0: store, 1: staged_ref, 2: scope_id, 3: name, 4?: mode FileMode}` | `FileCommitOutput {0: file_id, 1: sha256 bstr(32), 2: size u64, 3: mode, 4: availability}` |
| `file_read_v1` (bajty do osobnego bufora) | `FileReadInput {0: store, 1: file_id, 2: offset u64, 3: max_len u32}` | `FileReadOutput {0: availability, 1: size u64}` |
| `file_stat_v1` | `FileStatInput {0: store, 1: file_ids [tstr] (do 256)}` | `FileStatOutput {0: entries [{0: file_id, 1: availability, 2?: holder_node_id, 3?: holder_last_seen_ms i64, 4?: bytes_done u64}]}` |
| `file_grant_v1` | `FileGrantInput {0: store, 1: file_id}` | `FileGrantOutput {0: grant, 1: expires_ms i64}` |
| `file_archive_v1` | `FileArchiveInput {0: store, 1: action, 2: args}` | `FileArchiveOutput {0: handle, 1: paths, 2: content bstr, 3: file_id, 4: pending, 5?: index u32, 6: available_commits u32, 7: max_commits u32, 8: target_ids}` |
| `file_delete_v1` | `FileDeleteInput {0: store, 1: target FileDeleteTarget}` | `FileDeleteOutput {0: deleted u32}` |

Operacje `FileArchiveAction` to open=0, read=1, stage=2, create=3, append=4,
finish=5, close=6, resolve=7, copy=8 i commit=9. Parametry mają postać
`FileArchiveArgs {0: handle, 1: index u32, 2: path, 3: scope_id, 4: mime, 5: content bstr, 6: assets [{0: path, 1: file_id}], 7: source_scope_id}`.

Enumy: `FileMode` replicated=0, on_demand=1; `FileAvailability` local=0,
fetching=1, remote=2, offline=3, deleted=4, not_found=5; `FileAccess`
read=0. `FileDeleteTarget` to unia: `File` d=0 `{1: file_id}`, `Scope` d=1
`{1: scope_id}`. Eksport `on_file_access`: `FileAccessInput {0: store, 1:
queries [{0: scope_id, 1: user_id}]}` -> `FileAccessOutput {0: answers [{0:
scope_id, 1: user_id, 2?: access FileAccess}]}`. `FileFetchOpen {0: org_id,
1: instance_id, 2: store, 3: file_id, 4: sha256 bstr(32)}` to treść
`request_cbor` komendy mesh `AddonFileOpen {assertion, request_cbor}`
(asercja z zakresem `addon-file`, `args_digest` wiąże te bajty) ->
`AddonFileOpenResult {session_id bstr(16), size u64, error}`; potem
`AddonFileRange {session_id, offset u64, len u32 (do 4 MiB)}` ->
`AddonFileRangeResult {bytes, error}`. Komendy mesh są kodowane serde
(tagi po nazwie wariantu, dopisane na końcu `MeshCommandType`). Numery: `tentaflow-sdk-spec/wire-numbers.lock`,
złote wektory `file_commit_input`, `file_read_output`, `file_access_input`,
`file_access_output`, `file_fetch_open`.

Przeglądarka (binarny WS, `MessageBody::AddonDocumentBody`, tagi po nazwie
wariantu, dopisane na końcu): `AddonDocumentUploadChunkRequest.file_store`
(`Option<String>`, `#[serde(default)]`) kieruje wysyłkę do magazynu - ostatni
kawałek zwraca `doc_ref` = `staged_ref` związany z użytkownikiem sesji (bramki
jak dla dokumentów plus `file.write` i `mime_allow`). `FileReadRequest {grant,
offset u64, len u32 (do 512 KiB)}` -> `FileReadResponse {availability
AddonFileAvailability, size u64, mime, bytes, holder_node_id?,
holder_last_seen_ms?, bytes_done?}` (trzy ostatnie pola `#[serde(default)]`;
odczyt pliku spoza węzła uruchamia pobieranie dla użytkownika uprawnienia); uprawnienie z innego
połączenia, innego użytkownika, wygasłe, cofnięte albo plik usunięty =
`NotFound`. `UploadAbortRequest {addon_id, upload_id}` -> `UploadAbortResponse
{upload_id, released bool}` porzuca niedokończoną wysyłkę do magazynu
(`file_store` albo załącznik uchwytu collab) tego połączenia i użytkownika
sesji i od razu zwalnia jej miejsce; `released = false`, gdy takiej nie było.
Zamknięcie połączenia porzuca wszystkie jego niedokończone wysyłki. Operacje bajtów w Sync Ledger wymagają `SCHEMA_VERSION` 35.

## 22. Kod klienta addonu i funkcje serwera

Addon może mieć, obok modułu serwera `addon.wasm`, drugi moduł `client.wasm`
uruchamiany w przeglądarce. Kod klienta obsługuje interakcje panelu bez rundy
do Core i woła funkcje serwera addonu. Oba moduły powstają z jednego crate'a:
`#[server]` i `#[client]` (SDK Rust, `addon-sdk/macros`). SDK C# nie buduje
modułu klienta. Typy: `tentaflow-sdk-spec/src/protocol/ui/{client_module,client_abi}.rs`,
`action.rs`, `panel.rs`; numery w `wire-numbers.lock`. Opcjonalny klucz to brak
klucza, jawny `null` jest odrzucany.

### 22.1 Moduł i paczka

- Tabela `[client]` w manifeście (`max_memory_mb` 1-64, domyślnie 16) włącza
  budowę `client.wasm` (`wasm32-unknown-unknown`, cecha `client`, stos 256 KiB).
- Paczka niesie `client.wasm` oraz deskryptory `server_fns.cbor` i
  `client_fns.cbor`. Build odrzuca moduł, którego deskryptor nie zgadza się z
  tabelą eksportów, który importuje coś spoza `tentaflow_client` albo ma pamięć
  ponad limit. Wszystkie te pliki wchodzą do `bundle_hash`.
- `#[server(lane, max_arg_bytes, max_reply_bytes, mutates, replay, rate)]`:
  domyślnie tor `serial`, argumenty 16 KiB (najwyżej 512 KiB), odpowiedź 32 KiB
  (najwyżej 64 KiB). Funkcja z `mutates` musi mieć `replay` (§22.5).
  `#[client(lane)]`: `serial` albo `latest`. Najwyżej 256 funkcji każdego rodzaju.
- Core wstrzykuje do `client.wasm` licznik paliwa i podaje przeglądarce SHA-256
  tak przygotowanych bajtów.

### 22.2 Dopuszczenie i dostarczenie (K9)

- Kod klienta i funkcje serwera działają tylko dla addonu **wbudowanego w
  lokalną binarkę**, gdy zatwierdzony `bundle_hash` instancji równa się haszowi
  paczki w tej binarce. Bajty nigdy nie pochodzą z bazy, synchronizacji ani
  wgranego pliku.
- Spełniony warunek: Core wpisuje do powłoki `client: ClientModuleRef {0: sha256,
  1: size, 2: wire_rev, 3: generation, 4: local_caps, 5: max_memory_mb,
  6: server_fns, 7: client_fns}`, gdzie `server_fns` to `ServerFnInfo {0: name,
  1: lane, 2: mutates, 3: max_arg_bytes, 4: max_reply_bytes}`. Niespełniony:
  `client_unavailable = not_admitted`. Panel działa wtedy dalej, a pierwszy
  użyty handler klienta pokazuje toast `addon.client_unavailable`. Powłoka
  addonu z którymkolwiek z tych kluczy jest odrzucana.
- `Handler::Client`, którego moduł panelu nie eksportuje, jest odrzucany jako
  `unknown_action`.
- Przeglądarka pobiera moduł przez `AddonClientModuleRequest {addon_id, sha256}`
  i dostaje strumień `AddonClientModuleChunk` (porcje do 512 KiB). Core sprawdza
  przy tym od nowa widoczność addonu dla użytkownika i zatwierdzenie; każda
  odmowa brzmi tak samo (`Unavailable`).
- Strona sprawdza rozmiar i SHA-256 **przed** kompilacją, a sekcję
  `tentaflow.wire_rev` przed utworzeniem instancji. Skompilowany moduł żyje
  tylko w pamięci strony (bez IndexedDB i Cache API). Pobieranie bez nowych
  bajtów przez 60 s jest nieudane.

### 22.3 ABI modułu klienta

Eksporty: `memory`, `tentaflow_client_alloc`, `tentaflow_client_free`,
`tentaflow_client_init` (`ClientInit`), `tentaflow_client_wake` (`ClientWake`) i po
jednym `tf_cli__<nazwa>(in_ptr, in_len) -> i32` (`ClientEvent {params, detail, state}`).
Licznik paliwa dodaje `__tf_fuel_set` / `__tf_fuel_get`.

Importy, wszystkie z modułu `tentaflow_client`:

| Import | Działanie |
|---|---|
| `state_read` | wartość stanu panelu pod ścieżką |
| `state_write` | operacje na stanie, tylko pod `__ui`, `__draft`, `__optimistic` |
| `collection_item` | mapa CBOR `{0: collection tstr, 1: id tstr, 2: fields [tstr]}`. Odczyt od 1 do 32 nazwanych pól wiersza o dokładnym identyfikatorze. Wynik zawiera tylko istniejące pola. Brak wiersza daje `null`. |
| `collection_query` | do 256 rekordów kolekcji panelu i liczba pasujących |
| `render` | `SlotContent`, `SlotClear`, `SlotShow`, `SlotHide` albo `Command` |
| `run_local` | wykonanie `Handler` `Local` albo `Backend` bez zmian optymistycznych (nigdy `Both` ani `Client`) |
| `server_call`, `server_call_drop` | wywołanie funkcji serwera i rezygnacja z niego |
| `timer`, `timer_drop` | jednorazowe obudzenie po 10 ms - 60 s |
| `watch`, `unwatch` | obserwacja ścieżki stanu oraz zakończenie obserwacji ścieżki lub rekordu |
| `watch_item` | Wejście jak w `collection_item`. Obserwacja obecności rekordu i wybranych pól w kolekcji panelu. Obudzenie po zatwierdzeniu całej paczki. Ten sam limit i identyfikatory co `watch`. |
| `i18n` | tekst z tabeli panelu |
| `local_date` | dzień w strefie czasowej przeglądarki jako liczba YYYYMMDD |
| `now_ms`, `random_bytes`, `log` | czas, do 256 losowych bajtów, linia konsoli do 1 KiB |
| `fuel_exhausted` | wołany tylko przez licznik paliwa |

Na wejściu przez adres `#/addon-app?addonId=…&panelId=…&itemId=…`
klient może raz pobrać id przez `ClientCx::take_panel_item()` w obsłudze
`Loaded`. Wartość trafia do nietrwałej ścieżki `__ui.__panel_item`.
Sam adres nie przyznaje dostępu. Addon sprawdza uprawnienia bieżącego
użytkownika na serwerze przed otwarciem zasobu.

Kod importu: 0 gotowe, 1 odmowa reguły, 2 brak, 5 złe wejście, 6 za mały bufor
(wymagana długość pod `out_len_ptr`), 11 limit. `server_call`, `timer`, `watch` i `watch_item`
zwracają dodatni identyfikator albo zanegowany kod. Kod eksportu: 0 gotowe,
1 złe wejście, 2 błąd, 3 za mały bufor.

Każde wejście do modułu to **odcinek**. Jego skutki (zapisy, renderowanie,
wywołania) strona stosuje razem, w kolejności, dopiero po powrocie. Odcinek
zakończony pułapką nie zostawia żadnych skutków.

Po stronie serwera: `tf_srv__<nazwa>(args_ptr, args_len, out_ptr, out_cap,
out_len_ptr) -> i32` i, dla `mutates`, `tf_auth__<nazwa>(args_ptr, args_len) -> i32`.
Zaufany kontekst wywołania daje funkcja hosta `call_context_v1`.

### 22.4 Cykl życia i limity

Instancja należy do jednej epoki panelu: `fetching` → `compiling` →
`initializing` → `ready`, a kończy się jako `failed`, `trapped` albo `destroyed`.
Nowa powłoka tworzy nową instancję. Koniec epoki (resynchronizacja, zerwane
połączenie, zamknięcie panelu) niszczy bieżącą razem z jej licznikami i
wywołaniami. Pamięć modułu nie jest więc miejscem na nic trwałego.

| Limit | Wartość |
|---|---|
| Paliwo na odcinek | 20 000 000 |
| Koszt importu | 1000 + 1 za bajt wejścia i wyjścia; `collection_query` dodatkowo 500 za każdy element przeszukiwanej kolekcji |
| `collection_query` na odcinek | 8 |
| Zdarzenia czekające na `init` | 16 (najstarsze wypada z toastem) |
| Czasomierze / obserwacje | 16 / 32 |
| Wywołania serwera w toku | 64 |
| Instancje na stronie | 8 (kolejna niszczy najstarszą ukrytą) |
| Linie `log` | 100 na sekundę |

Wyczerpane paliwo, pamięć ponad `max_memory_mb`, inna pułapka albo trzy kolejne
odcinki dłuższe niż 50 ms wyłączają moduł do następnej powłoki (`trapped`, toast
`addon.client_disabled`). Reszta panelu działa dalej. Odczyt dużego stanu płaci
za każdy bajt, więc drzewo albo listę bez górnej granicy trzeba czytać przez
`collection_query`, a nie `state_read`.

### 22.5 `ServerCall`, `CancelRead` i `ServerReply`

`ServerCall` (0x0132) niesie addon, panel, epokę, nazwę funkcji, argumenty jako
kanoniczne bajty CBOR, `idempotency_key` (bstr 16, dokładnie dla `mutates`) i
`user_gesture`. Wywołanie jedzie torem panelu (§6.5.1) z torem z deskryptora;
`latest` i `stream` wypierają wcześniejsze wywołania tej samej funkcji z tego
samego połączenia. Limit czasu jest ten sam co dla akcji: 2 s, `stream` 120 s.
Odpowiedź to zawsze jeden `ServerReply` (0x0133), po komunikatach wywołania, w tej
samej kolejce.

Gdy kod klienta przestaje czekać na odczyt, host usuwa niewysłane żądanie.
Dla wysłanej funkcji `latest` z `mutates = false` host przesyła raz
`CancelRead` (0x0134) z polami `0 addon_id`, `1 panel_id`, `2 panel_epoch`
i `3 intent` (identyfikator oryginalnego wywołania). Core sprawdza deskryptor
funkcji, użytkownika, połączenie, panel, epokę oraz intencję. Zadanie
oczekujące opuszcza kolejkę, a działające otrzymuje sygnał przerwania.
Wyszukiwanie frazy sprawdza go przy odczycie kolejnych stron. Bramka kończy
oczekiwanie na zdalnym węźle przez zamknięcie strumienia odpowiedzi.
Spóźnione lub powtórzone anulowanie niczego nie zmienia. Jedyny `ServerReply`
rozlicza pierwotną intencję bez budzenia porzuconego zadania w WASM.
Sam `CancelRead` nie wymaga potwierdzenia. Po przekroczeniu czasu oczekiwania
albo zakończeniu modułu host anuluje oczekujący odczyt przed usunięciem
intencji. Zamknięcie panelu w Core przerywa odczyty `latest` tej epoki
również po utracie łączności. Zapisy zachowują własne zasady rozliczenia.

Core sprawdza przy przyjęciu, przed startem, na wybranym workerze i przed oddaniem
wyniku: sesję logowania, aktywne konto i członkostwo w organizacji, widoczność
addonu, uprawnienie `ui`, gotowy panel w tej epoce, generację kodu, zatwierdzenie
paczki i rozmiar argumentów. Wynik, którego nie wolno już oddać, jest
zatrzymywany.

`result` to `Result<T, E>` funkcji (`{0: 0, 1: T}` albo `{0: 1, 1: E}`). Moduł
klienta dostaje go jako `ServerReplyBody` z jednym `ServerOutcome`:

| Wynik | Znaczenie | Ponowienie z tym samym kluczem |
|---|---|---|
| 0 `Ok` | funkcja odpowiedziała (także własnym błędem `E`) | - |
| 1 `Superseded` | wyparte przez nowsze wywołanie lub anulowane | nie |
| 2 `RateLimited` | odmowa, `retry_after_ms` | nie, nowe wywołanie |
| 3 `Unavailable` | kod niedopuszczony albo nieznana funkcja | nie |
| 4 `AddonUnloaded` | addon wyłączony albo podmieniony | nie |
| 5 `Disconnected` | brak odpowiedzi, wynik nieznany | tak |
| 6 `QueueOverflowed` | wynik przepadł w kolejce, nieznany | tak |
| 7 `StaleKey` | klucz za stary albo wynik nieustalony | nie |
| 8 `Protocol` | niezgodność protokołu | nie |
| 9 `Rejected` | odmowa z kodem błędu | nie |
| 10 `QueueExpired` | 10 s w torze, nie uruchomione | tak |
| 11 `Error` | funkcja się przerwała | nie |

Strona ogłasza `Disconnected` sama, gdy odpowiedź nie przyjdzie w 30 s (`stream`:
150 s).

**Idempotencja mutacji.** Klucz wystawia host przeglądarki, nigdy moduł: 8 B czasu
(ms, big endian) i 8 B losowych. Ponowienie (`retry_of`) wymaga tej samej funkcji
i tych samych bajtów argumentów. Core zapisuje rezerwację w `addon_idempotency`
przed wykonaniem i wynik po nim:
- klucz z gotowym wynikiem oddaje zapisany wynik **bez ponownego wykonania**, ale
  najpierw pyta addon (`tf_auth__`, funkcja `replay`), czy użytkownik nadal może go
  zobaczyć; kontekst ma wtedy rodzaj `auth_replay`;
- klucz w trakcie wykonania: `CallInProgress`; klucz o nieustalonym wyniku (błąd,
  pułapka, restart węzła w trakcie): `StaleIdempotencyKey`;
- ten sam klucz z innymi argumentami: `TypeMismatch`, z inną sesją logowania:
  `PermissionDenied`, z inną wersją paczki: `CapabilityNotGranted`;
- przyjmowane są klucze nie starsze niż 23 h i nie dalej niż 5 min w przyszłości,
  wiersze żyją 24 h, najwyżej 1024 na użytkownika i addon (pełna tabela odmawia
  tylko nowym kluczom). Dolna granica czasu nigdy się nie cofa, więc cofnięty
  zegar nie pozwala wykonać mutacji drugi raz.

Gwarancja dotyczy jednego wykonania na jednym węźle. Nie zastępuje transakcji w
samym addonie.

### 22.6 Granica zapisu (K11)

- Kod klienta i fragmenty, które renderuje, piszą stan tylko pod `__ui`, `__draft` i
  `__optimistic`. Stan addonu zmienia wyłącznie Core.
- `render` dotyczy tylko slotów z `SlotDecl.owner = client`; addon z serwera nie
  wypełnia takiego slotu. Fragment przechodzi `validate_tree` w przeglądarce
  (`tentaflow-ui-validate-wasm`) przed zastosowaniem.
- Fragment klienta i `run_local` mogą wskazać tylko akcję, którą panel już
  zadeklarował, i tylko akcje lokalne z `local_caps`. Rozstrzyga zawsze Core.
- Walidacja w przeglądarce chroni panel przed błędem modułu, nie Core przed stroną:
  argumenty `ServerCall` są tak samo niezaufane jak parametry akcji.
