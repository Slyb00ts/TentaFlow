# Host Functions - Dokumentacja ABI addonow WASM

Addony TentaFlow dzialaja jako moduly WASM (WebAssembly) uruchamiane w sandboxie.
Komunikacja z hostem (Core) odbywa sie wylacznie przez zdefiniowane host functions.
Kazda funkcja operuje na pamieci liniowej guest (WASM) przez wskazniki i dlugosci.

Dokumentacja zasad ACL i synchronizacji czesciowej dla autorow addonow jest w
`tentaflow-core/addon-sdk/SYNC_ACL.md`.

---

## Konwencje ABI

- Parametry tekstowe: `(ptr: i32, len: i32)` - wskaznik i dlugosc UTF-8 w pamieci guest
- Bufor wyjsciowy: `(out_ptr: i32, out_capacity: i32, out_len_ptr: i32)` - wskaznik, pojemnosc, oraz wskaznik na u32 LE z faktycznym rozmiarem
- Zwracana wartosc `i32`: kod statusu (0 = sukces, !=0 = blad)
- Zwracana wartosc `i64` (packed): `(status << 32) | data_length` - status w gornych 32 bitach, dlugosc danych w dolnych

### Format danych

- Wejscia i wyjscia strukturalne to kanoniczne CBOR wedlug typow z
  `tentaflow-sdk-spec/src/protocol/*.rs`: struktura = mapa z kluczami
  liczbowymi (`#[n(i)]`), zamkniety slownik = liczba (`wire_enum!`, numery
  przypiete w `wire-numbers.lock`), unia = `{0: dyskryminator, 1..n: pola}`.
  Nie ma trybu JSON ani TOML. Pojedynczy tekst (klucz storage, nazwa
  uprawnienia, wiadomosc logu, nazwa serwisu, dostawca OAuth) idzie obok jako
  surowy UTF-8.
- Tresc dowolna (parametry narzedzi i akcji, ladunki i filtry zdarzen,
  schematy narzedzi, wejscie i wynik flow, zapytanie `service_request`) to
  `Value` albo `CborMap` (mapa o kluczach tekstowych).
- Core zamienia tresc dowolna na JSON tylko na wlasnej granicy (kolumna JSON
  w bazie, bus zdarzen, LLM, scheduler) przez
  `tentaflow-sdk-spec/src/protocol/value_json.rs`. Ciag bajtow, klucz
  nietekstowy, NaN/nieskonczonosc albo powtorzony klucz konczy wywolanie
  bledem (zwykle `Operation`); nic nie jest po cichu zmieniane. Liczby
  calkowite zachowuja dokladna wartosc w calym zakresie i64/u64.
- Przyklady w sekcjach 12-17 maja postac `{klucz: wartosc}` z kluczem
  liczbowym i nazwa pola w komentarzu; to ta sama mapa CBOR, ktora idzie na
  drut. Pelny uklad kluczy i numery enumow podaje struktura w odpowiednim
  pliku `protocol/` (np. `camera.rs`, `recording.rs`, `vector.rs`, `gate.rs`).
- Wejscia opisane pochodna `#[cbor(map)]` (wiekszosc struktur) przy
  dekodowaniu pomijaja nieznane klucze i przyjmuja jawny `null` dla pola
  `Option` jako brak wartosci. To zachowanie `minicbor`, nie gwarancja
  formatu: addon nie wysyla kluczy spoza struktury ani `null` zamiast
  pominiecia pola. Unie (`{0: d, 1..n}`) sa scisle: nieznany klucz i jawny
  `null` sa odrzucane.
- Zagniezdzenie danych wejsciowych (tablice, mapy, tagi) jest ograniczone do
  64 poziomow (`MAX_NESTING_DEPTH`); glebsze wejscie, takze odpowiedz
  eksportu `on_request` lub bloku, jest odrzucane jako `Operation` przed
  dekodowaniem.
- Rewizję formatu określa `ADDON_WIRE_REV` = 3 (`tentaflow-sdk-spec/src/lib.rs`).
  Core sprawdza sekcję `tentaflow.wire_rev` (u32 LE) przed utworzeniem instancji.

### Limity payloadu (`PayloadKind`)

Kazda host function ktora przyjmuje payload od addona MUSI sprawdzic rozmiar przez `enforce_payload_size`. Przekroczenie → `ABI_ERR_PAYLOAD_TOO_LARGE` (21).

| Kategoria | Max | Uzycie |
|-----------|-----|--------|
| `ServiceCall` | 8 MB | `service_call(alias, method, payload)` |
| `SqlCombined` | 24 MiB | `sql_exec/query/transaction` - query + params (CBOR) zlozone; notatka do 20 MB miesci sie w jednym zapisie |
| `VectorItem` | 1 MB | `vector_upsert` per item |
| `UiRender` | 2 MB | `ui_render` - drzewo komponentow |
| `Secret` | 64 KB | `secret_set/get` - wartosc |
| `BusBatch` | 8 MB | `bus_publish_v1` input / `bus_consume_next_v1` output - do 1000 rekordow na wywolanie |

### out_cap retry pattern

Kazda host function zwracajaca dane w buforze wyjsciowym uzywa ujednoliconej semantyki retry:

1. Caller alokuje bufor o rozmiarze `out_cap`, przekazuje pointer + capacity + out_len_ptr.
2. Host function probuje pisac:
   - Jesli `actual_size <= out_cap` → zapisuje, `*out_len_ptr = actual_size`, returns `ABI_OK` (0).
   - Jesli `actual_size > out_cap` → NIE pisze, `*out_len_ptr = actual_size` (wymagany rozmiar), returns `ABI_ERR_OUTPUT_BUFFER_TOO_SMALL` (6).
3. Caller realokuje bufor do `actual_size` (z marginesem +10%) i powtarza wywolanie.
4. Max retry: 1 (drugi `ABI_ERR_OUTPUT_BUFFER_TOO_SMALL` → addon bug, audit anomaly).

Przyklad uzycia w SDK (Rust):

```rust
const INITIAL_CAP: usize = 4096;
let mut buf = vec![0u8; INITIAL_CAP];
let mut out_len: u32 = 0;
let status = unsafe {
    host_fn(..., buf.as_mut_ptr() as i32, buf.len() as i32, &mut out_len as *mut u32 as i32)
};
if status == ABI_ERR_OUTPUT_BUFFER_TOO_SMALL {
    let need = (out_len as usize) + (out_len as usize / 10); // +10% margin
    buf = vec![0u8; need];
    let status2 = unsafe {
        host_fn(..., buf.as_mut_ptr() as i32, buf.len() as i32, &mut out_len as *mut u32 as i32)
    };
    // Drugi blad = bug addona; audit_anomaly zostal juz zapisany przez host.
    assert_eq!(status2, ABI_OK);
}
buf.truncate(out_len as usize);
```

### Domyslne timeouty per kategoria

| Kategoria | Timeout |
|-----------|---------|
| `service_call` | 30 s |
| `sql_*` (exec/query) | 30 s |
| `vector_*` (upsert/search) | 5 s |
| `camera_*` (probe/connect) | 15 s |
| `recording_*` (save/get_url) | 60 s |

Przekroczenie → `ABI_ERR_TIMEOUT` (4).

---

## Globalne kody bledow ABI

Wartosci dodatnie (1..24) sa kanoniczne. Zwracaja je wszystkie host functions z wejsciem lub wyjsciem CBOR (HTTP, LLM, web research, zdarzenia, `storage_list`, narzedzia, zadania, uzytkownik, OAuth, `service_request`, kamery, nagrania, robot, flow, SQL, aliasy, strumienie) oraz `ui_notify`. Funkcja, ktora przy sukcesie zwraca identyfikator (`event_subscribe`, `llm_generate_stream_start`), zwraca kod bledu zanegowany (np. `-1` = `Permission`). Starsze host functions na surowym tekscie (`storage_get/set/delete`, `secret_*`, `config_get_v1`, `log_*`, `net_*`, `ui_render_cbor`) zwracaja stale ujemne z tabeli nizej. SDK Rust (`AbiError::from_i32`) i C# (`HostCallException.Error`) mapuja obie rodziny na ten sam `AbiError`.

| Kod | Stala (F1a) | Opis |
|-----|-------------|------|
| 0  | `ABI_OK` | Operacja zakonczona pomyslnie |
| 1  | `ABI_ERR_PERMISSION` | Brak wymaganych uprawnien |
| 2  | `ABI_ERR_NOT_FOUND` | Zasob nie znaleziony |
| 3  | `ABI_ERR_NO_AVAILABLE_TARGET` | Brak dostepnego targetu dla aliasu |
| 4  | `ABI_ERR_TIMEOUT` | Przekroczono limit czasu |
| 5  | `ABI_ERR_OPERATION` | Ogolny blad operacji |
| 6  | `ABI_ERR_OUTPUT_BUFFER_TOO_SMALL` | Bufor wyjsciowy za maly (out_len_ptr ma wymagany rozmiar) |
| 7  | `ABI_ERR_CONFLICT` | Konflikt stanu (duplikat) |
| 8  | `ABI_ERR_SQL_SYNTAX` | Bledna skladnia SQL |
| 9  | `ABI_ERR_SQL_CONSTRAINT` | Naruszenie constraint SQL (UNIQUE/NOT NULL/FK/CHECK) |
| 10 | `ABI_ERR_SQL_NO_RESULT` | Zapytanie SQL nie zwrocilo wyniku |
| 11 | `ABI_ERR_QUOTA_EXCEEDED` | Przekroczono kwote zasobow |
| 12 | `ABI_ERR_CAMERA_UNREACHABLE` | Kamera niedostepna |
| 13 | `ABI_ERR_CAMERA_AUTH_FAILED` | Bledne dane uwierzytelniajace kamery |
| 14 | `ABI_ERR_CAMERA_VENDOR_UNSUPPORTED` | Vendor kamery nieobslugiwany |
| 15 | `ABI_ERR_STREAM_NOT_FOUND` | Strumien nie znaleziony |
| 16 | `ABI_ERR_STREAM_CLOSED` | Strumien zamkniety |
| 17 | `ABI_ERR_BACKPRESSURE` | Addon nie nadaza za strumieniem |
| 18 | `ABI_ERR_RECORDING_NOT_FOUND` | Nagranie nie znalezione |
| 19 | `ABI_ERR_RECORDING_PURGED` | Nagranie wyczyszczone (retention) |
| 20 | `ABI_ERR_RECORDING_TIME_OUT_OF_RING` | Timestamp poza zakresem ring-buffera |
| 21 | `ABI_ERR_PAYLOAD_TOO_LARGE` | Payload przekroczyl limit wielkosci |
| 22 | `ABI_ERR_GATE_NOT_SATISFIED` | Gate niespelniony - operacja zablokowana |
| 23 | `ABI_ERR_FRAME_TOKEN_INVALID` | PickupToken/FrameToken nieprawidlowy lub wygasly |
| 24 | `ABI_ERR_FRAME_PURGED` | Frame zostal wyczyszczony |

Stare kody (`storage_get/set/delete`, `secret_*`, `config_get_v1`, `log_*`, `net_*`, `ui_render_cbor`):

| Kod | Stala | Opis |
|-----|-------|------|
| -1 | `ABI_ERR_PERMISSION` (legacy) | Brak uprawnien |
| -2 | `ABI_ERR_OPERATION` (legacy) | Blad operacji |
| -3 | `ABI_ERR_TIMEOUT` (legacy) | Timeout |
| -4 | `ABI_ERR_RATE_LIMIT` (legacy) | Rate limit |
| -5 | `ABI_ERR_NOT_FOUND` (legacy) | Nie znaleziono |
| -6 | `ABI_ERR_BUFFER_TOO_SMALL` (legacy) | Bufor za maly |

---

## Versioning ABI

### Konwencja nazw

Nowe host functions F1a uzywaja sufiksu `_v1` (np. `sql_exec_v1`, `alias_get_v1`, `camera_add_v1`). Sufiks otwiera droge do `_v2` przy lamiacych zmianach bez breaking caller'ow `_v1`.

### Manifest

Addon moze zadeklarowac wymagana wersje SDK rdzenia:

```toml
[addon]
sdk_version = ">=0.2.0, <1.0"  # semver VersionReq
```

Pole jest opcjonalne - brak deklaracji = zakladamy kompatybilnosc.

### Mechanizm rejekcji

Rdzen eksportuje `CORE_SDK_VERSION = "0.2.0"` (stala kompilacji w `addon::sdk_version`). Przy instalacji `lifecycle::install` parsuje `manifest.sdk_version` jako `semver::VersionReq` i sprawdza dopasowanie do `CORE_SDK_VERSION`. Mismatch → install rolled back z `AbiError::Operation` (kod 5) i czytelnym komunikatem (`Addon 'X' wymaga SDK 'Y', rdzen ma 'Z'`).

Bumpujemy `CORE_SDK_VERSION` przy:
- usunieciu host function,
- zmianie ABI signatury istniejacego `_v1`,
- zmianie semantyki zwracanych kodow bledow.

Dodanie nowej host function lub nowego pola manifestu nie wymaga bumpu (addony nie deklaruja czego nie potrzebuja).

---

## Audit log - risk_class

Wpisy `audit_log` od F1a maja kolumne `risk_class` klasyfikujaca operacje wg RODO. Indeks partial `idx_audit_risk_class` (WHERE risk_class IN ('B','C')) umozliwia szybkie kwerendy zgodnosciowe.

| Klasa | Kiedy uzyc |
|-------|------------|
| `A` | Operacje administracyjne / techniczne bez danych osobowych (start/stop, config) |
| `B` | Operacje na danych osobowych zwyklych (RODO art. 6 - kontakty, identyfikatory) |
| `C` | Dane wrazliwe / biometryczne / decyzje automatyczne (RODO art. 9, art. 22 - rozpoznanie twarzy, ADR) |
| `unclassified` | Backward compat - wpisy sprzed F1a; domyslna wartosc kolumny |

Preferowane API host-side: `audit_log_with_risk(state, action, resource_type, resource_id, risk_class, related_claim_id, request_id, result, error_message)`. Stara funkcja `audit_log(...)` deleguje z `RiskClass::Unclassified` - istniejacy kod nie wymaga zmian.

`related_claim_id` (powiazany claim, F2) i `request_id` (korelacja wielu wpisow w obrebie jednego service_call) sa opcjonalne - przekazuj `None` gdy nie dotycza.

---

## Eksporty addonu

Core wola eksporty addonu, piszac wejscie do pamieci goscia przez `alloc`.
Typy wejsc: `tentaflow-sdk-spec/src/protocol/export.rs`.

| Eksport | Sygnatura |
|---------|-----------|
| `alloc` / `dealloc` | `alloc(size) -> ptr`, `dealloc(ptr, size)` |
| `on_request` | `(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32` |
| `on_event` | `(in_ptr, in_len) -> i32` |
| `on_panel_open` | `(panel_ptr, panel_len, epoch: i64, ctx_ptr, ctx_len) -> i32` (sekcja 6) |
| `on_knowledge_manifest` | `(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32` dla `[[knowledge_source]]` |
| `on_knowledge_fetch` | `(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32` dla `[[knowledge_source]]` |
| `on_knowledge_check` | `(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32` dla `[[knowledge_source]]` |
| `on_collab_materialize` | `(in_ptr, in_len) -> i32` (tylko addon z `[[collab_store]]`) |
| `on_collab_access` | `(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32` (tylko addon z `[[collab_store]]`) |
| `on_process_record` | `(in_ptr, in_len) -> i32` (addon z `[[process_form]]`, sekcja 19) |
| `tf_srv__<nazwa>` | `(args_ptr, args_len, out_ptr, out_cap, out_len_ptr) -> i32` (funkcja `#[server]`, nizej) |
| `tf_auth__<nazwa>` | `(args_ptr, args_len) -> i32` (tylko funkcja z `mutates`, nizej) |

### `on_request`

Wejscie: CBOR `ToolRequest {0: tool, 1: params (CborMap), 2: user_id,
3?: idempotency_key}`.

- `tool` to nazwa narzedzia, `ui.<panel>.<akcja>` (akcja panelu),
  `block.<typ>` (blok flow) albo `job.<nazwa>` (zadanie, sekcja 6a).
- `user_id` to uzytkownik, w imieniu ktorego idzie wywolanie; `system` dla
  wywolania bez uzytkownika.
- `idempotency_key` niesie tylko wywolanie z procesu BPMN.
- Akcja panelu dostaje parametry przegladarki bez kluczy `__` (poza `__ui` i
  `__ui.<...>`) i z dopisanym przez Core `__panel_epoch` (sekcja "Akcje
  wylacznie hosta").
- Blok flow dostaje jako `params` pola `FlowEnvelope`, a odpowiedz jest
  koperta po wykonaniu bloku.

Odpowiedz: dokladnie jedna wartosc CBOR (`Value`) w `out_ptr`, dlugosc
(u32 LE) w `out_len_ptr`, kod `0`. Gdy bufor jest za maly, addon zwraca `3`
i wpisuje wymagana dlugosc do `out_len_ptr`; Core alokuje wiekszy bufor i
ponawia (do 3 prob, do 8 MB). Inny kod albo bajty po wartosci = blad
wywolania. Odpowiedz idaca do konsumenta JSON (LLM, flow, scheduler,
wynik zadania) nie moze zawierac ciagu bajtow ani liczby nieskonczonej.

SDK Rust: `read_tool_request` / `read_json_tool_request` (params jako
`serde_json`) i `write_response` / `write_json_response`. SDK C#: nadpisanie
`AddonRuntime.OnRequest(ToolRequest) -> Value`.

### `tf_srv__<nazwa>` i `tf_auth__<nazwa>` (funkcje serwera)

Eksporty generowane przez makro `#[server]` SDK Rust; woła je kod klienta
addonu przez `ServerCall` (`docs/ADDON_BINARY_PROTOCOL_v1.md` §22.5).
Wejscie: argument `A` funkcji jako kanoniczne CBOR. Wyjscie:
`Result<T, E>` (`{0: 0, 1: T}` albo `{0: 1, 1: E}`) do zadeklarowanego
`max_reply_bytes`.

Kody: `0` gotowe, `1` zle argumenty, `2` blad, `3` odpowiedz za duza. Inaczej
niz przy `on_request`, Core NIE ponawia wywolania po `3`: funkcja mogla juz
zmienic dane.

`tf_auth__<nazwa>` odpowiada, czy uzytkownik nadal moze zobaczyc zapisany wynik
tej mutacji (`0` = tak, kazda inna wartosc = nie). Core wola ja przed oddaniem
zapisanego wyniku; nie wolno jej niczego zmieniac.

Funkcja serwera ma limit czasu swojego toru, te same funkcje hosta co akcja
panelu i tego samego uzytkownika. Kto i z jakiego panelu wola, mowi
`call_context_v1` (sekcja 6), nigdy argumenty.

### `on_event`

Wejscie: CBOR `EventDelivery {0: event_type, 1: payload (Value),
2?: source_addon, 3?: source_user, 4: timestamp_ms}`. `source_addon` nie ma
przy zdarzeniu systemowym, `source_user` przy zdarzeniu bez uzytkownika.
SDK Rust: `read_event_delivery`; SDK C#: `AddonRuntime.OnEvent(EventDelivery)`.

### Indeksy wiedzy dodatku

Deklaracja `[[knowledge_source]]` zawiera identyfikator `id` i wymaga
uprawnienia `knowledge.read`. Core wywołuje eksporty w organizacji właściciela
poza ścieżką narzędzi LLM. Kontrakt CBOR definiuje `tentaflow-sdk-spec/src/protocol/knowledge.rs`.

- `on_knowledge_manifest` przyjmuje identyfikator źródła, właściciela, opcjonalny
  ostatni identyfikator i limit. Zwraca maksymalnie 128 par identyfikatora i numeru
  rewizji, w kolejności rosnącej, bez powtarzania kursora. Rewizja obejmuje również
  zmiany widoczności i metadanych. Dopiero pusta strona kończy odczyt.
- `on_knowledge_fetch` zwraca treść, metadane, dowody dostępu i wycofania w jednym
  odczycie bazy. Core porównuje rewizję z manifestem i oblicza skrót SHA-256
  z długości tytułu w bajtach jako u64 big-endian, tytułu UTF-8 i treści UTF-8.
  Podczas skanu żąda do ośmiu dokumentów prywatnych albo czterech wspólnych.
  Powiadomienia o zmianach obsługuje w grupach do czterech dokumentów.
  Kod `PayloadTooLarge` (21) dla wielu dokumentów powoduje podział żądania na
  połowy. Core wymaga poprawnych odpowiedzi obu części przed zastosowaniem zmian.
  Ten sam błąd przy jednym dokumencie przerywa operację.
- `on_knowledge_check` sprawdza aktualną rewizję, właściciela i dowody dostępu
  bez przesyłania treści. Core używa go m.in. do weryfikacji wyników wyszukiwania
  i zapisanych odpowiedzi.
- Błąd odczytu wymaga niezerowego kodu. Pusta lista oznacza poprawną odpowiedź
  i może spowodować usunięcie dokumentów z indeksu.

Otwarcie panelu przez użytkownika z prawem odczytu uruchamia w tle
uzgodnienie jego prywatnego indeksu. Dodatek z prawem `knowledge.write`
może potem wywołać `knowledge_changed_v1(in_ptr, in_len) -> i32` przez SDK
`knowledge_changed(source, owner, doc_ids)`. Wejście CBOR zawiera od 1 do 256
identyfikatorów. Wynik 0 oznacza przyjęcie powiadomienia i nie ujawnia,
czy właściciel ma otwarty panel. Wywołanie użytkownika dotyczy tylko jego
własnego indeksu. Usługa systemowa może powiadomić także poprzedniego
właściciela. Powiadomienie nie tworzy indeksu ani nie przekazuje treści.
Core scala identyfikatory przez 150 ms, sprawdza aktualny zakres przez
`on_knowledge_fetch` i usuwa pominięte dokumenty. Przy ponad 512 różnych
identyfikatorach w kolejce zleca pełne uzgodnienie.

Eksporty otrzymują flagę `shared`. W trybie prywatnym dokument należy do
użytkownika z żądania i lista podpisów jest pusta. W trybie wspólnym użytkownik
z żądania inicjuje uzgodnienie całego źródła w organizacji. Eksport zwraca
właściciela każdego dokumentu i dowody aktywnych udziałów w tej samej migawce.

`knowledge_share_grant_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr)`
przyjmuje CBOR `KnowledgeGrantInput`. SDK zwraca bajty podpisanego uprawnienia
do przechowania wraz z udziałem. Wywołanie wymaga interaktywnego panelu,
`knowledge.write` i `directory.read`. Core sprawdza osobę (1) lub grupę (2)
w katalogu organizacji. Cała organizacja (3) wymaga prawa `<źródło>.share_org`.
Udział dla projektu (4) i podpięcie do projektu (5) wymagają `projects.read`
i członkostwa. Nowe podpięcie wymaga ponadto projektu otwartego do zapisu.
Sam podpis podpięcia pozwala wskazać powiązanie osobom z dostępem do obu
zasobów. Prawo do lektury pochodzi z własności lub z udziału typu 1 do 4.

Podpis wiąże organizację, instancję, właściciela, źródło, dokument albo folder,
rodzaj i identyfikator odbiorcy oraz czas przyznania dostępu. Core uznaje
podpis lokalny lub podpis zaufanego węzła. Dla odziedziczonego udziału
`KnowledgeWithdrawal.doc_id` wskazuje dokument z żądanej partii,
a `collection_id` wskazuje folder, dla którego Core zapisuje wycofanie.
Udostępnienie o tym samym lub starszym czasie pozostaje wycofane także
po ponownym dostarczeniu dowodu z innej repliki.

Po zatwierdzeniu udziałów panel wywołuje `knowledge_share_apply(source, doc_ids)`.
Host `knowledge_share_apply_v1(in_ptr, in_len)` czyta CBOR `KnowledgeShareApplyInput`
z listą od 1 do 64 identyfikatorów. Akcja lub wywołanie serwerowe panelu wymaga
`knowledge.write` i `knowledge.read`. Dla magazynu zdalnego węzeł sesji przekazuje
identyfikatory przez kanał mesh do węzła nadrzędnego. Węzeł przechowujący
dokumenty pobiera treść i podpisy przez `on_knowledge_fetch`. Kod 0 potwierdza
zakończenie aktualizacji wspólnego i osobistego indeksu. Błąd ABI dotyczy
indeksu, zapis udziałów pozostaje w mocy.

Przy ponownej kontroli dostępu Core przekazuje do `on_knowledge_check` wejście
`KnowledgeFetchInput`. Eksport zwraca wpisy `KnowledgeCheck` z metadanymi
i dowodami, bez treści dokumentów. Węzeł może dzięki temu sprawdzić dostęp
czytelnika do cytowanego dokumentu także po zmianie udziałów.

SDK udostępnia `knowledge_search_ids(source, phrase, limit)` dla nawigacji
w źródle własnej instancji. Import `knowledge_search_ids_v1` ma pięć
argumentów jak `knowledge_share_grant_v1`. Przyjmuje `KnowledgeSearchInput`
w CBOR, a zwraca `KnowledgeSearchResult` z polami `0` (`ids`) i `1`
(`pending`). Wymaga `knowledge.read` oraz akcji lub wywołania serwerowego
panelu. Limit wynosi 1-50, a fraza do 1024 bajtów. Przed pierwszym
uzgodnieniem bazy lub podczas odświeżania tekstu wynik ma `pending = true`.
Można od razu wyświetlić sprawdzone dopasowania z dostępnych indeksów
i ponowić odczyt. Widoki z subskrypcją dostają aktualizację po zapisie
nowego stanu. Wyszukiwanie fraz nie czeka na obliczenie wektorów.
Core otwiera bazy tylko do odczytu, sprawdza uprawnienia i aktualność
każdego kandydata. Łączy wyniki naprzemiennie, zaczynając od prywatnych,
i usuwa duplikaty. Treści innych źródeł nie trafiają do dodatku.

Dla zdalnego magazynu współedycji Core wymaga `MESH_FEATURE_KNOWLEDGE`.
Węzeł nadrzędny wykonuje zapytania indeksu, grafu i widoków wiedzy oraz
kontroluje uprawnienia do dokumentów. Węzeł sesji przerywa widok po
zmianie trasy lub utracie uprawnień użytkownika. Przy odczycie zapisanej
historii sprawdza identyfikatory na węźle, który prowadzi rejestr wycofań.

### `on_collab_materialize` i `on_collab_access` (współedycja)

Addon deklarujący `[[collab_store]]` musi eksportować oba; Core sprawdza ich
obecność przy włączeniu addonu i przed startem instancji (brak = odmowa, jak
dla sekcji `tentaflow.wire_rev`). Typy: `tentaflow-sdk-spec/src/protocol/collab.rs`,
nazwy eksportów w stałych `COLLAB_MATERIALIZE_EXPORT` / `COLLAB_ACCESS_EXPORT`.
Oba są wywołaniami bez użytkownika i bez stempla UI; pisanie do tabel
`[[collab_store]]` (porcje) i `[[file_store]]` pozostaje zablokowane, widok
(`view_table`) i indeksy pisze addon zwykłym SQL.

`on_collab_materialize(in_ptr, in_len) -> i32` - Core przekazuje dokumenty
przeliczone z Yjs (po 2 s bezczynności pokoju, przy jego zwolnieniu,
zbiorczo po porcjach z rejestru synchronizacji i po wypełnieniu porcji
początkowych):

```
CollabMaterializeInput {0: store tstr,             // [[collab_store]] name
                        1: docs [CollabMaterialized]}
CollabMaterialized {0: doc_id tstr, 1: title tstr, 2: markdown tstr (postać kanoniczna),
                    3: state_vector bstr (wektor stanu Yjs v1), 4: content_sha256 bstr(32)
                    (SHA-256 markdownu), 5: word_count u32, 6: schema u32 (meta.schema),
                    7: materialized_ms i64, 8: authored_here bool, 10: edited bool,
                    11: edited_ms i64, 12: update_count u64}
                    // klucz 9 wycofany, nie wraca
```

Core wylicza `edited_ms` (najpóźniejszy czas zapisu w ms Unix) oraz
`update_count` (liczbę wierszy w dzienniku dokumentu) w tej samej transakcji
odczytu co tekst. Addon może porównać liczbę porcji z liczbą zapisaną
w widoku lokalnym, żeby wstrzymać eksport do czasu przeliczenia dokumentu.
To działa również przy jednakowych znacznikach czasu oraz opóźnionej replikacji.

Pola 8 i 10 opisują najnowszy zapisany wiersz porcji dokumentu
(`created_at DESC, id DESC`, `created_at` w ms Unix), odczytany w tej samej
transakcji co tekst: `edited` = nie jest to porcja początkowa z tekstu sprzed
współedycji, `authored_here` = ten węzeł go zapisał (węzeł bez runtime sync
zawsze `true`). Efekty, które mają wykonać się raz w mesh (aliasy dawnych
tytułów, kolejka analizy), addon robi tylko dla dokumentów z `authored_here`;
to wybór właściciela, nie tożsamość wersji, którą addon wyprowadza ze
scalonej treści (`content_sha256` i tytuł).

Addon zapisuje widok (`note_view`: tytuł, treść, `content_state`, skrót,
liczba słów, schemat, czas), FTS, wiki-linki, aliasy dawnych tytułów i
rozsyłkę. Kod `0` = zapisane; inny kod = Core powtórzy materializację tych
dokumentów po 5 s, a przy kolejnych porażkach z backoffem wykładniczym do 15 min (po trzech
porażkach redaktor widzi stan "nie zindeksowano"). Dokument, którego skrót, tytuł, `authored_here` i `edited`
nie zmieniły się od ostatniego przyjętego wywołania, nie jest wysyłany ponownie; addon
wyłączony nie jest wywoływany. Dokument nieznany addonowi (wiersz
rodzica usunięty) addon pomija i zwraca `0`. Wejście bywa duże (markdown do
20 MB na dokument, `COLLAB_NOTE_MAX_BYTES`), więc Core dzieli partię tak, by
jedno wywołanie nie przekroczyło 4 MiB; większy dokument idzie sam. Eksport ma
10 s, więc ciężką pracę na dużym tekście (indeks, rozsyłka) addon odkłada do
ticka. Zapis musi być idempotentny po `content_sha256`. Transakcja, która
zapisuje wiersze aktualizacji dokumentu (zapis Core, replikacja, backfill),
oznacza go w `__tentaflow_collab_pending`; znacznik znika dopiero po
zapisaniu widoku, więc dokument, którego materializację przerwała awaria, jest
materializowany po następnym starcie instancji. Przy zamknięciu Core próbuje
każdy oczekujący dokument najwyżej raz i pomija te w przerwie backoffu.

`on_collab_access(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32` -
Core pyta o bieżący dostęp uczestników otwartych pokojów addonu po
odtworzonym zapisie replikowanym (zapisy z 300 ms łączone w jedno pytanie,
do 256 par na wywołanie) oraz o każdy uchwyt świeżo otwarty przez
`collab_open_v1` oraz co 60 s o wszystkie otwarte uchwyty (zmiana grup
nadana i cofnięta między dwiema kontrolami addonu nie zostaje niewidoczna).
Świeżo otwarty uchwyt dostaje `Hello` dopiero po odpowiedzi (bez niej w 15 s
jest zamykany), więc
zmiana udziałów zatwierdzona między odczytem addonu a rejestracją uchwytu
nie przepuści treści (właściciel szkicu, którego wiersz rodzica jeszcze nie
istnieje, nie jest pytany). Format:

```
CollabAccessInput {0: store tstr, 1: queries [CollabAccessQuery {0: doc_id tstr, 1: user_id tstr}]}
CollabAccessOutput {0: answers [CollabAccessAnswer {0: doc_id tstr, 1: user_id tstr,
                                                    2?: access CollabAccess (read=0, write=1)}]}
```

Brak `access` albo brak pary w odpowiedzi = brak dostępu (fail closed):
Core zamyka uchwyty tej pary ramką `Closed{revoked}`. `read` przy uchwycie
`Write` zamyka uchwyt zapisu (przeglądarka otwiera dokument ponownie z
`Read`). Odpowiedź jak w `on_request`: kod `0` i długość w `out_len_ptr`,
`3` przy za małym buforze. Inny kod albo nieczytelna odpowiedź = brak
dostępu dla wszystkich par zapytania.

SDK Rust: `read_collab_materialize`, `read_collab_access`,
`write_collab_access`; host functions `collab_open_v1`, `collab_apply_v1`,
`collab_revoke_v1` (sekcja 6c; opis ramek i funkcji: `docs/ADDON_BINARY_PROTOCOL_v1.md`
§20). Rewizja `ADDON_WIRE_REV` 2 obejmuje oba eksporty.

Zdarzenie `collab.created` (`COLLAB_CREATED_EVENT`): po pierwszej zapisanej
porcji nowego dokumentu Core woła `on_event` addonu-właściciela magazynu
(tylko jego, nigdy przez szynę) z `EventDelivery {event: "collab.created",
payload: CollabCreatedEvent {0: store, 1: doc_id}, source_addon, source_user:
autor}`. Zdarzenie `collab.dictated` (`COLLAB_DICTATED_EVENT`, payload
`CollabDictatedEvent {0: store, 1: doc_id}`, SDK `collab_dictated`) przychodzi
po każdym zapisie tekstu z dyktowania (`InsertMarkdown.dictated`) i po udanym
finalnym `Transcript` z niepustym tekstem, w nowym i istniejącym dokumencie; Notatki ustawiają przy pierwszym `origin = 'dictated'`. SDK: `collab_created(&delivery) -> Option<CollabCreatedEvent>`.
Notatki pokazują dopiero wtedy kontrolki szkicu (udostępnianie, przypięcie,
kosz).

### `on_file_access` (magazyn plików)

Addon deklarujący `[[file_store]]` musi eksportować
`on_file_access(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`
(stała `FILE_ACCESS_EXPORT`); Core sprawdza go przy włączeniu i starcie
instancji jak eksporty współedycji. Core pyta przed każdym `file_read_v1`
wywołanym z użytkownikiem, czy ten użytkownik może czytać zakres pliku:

```
FileAccessInput  {0: store tstr, 1: queries [FileAccessQuery {0: scope_id tstr, 1: user_id tstr}]}
FileAccessOutput {0: answers [FileAccessAnswer {0: scope_id tstr, 1: user_id tstr,
                                                2?: access FileAccess (read=0)}]}
```

Brak `access`, brak pary, inny kod niż `0` albo nieczytelna odpowiedź =
brak dostępu (`NotFound` dla czytającego). `3` przy za małym buforze, jak
`on_request`. SDK Rust: `read_file_access`, `write_file_access`. Notatki
odpowiadają tą samą listą dostępu co `on_collab_access` (zakres = notatka,
każdy, kto może czytać notatkę, czyta jej załączniki). Nowy eksport nie
zmienia `ADDON_WIRE_REV`.

---

## 1. Storage API

Trwale przechowywanie danych key-value per addon. Dane izolowane miedzy addonami.

**Wymagane uprawnienie:** `storage`

### `storage_get(key_ptr, key_len, out_ptr, out_capacity, out_len_ptr) -> i32`

Pobiera wartosc powiazana z kluczem.

| Parametr | Typ | Opis |
|----------|-----|------|
| `key_ptr` | `i32` | Wskaznik na klucz (UTF-8) |
| `key_len` | `i32` | Dlugosc klucza w bajtach |
| `out_ptr` | `i32` | Wskaznik na bufor wyjsciowy |
| `out_capacity` | `i32` | Pojemnosc bufora wyjsciowego |
| `out_len_ptr` | `i32` | Wskaznik na 4 bajty - zostanie zapisana dlugosc wyniku (LE) |

**Zwraca:** `ABI_OK` (0) przy sukcesie, `ABI_ERR_NOT_FOUND` (-3) jesli klucz nie istnieje.

### `storage_set(key_ptr, key_len, val_ptr, val_len) -> i32`

Zapisuje wartosc pod kluczem (upsert).

| Parametr | Typ | Opis |
|----------|-----|------|
| `key_ptr` | `i32` | Wskaznik na klucz (UTF-8) |
| `key_len` | `i32` | Dlugosc klucza |
| `val_ptr` | `i32` | Wskaznik na wartosc (bajty) |
| `val_len` | `i32` | Dlugosc wartosci |

**Zwraca:** `ABI_OK` (0) przy sukcesie.

### `storage_delete(key_ptr, key_len) -> i32`

Usuwa klucz ze storage.

**Zwraca:** `ABI_OK` (0) przy sukcesie, `ABI_ERR_NOT_FOUND` (-3) jesli klucz nie istnieje.

### `storage_list(prefix_ptr, prefix_len, out_ptr, out_cap, out_len_ptr) -> i32`

Listuje klucze z podanym prefixem (UTF-8). Wyjscie CBOR `StorageListOutput
{0: [klucz...]}` (`protocol/storage.rs`), klucze posortowane. Bufor
wyjsciowy z retry pattern.

---

## 2. HTTP API

Wykonywanie requestow HTTP/HTTPS z sandboxa. Wbudowana ochrona SSRF.

**Wymagane uprawnienie:** `http`

### `http_request(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

Wykonuje request HTTP. Wejscie CBOR `HttpRequestInput` (`tentaflow-sdk-spec/src/protocol/http.rs`):
`{0: method (HttpMethod: GET=0, POST=1, PUT=2, DELETE=3, PATCH=4), 1: url,
2: [[nazwa, wartosc]...], 3: body (bajty)?, 4: timeout_ms?}`; brak `timeout_ms`
to 30 s, wartosc powyzej 120 s jest przycinana do 120 s
(`HTTP_DEFAULT_TIMEOUT_MS`, `HTTP_MAX_TIMEOUT_MS`). Wyjscie CBOR
`HttpResponseOutput`: `{0: status, 1: [[nazwa, wartosc]...], 2: body (bajty), 3: error?}`.
Blad transportu to odpowiedz ze `status = 0` i `error`; odmowa uprawnienia lub
celu to kod bledu ABI. Przekierowania nie sa wykonywane (addon dostaje surowy 3xx).

### `http_raw_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

Surowy POST HTTP/1.0 dla wbudowanych serwerow, ktorych nie obsluguje reqwest.
Wejscie CBOR `HttpRawInput {0: url, 1: content_type?, 2: body (bajty)}`, wyjscie
`HttpResponseOutput` bez naglowkow. Te same bramki uprawnien i regul sieciowych.
URL albo `content_type` ze znakiem sterujacym (CR, LF) jest odrzucany jako
`Operation`: oba trafiaja do naglowka zadania bez zmian.

**Ochrona SSRF:**
- Blokowanie adresow prywatnych (RFC 1918): `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`
- Blokowanie loopback: `127.0.0.0/8`, `::1`
- Blokowanie link-local: `169.254.0.0/16`, `fe80::/10`
- Blokowanie metadata chmurowych: `169.254.169.254`
- Dozwolone domeny ograniczone przez `[permissions.http]` w manifescie

---

## 3. Secrets API

Bezpieczne przechowywanie sekretow (tokeny API, hasla). Szyfrowanie AES-256-GCM per addon per user.

**Wymagane uprawnienie:** `secrets`

### `secret_get(key_ptr, key_len, out_ptr, out_cap, out_len_ptr) -> i32`

Pobiera odszyfrowany sekret (surowe bajty). Bufor wyjsciowy z retry pattern.

### `secret_set(key_ptr, key_len, val_ptr, val_len) -> i32`

Zapisuje zaszyfrowany sekret.

**Zwraca:** `ABI_OK` (0) przy sukcesie.

**Bezpieczenstwo:**
- Sekrety szyfrowane AES-256-GCM z unikalnym kluczem per addon per user
- Klucze szyfrujace nigdy nie opuszczaja Core - addon otrzymuje tylko odszyfrowane dane
- Sekrety usuwane przy deinstalacji addonu

---

## 4. Log API

Logowanie diagnostyczne z poziomu addonu. Logi widoczne w panelu administracyjnym.

**Wymagane uprawnienie:** `log`

### `log_info(msg_ptr, msg_len)`

Loguje wiadomosc na poziomie INFO.

### `log_warn(msg_ptr, msg_len)`

Loguje wiadomosc na poziomie WARN.

### `log_error(msg_ptr, msg_len)`

Loguje wiadomosc na poziomie ERROR.

**Uwagi:**
- Wiadomosci sa automatycznie tagowane addon_id i instancja
- Maksymalna dlugosc wiadomosci: 4096 bajtow (obcinane przy przekroczeniu)
- Logi dostepne przez `GET /api/audit` z filtrem `action=addon.log.*`

---

## 5. Events API

Komunikacja miedzy addonami i z systemem przez event bus (pub/sub).

**Wymagane uprawnienie:** `events`

Uprawnienie `events` jest sprawdzane z zasobem = typ eventu.

### `event_subscribe(in_ptr, in_len) -> i32`

Wejscie CBOR `EventSubscribeInput {0: event_type, 1?: filter (Value)}`
(`protocol/events.rs`). `event_type` moze konczyc sie `*` (prefiks) albo byc
samym `*`. Eventy trafiaja do eksportu `on_event` jako `EventDelivery`.
Filtr bez postaci JSON jest odrzucany.

**Zwraca:** id subskrypcji (> 0) albo zanegowany kod `AbiError`.

### `event_publish(in_ptr, in_len) -> i32`

Wejscie CBOR `EventPublishInput {0: event_type, 1: payload (Value)}`; event
bez danych niesie `null`. Ladunek bez postaci JSON (bajty, klucze
nietekstowe, NaN) jest odrzucany, bo subskrybenci i historia zdarzen czytaja
JSON.

**Zwraca:** 0 albo kod `AbiError`.

**Topiki systemowe (tylko subskrypcja):**
- `chat.message` - nowa wiadomosc w czacie
- `chat.response` - odpowiedz LLM
- `user.login` / `user.logout` - sesja uzytkownika
- `addon.installed` / `addon.uninstalled` - cykl zycia addonow

---

## 6. UI API

Renderowanie paneli UI w dashboardzie. Addon wysyla komunikaty kanalu UI
(`UiPayload`) w kanonicznym CBOR (katalog komponentow:
`docs/ADDON_UI_COMPONENT_CATALOG_v1.md`).

**Wymagane uprawnienie:** `ui`

Core sprawdza prawo `ui` użytkownika przy akcji `ui.<panel>.<akcja>`,
przy zakończeniu strumienia oraz przy zadaniu `job.<nazwa>` uruchomionym
z panelu. Rodzaj wywołania i panel ustala Core przy przyjęciu akcji.
Sama nazwa narzędzia nie daje tych uprawnień. Zwykłe wywołanie narzędzia
przez model nadal wymaga prawa `llm`. Funkcje hosta osobno sprawdzają
dostęp do zasobów, w tym modeli, plików i indeksów.

### `ui_notify(title_ptr, title_len, body_ptr, body_len, level) -> i32`

Powiadomienie dla uzytkownika. Tytul i tresc to teksty UTF-8; `level` to
numer `NotifyLevel` (`protocol/events.rs`): `Info` = 0, `Success` = 1,
`Warning` = 2, `Error` = 3. Nieznany numer jest odrzucany (`Operation`).
Wymaga uprawnienia `notifications`. **Zwraca:** 0 albo kod `AbiError`.

### `ui_render_cbor(cbor_ptr, cbor_len) -> i32`

Wysyla jeden komunikat kanalu UI (`UiPayload` w kanonicznym CBOR, spec
`tentaflow-sdk-spec`). Wymaga uprawnienia `ui`. Core waliduje kanonicznosc,
dekoduje komunikat, sprawdza drzewo komponentow i akcje lokalne, po czym
kieruje go do odbiorcow:

- wywolanie akcji lub otwarcia panelu (i praca w tle, ktora ono uruchomilo)
  trafia WYLACZNIE do polaczenia, z ktorego przyszlo;
- kazde inne wywolanie (tick, event, zadanie systemowe) trafia do polaczen
  uzytkownika wywolania z otwartym panelem. Brak uzytkownika = nic nie jest
  dostarczane; nigdy nie ma broadcastu.

Powloka (`PanelShell`) jest sprawdzana przez `validate_shell` i przechodzona
raz przez `walk_shell`: akcje backendu deklaruja uklad, statyczne sloty,
szablony, skroty i paleta (akcja sekcji backendu palety zawsze na torze
`latest`). Akcja, ktorej powloka ani fragment slotu nie zadeklarowaly, jest
odrzucana przy wywolaniu z przegladarki.

Delty kolekcji (`CollectionDelta`, [B] §6.9) Core sprawdza per polaczenie
regula ciaglosci `CollectionDelta::continuity(kursor)`: nakladajace sie okna
dwoch nadawcow (odpowiedz akcji i tick) przechodza, delta, ktora polaczenie juz
ma, jest pomijana, okno trafiajace w trwajacy reset czeka na jego ostatnia
porcje, luka resetuje panel TYLKO na tym polaczeniu (`PanelReset`,
`collection_gap`). Delta dla kolekcji pochodnej (`CollectionDecl.derive`) jest
odrzucana (`collection_derived`).

Odmowy trafiaja do audytu i logu wylacznie jako stabilny rodzaj, tag i rozmiar
(`<rodzaj> tag=0x.... bytes=N`), nigdy z identyfikatorami ani tekstami addonu.
Rodzaje m.in.: `shell_declaration` (deklaracje powloki, w tym paleta i
odwolania do kolekcji), `component_field_shape` (ksztalt pola, w tym `List`:
`selected_path` i `sort_preset_path` poza `__ui`, presety sortowania),
`handler_limits` (np. `list_add.max_len` poza 1..=256), `handler_path`
(operacje listy poza korzeniami lokalnymi), `collection_not_declared`,
`collection_derived`, `collection_max_items`, `local_action_not_approved:<rodzaj>`.

**Zwraca:** `ABI_OK` (0), `ABI_ERR_PERMISSION` bez `ui`, `ABI_ERR_OPERATION`
dla odrzuconego komunikatu albo wywolania wypartego przez nowsze wywolanie tej
samej akcji (sygnal "przerwij prace").

**SDK (Rust):** `ui_v1::render(&payload)`.

### `ui_collection_cursor(id_ptr, id_len, out_ptr) -> i32`

- Wymaga uprawnienia `ui`. Argumentem jest identyfikator kolekcji w UTF-8 (1 do 64 bajtow). Przy sukcesie host zapisuje osiem bajtow `u64` w porzadku little-endian i zwraca 0.
- Host wybiera polaczenie, organizacje, uzytkownika, addon, panel i epoke z biezacego wywolania. Zwraca ostatni kompletny numer sekwencji kolekcji serwerowej. Bez aktywnego panelu lub kursora, dla kolekcji pochodnej i w trakcie resetu zwraca `NotFound`. Pozostale bledy to `Permission` i `Operation`.
- W SDK Rust sluzy do tego `ui_v1::collection_cursor(id)`, w C# `Ui.CollectionCursor(id)`. Kursor moze pochodzic z `PanelOpen`. Wyznacza poczatek okna zmian. Core sprawdza jego pochodzenie wzgledem magazynu wybranego dla wywolania. Kursor z innego magazynu daje `NotFound`. Zmiana trasy w trakcie tego samego wywolania daje `NoAvailableTarget`. Przy publikacji przez `ui_render_cbor` taka zmiana przerywa wysylke kodem `ABI_ERR_OPERATION`. Addon zawsze ponownie sprawdza prawo odczytu wierszy. Rownolegle wyslane okna moga sie nakladac.

### `ui_render_cbor_to_v1(cbor_ptr, cbor_len, audience_ptr, audience_len) -> i32`

Jak `ui_render_cbor`, ale dla pracy, ktora nie odpowiada na zadne wywolanie
przegladarki (tick, event, zadanie w tle bez polaczenia): addon wskazuje
odbiorcow zamiast uzytkownika tla instancji.

| Parametr | Typ | Opis |
|----------|-----|------|
| `cbor_ptr/len` | `i32` | `UiPayload` w kanonicznym CBOR |
| `audience_ptr/len` | `i32` | Kanoniczna tablica CBOR identyfikatorow uzytkownikow, 1-256 niepustych tekstow, max 64 KiB |

- Wymaga uprawnienia `ui`; bez niego -> `ABI_ERR_PERMISSION` zanim Core
  odczyta lub zdekoduje liste odbiorcow.
- Core przecina liste z polaczeniami, ktore maja otwarty panel, i z sesjami,
  ktore widza addon - ta sama regula co przy `PanelOpen`
  (`ui_session::session_sees_addon`: sesja administratora widzi kazdy addon,
  inna - addony widoczne dla jej grup; sprawdzane raz na uzytkownika i role).
  Kazda karta takiego uzytkownika dostaje komunikat; uzytkownik spoza listy -
  nic.
- Wywolanie w imieniu akcji lub otwarcia panelu nie moze wskazac odbiorcow
  (`audience_on_ui_call`): odpowiada tylko swojemu polaczeniu.
- Pusta, za dluga, niekanoniczna lub zawierajaca pusty identyfikator lista ->
  `ABI_ERR_OPERATION` (audyt: `audience_too_large`, `audience_size`,
  `malformed_audience`).
- Zwraca te same kody co `ui_render_cbor`. Brak odbiorcow nie jest bledem.

**SDK (Rust):** `ui_v1::render_to(&payload, &["user-a", "user-b"])`.

### `call_context_v1(out_ptr, out_cap, out_len_ptr) -> i32`

Kto i z jakiego panelu wykonuje biezace wywolanie UI. Wyjscie CBOR
`CallContext {0: user_id, 1: panel_epoch, 2: panel_id, 3?: locale, 4: kind}`,
`kind`: `action` 0, `server_call` 1, `auth_replay` 2, `panel_open` 3, `job` 4,
`completion` 5. Dane pochodza ze stempla Core, nie z parametrow przegladarki.

- Bez osobnego uprawnienia. Wywolanie bez stempla UI albo bez uzytkownika
  (tick, event, narzedzie) -> `Operation`.
- `locale` nie ma, gdy panel w tej epoce nie jest juz otwarty.
- W `auth_replay` dziala `tf_auth__<nazwa>`: addon ma tylko sprawdzic dostep.

### Wywolania kanalu UI - limit czasu

Akcja panelu (`ui.<panel>.<akcja>`) i funkcja serwera (`tf_srv__<nazwa>`)
dzialaja z limitem czasu swojego toru:

| Tor (`ActionLane`) | Limit |
|--------------------|-------|
| `serial`, `latest` | 2 s (`ui_lanes::UI_HANDLER_BUDGET`) |
| `stream` | 120 s (`ui_lanes::STREAM_ACTION_DEADLINE`) |

Na desktopie (wasmtime) limit egzekwuje przerwanie epoki (tick co 10 ms
wedlug zegara sciennego, wiec akcja jest przerywana ok. 2,0-2,1 s po starcie):
po jego przekroczeniu wywolanie konczy sie pulapka, przegladarka dostaje
`ActionAck` (funkcja serwera: `ServerReply`) ze statusem `Error` i kodem
`AddonTimeout` (`0x1F03`), a instancja
WASM jest usuwana - nigdy nie wraca do puli (jej pamiec moze byc w polowie
zapisu). Gdy byla ostatnia, Core buduje nowa z ta sama organizacja. Tor rusza
dalej dopiero po powrocie wywolania.

Ograniczenia:

- Przerwanie epoki nie przerywa blokujacej funkcji hosta (np. `http_request`,
  `llm_generate`, `sql_*`, sen WASI). Epoka jest sprawdzana tylko przy wejsciu
  do funkcji i na koncu iteracji petli kodu goscia. Akcja czekajaca 3 s w
  funkcji hosta zajmuje worker przez pelne 3 s; jesli po powrocie nie wykona
  juz petli ani wywolania, konczy sie normalnie, bez `AddonTimeout`
  (zmierzone w `addon::tests::a_blocking_host_call_is_not_interrupted_by_the_deadline`).
  Dluga prace trzeba przeniesc na tor `stream` lub do zadania w tle.
- Mobile (wasmi) nie ma przerwania epoki: czas jest tylko mierzony
  (licznik przekroczen budzetu, log), akcja nie jest przerywana.
- `on_panel_open` nie ma limitu, jest tylko mierzone.
- Limit liczy sie od startu. Na start wywolanie z przegladarki czeka w torze
  najwyzej 10 s; potem Core odmawia `QueueWaitExpired` (`0x120A`), a funkcja
  addonu nie zostaje uruchomiona.

Zadania zakonczenia strumienia (Core -> addon) maja w kazdym torze osobna
rezerwe (`HOST_JOB_CAPACITY` = 16) poza limitem 16 zadan z przegladarki, wiec
pelny tor nie gubi zakonczenia.

### `on_panel_open` - eksport addonu

Host wywoluje eksport przy kazdym otwarciu panelu. Jedyna sygnatura:

```
on_panel_open(panel_ptr: i32, panel_len: i32, epoch: i64, ctx_ptr: i32, ctx_len: i32) -> i32
```

Addon bez eksportu `on_panel_open` renderuje panel z `on_start` (Core
uruchamia nowa instancje). Eksport o innej sygnaturze (np. dawny
trzyargumentowy `(panel_ptr, panel_len, epoch)`) nie jest wywolywany: strona
dostaje `PanelError` z powodem `panel_open_signature_unsupported`, a addon NIE
jest restartowany. Blad samego wywolania (trap, brak `alloc`/`memory`) tez
konczy sie `PanelError` dla tego polaczenia, bez restartu addonu.

`ctx` to kanoniczne CBOR `PanelOpenContext` (mapa z kluczami liczbowymi 0-8,
spec `protocol::ui::panel`) z przegladarki, w ktorym Core nadpisuje
`user_id` (uwierzytelniony uzytkownik) i `assigned_epoch` (= `epoch`).
`ctx_len == 0` oznacza brak kontekstu (otwarcie nie z przegladarki). Nieznane
klucze nalezy pomijac - kontekst rosnie tylko przez dopisywanie. Klucz 8,
`collection_cursors`, podaje ostatni `seq` strony per kolekcja: addon moze
odpowiedziec `CollectionDelta` zamiast pelnego resetu. Rust SDK:
`ui_v1::panel_open_context(ctx_ptr, ctx_len)`; C# SDK:
`PanelOpenContext.Decode(byte[])`.

---

## 6a. Zadania w tle w imieniu uzytkownika (`job_*_v1`)

Akcja panelu ma 2 s (tor `stream` 120 s). Dluzsza praca - wsad z wywolaniem
modelu na element, usuwanie duzej kolekcji, sondy kamer - idzie do ZADANIA:
akcja wywoluje `job_start_v1` i od razu wraca, a Core uruchamia handler
addonu `job.<name>`:

- **jako uzytkownik, ktorego wywolanie uruchomilo zadanie**, z jego
  uprawnieniami. Core sprawdza prawo `ui` jak przy akcji panelu.
  Funkcje hosta widzą tego użytkownika w `check_permission`.
  Uzytkownik pochodzi z pochodzenia wywolania (`AddonState::user_id`
  wywolania przegladarki), nigdy z wejscia addonu;
- na wypozyczonym workerze tej samej instancji addonu (ta sama organizacja),
  **poza torem panelu** - panel odpowiada dalej, gdy zadanie trwa;
- z wlasnym limitem czasu **10 min** (`JOB_DEADLINE`; na desktopie pulapka
  epoki jak w akcjach - handler jest przerywany, a jego worker wyrzucany; na
  mobile tylko oznaczenie `timed_out`). Prace dluzsza addon dzieli na zadania
  wznawiane od kursora.

Kod: `src/addon/background/jobs.rs` (kolejka, limity, raportowanie),
`src/addon/host_functions/jobs.rs` (ABI), typy CBOR
`tentaflow-sdk-spec/src/protocol/job.rs`.

### `job_start_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

Wejscie CBOR `JobStartInput {0: name: tstr, 1: params: Value,
2: on_complete?: tstr}`, wyjscie CBOR `JobStartOutput {0: job_id: tstr}`.

- Wymaga uprawnienia `ui`. Dozwolone w akcji przegladarki, funkcji serwera
  (`ServerCall`), otwarciu panelu i akcji zakonczenia (`StreamCompletion`)
  wywolania uzytkownika. Wywolanie systemowe, `tf_auth__*`, tick, event, samo zadanie (zadanie nie uruchamia zadania),
  wywolanie wyparte, zamkniety panel albo inna epoka -> `Operation`.
- `name`: 1-128 znakow ASCII (litery, cyfry, `_`, `-`, `.`), bez prefiksu `__`;
  Core wola narzedzie `job.<name>`. Przegladarka siega tylko narzedzi
  `ui.<panel>.<akcja>`, wiec nie wywola handlera zadania sama.
- `params`: mapa o kluczach tekstowych z postacia JSON (bez ciagow bajtow,
  liczby skonczone), bez kluczy `__` (do 1 MiB, wiecej -> `PayloadTooLarge`).
  Handler dostaje ja jako `params` swojego `ToolRequest` z dodanym `__job_id`.
- `on_complete`: akcja panelu, ktorej panel NIE deklaruje (jak `on_complete`
  strumienia; zadeklarowana albo zle uformowana -> `Operation`).
- Limity: 1 dzialajace zadanie na uzytkownika i 2 na addon (wszyscy
  uzytkownicy), w kolejce 8 na uzytkownika i 32 na addon. Zadanie ponad limit
  dzialajacych czeka w kolejce FIFO; ponad limit kolejki -> `QuotaExceeded`.
- Zwraca `job_id` od razu (`job-<uuid>`).

### `job_cancel_v1(in_ptr, in_len) -> i32`

Wejscie CBOR `JobCancelInput {0: job_id: tstr}`. Wymaga `ui` i wywolania z
uzytkownikiem. Anuluje zadanie TEGO SAMEGO uzytkownika TEGO SAMEGO addonu;
cudze, nieznane, zakonczone albo juz anulowane -> `NotFound` (bez wycieku
istnienia).

- **Zadanie w kolejce** nie rusza i nie uruchamia akcji zakonczenia.
- **Zadanie dzialajace** dostaje znacznik (jego komunikaty UI sa odrzucane,
  `job_state_v1` zwraca `NotFound`) i jest przerywane:
  - **desktop (wasmtime):** tym samym mechanizmem co twardy limit akcji UI -
    przerwanie epoki trafia w kod WASM handlera przy jego najblizszym
    sprawdzeniu epoki, czyli w ciagu ok. jednego tiku (10 ms) wykonywania kodu
    goscia. Worker, na ktorym dzialal handler, nigdy nie wraca do puli (jego
    pamiec moze byc w polowie zapisu); gdy byl ostatnim workerem addonu, Core
    buduje zastepczy pod `addon_op_lock` i generacja puli (zatrzymany,
    zaktualizowany albo wylaczony addon nie dostaje zastepcy).
    **Blokujace wywolanie funkcji hosta nie jest przerywane** (np. dlugie
    `llm_generate`, zapytanie HTTP, uspienie WASI): przerwanie trafia dopiero,
    gdy funkcja hosta wroci do kodu goscia, a do tego czasu zadanie zajmuje
    swoje miejsce w limicie;
  - **mobile (wasmi):** wasmi nie ma przerwania epoki, wiec anulowanie jest
    tylko kooperacyjne - handler konczy sie przy nastepnym sprawdzeniu
    `job_state_v1` albo sam z siebie (limit 10 min tez tylko oznacza
    `timed_out`).

  Gdy handler juz wrocil (przerwany albo sam), akcja zakonczenia rusza
  **dokladnie raz** ze `status = "cancelled"` i `result = null` - takze gdy
  handler zdazyl zwrocic wynik. Handler przerwany w polowie kroku nie robi
  porzadkow: addon, ktorego krok nie moze zostac przerwany w polowie, zapisuje
  postep trwale (kursor, znacznik) i odtwarza spojny stan w akcji zakonczenia
  albo przy nastepnym zadaniu.

### `job_state_v1() -> i32`

Stan zadania, ktore wykonuje wolajacy handler: `0` - dzialaj dalej,
`NotFound` - anulowane, `Timeout` - po limicie czasu, `Operation` - to
wywolanie nie jest handlerem zadania. Dlugi handler sprawdza go miedzy
krokami.

### Raportowanie do panelu

- Komunikaty UI zadania (`ui_render_cbor`) trafiaja WYLACZNIE do instancji
  panelu, ktora je uruchomila (to samo polaczenie, panel i epoka), jak praca
  w tle tego polaczenia: bez `correlation_id`, `basis_seq` = pozniejsza z
  intencji startowej i ostatniej intencji ukonczonej przez polaczenie w chwili
  startu zadania. Inne karty tego samego uzytkownika i innych uzytkownikow nic
  nie dostaja.
- Akcja zakonczenia rusza raz, gdy handler zadania wrocil: szeregowo na torze
  panelu (z limitem 2 s), bez potwierdzenia, z parametrami `job_id`, `status`
  (`ok` | `error` | `timed_out` | `cancelled`), `result` (odpowiedz handlera
  przy `ok`, inaczej `null`), `error` (tekst bledu handlera przy `error`),
  `__panel_epoch` i `__host_completion = true` (patrz "Akcje wylacznie hosta"
  nizej). Zadanie anulowane w kolejce nie uruchamia niczego.

### Zamkniecie panelu, restart

- **Zamkniecie panelu, przeladowanie i rozlaczenie NIE anuluja zadania** -
  usuwanie musi sie dokonczyc. Od tej chwili jego komunikaty UI sa odrzucane
  (`ui_render_cbor` zwraca blad, ktory handler zadania ma traktowac jako
  niegrozny), a akcja zakonczenia nie rusza. Ponownie otwarty panel ma nowa
  epoke i odczytuje stan z danych addonu.
- **Zadania sa tylko w pamieci - restart je gubi.** Po restarcie wezla (takze
  awarii procesu) zadania z kolejki i dzialajace po prostu znikaja: nie sa
  uruchamiane ponownie, akcja zakonczenia nie rusza, a `job_id` przestaje
  istniec (`job_cancel_v1` zwraca `NotFound`). Core celowo nie wznawia zadan
  sam: zadanie nie jest idempotentne, a powtorzenie kroku, ktory juz sie
  wykonal czesciowo, mogloby go zdublowac. Trwaly rejestr zadan w Core nie
  istnieje.
- **Addon odtwarza stan z wlasnych trwalych danych.** Operacja, ktorej nie
  wolno zgubic, zapisuje najpierw swoj zamiar w bazie addonu i zdejmuje go po
  skonczeniu; `on_start` (albo nastepne otwarcie panelu) wznawia albo konczy
  takie operacje, uruchamiajac zadanie od nowa od zapisanego kursora. Przyklad:
  addon `rag` stawia `deleting_at` na kolekcji albo dokumencie, zanim uruchomi
  zadanie usuwania, a rekord znika dopiero po usunieciu wektorow. Rekord ze
  znacznikiem jest ukryty w listach, a po restarcie usuwanie dokancza kolejne
  zadanie, ktore przejmuje przeterminowany znacznik.
  Panel nie moze zakladac, ze zobaczy akcje zakonczenia zadania, ktore
  uruchomil - stan pokazuje z danych addonu.

### Audyt i logi

Wiersze audytu `job.start` / `job.cancel` niosa tylko rodzaj, id zadania i
rodzaj odmowy (`permission`, `not_a_panel_call`, `operation`,
`quota_exceeded`, `payload_too_large`, `not_found`). Logi niosa id addonu i
zadania, status, czas i rozmiar bledu - nigdy parametrow, wyniku ani tekstu
bledu.

**SDK (Rust):** `job_start(name, &params, on_complete) -> Result<JobId>`,
`job_cancel(&JobId)`, `job_state() -> Result<JobState>`,
`JobId::from_params(&params)` w handlerze.
**SDK (C#):** `Jobs.Start(name, Value? parameters, onComplete)`,
`Jobs.Cancel(jobId)`, `Jobs.State()`, `Jobs.JobIdParam`.

### Akcje wylacznie hosta i zastrzezone parametry

Akcje zakonczenia (`on_complete` zadania i wiazania strumienia) wywoluje tylko
Core. Sprawdzenie "panel nie deklaruje tej akcji" przy starcie zadania i przy
wiazaniu nie wystarcza, bo addon moze pozniej zadeklarowac ten sam id w
`SlotContent`. Dlatego:

- **Parametry z przegladarki.** Core usuwa z parametrow kazdej akcji
  przegladarki wszystkie klucze z prefiksem `__`, zanim doda wlasne
  (`__panel_epoch`). Wyjatek: korzen stanu `__ui` i jego sciezki (`__ui`,
  `__ui.<...>`), ktore `include_state` kopiuje z widoku przegladarki.
  `__panel_epoch`, `__job_id` i `__host_completion` ustawia wiec tylko Core.
- **Znacznik.** Kazda akcja zakonczenia dostaje `__host_completion = true`.
  Handler, ktory ufa `text` / `citations` / `status` / `result`, sprawdza go:
  Rust `tentaflow_addon_sdk::is_host_completion(&params)` (stala
  `HOST_COMPLETION_PARAM`), C# `Ui.IsHostCompletion(Value)` (stala
  `Ui.HostCompletionParam`).
- **Odmowa.** Od startu zadania / wiazania do chwili, gdy akcja zakonczenia
  sie wykonala albo wiadomo, ze sie nie wykona (anulowanie zadania w kolejce,
  ciche zakonczenie, zamkniety panel), jej id jest zarejestrowany dla (addon,
  uzytkownik, panel) w `ui_session::HostCompletions`. Akcja przegladarki o tym
  id jest odrzucana `UnknownAction` ("action is a host-only completion") przy
  przyjeciu i ponownie tuz przed uruchomieniem w torze.

---

## 6b. Narzedzia (`tool_*`)

Typy: `tentaflow-sdk-spec/src/protocol/{tool,job}.rs`.

### `tool_register(in_ptr, in_len) -> i32`

Publikuje narzedzie addonu dla tool callingu LLM. Wejscie CBOR
`ToolRegisterInput {0: name, 1: description, 2: parameters (Value),
3?: return_schema (Value), 4: keywords: [tstr]}`; schematy to JSON Schema
jako `Value`. Core zapisuje je w kolumnach JSON `addon_tools`. Pusta nazwa,
schemat bez postaci JSON albo nieudany zapis -> `Operation` (5), za duze
wejscie -> `PayloadTooLarge` (21).

**SDK (Rust):** `register_tool(name, description, params_schema)`.

### `tool_run_in_background_v1(in_ptr, in_len) -> i32`

Uruchamia jedno z WLASNYCH narzedzi addonu jako wywolanie systemowe na
workerze hosta (poza tickiem uslugi). Wejscie CBOR
`ToolRunInBackgroundInput {0: tool, 1: params (Value)}`; `params` musi miec
postac JSON. Bez uprawnien - addon i tak moze wykonac ten kod sam. Praca
rozpoczeta podczas obslugi uzytkownika pozostaje w ewidencji modeli jego
zleceniem: gdy nie jest juz aktywnym czlonkiem organizacji, model odmawia.

**Zwraca:** 0 (start), `Conflict` (7: to narzedzie jeszcze dziala z
wczesniejszego wywolania), `Operation` (5: zle wejscie, parametry bez
postaci JSON, proces bez obslugi pracy w tle).

---

## 6c. Współedycja dokumentów (`collab_*_v1`)

Dokument współedytowany jest dokumentem Yjs (`tentaflow-richdoc`, offsety
UTF-16), którego pokój trzyma Core (`src/collab/`). Przeglądarka rozmawia z
pokojem ramkami `CollabCbor` / `CollabEnvelope` (`docs/ADDON_BINARY_PROTOCOL_v1.md`
§20); naciśnięcia klawiszy nie przechodzą przez addon ani przez bazę przy
każdym znaku. Core zapisuje porcje Yjs do tabeli `updates_table` partiami
per autor: 300 ms po pierwszej niezapisanej zmianie albo przy 64 KiB, oraz
od razu przy `Leave`, `Flush`, rozłączeniu i zwolnieniu pokoju. Zapis idzie
ścieżką przechwytywaną (replikacja Sync Ledger), aktor = autor porcji.

Wszystkie trzy funkcje wymagają uprawnienia `collab` i deklaracji
`[[collab_store]]`; instancja z SQL na innym węźle dostaje
`NoAvailableTarget` (audyt `collab_remote_storage`, N4b). Wiersz audytu i
logi zawierają identyfikatory, długości i rodzaj odmowy, nigdy treść.

### Manifest `[[collab_store]]`

```toml
[[collab_store]]
name = "notes"                 # nazwa magazynu (on_collab_materialize.store)
parent_table = "notes"         # wiersze rodzica; tu wstawia create_row
updates_table = "note_updates" # porcje Yjs, pisze wyłącznie Core
doc_column = "note_id"         # kolumna updates_table z id dokumentu
file_store = "attachments"     # opcjonalnie; [[file_store]] załączników dokumentów
stt_alias = "notes-stt"        # opcjonalnie; alias STT dyktowania (ramka Transcribe)
versions_table = "note_versions" # opcjonalnie; historia wersji, pisze wyłącznie Core
```

`stt_alias` musi być zadeklarowanym aliasem z metodą `stt`, a manifest musi
deklarować uprawnienia `stt` i `audio.capture`. Bez niego, albo gdy alias nie
jest aktywny i związany z celem, `Transcribe` kończy się
`Transcript{error: denied}`. Nagranie dyktowania żyje tylko w pamięci Core. Załączniki, obrazy zewnętrzne, dyktowanie i
tryb źródła opisuje `docs/ADDON_BINARY_PROTOCOL_v1.md` §20.2.

`file_store` musi nazywać zadeklarowany `[[file_store]]`, którego zakresem
jest id dokumentu: `collab_revoke_v1` cofa wtedy także uprawnienia odczytu
plików tego dokumentu (sekcja 6d).

Najwyżej jeden wpis; wymaga `[storage] sql = true` i uprawnienia `collab`.
Nazwy są zwykłymi identyfikatorami, nie mogą być tabelami lokalnymi
(`[[local_table]]`) ani zastrzeżonymi. Po migracjach Core sprawdza, że
`parent_table` istnieje, a `updates_table` ma kolumny `id, kind, data,
author_user_id, node_id, created_at` oraz `doc_column`. `versions_table`
(gdy jest) musi mieć kolumny `id, kind, snapshot, authors, ins_chars,
del_chars, restored_from, name, name_ms, name_by, node_id, created_at`
oraz `doc_column`.

**Historia wersji.** Wersja to migawka Yjs (zbiór usunięć i wektor stanu,
kodowanie lib0 v1) żywego dokumentu w chwili, gdy wszystko, co w nim jest,
jest już zapisane w `updates_table`. Id = `fields_digest(
"tentaflow.collab.version.v1", doc_id, migawka)`, więc ten sam stan zapisany
na dwóch węzłach to jeden wiersz. Core zapisuje wersję jednym upsertem
(replikowanym jak porcja): fakty wersji (`kind`, `authors`, `ins_chars`,
`del_chars`, `restored_from`, `node_id`, `created_at`) zostają z wiersza
zapisanego najwcześniej (`created_at`, potem `node_id`), nazwa z najnowszego
nazwania (`name_ms`, potem `name_by`), niezależnie od kolejności dotarcia
zapisów. Wersja powstaje, gdy ten węzeł zmienił dokument (edytor albo zapis)
i pokój zostaje bez uczestników, stoi 10 minut bez zmian tego węzła albo
jest zwalniany; zapis bez klienta do dokumentu bez uczestników tworzy wersję
`write`, przywrócenie wersję `restore`, `MarkVersion` nazywa bieżący stan.
`authors` to tablica CBOR id użytkowników porcji od poprzedniej wersji;
`ins_chars`/`del_chars` liczą jednostki Yjs (znaki UTF-16 oraz po jednej na
element bloku i zmianę formatowania), które stały się widoczne i które
zniknęły względem poprzedniej wersji. Stan wersji Core odbudowuje ze
wszystkich porcji dokumentu (do 32 MiB) na dokumencie bez odśmiecania
(`skip_gc`), więc porcji nie wolno kompaktować inaczej niż scaleniem bez
odśmiecania i po jawnej liście id (niezmiennik Z7). Wyzwalacz czyszczenia
kosza usuwa wersje razem z porcjami.

**Reguła J21.** Do `updates_table` i `versions_table` addon nie pisze
żadną ścieżką: `sql_exec`, `sql_transaction` i odtworzenie replikowanego
UPDATE/DELETE kończą się `Permission` (`collab_table_blocked`). Tabele
`[[file_store]]` chroni ta sama reguła (sekcja 6d). Dopuszczone
są: ścieżka Core (`transaction_for_collab`), odtworzony replikowany INSERT
(porcja z innego węzła) oraz wyzwalacze addonu (np. kasowanie porcji przy
czyszczeniu kosza). Dzięki temu każda porcja przechodzi kontrolę id klienta
i rozmiaru pokoju.

**Id z treści.** Każde id liczone z treści (porcja, pierwsza porcja, plik)
to hex `tentaflow_richdoc::fields_digest`: SHA-256 po polach, z których każde
jest zapisane jako długość (u64 big endian) i bajty. Separator nie wystarcza:
pola z bajtem separatora (np. tytuł z 0x1f) dawałyby to samo wejście dla
różnych list pól.

**Id wiersza porcji.** Porcję zapisuje Core przez `INSERT OR IGNORE` z id
`fields_digest("tentaflow.collab.update.v1", doc_id, bajty)`: ta
sama porcja zapisana dwa razy do jednego dokumentu (ponowiona partia, kopia
z innego węzła) to jeden wiersz, a identyczne bajty dwóch dokumentów (np.
zaimportowane usunięcie pierwszego znaku) to dwa wiersze. Gdy INSERT nic
nie zmienił, Core sprawdza w tej samej transakcji, że wiersz o tym id
należy do tego samego dokumentu i ma te same bajty; inaczej zapis jest
odmową, a porcja nie jest potwierdzana (`Saved`). Pierwsza porcja dokumentu
sprzed współedycji ma własny wzór id (niżej) i tę samą kontrolę.

**Pierwsza porcja dokumentów sprzed współedycji.** Przy każdym starcie
instancji Core w tle (paczki po 64) przechodzi wiersze `parent_table` z
niepustym `title` lub `content`, bez nagrobka (`purged_at`, gdy kolumna
istnieje), i dla każdego, którego WŁASNEJ pierwszej porcji (id liczone z
tekstu tego węzła) jeszcze nie ma, zapisuje porcję `kind = 0`. Inne porcje
dokumentu nie mają znaczenia: pierwsza porcja innego węzła (z jego tekstem)
albo edycje na niej mogą przyjść przed wypełnieniem na tym węźle, a tekst
tego węzła i tak musi wejść do dokumentu. Porcja jest
zbudowana z `title` i `content` (`tentaflow_richdoc::initial_update`, id =
`fields_digest("tentaflow.notes.init.v1", id, title, content)`, id klienta =
`1 + (u64_be(digest[0..8]) & (2^53 - 2))`, materializacja oznaczona jako
oczekująca w tej samej transakcji, także gdy porcję pisze wczytanie pokoju,
wariant D2 a): id wiersza i id klienta zależą wyłącznie od (id, tytuł,
markdown), a bajty także (kodowanie lib0 v1 z mapami, np. atrybutami
linku z tytułem, w kolejności kluczy),
autor = `owner_user_id` (albo `system`), `node_id = ''`,
`created_at` rodzica. Ta sama treść na dwóch węzłach daje jeden wiersz;
różna - dwa, a dokument pokazuje oba teksty obok siebie (log ostrzega o
liczbie takich dokumentów, same id). Bez wymaganych kolumn (`id`, `title`,
`content`) wypełnienia nie ma. Dlatego `create_row` nowego dokumentu
zostawia `title` i `content` rodzica puste: treść jest w porcji.

**Zapisy replikowane.** Po odtworzeniu replikowanego INSERT-u porcji Core
od razu podaje ją otwartemu pokojowi dokumentu (bez odpytywania tabeli), a
gdy pokoju nie ma - planuje materializację. Każdy odtworzony zapis addonu z
otwartymi pokojami planuje pytanie `on_collab_access`. Przy łagodnym
zamknięciu węzła pokoje zapisują niezapisane partie i czekające
materializacje trafiają do addonu przed jego zatrzymaniem.

### `collab_open_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

```
CollabOpenInput  {0: doc_id tstr, 1: access CollabAccess (read=0, write=1),
                  2?: create_row SqlStatement}
CollabOpenOutput {0: handle u64, 1: client_id u64}
```

Wyłącznie w akcji przeglądarki, funkcji serwera (`ServerCall`) albo
`on_panel_open` żywego wywołania (nie w ticku, zdarzeniu, zadaniu, pracy w
tle, `tf_auth__*` ani wywołaniu zastąpionym) - inaczej `Operation`. Akcja i
funkcja serwera potrzebują panelu z gotową powłoką w swojej epoce; tylko
`on_panel_open` otwiera uchwyt, zanim powłoka dojdzie. Dokument istniejący w
bazie przeglądarka otwiera sama ramką `Open` (§20.2 protokołu), bez tej
funkcji; zostaje ona dla szkiców i dokumentów spoza kolekcji panelu. Uchwyty
panelu zamykają się razem z nim. Użytkownik i połączenie pochodzą ze stempla wywołania,
nie z wejścia. Core wydaje nowy `client_id` (< 2^53, nieobecny w dokumencie,
zapisany w rejestrze `__tentaflow_collab_clients`; wpis bez żywego uchwytu
znika po 7 dniach, gdy porcje dokumentu mają już struktury pod tym id, albo
po 30 dniach w ogóle) i kolejkuje `Hello` na
połączeniu wywołującego: od razu dla pokoju w pamięci, po wczytaniu w tle
dla zimnego. Dostęp (`read`/`write`) ustala addon - Core go nie poszerza.
`create_row` (INSERT do `parent_table`) zapisuje się w jednej transakcji z
pierwszą partią porcji. Limity: 256 pokojów na instancję i 64 uchwyty na
pokój (`QuotaExceeded`), 32 uchwyty na połączenie.

Pokój egzekwuje: porcje tylko z uchwytu `write` (inaczej `Closed{invalid}`),
wstawienia wyłącznie pod `client_id` uchwytu (albo wcześniejszym id tego
samego użytkownika dla tego dokumentu, podanym w `Join.prior_client_id`),
porcja do 4 MiB, pozycje obecności do 1 KiB, porcje czekające na
poprzedników do 1 MiB (powyżej pokój jest odbudowywany z magazynu, a
uczestnicy dostają `Resync`). Uchwyt `write` ze schematem starszym niż
`meta.schema` dokumentu dostaje `Closed{outdated}`.

### `collab_apply_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

```
CollabApplyInput  {0: doc_id tstr, 1: content CollabContent (markdown | update),
                   2: mode CollabApplyMode (create=0, append=1, replace=2),
                   3?: base_sha256 bstr(32), 4?: create_row SqlStatement,
                   5?: title tstr}
CollabApplyOutput {0: status (applied=0, stale=1, unchanged=2), 1: content_sha256 bstr(32)}
```

Zapis bez klienta (narzędzia, bloki flow, zadania, import). Core liczy go na
prywatnej kopii dokumentu pod świeżym `client_id`, zapisuje porcję
(`kind = 2`, autor = użytkownik wywołania albo `system`), a potem stosuje ją
w pokoju i rozsyła uczestnikom. `create` tylko do pustego dokumentu
(inaczej `stale`); `append` dopisuje bloki na końcu; `replace` wymaga
`base_sha256` (SHA-256 kanonicznego markdownu z materializacji) - inny
skrót niż bieżący daje `stale` i nic nie zapisuje, ten sam kanoniczny
markdown daje `unchanged`. `title` (opcjonalny, każdy tryb) ustawia tytuł
dokumentu w tej samej porcji; `create` bez niego tworzy dokument bez tytułu.
Tytuł nie wchodzi do `base_sha256`, a sama zmiana tytułu to `applied`.
`content_sha256` to skrót po zapisie. Markdown
do 1 MiB, porcja do 4 MiB (`PayloadTooLarge`); porcja wstawiająca pod id
klienta znanym dokumentowi albo bez poprzedników to `Operation`.

### `collab_revoke_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

```
CollabRevokeInput  {0: doc_id tstr, 1?: user_id tstr}
CollabRevokeOutput {0: closed u32}
```

Zamyka od razu uchwyty dokumentu (jednego użytkownika albo wszystkie)
ramką `Closed{revoked}`; niezapisana partia autora jest zapisywana.
Addon wywołuje ją, gdy odbiera dostęp. Gdy `[[collab_store]]` ma
`file_store`, cofa też uprawnienia odczytu plików tego dokumentu
(`file_grant_v1`) tego użytkownika albo wszystkich.

---

## 6d. Magazyn plików (`file_*_v1`, `[[file_store]]`)

Plik to wiersz metadanych, który Core zapisuje do tabeli magazynu (i
replikuje zwykłą ścieżką SQL), oraz bajty na dysku węzła pod
`<katalog addonu>/files/blobs/aa/bb/<sha256>.bin`, adresowane treścią i
deduplikowane w obrębie instancji. Id pliku = SHA-256 z (magazyn, zakres,
sha256 treści): ta sama treść w tym samym zakresie na dwóch węzłach to
jeden wiersz, w dwóch zakresach - dwa. Typy:
`tentaflow-sdk-spec/src/protocol/file_store.rs`.

### Manifest `[[file_store]]`

```toml
[[file_store]]
name = "attachments"            # nazwa w funkcjach hosta
table = "attachments"           # tabela metadanych, pisze wyłącznie Core
scope_column = "note_id"        # kolumna zakresu (pytanie on_file_access)
mode = "auto"                   # replicated | on_demand | auto (domyślnie)
replicate_max_bytes = 16777216  # próg replikacji, najwyżej 64 MiB (domyślnie)
max_file_bytes = 536870912      # największy plik, najwyżej 4 GiB (domyślnie 64 MiB)
mime_allow = ["*/*"]            # typ/podtyp, typ/*, */*; pusta lista = wszystkie
```

Najwyżej 8 wpisów; wymaga `[storage] sql = true` oraz uprawnień
`file.read` i `file.write`. Tabela nie może być `[[local_table]]`. Magazyn
`replicated` nie może przyjmować plików większych niż
`replicate_max_bytes`. Po migracjach Core sprawdza tabelę: `id TEXT`
jako jedyny klucz główny, `sha256 TEXT`, `size INTEGER`, `mime TEXT`,
`name TEXT`, `mode INTEGER`, `origin_node_id TEXT`, `author_user_id TEXT`,
`created_at INTEGER`, `deleted_at INTEGER` (dopuszcza NULL) i kolumna
zakresu `TEXT`; każda inna kolumna musi dopuszczać NULL albo mieć wartość
domyślną. Addon czyta tabelę zwykłym SQL.

**Reguła J21 dla plików.** Addon nie zapisuje tabeli magazynu żadną
ścieżką (`file_table_blocked`). Odtworzony replikowany INSERT i UPDATE
(nagrobek, ponowne dodanie pliku) są dopuszczone, DELETE nie. Wyzwalacze
addonu mogą ją zmieniać (Notatki: nagrobki załączników przy czyszczeniu
notatki).

**Tryb.** `auto` daje `replicated` do `replicate_max_bytes`, wyżej
`on_demand`. Bajty pliku `replicated` jadą przez Sync Ledger jako operacje
instancji (`__tentaflow_file_chunk` po 1 MiB, potem
`__tentaflow_file_manifest`), do tych samych węzłów co wiersz metadanych;
odbiorca składa plik dopiero po zgodności rozmiaru i SHA-256 z manifestem.
Plik `on_demand` zostaje na węźle, który go przyjął (`origin_node_id`);
inny węzeł pobiera go przez mesh, gdy czytelnik (wywołanie z użytkownikiem
albo uprawnienie przeglądarki) o niego poprosi. Telefon (iOS, Android)
replikuje każdy plik do 64 MiB i odrzuca większy (`file_too_large_on_phone`).

**Pobieranie przez mesh.** Węzeł czytelnika pyta po kolei posiadaczy:
`origin_node_id`, potem (dla pliku replikowanego) węzły, którym polityka
daje ten plik - tylko zaufane i połączone. Otwarcie (`AddonFileOpen`)
niesie asercję użytkownika z zakresem `addon-file`; posiadacz sprawdza
asercję, żywy wiersz z tym samym sha256, swoje bajty, politykę synchronizacji
dla węzła pytającego i `on_file_access` dla użytkownika, a każda odmowa to
ten sam `NotFound`. Sesja (128 bitów, 10 min, 8 na węzeł pytający, 64 razem)
obsługuje zakresy po 4 MiB (`AddonFileRange`) tylko dla węzła, który ją
otworzył. Plik musi w całości zgadzać się z sha256 wiersza, zanim trafi do
`blobs/`; niezgodny jest usuwany i pytany jest następny posiadacz. Ta sama
ścieżka naprawia plik replikowany, którego bajty nie dotarły rejestrem
(brakujący lub uszkodzony kawałek, kawałki skompaktowane, węzeł z baseline):
po 30 s od zatwierdzenia czytelnik pobiera go przez mesh. Bajty pliku
`on_demand` to kesz: bajty instancji na węźle nie przekraczają jej limitu
(`addon_file_storage_mb`, na telefonie najwyżej 512 MiB), miejsce robi
usunięcie najdawniej czytanych wpisów kesza; bajty zatwierdzone na węźle i
replikowane nigdy nie są usuwane z kesza. Brak osiągalnego posiadacza =
`offline` z posiadaczem i czasem jego ostatniej obecności.

**Kompaktowanie rejestru.** Operacje kawałków i manifestu pliku tracą treść
(pozycja w łańcuchu zostaje): od razu po nagrobku pliku, a dla żywego pliku
po potwierdzeniu przez wszystkie cele i 24 h. Spóźniony węzeł czyta plik
przez pobranie z mesh.

**Limity.** Kawałek wysyłki do 8 MiB, do 8 niedokończonych wysyłek na
instancję, wysyłka i nie zatwierdzony plik żyją 1 h. Przerwana wysyłka z
przeglądarki zwalnia miejsce od razu (`UploadAbortRequest`), a zamknięcie
połączenia zwalnia wszystkie jego. Suma żywych plików
wszystkich magazynów instancji: ustawienie administratora
`addon_file_storage_mb:<addon_id>` (MB, domyślnie 10 240, `0` = bez limitu);
tabela jest replikowana, więc każdy węzeł liczy ten sam limit. 64
zatwierdzenia na minutę na (instancję, użytkownika).

**Nagrobki i sprzątanie.** Usunięcie ustawia `deleted_at` (replikowane);
bajty usuwa każdy węzeł sam, co 10 min: blob wskazywany tylko przez
nagrobki po 10 min, blob bez żadnego wiersza po 7 dniach (bajty mogą
przyjść przed wierszem), kawałki bez manifestu po 7 dniach.

### `file_put_v1(in_ptr, in_len, chunk_ptr, chunk_len, out_ptr, out_cap, out_len_ptr) -> i32`

```
FilePutInput  {0: store tstr, 1: upload_id tstr, 2: seq u32, 3: total u32, 4: mime tstr}
FilePutOutput {0?: staged_ref tstr}   // po ostatnim kawałku
```

Bajty wytworzone przez addon (eksport, miniatura), kawałki po kolei.
Wymaga `file.write`.

### `file_commit_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

```
FileCommitInput  {0: store, 1: staged_ref, 2: scope_id, 3: name, 4?: mode FileMode}
FileCommitOutput {0: file_id tstr, 1: sha256 bstr(32), 2: size u64, 3: mode FileMode,
                  4: availability FileAvailability}
```

`staged_ref` z `file_put_v1` tej instancji albo `doc_ref` wysyłki z
przeglądarki do tego magazynu - tylko tego samego użytkownika (cudzy =
`NotFound`). Zakres wybiera addon po własnej kontroli dostępu. Autor =
użytkownik wywołania (`system` bez niego). Idempotentne po id; plik z
nagrobkiem wraca. Wymaga `file.write`.

### `file_read_v1(in_ptr, in_len, bytes_ptr, bytes_cap, bytes_len_ptr, meta_ptr, meta_cap, meta_len_ptr) -> i32`

```
FileReadInput  {0: store, 1: file_id, 2: offset u64, 3: max_len u32}
FileReadOutput {0: availability FileAvailability, 1: size u64}
```

Do 4 MiB od `offset` do pierwszego bufora (długość w `bytes_len_ptr`),
`FileReadOutput` do drugiego. Wywołanie z użytkownikiem najpierw pyta
`on_file_access`; odmowa = `NotFound`. Wywołanie bez użytkownika czyta to,
co węzeł ma i nigdy nie uruchamia pobierania. Nigdy nie czeka: bajtów nie
ma na węźle - wraca dostępność bez bajtów: `fetching` (pobieranie trwa albo
plik replikowany czeka na rejestr), `remote` (posiadacz osiągalny, bez
pobierania) albo `offline` (żaden posiadacz nie jest osiągalny). Wywołanie z
użytkownikiem uruchamia pobieranie w tle. Wymaga `file.read`.

### `file_stat_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

```
FileStatInput  {0: store, 1: file_ids [tstr] (do 256)}
FileStatOutput {0: entries [FileStatEntry {0: file_id, 1: availability,
                2?: holder_node_id, 3?: holder_last_seen_ms i64, 4?: bytes_done u64}]}
```

Tani odczyt stanu dla UI, jedna pozycja na id w tej samej kolejności.
Wymaga `file.read`.

### `file_grant_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

```
FileGrantInput  {0: store, 1: file_id}
FileGrantOutput {0: grant tstr, 1: expires_ms i64}
```

Tylko z akcji UI albo otwarcia panelu ze stemplem (tick, zdarzenie,
zadanie, tło = `Permission`). Uprawnienie jest losowe (128 bitów), w
pamięci węzła, związane z połączeniem, użytkownikiem, instancją, plikiem i
jego sha256, ważne 10 min; addon wydaje je dla pliku, który ten użytkownik
może czytać. Przeglądarka czyta nim plik przez `AddonFileReadRequest`
(512 KiB na żądanie). Usunięcie pliku i `collab_revoke_v1` dokumentu
cofają je od razu. Wymaga `file.read`.

### `file_archive_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

SDK `file_archive` przyjmuje nazwę magazynu, operację `FileArchiveAction`
i argumenty `FileArchiveArgs`. Zwraca `FileArchiveOutput`. Kodowanie CBOR
opisuje sekcja o plikach w `ADDON_BINARY_PROTOCOL_v1.md`.

Każda operacja wymaga `file.read` i bieżącego wywołania UI ze stemplem.
`Open`, `Stage`, `Copy` i `Commit` wymagają także `file.write`. Uchwyt sesji
jest związany z organizacją, instancją, magazynem, użytkownikiem, połączeniem
i epoką panelu. Limit wynosi 3 sesje na połączenie, 16 na węzeł.
Po 10 minutach bezczynności uchwyt wygasa. `Close` kończy sesję wcześniej.

Przy zdalnym magazynie współedycji oba węzły wymagają `MESH_FEATURE_ARCHIVE`.
Węzeł sesji przekazuje części pliku z `FileInput`, polecenia i części pobieranego
ZIP przez ten sam strumień. Węzeł nadrzędny utrzymuje uchwyty i sprawdza
uprawnienia użytkownika oraz węzła sesji. Zmiana połączenia unieważnia uchwyty.
Brak dostępnej trasy do magazynu powoduje `NoAvailableTarget`.

- `Open` zużywa prywatny uchwyt przesłanego pliku. Puste `path` oznacza ZIP,
  nazwa oznacza pojedynczy plik. Wynik zawiera listę ścieżek. `Read` zwraca
  zawartość wpisu według indeksu i pozostały limit zapisów. `Resolve` szuka
  ścieżki względem wpisu, zwracając indeks tylko przy jednoznacznym wyniku.
- `Stage` przygotowuje wskazany plik dla docelowego `scope_id`.
  `Copy` przygotowuje zestaw plików dostępnych w `source_scope_id`.
  Zwrócone identyfikatory pozwalają umieścić odwołania już w pierwszej wersji
  dokumentu. `Commit` ponownie sprawdza uprawnienia do odczytu źródła kopii
  i wymaga aktualnego prawa do zapisu w docelowym dokumencie.
- `Create` zaczyna eksport. `Append` dodaje wpis `path` z bajtami `content`
  i pliki `assets` sprawdzone w podanym zakresie. Jeżeli `Append` lub `Copy`
  zwróci `pending`, należy zaczekać na pobranie z innego węzła i powtórzyć
  operację. `Finish` zamyka ZIP i wydaje uchwyt dla `Command::Download`.
  Ostatni fragment pobrania zużywa uchwyt. Odebranie dostępu do pliku
  lub zakresu unieważnia powiązane sesje.

Limit archiwum i łącznej zawartości wynosi 512 MiB, liczby wpisów 10 000,
pojedynczej ścieżki 1024 bajty, sumy ścieżek 1 MiB, a zawartości przenoszonej
bezpośrednio przez WASM 20 000 000 bajtów na wpis. Nadal obowiązują niższe
limity magazynu. Ścieżki muszą być względne i mieścić się w archiwum.

### `file_delete_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

```
FileDeleteInput  {0: store, 1: target FileDeleteTarget}
                 // unia: File d=0 {1: file_id}, Scope d=1 {1: scope_id}
FileDeleteOutput {0: deleted u32}
```

Nagrobek pliku albo wszystkich plików zakresu. Wymaga `file.write`.

SDK Rust: `file_put`, `file_commit`, `file_read`, `file_stat`,
`file_grant`, `file_delete`, `read_file_access`, `write_file_access`.

---

## 7. User API

Informacje o uzytkowniku, w imieniu ktorego idzie wywolanie.
Typy: `tentaflow-sdk-spec/src/protocol/identity.rs`.

### `user_get_current(out_ptr, out_cap, out_len_ptr) -> i32`

**Wymagane uprawnienie:** `user_info`

Wyjscie CBOR `UserInfoOutput {0?: id, 1: username, 2?: display_name,
3?: email, 4: groups: [nazwa grupy]}`. Wywolanie systemowe: brak `id`,
`username = "system"`, `groups = ["system"]`. Uzytkownik bez konta ->
`NotFound` (2).

**SDK (Rust):** `get_current_user() -> Result<UserInfoOutput, AbiError>`.

### `user_check_permission(perm_ptr, perm_len, resource_ptr, resource_len) -> i32`

Czy uzytkownik wywolania ma uprawnienie (typ i opcjonalny zasob jako UTF-8;
`resource_len = 0` = bez zasobu). Bez osobnego uprawnienia.

**Zwraca:** 0 gdy przyznane (zawsze dla wywolania systemowego),
`Permission` (1) gdy nie.

---

## 7b. Serwisy i OAuth

### `service_request(name_ptr, name_len, req_ptr, req_len, out_ptr, out_cap, out_len_ptr) -> i32`

Jedno zapytanie do zarejestrowanego serwisu albo aliasu (uprawnienia, rate
limit, bramka aliasu, pickup token i QUIC robi `services::service_call`).
Nazwa to UTF-8, zapytanie to unia CBOR `ServiceRequestInput`
(`protocol/services.rs`): `{0: 0, 1: text}` (`Prompt`, tekst trafia do
backendu jako wiadomosc uzytkownika bez zmian) albo `{0: 1, 1: body (Value)}`
(`Body`, zapytanie strukturalne, do serwisu idzie jego postac JSON; odmowa,
gdy jej nie ma). Odpowiedz to CBOR `Value`, mapa wyniku (`status`, `text`
albo `embeddings`, `model`, ...). Wywolanie jest jednorazowe: SDK podaje od
razu bufor 4 MiB, bo ponowienie wyslaloby zapytanie drugi raz.

**SDK (Rust):** `service_request_call(name, &ServiceRequestInput) -> Result<Value, AbiError>`.
**SDK (C#):** `Services.CallPrompt(name, prompt)`, `Services.Call(name, body)`.

### `oauth_get_token(provider_ptr, provider_len, out_ptr, out_cap, out_len_ptr) -> i32`

**Wymagane uprawnienie:** `oauth` (zasob = dostawca).

Biezacy token dostepu addonu dla dostawcy (UTF-8), odswiezany, gdy wygasa.
Wyjscie CBOR `OAuthTokenOutput {0: access_token, 1: token_type,
2?: expires_at (s Unix), 3: scopes}`.

### `flow_invoke_v1` / `flow_status_v1` / `flow_cancel_v1`

**Wymagane uprawnienie:** `flow.invoke`. Sygnatura:
`(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`, typy w
`protocol/flow.rs`.

- `flow_invoke_v1`: `FlowInvokeInput {0: flow_id, 1?: input (Value),
  2: wait_ms}`; `input` musi byc mapa o kluczach tekstowych (tabela TOML),
  brak `input` = pusta tabela, `wait_ms = 0` wraca od razu.
- `flow_status_v1` / `flow_cancel_v1`: `FlowInvocationIdInput {0: invocation_id}`.
- Wyjscie `FlowInvocationOutput {0: invocation_id, 1: status (running=0,
  completed=1, failed=2, cancelled=3), 2: started_at, 3?: finished_at,
  4: operators_completed, 5: operators_total, 6?: error, 7?: result (Value)}`;
  `result` to mapa z tablica `records` wszystkich rekordow ujsc.
  `flow_cancel_v1` zwraca `FlowCancelOutput {0: cancelled}`.

Runtime flow pracuje na TOML: Core zamienia `input` i `result` na granicy.
Wartosc, ktorej TOML nie zmiesci (`null`, ciag bajtow, klucz nietekstowy,
liczba powyzej `i64::MAX`), jest odrzucana, nie zmieniana.

---

## 7a. Directory API

Read-only katalog organizacji wolajacej instancji: uzytkownicy, grupy, role
RBAC i sama organizacja. Przeznaczony pod UI udostepniania (wybor osoby /
grupy / organizacji). Zakres wyznacza host z `AddonState` instancji
(`org_id`, domyslnie `org-default` dla instancji systemowych), nigdy gosc;
jedyne wejscie to identyfikator uzytkownika w `directory_user_v1`. Struktury CBOR pochodza
z `tentaflow-sdk-spec::directory`. Audit log per outcome, risk class B.

**Wymagane uprawnienie:** `directory.read` (deklaracja `[[permission]]` w
manifescie + grant per-user; wywolania systemowe wg CR-006).

### `directory_users_v1(out_ptr, out_cap, out_len_ptr) -> i32`

Aktywni czlonkowie organizacji wolajacego (JOIN `org_memberships`).
Pola credentiali (`password_hash`, `sso_*`) nigdy nie przekraczaja ABI.

**Wyjscie** (CBOR `DirectoryUsersOutput`):
`{users: [{id, username, display_name, email?, groups: [group_id], is_active}]}`
- `groups` niesie ID grup (`user_groups.id`), nie nazwy.

### `directory_user_v1(user_id_ptr, user_id_len, out_ptr, out_cap, out_len_ptr) -> i32`

Jeden aktywny czlonek organizacji wolajacego wg `user_id` (UTF-8, max 256 B).
Te same kolumny i ta sama regula aktywnosci co `directory_users_v1`, ale
dwa zapytania po kluczu zamiast calego katalogu - do rozwiazywania
uzytkownika wykonujacego akcje (nazwa + grupy do ACL) i nazw autorow.
Bez keszu po stronie hosta: czlonkostwo w grupach jest wejsciem ACL, a zmiana
katalogu nie jest ogloszona zadnym zdarzeniem.

**Wyjscie** (CBOR `DirectoryUserOut`):
`{id, username, display_name, email?, groups: [group_id], is_active, role}`
- `NotFound` gdy uzytkownik nie istnieje, jest nieaktywny albo nalezy do innej
  organizacji (jedna odpowiedz dla wszystkich trzech przypadkow).

### `directory_groups_v1(out_ptr, out_cap, out_len_ptr) -> i32`

Grupy uzytkownikow. `user_groups` nie ma kolumny org - grupy sa globalne
dla platformy; scoping org wyraza `member_count`, ktory liczy WYLACZNIE
aktywnych uzytkownikow bedacych czlonkami organizacji wolajacego.

**Wyjscie** (CBOR `DirectoryGroupsOutput`):
`{groups: [{id, name, description, member_count}]}`

### `directory_roles_v1(out_ptr, out_cap, out_len_ptr) -> i32`

Role RBAC (preseed + własne). Lista uprawnien roli celowo NIE jest
eksponowana do addonow.

**Wyjscie** (CBOR `DirectoryRolesOutput`): `{roles: [{role_id, name}]}`

### `directory_org_v1(out_ptr, out_cap, out_len_ptr) -> i32`

Organizacja wolajacej instancji.

**Wyjscie** (CBOR `DirectoryOrgOutput`): `{org_id, name, slug}`

**Zwraca (wszystkie piec):** `AbiError` (0 = OK). `Permission` bez
uprawnienia `directory.read`. `NotFound` gdy wiersz organizacji nie istnieje
(`directory_org_v1`) albo uzytkownik nie jest aktywnym czlonkiem organizacji
(`directory_user_v1`). Limit odpowiedzi:
`PayloadKind::ServiceCall` (8 MiB) + retry pattern `OutputBufferTooSmall`.

**SDK (Rust):** `directory_users()`, `directory_user(id)` (`NotFound` →
`Ok(None)`), `directory_groups()`, `directory_roles()`, `directory_org()`.
**SDK (C#):** `Directory.Users()`, `Directory.Groups()`,
`Directory.Roles()`, `Directory.Org()`.

---

## 8. LLM API

Generowanie tekstu przez modele LLM dostepne w systemie.

**Wymagane uprawnienie:** `llm`

### `llm_generate(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

Generuje tekst albo embedding. Wejscie CBOR `LlmGenerateInput`
(`tentaflow-sdk-spec/src/protocol/inference.rs`): `{0: prompt, 1: model?, 2: LlmOptions}`,
gdzie `LlmOptions = {0: task? (LlmTask: chat=0, embedding=1), 1: system?, 2: temperature?,
3: max_tokens?, 4: top_p?, 5: reasoning?, 6: dimensions?, 7: collection_id?, 8: top_k?}`.
Wyjscie CBOR `LlmGenerateOutput {0: text?, 1: embedding? (tablica f32)}` - `text` dla
czatu, `embedding` dla `task = embedding`. Zwraca 0 albo kod `AbiError`.

**Limity:**
- Tokeny per minuta ograniczone przez `addon_resource_limits.llm_tokens_per_min`
- Model musi byc dostepny i skonfigurowany w systemie

**System prompt:** opcjonalne pole `options.system` (string) ustawia wiadomosc roli
`system` przed promptem uzytkownika - zamiast `[user]` request zawiera `[system, user]`.
Pusty / bialy string jest ignorowany (dotychczasowe zachowanie), a system prompt jest
przycinany do 8192 znakow. Dotyczy zarowno `llm_generate`, jak i strumienia.

### LLM streaming - `llm_generate_stream_start` / `llm_generate_stream_next` / `llm_generate_stream_cancel`

Strumieniowe generowanie tekstu. `start` uruchamia pump-task konsumujacy router
streaming (ta sama sciezka co `route_chat_completion_stream`, przez compliance
`AiGatewayContext`) do kolejki per-strumien; addon odbiera PARTIE fragmentow.

- `llm_generate_stream_start(in_ptr, in_len) -> i32`
  - wejscie CBOR `LlmGenerateInput` jak w `llm_generate` (`task = embedding` jest
  odrzucany); zwraca `callback_id > 0` albo zanegowany kod `AbiError` (`-1` brak
  `llm`, `-11` rate-limit albo przekroczona kwota rownoleglych strumieni).
  - `collection_id` (niepusty string) i `top_k` (dodatnia liczba calkowita) to
    jedyne opcje, ktore trafiaja do `envelope.meta` flow (tak samo w
    `llm_generate`); kazdy inny klucz jest pomijany. Gdy model jest flow (np.
    `core:rag-agentic`), sciezka strumieniowa i blokujaca przenosza do
    przebiegu to samo: `addon_id` i `org_id` z tozsamosci addonu zweryfikowanej
    przez hosta oraz te dwie opcje (`routing::apply_caller_scope`). Addon nie
    moze wskazac innego addonu, organizacji ani zakresu wiedzy; klucz juz
    ustawiony przez Core w przebiegu wygrywa z opcja.
- `llm_generate_stream_next(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`
  - wejscie CBOR `LlmStreamNextInput {callback_id, timeout_ms}` (timeout clampowany
  do 30 s, dotyczy PIERWSZEGO fragmentu partii), wyjscie CBOR `LlmStreamNextOutput
  {chunks: [tekst...], finished: bool, finish_reason? (LlmFinishReason: stop=0,
  length=1, content_filter=2, tool_calls=3, error=4), error?}`. Batch: jeden call
  zwraca WSZYSTKO co czeka w kolejce (nie 1 token). Pusta partia + `finished=false`
  = timeout, polluj dalej. Po `finished=true` `callback_id` jest niewazny.
  Uprawnienie `llm` jest rewalidowane przy KAZDYM `next` (cofniecie w trakcie
  blokuje kolejne pobrania).
- `llm_generate_stream_cancel(callback_id) -> i32` - anuluje strumien, zwalnia slot
  i ubija pump-task (drop strumienia backendu anuluje generacje).

**Limity / zywotnosc:** max 4 rownolegle strumienie per addon; strumien bez `next`
przez 60 s jest anulowany (background-sweeper hosta + best-effort `Drop` w SDK);
strumienie addonu sa sprzatane przy unload instancji.

### Strumien w stanie panelu - `ui_stream_bind_llm_v1` / `ui_stream_cancel_v1`

Akcja panelu nie musi trzymac instancji WASM przez cala generacje:
przekazuje strumien z `llm_generate_stream_start` do Core i od razu wraca. Core
sklada fragmenty i co ok. 50 ms wysyla do panelu jeden `StatePatch` (`Set
text_path` = caly dotychczasowy tekst, `Set flag_path` = `true`), a na koncu
patch z `flag_path = false`. Patche ida uporzadkowana kolejka UI polaczenia,
ktore wywolalo akcje, z rewizjami nadanymi przez hosta, epoka panelu z
wywolania i `basis_seq` = intencja akcji wiazacej (bez `correlation_id`).

- `ui_stream_bind_llm_v1(in_ptr, in_len) -> i32` - wejscie CBOR
  `UiStreamBindLlmInput {0: callback_id: i32, 1: text_path: StatePath,
  2: flag_path: StatePath, 3: citation_sources?: u32, 4: on_complete?: tstr}`.
  - Wymaga uprawnien `ui` i `llm`; dozwolone w akcji przegladarki na dowolnym
    torze (`serial`, `latest`, `stream`). Otwarcie panelu, praca w tle, akcja
    zakonczenia i wywolanie wyparte -> `Operation`. Tor nie jest ograniczony,
    bo wiazanie i tak konczy sie przy nowym wiazaniu, anulowaniu, zamknieciu
    panelu i rozlaczeniu, a akcja `serial` (np. napisy na zywo) musi zachowac
    kazde wywolanie zamiast wypierac poprzednie.
  - `callback_id` musi nalezec do wolajacego addonu (cudzy albo nieznany ->
    `StreamNotFound`); strumien wlasnie pobierany przez `next` -> `Conflict`.
  - Sciezki: niepuste, poza zarezerwowanymi korzeniami (`__system`, ... ->
    `Permission`), rozne i zadna nie zawiera drugiej (`Conflict`).
  - Po sukcesie strumien opuszcza rejestr addonu (zwalnia miejsce w kwocie 4) i
    panel od razu dostaje `text_path = ""`, `flag_path = true`. Zamkniety panel
    albo nieaktualna epoka -> `Operation`, a strumien jest porzucany.
  - Limit zywych wiazan: 4 na addon (lacznie dla wszystkich uzytkownikow i
    paneli) i 2 na panel (polaczenie + epoka). Wiazanie, ktore zastapi
    istniejace wiazanie tych samych sciezek panelu, nie liczy sie podwojnie.
    Przekroczenie -> `QuotaExceeded` (11); limit jest sprawdzany przed
    przejeciem strumienia, wiec strumien zostaje w rejestrze addonu i dalej
    generuje (addon moze go czytac sam albo porzucic).
  - `citation_sources = n` usuwa znaczniki `[k]` z `k` spoza `1..=n` (takze
    rozciete miedzy fragmentami); niedokonczony znacznik na koncu jest proza i
    zostaje. Numer znacznika ma najwyzej 20 cyfr - dluzszy ciag cyfr w
    nawiasie jest proza. Brak pola = tekst bez zmian.
  - Tekst ma limit 64 KiB (kazdy patch niesie calosc); po jego osiagnieciu
    strumien konczy sie jak po `Done`. Strumien bez fragmentu przez 60 s albo
    trwajacy dluzej niz 180 s tez jest konczony. Do pierwszego fragmentu
    kazdy zakonczony krok (blok) flow, ktory odpowiada, liczy sie jak fragment
    i zeruje licznik 60 s; po pierwszym fragmencie licza sie tylko fragmenty.
    Krok niczego nie zapisuje w stanie panelu, a limit 180 s sie nie zmienia.
  - `on_complete` = id akcji wylacznie hosta: panel NIE moze jej deklarowac
    (handler ani pole `*action_id` komponentu), wiec przegladarka nie moze jej
    wywolac (`UnknownAction`). Id: 1-128 znakow ASCII (litery, cyfry, `_`, `-`,
    `.`), bez prefiksu `__`. Pusty, zly ksztalt, prefiks `__` albo akcja
    zadeklarowana -> `Operation` przed przejeciem strumienia (strumien zostaje
    w rejestrze addonu).
- `ui_stream_cancel_v1(in_ptr, in_len) -> i32` - wejscie CBOR
  `UiStreamCancelInput {0: text_path: StatePath}`. Konczy wiazanie piszace do
  `text_path` panelu biezacego wywolania (dowolna akcja tego samego panelu i
  polaczenia). Wymaga `ui`; wywolanie bez panelu -> `Operation`, brak wiazania
  -> `StreamNotFound`.

**Odpowiedz flow wyszukiwania.** Strumien niesie tylko tekst, a cytaty
istnieja dopiero po zakonczeniu przebiegu, wiec Core przekazuje je osobnym
kanalem: router strumieniowy zostawia `rag_citations` koncowej koperty w
`AiGatewayContext.flow_citations` przed koncem strumienia, a `Done` strumienia
addonu niesie je do wiazania. Przy naturalnym koncu Core rozlicza tekst tak
samo jak czat projektu i `flow.knowledge_ask`
(`project_studio::citations::settle`): etykiety `[F2]` staja sie `[2]`,
odwolanie do fragmentu, ktorego model nie dostal, znika. Koncowy patch
`text_path` i parametr `text` akcji zakonczenia niosa ten rozliczony tekst, a
`citations` - dokladnie cytowane fragmenty. Podczas strumienia panel pokazuje
surowe etykiety. Addon nie moze tego kanalu ani wypelnic, ani odczytac poza
akcja zakonczenia; `llm_generate_stream_next` cytatow nie zwraca. Wezly flow
przed odpowiedzia (retrieval, rerank, agent badacz) dzialaja, zanim powstanie
pierwszy fragment; kazdy z nich po zakonczeniu zeruje licznik 60 s wiazania
(Core obserwuje zdarzenia `NodeFinished` przebiegu, bez nowego ABI). Przebieg,
ktory przez 60 s nie zakonczy kroku ani nie wyda fragmentu, konczy sie jako
`stall`.

**Koniec wiazania.** Naturalny koniec strumienia, blad backendu, limit tekstu,
zastoj i limit czasu wysylaja koncowy patch (`flag_path = false`, tekst
zachowany). Jesli wiazanie ma `on_complete` i koncowy patch trafil do panelu,
Core uruchamia te akcje (patrz nizej). Bez koncowego patcha konczy je: zatrzymanie, wylaczenie albo
odinstalowanie addonu, nowsze wywolanie tej samej akcji na
torze `latest` albo `stream` z tego samego polaczenia (przyjete do toru; nowsze
wywolanie akcji `serial` wiazania nie konczy), nowe wiazanie
piszace do ktorejs z tych samych sciezek panelu, `ui_stream_cancel_v1`,
zamkniecie / ponowne otwarcie / reset panelu (takze po przepelnieniu kolejki UI)
i rozlaczenie. Kazde zakonczenie porzuca strumien, co zatrzymuje generacje w
backendzie. Wywolanie, ktore anuluje albo wypiera strumien, samo ustawia
docelowy stan panelu. Logi niosa tylko identyfikatory i dlugosci, nigdy tekst.

**Akcja zakonczenia (`on_complete`).** Po zakonczeniu "samym z siebie" albo po
zastapieniu przez nowe wiazanie tej samej sciezki Core wstawia akcje do toru
panelu (addon, uzytkownik, panel) jako `serial`, za tym, co strona wyslala
wczesniej, bez `ActionAck` (zadne zadanie przegladarki na nia nie czeka) i bez
wypierania czegokolwiek. Parametry:
- `text` - tekst po filtrze przypisow i limicie (to, co pokazuje panel; przy
  `replaced` - czesciowy tekst do chwili zastapienia);
- `citations` - tylko gdy odpowiedzial flow wyszukiwania (konczy przebieg z
  `rag_citations`, np. `core:rag-agentic`) i strumien doszedl do konca (`stop`,
  `length`): lista cytowanych fragmentow, kazdy z numerem `n`, pod ktorym tekst
  go przywoluje (pusta lista, gdy tekst nie cytuje niczego). Brak klucza = flow
  nie byl wyszukiwaniem albo strumien sie nie skonczyl (`error`, `cap`,
  `stall`, `deadline`, `replaced`);
- `finish_reason` - `stop` (koniec od backendu), `length` (backend zglosil limit
  tokenow), `error` (blad backendu albo zerwany strumien), `cap` (limit 64 KiB),
  `stall` (60 s bez fragmentu; przed pierwszym fragmentem takze bez
  zakonczonego kroku flow), `deadline` (180 s), `replaced` (nowe wiazanie
  przejelo sciezke; starsze wiazanie nie wysyla juz zadnego patcha);
- `__panel_epoch` - epoka panelu zweryfikowana przez hosta;
- `__host_completion` - zawsze `true` (patrz "Akcje wylacznie hosta i
  zastrzezone parametry").

Stempel ma rodzaj `StreamCompletion`: komunikaty akcji ida tylko do polaczenia
wiazania, z epoka panelu, bez `correlation_id`, z `basis_seq` = wieksza z
liczb: intencja akcji wiazacej i ostatnia zakonczona intencja polaczenia w
chwili startu akcji. Dzieki temu bramka swiezosci przegladarki przyjmuje jej
zapisy na sciezkach, ktore strumien pisal z baza intencji wiazacej, oraz na
sciezkach akcji juz wykonanych w torze (handler czyta ich wynik); akcja wyslana
po starcie zakonczenia pozostaje nowsza i jej zapisy wygrywaja.

Zakonczenie nie jest uruchamiane, gdy wiazanie skonczylo sie przez anulowanie,
wyparcie, zamkniecie / ponowne otwarcie / reset panelu, rozlaczenie albo
zatrzymanie addonu, gdy koncowy patch nie zostal przyjety (poza `replaced`), ani
gdy przed startem akcji panel zniknal albo zmienil epoke - wtedy wiazanie konczy
sie po cichu. Akcja zakonczenia nie moze sama wiazac strumienia (wiaze tylko
akcja przegladarki). Logi niosa dlugosc tekstu, nie tekst.

SDK: Rust `LlmStream::bind_to_panel(text_path, flag_path, citation_sources,
on_complete: Option<&str>)` i `ui_stream_cancel(text_path)`; .NET
`LlmStream.BindToPanel(textPath, flagPath, citationSources = null,
onComplete = null)` i `Ui.CancelStream(textPath)` (zwraca `false` przy
`StreamNotFound`).

## 8a. STT API

Transkrypcja audio przez skonfigurowana sciezke STT (ta sama co node `stt`
flow engine: `FlowDispatcher` → `SttDispatcher` → `executor.execute_stt`).

**Wymagane uprawnienie:** `stt`

### `stt_transcribe_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

Transkrybuje pojedyncze audio inline.

| Pole wejscia (CBOR `SttTranscribeInput`) | Typ | Opis |
|------------------------------------------|-----|------|
| `audio` | `bytes` | Bajty audio (WAV/Opus/MP3...), max 25 MiB (`PayloadKind::AudioInline`) |
| `mime` | `tstr` | Typ MIME (np. `audio/wav`) - okresla rozszerzenie pliku dla backendu |
| `sample_rate` | `u32?` | Informacyjnie |
| `model` | `tstr?` | Pusty/brak = domyslny lokalny silnik (whisper) |
| `language` | `tstr?` | ISO-639-1 (np. `pl`), pomija auto-detekcje |
| `prompt` | `tstr?` | Kontekst dla modelu |

**Wyjscie** (CBOR `SttTranscribeOutput`): `{text, detected_language?, duration_ms?}`.

**Zwraca:** `AbiError` (0 = OK). `PayloadTooLarge` gdy audio > 25 MiB (SDK
sprawdza limit PRZED alokacja/serializacja). `Permission` bez uprawnienia `stt`.

**SDK (Rust):** `stt_transcribe(audio, mime, &SttTranscribeOptions { sample_rate,
model, language, prompt })`.

---

## 9. Network API (proxy TCP/UDP)

Proxy sieciowe - addon nie laczy sie bezposrednio z siecia. Core proxy waliduje reguly,
zatwierdzenia, sprawdza DNS/IP (SSRF) i loguje kazda operacje.

**Wymagane uprawnienie:** `network`

**Wymagana deklaracja:** sekcja `[[network_rules]]` w manifescie

**Wymagane zatwierdzenie:** admin musi zatwierdzic kazda regule przed uzyciem

### `net_connect(rule_id_ptr, rule_id_len) -> i32`

Nawiazuje polaczenie TCP/UDP wedlug reguly z manifestu.

| Parametr | Typ | Opis |
|----------|-----|------|
| `rule_id_ptr/len` | `i32` | Identyfikator reguly sieciowej (UTF-8, np. "my_database") |

**Zwraca:** `conn_id` (>0) przy sukcesie, kod bledu (<0) przy niepowodzeniu.

**Przebieg:**
1. Odczytaj rule_id z pamieci guest
2. Sprawdz uprawnienie `network`
3. Znajdz regule w manifescie addonu
4. Sprawdz zatwierdzenie reguly w DB (`approved=1`)
5. Sprawdz limit polaczen (max 10 per instancja)
6. DNS resolve + walidacja IP (SSRF - blokowanie adresow prywatnych)
7. Nawiaz polaczenie TCP/UDP z timeoutami
8. Zapisz w ConnectionManager, zwroc conn_id

### `net_send(conn_id, data_ptr, data_len) -> i32`

Wysyla dane przez aktywne polaczenie.

| Parametr | Typ | Opis |
|----------|-----|------|
| `conn_id` | `i32` | Identyfikator polaczenia (z net_connect) |
| `data_ptr/len` | `i32` | Dane do wyslania (bajty) |

**Zwraca:** liczbe wyslanych bajtow (>0) lub kod bledu (<0).

### `net_recv(conn_id, out_ptr, out_capacity) -> i64`

Odbiera dane z aktywnego polaczenia.

| Parametr | Typ | Opis |
|----------|-----|------|
| `conn_id` | `i32` | Identyfikator polaczenia |
| `out_ptr/capacity` | `i32` | Bufor na odebrane dane |

**Zwraca:** packed `i64` = `(status << 32) | bytes_read`

Timeout odczytu (60s) nie jest bledem krytycznym - zwraca 0 bajtow.

### `net_close(conn_id) -> i32`

Zamyka aktywne polaczenie. Usuniecie z ConnectionManager powoduje drop socketu.

**Zwraca:** `ABI_OK` (0) przy sukcesie.

### Kody bledow sieciowych

| Kod | Stala | Opis |
|-----|-------|------|
| -8 | `ABI_ERR_NETWORK_RULE_NOT_FOUND` | Regula sieciowa nie znaleziona w manifescie addonu |
| -9 | `ABI_ERR_NETWORK_RULE_NOT_APPROVED` | Regula sieciowa nie zostala zatwierdzona przez admina |
| -10 | `ABI_ERR_MAX_CONNECTIONS` | Przekroczono limit polaczen per addon (max 10) |
| -11 | `ABI_ERR_CONNECTION_NOT_FOUND` | Polaczenie o podanym ID nie istnieje |
| -12 | `ABI_ERR_CONNECTION_FAILED` | Nie udalo sie nawiazac polaczenia (DNS, timeout, odmowa) |

### Stale konfiguracyjne

| Stala | Wartosc | Opis |
|-------|---------|------|
| `MAX_CONNECTIONS_PER_ADDON` | 10 | Maksymalna liczba jednoczesnych polaczen per instancja |
| `CONNECT_TIMEOUT` | 30s | Timeout nawiazywania polaczenia TCP |
| `RECV_TIMEOUT` | 60s | Timeout odczytu danych z socketu |
| `SEND_TIMEOUT` | 30s | Timeout wysylania danych |

### Ochrona SSRF

Walidacja IP przy kazdym polaczeniu - blokowane adresy:
- Loopback: `127.0.0.0/8`, `::1`
- Prywatne RFC 1918: `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`
- Link-local: `169.254.0.0/16`, `fe80::/10`
- Metadata chmurowe: `169.254.169.254`
- Unique local IPv6: `fd00::/8`
- IPv4-mapped IPv6: `::ffff:x.x.x.x` - sprawdzany wewnetrzny adres IPv4

---

## Manifest - kompletny format

Manifest addonu (`manifest.toml`) definiuje metadane, uprawnienia, narzedzia, reguly sieciowe i konfiguracje.

### `[addon]` - metadane addonu

```toml
[addon]
id = "moj-addon"                    # Unikalny identyfikator (a-z, 0-9, '.', '-', '_', max 128 zn.)
name = "Moj Addon"                  # Nazwa wyswietlana
version = "1.0.0"                   # Wersja semver
description = "Opis addonu"         # Krotki opis
author = "Autor"                    # Autor/firma
license = "MIT"                     # Licencja
min_core_version = "0.1.0"         # Minimalna wersja Core
wasm_file = "addon.wasm"           # Sciezka do pliku WASM (domyslnie "addon.wasm")
```

### `[platforms]` - obsługiwane platformy

```toml
[platforms]
targets = ["linux_x86_64", "linux_aarch64", "macos_x86_64", "macos_aarch64", "windows_x86_64", "android", "ios"]
```

### `[permissions]` - uprawnienia systemowe

```toml
[permissions]
# Wymagane - bez nich addon nie zadziala
[[permissions.required]]
type = "storage"        # Typ uprawnienia
access = "rw"           # Poziom dostepu
reason = "Przechowywanie stanu"  # Uzasadnienie dla admina

# Opcjonalne - admin moze przyznac lub odmowic
[[permissions.optional]]
type = "http"
resource = "*"          # Wzorzec zasobu (opcjonalny)
access = "rw"
reason = "Wykonywanie requestow HTTP"
```

**Dostepne typy uprawnien:**
`llm`, `llm_model`, `embeddings`, `rag`, `storage`, `http`, `events`, `ui`,
`audio`, `audio_capture`, `audio_play`, `tts`, `stt`, `camera`, `notifications`,
`background`, `secrets`, `user_info`, `timer`, `addon_communicate`, `log`, `network`

### `[[addon_permissions]]` - granularne uprawnienia deklarowane przez addon

```toml
[[addon_permissions]]
id = "manage_users"
name = "Zarzadzanie uzytkownikami"
description = "Pozwala addonowi zarzadzac uzytkownikami"
category = "admin"
```

### `[config_schema]` - schemat konfiguracji (JSON Schema)

```toml
[config_schema]
type = "object"
properties.api_key = { type = "string", title = "Klucz API", description = "Klucz do zewnetrznego serwisu" }
properties.language = { type = "string", title = "Jezyk", enum = ["pl", "en"], default = "pl" }
properties.max_results = { type = "integer", title = "Maks. wynikow", default = 10, minimum = 1, maximum = 100 }
```

### `[tools]` - narzedzia LLM (tool calling)

```toml
[tools]
[[tools.list]]
name = "search"
description = "Wyszukuje dane w zewnetrznym serwisie"
parameters = '{"type":"object","properties":{"query":{"type":"string","description":"Fraza wyszukiwania"}},"required":["query"]}'
```

### `[[network_rules]]` - reguly sieciowe TCP/UDP

```toml
[[network_rules]]
id = "my_database"          # Unikalny identyfikator reguly (uzywany w net_connect)
protocol = "tcp"            # Protokol: "tcp" lub "udp"
host = "db-server.local"   # Host docelowy (DNS lub IP)
port = 5432                 # Port docelowy
description = "Baza PostgreSQL"  # Opis dla admina
required = true             # true = addon nie zadziala bez tej reguly

[[network_rules]]
id = "metrics_collector"
protocol = "udp"
host = "statsd.local"
port = 8125
description = "Metryki StatsD"
required = false            # false = addon dziala bez tej reguly
```

**Wazne:** Kazda regula wymaga zatwierdzenia admina (`approved=1`) przed uzyciem.
Niezatwierdzone reguly zwracaja `ABI_ERR_NETWORK_RULE_NOT_APPROVED` (-9) przy probie polaczenia.

### `[resources]` - limity zasobow

```toml
[resources]
max_instances = 5           # Maks. jednoczesnych instancji
cpu_millicores = 100        # Limit CPU (0 = bez limitu)
ram_mb = 64                 # Limit RAM w MB
storage_mb = 10             # Limit storage w MB
rate_limit_rps = 10         # Limit requestow per sekunde
```

### `[lifecycle]` - timeouty cyklu zycia

```toml
[lifecycle]
install_timeout_ms = 10000  # Timeout on_install()
start_timeout_ms = 5000     # Timeout on_start()
stop_timeout_ms = 3000      # Timeout on_stop()
```

### `[ui]` - deklaracja paneli UI

```toml
[ui]
has_settings_panel = true       # Addon ma panel ustawien
has_dashboard_widget = false    # Addon ma widget na dashboardzie
```

### `[application]` - uklad aplikacji

```toml
[application]
layout = "workspace"   # "default" (domyslnie) albo "workspace"
```

`workspace` oddaje addonowi caly obszar glowny dashboardu. Inna wartosc
odrzuca manifest przy instalacji. Uklad trafia do listy aplikacji jako
`AppEntryWire.layout` (`"default"` / `"workspace"`; starszy wezel go nie wysyla,
co przegladarka czyta jako `"default"`).

### `[local_capabilities]` - akcje lokalne przegladarki

```toml
[local_capabilities]
declarations = ["confirm", "copy"]   # nazwy wire LocalAction (snake_case)
```

Lista akcji `LocalAction`, ktorych addon uzywa w handlerach (`local(...)`).
Nieznana nazwa lub duplikat odrzuca manifest; inne klucze w tabeli tez.
Bez sekcji addon dostaje wszystkie akcje niewymagajace zgody (m.in. `confirm`);
z sekcja - tylko wymienione.

Akcja wymagajaca zgody administratora (dzis tylko `copy` - zapis do schowka)
dostaje wpis w katalogu uprawnien addonu `ui.local.copy`. Zgoda to wiersz
domyslny addonu w macierzy uprawnien (`addon_permission_defaults`, zakladka
"Domyslne" w module Uprawnienia addonu): `allow` = akcja dostepna dla
wszystkich uzytkownikow addonu. Bez zgody komunikat UI z ta akcja jest
odrzucany w calosci (`local_action_not_approved:copy`).
Core wystawia wynik jako
`addon::permissions::approved_local_capabilities(addon_id) -> HashSet<LocalActionKind>`
(brak checkera albo addon jeszcze nie wczytany = akcje niewymagajace zgody;
`copy` pozostaje zamkniete).

### `i18n/<locale>.json` - tabele tlumaczen paneli

Pakiet moze zawierac katalog `i18n/` z plikami `<locale>.json` (np. `pl.json`,
`pt-br.json`): plaski obiekt `{ "klucz": "tekst" }`. Zasady (te same w
build.rs i w runtime, `addon/i18n_tables.rs`):

- klucz jak w `bind::is_valid_i18n_key`, max 128 B; tekst max 16 384 B;
- max 4096 wpisow i 256 KiB na plik; duplikat klucza lub wartosc nie-tekstowa
  odrzuca plik;
- tag locale: male litery/cyfry, subtagi 1-8 znakow laczone `-`, max 35 B.

Addon wbudowany (`tentaflow-core/addons/`) z katalogiem `i18n/` musi miec
wszystkie piec jezykow dashboardu (`de`, `en`, `es`, `fr`, `pl`) z identycznym
zbiorem kluczy - inaczej build sie nie powiedzie. Addon zewnetrzny moze miec
dowolny podzbior; brakujace klucze i jezyki biora tekst z `en.json`.

Instalacja kazdego pakietu (takze zewnetrznego) sprawdza katalog `i18n/` ta
sama funkcja co build (`i18n_tables::read_tables`): plik o zlej nazwie,
ksztalcie lub rozmiarze przerywa instalacje.

Core laduje tabele przez `addon::i18n::addon_i18n(addon_id, locale) -> Option<I18nTable>`:
kolejno dokladny tag, sam jezyk (`pt-br` -> `pt`), `en`; tabela wynikowa jest
uzupelniana kluczami z `en`, ale tylko dopoki laczna tabela ma najwyzej 4096
wpisow i 256 KiB kluczy z tekstami (dekoder `TextTable` odrzuca wiecej
wpisow; teksty wybranego jezyka maja pierwszenstwo). Nieprawidlowy plik jest
pomijany z ostrzezeniem. Zaladowane tabele sa trzymane w pamieci per
(instancja, zatwierdzony `bundle_hash`, locale) i ladowane poza blokada sesji.
Locale panelu pochodzi z `PanelOpen`: tag w ksztalcie BCP 47 do 16 B, inaczej
brak (tabela `en`).

`PanelShell` (albo `Batch` z shellem) jest mierzony po wstawieniu tabeli:
powyzej 1 MiB minus 16 KiB na koperty (`UI_MESSAGE_MAX_BYTES`) Core odrzuca go
z powodem `panel_shell_too_large` (`ABI_ERR_OPERATION`, audyt), zanim panel go
zarejestruje.

Tabele wchodza do `bundle_hash` addonu wbudowanego. Zmiana dowolnego tekstu
zmienia hash, wiec po aktualizacji binarki addon czeka na ponowne
zatwierdzenie jak przy zmianie WASM lub migracji.

---

## Przyklad - kompletny manifest

```toml
[addon]
id = "db-monitor"
name = "Monitor bazy danych"
version = "1.0.0"
description = "Monitoruje wydajnosc bazy PostgreSQL i wyswietla metryki"
author = "TentaFlow"
license = "MIT"
min_core_version = "0.1.0"

[platforms]
targets = ["linux_x86_64", "macos_aarch64"]

[permissions]
[[permissions.required]]
type = "storage"
access = "rw"
reason = "Przechowywanie historii metryk"

[[permissions.required]]
type = "log"
access = "ro"
reason = "Logowanie diagnostyczne"

[[permissions.required]]
type = "network"
access = "rw"
reason = "Polaczenie z baza danych"

[[permissions.optional]]
type = "ui"
access = "rw"
reason = "Panel metryk na dashboardzie"

[[permissions.optional]]
type = "notifications"
access = "rw"
reason = "Alerty o problemach wydajnosci"

[[network_rules]]
id = "postgres_main"
protocol = "tcp"
host = "db-server.local"
port = 5432
description = "Glowna baza PostgreSQL"
required = true

[config_schema]
type = "object"
properties.interval_sec = { type = "integer", title = "Interwat sprawdzania (s)", default = 30 }
properties.alert_threshold_ms = { type = "integer", title = "Prog alertu (ms)", default = 1000 }

[tools]
[[tools.list]]
name = "db_status"
description = "Zwraca aktualny status bazy danych (polaczenia, latency, cache hit ratio)"
parameters = '{}'

[lifecycle]
install_timeout_ms = 10000
start_timeout_ms = 5000
stop_timeout_ms = 3000

[ui]
has_settings_panel = true
has_dashboard_widget = true
```

---

## 10. Nowe API w F1a (planowane do implementacji)

Sekcja informacyjna - pelna dokumentacja per API zostanie dodana wraz z
implementacja w odpowiednich tygodniach planu F1a. Zarys w
`notes/tentavision-plan.md` §6 (ABI kontrakty).

| API | Funkcje | Tydzien |
|-----|---------|---------|
| **SQL** | `sql_exec_v1`, `sql_query_v1`, `sql_query_one_v1`, `sql_transaction_v1` | M0.W2 stub, M1.W5 pelne |
| **Aliases (readonly)** | `alias_get_v1`, `alias_list_owned_v1` | M1.W5 |
| **Camera** | `camera_add_v1`, `camera_list_v1`, `camera_get_v1`, `camera_snapshot_v1`, `camera_discover_v1`, `camera_test_connection_v1`, `camera_health_v1`, `camera_credentials_rotate_v1`, `camera_remove_v1`, `camera_update_v1` | M0.W2 stub, M2 pelne |
| **Streaming** | `stream_subscribe_v1`, `stream_next_v1`, `stream_close_v1` | M0.W2 stub, M2 pelne |
| **Recording** | `recording_save_segment_v1`, `recording_save_snapshot_v1`, `recording_get_url_v1`, `recording_stats_v1`, `frame_url_v1` | M0.W2 stub, M2 pelne (basic) |
| **service_call (extended)** | `service_call_v1(alias, method, payload)` - istniejace `service_call` rozszerzone o parametr `method` | M0.W2 stub, M2 pelne |
| **Vector** | `vector_upsert_v1`, `vector_search_v1`, `vector_delete_v1` | F1c P3 (see section 16) |
| **Claims/Gates** | `claim_add_v1`, `claim_check_v1`, `claim_revoke_v1`, `gate_check_v1`, `gate_enforce_v1` | F2 |
| **Flow** | `flow_invoke_v1`, `flow_status_v1`, `flow_list_v1`, `flow_get_v1` | F2 |
| **Audit** | `audit_log_with_risk_v1`, `audit_query_v1`, `audit_export_v1`, `audit_verify_v1` | M0.W3 risk_class, F2 export |

**Konwencja nazewnictwa:** wszystkie nowe host functions koncza sie na `_v1`
(versioning ABI). Kolejne wersje (`_v2`, ...) bedzie wprowadzane bez usuwania
starszych, dopoki istnieje addon korzystajacy ze starej wersji.

**Kody bledow:** nowy enum `AbiError` z 24 kodami z `tentavision-plan.md` §6.2.Y
zostanie dodany w M0.W2 (`src/addon/errors.rs`). Najwazniejsze nowe kody:
`ABI_ERR_PAYLOAD_TOO_LARGE`, `ABI_ERR_OUTPUT_BUFFER_TOO_SMALL` (retry semantics
z `*out_len_ptr` = required size), `ABI_ERR_GATE_NOT_SATISFIED`,
`ABI_ERR_RATE_LIMITED`.

**Status M0.W1 (manifest parser):** zaimplementowany. Dokumentacja sekcji
manifestu: `docs/ADDON_MANIFEST.md`. Testy: `tests/addon_manifest_parsing.rs`.

---

## 11. SQL API (F1a M1.W4 - zaimplementowane)

Per-addon SQLite. Kazdy addon dostaje wlasny plik bazy `~/.tentaflow/addons/<addon_id>/data.db`
z WAL mode, `foreign_keys=ON`, `synchronous=NORMAL`, `busy_timeout=5s`. Izolacja
przez FS sandbox (`addon/fs_sandbox.rs`) + walidacje `addon_id` regex
`^[a-z0-9][a-z0-9-]{0,63}$`. DDL (CREATE/ALTER/DROP/VACUUM/PRAGMA itp.) jest
zablokowane w runtime - schemat zmienia sie wylacznie przez migracje z bundle
addona.

### Wymagania manifestu

Addon musi zadeklarowac:

```toml
[storage]
sql = true
sql_backends = ["sqlite"]
sql_dialect = "sqlite"        # opcjonalnie, default "ansi"
migrations_dir = "migrations" # opcjonalnie, default "migrations"
encryption = "none"           # F1a: "at-rest" akceptowane ale nie wymuszone (F8: SQLCipher)

[[permission]]
id = "sql.read"
display_name = "Odczyt SQL"
risk = "medium"

[[permission]]
id = "sql.write"
display_name = "Zapis SQL"
risk = "medium"
```

Bez `[storage] sql = true` wszystkie host functions SQL zwracaja
`AbiError::Permission` (1). Bez uprawnien `sql.read`/`sql.write` analogicznie.

### Migracje

Pliki `*.sql` w `<bundle>/<migrations_dir>/` z nazewnictwem `NNN_lowercase_name.sql`
(>=3 cyfry numerujace + podkreslnik + nazwa). Aplikowane leksykograficznie przy
`install_addon`. Kazda migracja runuje w transakcji per-addon SQLite
(`execute_batch` w `BEGIN; ...; COMMIT;`); fail dowolnego statementu w pliku =
rollback calej migracji.

Idempotencja: tabela core DB `addon_migrations_applied` przechowuje
`(addon_id, migration_name, migration_hash)`. Re-install z tym samym hash =
skip. Hash mismatch (recznie zmodyfikowany plik po apply) = install fail
+ audit anomaly. Status `failed` umozliwia retry przy kolejnym install.

Przyklad `migrations/001_init.sql`:

```sql
CREATE TABLE alarms (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    camera_id TEXT NOT NULL,
    ts INTEGER NOT NULL,
    severity TEXT NOT NULL CHECK(severity IN ('info','warning','critical')),
    note TEXT
);
CREATE INDEX idx_alarms_camera_ts ON alarms(camera_id, ts);
```

### DDL block w runtime

Zapytania zaczynajace sie (po whitespace) od `CREATE`, `ALTER`, `DROP`,
`TRUNCATE`, `REINDEX`, `VACUUM`, `ATTACH`, `DETACH`, `PRAGMA` sa odrzucane z
`AbiError::Permission`. Cel: addony nie moga uciec sandboxowi schematu
(np. dodajac kolumne pomijajaca aplikacja constraintu). Schemat zmienia sie
wylacznie przez migrations, ktore sa wersjonowane przez hash.

### SQL injection protection

Wszystkie parametry sa bindowane przez `rusqlite::params_from_iter` - nigdy
string concat. Wartosc `"'; DROP TABLE x;--"` jako parametr zostanie zapisana
literalnie do TEXT kolumny, bez interpretacji jako SQL.

### Limity i timeouts

| Wlasciwosc | Wartosc |
|------------|---------|
| Payload combined (query + params) | 4 MB (`PayloadKind::SqlCombined`) |
| Query timeout | 30 s (watchdog na `InterruptHandle::interrupt()`) |
| Connection pool per addon | 5 polaczen (`r2d2`) |
| Pool get timeout | 10 s |
| SQLite `busy_timeout` | 5000 ms |

### Encryption at-rest

Deklaracja `encryption = "at-rest"` w manifescie jest akceptowana w F1a, ale
NIE wymusza szyfrowania (SQLCipher integration planowane w F8). Runtime
loguje warning przy install. Addon dziala normalnie - plik `data.db` jest
plain SQLite.

### Format danych (CBOR)

Parametry i odpowiedzi wszystkich czterech funkcji to CBOR wedlug
`tentaflow-sdk-spec/src/protocol/sql.rs` (`SqlValue`, `SqlExecOutput`,
`SqlQueryOutput`, `SqlQueryOneOutput`, `SqlTransactionInput`,
`SqlTransactionOutput`); mapy maja klucze calkowite, jak pozostale typy spec.
Tekst zapytania idzie obok jako surowy UTF-8. Nie ma trybu JSON. Ten sam
format koduja SDK Rust (`tentaflow_addon_sdk::sql_*`) i C# (`TentaFlow.Sdk.Sql`);
wektory golden: `sql_*` w `tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt`.

| CBOR | SQLite |
|------|--------|
| `null` | `NULL` |
| `true`/`false` | `INTEGER 1/0` (tylko parametr; host nigdy nie zwraca bool) |
| liczba calkowita (zakres i64) | `INTEGER` |
| float (f16/f32/f64) | `REAL` |
| tekst | `TEXT` |
| ciag bajtow | `BLOB` |

Liczba calkowita spoza i64 jest odrzucana (`5` Operation), nie zaokraglana do
float. REAL nieskonczony lub NaN jako parametr zapisu jest odrzucany, bo
przechwycony zapis replikowany niesie parametry w JSON.

### sql_exec_v1

DML (`INSERT`, `UPDATE`, `DELETE`). Uprawnienie: `sql.write`.

ABI:

```
sql_exec_v1(
    query_ptr: i32, query_len: i32,
    params_ptr: i32, params_len: i32,
    out_ptr: i32, out_cap: i32, out_len_ptr: i32,
) -> i32
```

Input `params` - tablica CBOR wartosci (`params_len = 0` = brak parametrow).

Output: `{0: rows_affected (u64), 1: last_insert_id (i64)}`.

Kody bledow: `0` OK, `1` Permission (brak `sql.write` / brak `[storage] sql=true` / DDL),
`4` Timeout (>30s), `5` Operation (niepoprawny CBOR parametrow), `8` SqlSyntax,
`9` SqlConstraint (UNIQUE/FK/CHECK/NOT NULL), `21` PayloadTooLarge.

### sql_query_v1

`SELECT`, `WITH`, `EXPLAIN`. Uprawnienie: `sql.read`. Pisaca komenda
zwraca `AbiError::Permission` z komunikatem audit "use sql_exec for writes".

ABI identyczne jak `sql_exec_v1`. Output:

```
{0: ["id", "ts", "severity"],
 1: [[1, 1715515200, "warning"],
     [2, 1715515210, "info"]]}
```

Klucz `0` to nazwy kolumn, `1` to wiersze (komorki w kolejnosci kolumn).
BLOB jest ciagiem bajtow CBOR, bez base64.

### sql_query_one_v1

Jak `sql_query_v1`, ale zwraca pierwszy wiersz: `{0: [<v1>, <v2>, ...]}`, a gdy
zapytanie nie zwrocilo wiersza - pusta mapa `{}` (dekoder przyjmuje tez `{0: null}`).

### sql_transaction_v1

Atomic batch DML. Uprawnienie: `sql.write`.

ABI:

```
sql_transaction_v1(
    input_ptr: i32, input_len: i32,
    out_ptr: i32, out_cap: i32, out_len_ptr: i32,
) -> i32
```

Input `{0: [statement, ...]}`, statement = `{0: query (tekst), 1: [params]}`:

```
{0: [{0: "INSERT INTO alarms (camera_id, ts, severity) VALUES (?, ?, ?)",
      1: ["cam-1", 1715515200, "warning"]},
     {0: "UPDATE cameras SET last_alarm_ts = ? WHERE id = ?",
      1: [1715515210, "cam-1"]}]}
```

Wszystkie statementy w jednej transakcji. Fail dowolnego = rollback wszystkich.
Output: `{0: rows_affected_total (u64)}`. DDL w ktoremkolwiek statemencie
przed startem transakcji = `AbiError::Permission`.

### Replikacja zapisow i tabele lokalne wezla (`[[local_table]]`)

Kazdy udany statement `sql_exec_v1` / `sql_transaction_v1` jest przechwytywany
i replikowany przez Sync Ledger do wezlow z dostepem do addonu; replika wykonuje
ten sam tekst SQL z tymi samymi parametrami. Wyjatkiem sa tabele lokalne wezla -
dane pochodne (indeksy, FTS, zegary rozsylki, znaczniki indeksowania), ktore
kazdy wezel buduje sam:

```toml
[[local_table]]
name = "note_fts"

[[local_table]]
name = "note_feed_clock"
```

- Jedyny klucz wpisu to `name`: zwykly identyfikator SQL (`[A-Za-z_][A-Za-z0-9_]*`,
  do 64 znakow), bez prefiksow `sqlite_` i `__tentaflow_`, bez powtorzen
  (porownanie bez wielkosci liter). Inny klucz lub brak `[storage] sql = true`
  odrzuca manifest.
- Deklaracja jest zapisywana w bazie addonu przed migracjami (instalacja i
  aktualizacja), wiec obowiazuje od chwili utworzenia tabeli, takze dla zapisow
  replikowanych, ktore dotra przed startem addonu.
- Klasyfikacja nie parsuje tekstu: statement jest kompilowany z autoryzatorem
  SQLite, ktory zglasza kazda czytana i pisana tabele (podzapytania, CTE,
  widoki, `INSERT ... SELECT`, kod wyzwalanych triggerow). Tabele cienie FTS5
  sa pomijane. Zapis do tabel wewnetrznych `__tentaflow_*` (takze z triggera)
  i wlasny zapis do `sqlite_*` jest odrzucany z `AbiError::Permission`
  niezaleznie od zapisu nazwy (`UPDATE OR IGNORE`, `main.`, cudzyslow).
- Statement dotykajacy wylacznie tabel lokalnych jest wykonywany i nigdy nie
  przechwytywany (takze w `sql_transaction_v1`, gdzie kazdy statement jest
  klasyfikowany osobno; przechwytywane sa tylko replikowane).
- Statement laczacy tabele lokalne i replikowane (np. `UPDATE notes SET x =
  (SELECT ... FROM note_feed_clock)`, `INSERT INTO note_fts SELECT ... FROM
  notes`) jest odrzucany przed wykonaniem z `AbiError::Permission` (1), rodzaj
  `mixed_local_replicated`: na innym wezle czytalby lub pisal jego wlasne dane
  lokalne. Trzeba go rozbic na osobne statementy. Tak samo odrzucany jest zapis
  do tabeli lokalnej, ktorego trigger pisze tabele replikowana.
- Triggery replikowanego statementu moga pisac tabele lokalne - kod triggera
  wykonuje sie na kazdym wezle, wiec utrzymuje dane pochodne wszedzie.
- Zapis replikowany, ktory na tym wezle trafia w tabele lokalna, jest odrzucany
  (`local_table_refused`), logowany i nie jest ponawiany; nie trafia do tabeli
  konfliktow, bo nie ma czego akceptowac.

Zapis replikowany odwolujacy sie do tabeli lub kolumny, ktorej schemat repliki
jeszcze nie ma (starsza migracja, addon niezainstalowany), czeka w skrzynce
(`schema_pending`) zamiast stac sie konfliktem; jest ponawiany po kazdej zmianie
migracji tego addonu i po restarcie wezla. Kolejka jest ograniczona do 10 000
zapisow na addon - nadmiarowe staja sie zwyklym konfliktem.

### Przyklad uzycia (Rust SDK)

```rust
use tentaflow_addon_sdk::prelude::*;

fn save_alarm(camera_id: &str, ts: i64, severity: &str) -> Result<i64, i32> {
    let res = sql_exec(
        "INSERT INTO alarms (camera_id, ts, severity) VALUES (?, ?, ?)",
        &[
            SqlValue::String(camera_id.to_string()),
            SqlValue::I64(ts),
            SqlValue::String(severity.to_string()),
        ],
    )?;
    Ok(res.last_insert_id)
}

fn recent_alarms(camera_id: &str, since: i64) -> Result<Vec<(i64, i64)>, i32> {
    let rows = sql_query(
        "SELECT id, ts FROM alarms WHERE camera_id = ? AND ts > ? ORDER BY ts DESC LIMIT 100",
        &[
            SqlValue::String(camera_id.to_string()),
            SqlValue::I64(since),
        ],
    )?;
    Ok(rows
        .into_iter()
        .filter_map(|row| match (row.get(0), row.get(1)) {
            (Some(SqlValue::I64(id)), Some(SqlValue::I64(ts))) => Some((*id, *ts)),
            _ => None,
        })
        .collect())
}

fn batch_update(rows: &[(String, i64)]) -> Result<u64, i32> {
    let stmts: Vec<(&str, &[SqlValue])> = rows
        .iter()
        .map(|(id, ts)| {
            (
                "UPDATE cameras SET last_seen = ? WHERE id = ?",
                vec![SqlValue::I64(*ts), SqlValue::String(id.clone())].leak() as &[SqlValue],
            )
        })
        .collect();
    sql_transaction(&stmts)
}
```

### Audit

Kazde wywolanie SQL host function pisze do `audit_log` przez trwala skrzynke `audit_via_outbox`:

- `action` = `sql.exec` / `sql.query` / `sql.query_one` / `sql.transaction`
- `resource_type` = `sql`
- `resource_id` = pierwsze 16 znakow hex SHA256(query) (dla compliance bez ujawniania pelnej tresci);
  dla `sql_transaction_v1` - z tekstow zapytan polaczonych `\n`, nigdy z parametrow
- `risk_class` = `A` (operacyjne)
- `result` = `ok` / `denied` / `error`

---

## 12. Aliases (readonly)

Readonly query metadanych aliasow AI w globalnej tabeli `model_aliases`.
Addon **nie tworzy ani nie deaktywuje** aliasow przez ABI w runtime -
zarzadzanie cyklem zycia aliasow nalezy do core (lifecycle hooks):

- **install** → `install_manifest_aliases` czyta `[[alias]]` z manifestu i
  zapisuje aliasy w `model_aliases` z `owner = addon:<addon_id>` plus rekordy
  `model_alias_visibility` i `model_alias_consumers` na podstawie pol
  `visibility` / `allowed_consumers`.
- **uninstall** → `deactivate_aliases_owned_by_addon` ustawia `is_active=0`
  na wszystkich aliasach z `owner_id = <addon_id>`. Wiersze pozostaja
  (admin moze je trwale usunac z poziomu M16).
- **upgrade** (F1b/F2) → diff manifestu starego vs nowego: nowe aliasy
  dodawane, znikajace deaktywowane.

Permission wymagana przez ponizsze host functions: `alias.read`
(uprzednio nazywane `alias.manage`).

### `alias_get_v1(alias_id_ptr, alias_id_len, out_ptr, out_cap, out_len_ptr) -> i32`

Zwraca metadane aliasu (`protocol/alias.rs`). **Pola statystyczne**
(`last_used_target`, `last_used_at`, `calls_24h`, `fallback_calls_24h`) sa
zerowe lub nieobecne, gdy caller nie jest ownerem aliasu (alias reczny
pokazuje je kazdemu) - chroni przed wyciekiem wzorcow uzycia miedzy addonami.

| Parametr | Typ | Opis |
|----------|-----|------|
| `alias_id_ptr/len` | `i32` | Identyfikator aliasu (UTF-8) |
| `out_ptr/out_cap/out_len_ptr` | `i32` | Bufor wyjsciowy z retry semantyka (sekcja "out_cap retry pattern") |

**Wyjscie CBOR `AliasInfo`:**

```
{0: id, 1?: owner_kind (addon=0, manual=1), 2?: owner_addon_id,
 3: current_target, 4: fallback_targets, 5: strategy (first_available=0,
 round_robin=1), 6: is_active, 7?: last_used_target, 8?: last_used_at,
 9: calls_24h, 10: fallback_calls_24h}
```

**Errors:**
- `ABI_OK` (0) - sukces
- `ABI_ERR_PERMISSION` (1) - brak `alias.read`
- `ABI_ERR_NOT_FOUND` (2) - alias nie istnieje
- `ABI_ERR_OUTPUT_BUFFER_TOO_SMALL` (6) - `out_cap` za maly (`*out_len_ptr` ma wymagany rozmiar)

### `alias_list_owned_v1(out_ptr, out_cap, out_len_ptr) -> i32`

Listuje wszystkie aliasy, ktorych ownerem jest wywolujacy addon. Wyjscie CBOR
`AliasListOutput {0: [AliasInfo]}` (z pelnymi statystykami, bo zawsze owner).

**Errors:**
- `ABI_OK` (0)
- `ABI_ERR_PERMISSION` (1) - brak `alias.read`
- `ABI_ERR_OUTPUT_BUFFER_TOO_SMALL` (6)

### `alias_list_available_v1(out_ptr, out_cap, out_len_ptr) -> i32`

Deklaracje `[[uses_alias]]` wywolujacego addonu z rozwiazanym aliasem.
Wyjscie CBOR `AvailableAliasListOutput {0: [AvailableAlias]}`, gdzie
`AvailableAlias = {0: alias_id, 1?: target_model, 2: methods, 3?: strategy,
4: grant_status (pending=0, granted=1, auto_granted=2, denied=3),
5?: visibility (private=0, restricted=1, public=2), 6: active, 7: required}`.
Pola opcjonalne sa nieobecne, dopoki alias nie istnieje.

### SDK API (Rust)

```rust
use tentaflow_addon_sdk::prelude::*;

pub fn alias_get(id: &str) -> Result<AliasInfo, AbiError>;
pub fn alias_list_owned() -> Result<Vec<AliasInfo>, AbiError>;
```

### Przyklad - addon sprawdza w `on_tick` czy jego alias jest aktywny

Admin moze w panelu M16 deaktywowac alias mimo ze addon jest zainstalowany.
Addon powinien wykrywac taki stan i graceful-fallback:

```rust
fn on_tick(_ts: i64) -> i32 {
    match alias_get("teams-stt") {
        Ok(info) if info.is_active => {
            // alias dostepny - normalna sciezka
            run_stt_pipeline();
        }
        Ok(_) => {
            log_warn("alias 'teams-stt' jest nieaktywny - pomijam tick STT");
        }
        Err(AbiError::NotFound) => {
            // wariant defensywny: alias zostal usuniety przez admina (M16)
            log_error("alias 'teams-stt' nie istnieje juz w core");
        }
        Err(e) => return e.into(),
    }
    ABI_OK
}
```

## 13. Camera API (F1a M1.W6 - TentaVision)

Camera ingest layer dla addonow video (TentaVision). Wszystkie host functions
sa gated za cargo feature `camera`, ktore wciaga zalezosci GStreamer. Payload
input/output to CBOR z `protocol/camera.rs`; ponizsze schematy podaja klucz
liczbowy, a nazwe pola w komentarzu. Slowniki sa liczbami: `CameraVendor` (fake_file=0, rtsp=1,
onvif=2, local_camera=3, v4l2=4, webrtc=5, mjpeg=6), `RetentionClass` (A=0,
B=1, C=2, Unclassified=3), `CameraRunStatus` (offline=0, starting=1,
online=2, error=3, stopping=4), `PixelFormat` (rgb24=0, nv12=1). Strefy i
pipeline CV to `Value`.

**Scope F1a:** wylacznie vendor `fake_file` (mp4 loop via GStreamer
`filesrc`). RTSP, ONVIF discovery i rotacja credentialow przyjda w F1b/F1c -
host functions sa zaimplementowane juz teraz jako noop zeby stabilizowac
ABI dla SDK.

**Uprawnienia (manifest `[[permission]].id`):**

| Permission         | Risk | Funkcje                                                                     |
|--------------------|------|-----------------------------------------------------------------------------|
| `cameras.read`     | B    | `camera_list_v1`, `camera_get_v1`, `camera_health_v1`                       |
| `cameras.write`    | A    | `camera_add_v1`, `camera_update_v1`, `camera_remove_v1`, `camera_discover_v1`, `camera_test_connection_v1`, `camera_credentials_rotate_v1` |
| `cameras.snapshot` | A    | `camera_snapshot_v1`                                                        |

**Ownership guard:** wszystkie operacje (read i write) sa zakreslone do
kamer nalezacych do wywolujacego addona (`owner_addon_id = caller.addon_id`).
Cudzy `camera_id` zwraca `NotFound` - nie `Permission` - zeby nie wyciekac
przez side-channel istnienia kamer innych addonow.

### Sygnatury ABI

```text
camera_add_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
camera_list_v1(out_ptr, out_cap, out_len_ptr) -> i32
camera_get_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
camera_update_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
camera_remove_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
camera_snapshot_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
camera_health_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
camera_discover_v1(out_ptr, out_cap, out_len_ptr) -> i32
camera_test_connection_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
camera_credentials_rotate_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
```

### Schematy CBOR - `camera_add`

Input `CameraAddInput`:
```text
{
  0: "Front gate",                  # display_name
  1: 0,                             # vendor (CameraVendor: fake_file=0, rtsp=1, onvif=2, ...)
  2: "file:///abs/path/sample.mp4", # url
  3: 30,                            # target_fps? 1..=60, brak = 30
  4: 1280,                          # resolution_width?
  5: 720,                           # resolution_height?
  6: 2,                             # retention_class? (A=0, B=1, C=2, Unclassified=3), brak = C
  7: "default",                     # profile?, brak = "default"
  8: "...",                         # credentials_b64?
  9: "profile_1",                   # onvif_profile_token?
  10: 10                            # analysis_fps?, brak = 10
}
```

Output `CameraAddOutput`:
```text
{0: "cam_<uuid>", 1: 1}             # camera_id, status (CameraRunStatus: offline=0, starting=1, online=2, error=3, stopping=4)
```

Bledy: `CameraVendorUnsupported` (vendor poza whitelist), `Operation`
(target_fps poza zakresem, pusty display_name, zle CBOR), `Permission`,
`Conflict` (kolizja na partial unique index - zazwyczaj wewnetrzny rollback
rozwiazuje), `CameraUnreachable` (file_not_found / symlink na sciezce).

### Schematy CBOR - `camera_list` / `camera_get`

`camera_list` (bez wejscia) zwraca `CameraListOut {0: [CameraInfoOut...]}`,
gdzie `CameraInfoOut`:
```text
{
  0: "cam_xyz",          # camera_id
  1: "Front gate",       # display_name
  2: 0,                  # vendor
  3: "file:///abs/path", # url
  4: 30,                 # target_fps
  5: 1280,               # resolution_width?
  6: 720,                # resolution_height?
  7: 2,                  # status (CameraRunStatus)
  8: "",                 # status_message?
  9: 29.8,               # fps_actual?
  10: 1715789000,        # last_frame_at?
  11: 2,                 # retention_class
  12: "default",         # profile
  13: "...",             # analysis_flow_id?
  14: "...",             # owner_addon_id?
  15: 0,                 # access_level? (owner=0, granted=1)
  16: "..."              # cv_pipeline_id?
}
```

`camera_get` przyjmuje `CameraIdInput {0: "cam_xyz"}` i zwraca pojedynczy
`CameraInfoOut`.

Runtime metryki (`status`, `fps_actual`, `last_frame_at`, `status_message`)
pochodza z supervisora; gdy session nie zyje (np. po restarcie hosta),
fallback na wartosci z DB.

### Schematy CBOR - `camera_update`

Input `CameraUpdateInput`; wszystkie pola poza `camera_id` opcjonalne -
pominiete pole zostaje bez zmian:
```text
{
  0: "cam_xyz",          # camera_id
  1: "Front gate v2",    # display_name?
  2: 25,                 # target_fps?
  3: 1920,               # resolution_width?
  4: 1080,               # resolution_height?
  5: 1,                  # retention_class?
  6: "high_quality",     # profile?
  7: 5,                  # analysis_fps?
  8: "...",              # analysis_flow_id?
  9: "..."               # cv_pipeline_id?
}
```

`vendor` i `url` NIE moga byc zmieniane - zmiana wymaga `camera_remove` +
`camera_add`. Bledy jak w `camera_add`.

### Schematy CBOR - `camera_remove`

Input `CameraIdInput {0: "cam_xyz"}`, output `CameraRemoveOut {0: true}`
(removed). Soft-delete (stamps `removed_at`). Re-add tego samego
`camera_id` jest dozwolony (partial unique index na
`camera_id WHERE removed_at IS NULL`).

### Schematy CBOR - `camera_snapshot`

Input `CameraIdInput {0: "cam_xyz"}`. Output `CameraSnapshotOut`:
```text
{
  0: "cam_xyz",          # camera_id
  1: 1280,               # width
  2: 720,                # height
  3: 0,                  # pixel_format (PixelFormat: rgb24=0, nv12=1)
  4: 1715789000123,      # timestamp_unix_ms
  5: "<base64>"          # data_b64
}
```

Limit `PayloadKind::ServiceCall` = 8 MB. 1280x720 RGB24 (2.76 MB raw,
~3.7 MB base64) miesci sie; 1920x1080 (~8.3 MB base64) przekroczy limit →
`PayloadTooLarge`.

### Schematy CBOR - `camera_health`

Input `CameraIdInput {0: "cam_xyz"}`. Output `CameraHealthOut`:
```text
{
  0: "cam_xyz",          # camera_id
  1: 2,                  # status (CameraRunStatus)
  2: "",                 # status_message
  3: 29.8,               # fps_actual
  4: 1715789000,         # last_frame_at
  5: 12345,              # frames_total
  6: 0                   # frames_dropped
}
```

### Schematy CBOR - `camera_discover`

Brak inputu. Output `CameraDiscoverOut {0: [DiscoveredCameraOut...]}`,
`DiscoveredCameraOut {0: address, 1: [xaddr...], 2: [type...],
3: manufacturer, 4: model}`.

### Schematy CBOR - `camera_test_connection`

Input `CameraTestConnectionInput {0: 0, 1: "file:///path/file.mp4"}`
(vendor, url). Output `CameraTestConnectionOut {0: true, 1: "fake_file path
readable"}` (ok, message); przy `ok = false` `message` opisuje przyczyne
(symlink, brak pliku, nieprawidlowy URL).

### Schematy CBOR - `camera_credentials_rotate`

Input `CameraCredentialsRotateInput {0: "cam_xyz", 1: "..."}` (camera_id,
new_credentials_b64?). Output `CameraCredentialsRotateOut {0: false,
1: "f1a_noop_fake_file_has_no_credentials"}` (rotated, reason).

### Przyklad - addon dodaje kamere i co tick odswieża metryki

```rust
use tentaflow_addon_sdk::prelude::*;

fn on_start() -> Result<(), AbiError> {
    let spec = CameraAddSpec {
        display_name: "Front gate".into(),
        vendor: CameraVendor::FakeFile,
        url: "file:///opt/tentaflow/samples/gate.mp4".into(),
        target_fps: 25,
        retention_class: RetentionClass::C,
        ..Default::default()
    };
    let added = camera_add(&spec)?;
    store_set("front_gate_id", &added.camera_id).ok();
    Ok(())
}

fn on_tick(_ts: i64) -> i32 {
    let id = match store_get("front_gate_id").ok().flatten() {
        Some(v) => v,
        None => return AbiError::Ok.as_i32(),
    };
    if let Ok(h) = camera_health(&id) {
        if h.frames_dropped > 0 {
            log_warn(&format!("front_gate dropped {} frames", h.frames_dropped));
        }
    }
    AbiError::Ok.as_i32()
}
```


## 14. Streaming + Service-to-Core API (F1a M1.W7 - TentaVision)

Wymaga `--features camera` w kompilacji core. Trzy host functions dla addona
plus jeden Service-to-Core HTTP endpoint dla mikroserwisow AI. Wejscia i
wyjscia to CBOR z `protocol/streaming.rs`.

### Flow

```
camera_supervisor  →  FrameStorage LRU (frame_<uuid>)
                  →  StreamingBus (per-camera bounded mpsc)
                  →  stream_subscribe / stream_next        (addon, frame_ref + metadata)
                  →  service_call(alias, {…, frame_ref})
                       → core mints PickupToken (HMAC, TTL 30s, one-shot)
                       → core injects pickup_token + request_id + service_id w payload
                       → QUIC do service
                  →  service: POST /core/frame/pickup
                       + X-Pickup-Token: <wire>
                       + X-Frame-Raw-Ref: frame_<uuid>
                       + X-Service-Id: <service_id>
                       + X-Request-Id: <uuid>
                  →  core: verify HMAC + cross-check headers + remove from LRU
                  →  response: bytes + X-Frame-Width/-Height/-Pixel-Format/-Timestamp-Ms/-Pts
```

### `stream_subscribe_v1`

| Pole | Wartosc |
|------|---------|
| Permission | `streams.subscribe` |
| Risk | B (read-only access do live frames) |
| Input | `StreamSubscribeInput {0: "camera:<camera_id>", 1?: {0?: max_fps, 1?: skip_frames}}` |
| Output | `StreamSubscribeOutput {0: "stream_<uuid>"}` |

Ownership enforced - addon moze subscribe TYLKO do wlasnych kamer. Cross-addon
subscribe zwraca `NotFound` (zapobiega enumeracji cudzych camera_id).

### `stream_next_v1`

| Pole | Wartosc |
|------|---------|
| Permission | `streams.subscribe` |
| Risk | B |
| Input | `StreamNextInput {0: "stream_<uuid>", 1: timeout_ms (0..5000)}` |
| Output | `StreamNextOutput {0: kind, 1..8: pola zalezne}`, `kind` = `StreamNextKind` (frame=0, drop=1, camera_offline=2, timeout=3, stream_closed=4) |

Frame bytes NIE sa inline w odpowiedzi - addon dostaje `frame_ref` + metadata.
Zeby przekazac ramke do service uzyj `service_call_v1` z `frame_ref` w
payloadzie (core wystawi `PickupToken` automatycznie).

Warianty (pole `kind`, klucz 0):

```text
# Frame
{0: 0, 1: "frame_<uuid>", 2: "cam_<uuid>", 3: 1280, 4: 720, 5: 0, 6: 1715789000000}
#    kind  frame_ref       camera_id     width height pixel_format timestamp_unix_ms

# Drop (backpressure)
{0: 1, 7: 12}                     # kind, count

# Kamera offline
{0: 2, 8: "removed"}              # kind, reason

# Timeout - brak ramki w timeout_ms
{0: 3}

# Strumien zamkniety
{0: 4}
```

### `stream_close_v1`

| Pole | Wartosc |
|------|---------|
| Permission | `streams.subscribe` |
| Risk | B |
| Input | `StreamCloseInput {0: "stream_<uuid>"}` |
| Output | `StreamCloseOutput {0: true}` (closed) |

Drop slot → channel closes → kolejny `stream_next` z tym `stream_id` zwraca
`StreamNotFound`.

### PickupToken - security model

```
PickupToken wire = base64(json({raw_ref, service_id, request_id, expiry_unix_ms, one_shot})).base64(HMAC-SHA256(signing_key, payload_b64))
```

- **Signing key:** 32B random z `OsRng`, generowany przy starcie procesu.
  Restart procesu invaliduje wszystkie outstanding tokeny (akceptowalne, TTL 30s).
- **TTL:** 30s default (DEFAULT_TTL w `services/pickup_tokens/mod.rs`).
- **One-shot:** `AtomicBool::compare_exchange(false, true)` - pierwszy
  pickup wygrywa, drugi dostaje 403 `unauthorized` (replay detected).
- **Cross-service:** payload zawiera `service_id`; pickup wymaga
  `X-Service-Id == payload.service_id` - token wystawiony dla service A
  zwroci 403 jezeli probowac uzyc dla service B.
- **Constant-time HMAC verify** przez `subtle::ConstantTimeEq` - bez timing leaks.
- **Inflight DashMap** sweep co 60s, retention 2× TTL.

### Service-to-Core HTTP API

`POST /core/frame/pickup` - bez JWT, bez Origin check (CSRF exempt). Service
autoryzuje sie wylacznie przez token.

| Header request | Opis |
|----------------|------|
| `X-Pickup-Token` | Wire token (payload_b64.signature_b64) |
| `X-Frame-Raw-Ref` | `frame_<uuid>` - musi rownac sie `payload.raw_ref` |
| `X-Service-Id` | Recipient service id - musi rownac sie `payload.service_id` |
| `X-Request-Id` | UUID - musi rownac sie `payload.request_id` |

| Status | Opis | `frame_pickup_log.result` |
|--------|------|---------------------------|
| 200 OK | Bajty RGB24 w body + metadata w headerach | `ok` |
| 400 Bad Request | Brak/empty header | `token_invalid` |
| 403 Forbidden | HMAC mismatch / malformed / unknown token | `token_invalid` |
| 403 Forbidden | Replay (already consumed) / cross-service header mismatch | `unauthorized` |
| 404 Not Found | Frame evicted z LRU przed pickup | `frame_purged` |
| 410 Gone | Token wygasl | `token_expired` |

Response headers przy 200:

| Header | Wartosc |
|--------|---------|
| `Content-Type` | `application/octet-stream` |
| `X-Frame-Width` | u32 |
| `X-Frame-Height` | u32 |
| `X-Frame-Pixel-Format` | `rgb24` (F1a only) |
| `X-Frame-Timestamp-Ms` | u64 (Unix ms) |
| `X-Frame-Pts` | u64 (GStreamer PTS, opcjonalny) |

### SDK example (Rust addon)

```rust
use tentaflow_addon_sdk::{
    service_request_call, stream_close, stream_next, stream_subscribe, ServiceRequestInput,
    StreamNextMessage,
};
use tentaflow_sdk_spec::Value;

fn process_camera(camera_id: &str) -> Result<(), Box<dyn std::error::Error>> {
    let stream_id = stream_subscribe(&format!("camera:{}", camera_id), Some(30))?;
    loop {
        match stream_next(&stream_id, 1000)? {
            StreamNextMessage::Frame(meta) => {
                let req = ServiceRequestInput::Body {
                    body: Value::Map(vec![
                        (Value::Text("frame_ref".into()), Value::Text(meta.frame_ref)),
                        (Value::Text("task".into()), Value::Text("detect_persons".into())),
                    ]),
                };
                let resp = service_request_call("yolo11m", &req)?;
                // Core wstrzyknal pickup_token w payload; service uzyl go
                // do POST /core/frame/pickup i dostal bajty z LRU.
                log_info(&format!("yolo response: {:?}", resp));
            }
            StreamNextMessage::Drop { count } => log_warn(&format!("dropped {} frames", count)),
            StreamNextMessage::CameraOffline { reason } => break,
            StreamNextMessage::Timeout => continue,
        }
    }
    stream_close(&stream_id).ok();
    Ok(())
}
```

## 15. Recording API + frame_url (F1a M1.W8 - TentaVision)

7 host functions zarzadzaja trwalymi nagraniami (PNG snapshot, MP4 segment) plus
multi-use signed URL-ami do raw frames z LRU. Wszystkie wywolania chronione sa
parami `recording.read` / `recording.write`. Wymaga buildu core'a z
`--features camera`; bez tego host functions nie sa zarejestrowane i guest
otrzyma "missing import" przy instancjonowaniu.

### Permission + risk map

| Host function | Permission | Risk (audit) |
|---|---|---|
| `recording_save_snapshot_v1` | `recording.write` | A (z `retention_class` kamery) |
| `recording_save_segment_v1` | `recording.write` | A |
| `recording_get_url_v1` | `recording.read` | B |
| `recording_get_stream_v1` | `recording.read` | B |
| `recording_purge_v1` | `recording.write` | A |
| `recording_stats_v1` | `recording.read` | B |
| `frame_url_v1` | `recording.read` | B |

`audit_log_with_risk` wpisuje klase ryzyka rownego `retention_class` rekordu
(`A`/`B`/`C`/`Unclassified`) - niezalezna kopia jest zapisana w wierszu
`recordings.retention_class`, wiec audit chain zachowuje sie nawet jesli
kamera zostanie pozniej zmodyfikowana.

### F1a limitations

- Tylko snapshot PNG (RGB24 → `image::codecs::png`).
- Segmenty MP4 przez GStreamer `x264enc tune=zerolatency` + `mp4mux` z
  `file://` source (np. fakefile loop). RTSP live tap dochodzi w F1b.
- Brak automatycznej retencji - wszystkie nagrania trzeba czyscic recznie przez
  `recording_purge_v1`.
- `recording_get_stream_v1` zwraca bajty inline (base64 w polu `data_b64`) z hard-cap 8 MiB.
  Dla wiekszych artefaktow trzeba uzyc `recording_get_url_v1` + HTTP handler
  (Chunk D).

### Signed URL flow

```
addon → recording_get_url_v1(ref, ttl_secs)
        ↓
HMAC-SHA256 over "recording:<ref>:<exp_ms>" using per-process recording key
        ↓
URL: /recordings/<ref>?token=<b64>&exp=<ms>&ref=<ref>
        ↓
HTTP GET → (Chunk D handler) verify HMAC + expiry, stream bytes from disk
```

`frame_url_v1` ma identyczna mechanike, ale:
- inny scope w HMAC payload (`"frame:<ref>:<exp_ms>"`),
- inny per-process key,
- TTL `60..=600s` (vs `60..=3600s` recording).

### 15.1 `recording_save_snapshot_v1` (write, risk A)

**Input `RecordingSaveSnapshotInput`:**
```text
{
  0: "cam_<uuid>",       # camera_id
  1: "frame_<uuid>",     # frame_ref, musi byc w LRU + nalezec do camera_id
  2: 2                   # retention_class? (RetentionClass), brak = cameras.retention_class
}
```

**Output `SaveRecordingOut`:**
```text
{
  0: "snap_<uuid>",      # recording_ref
  1: "/home/.../.tentaflow/recordings/<camera>/snapshots/snap_<uuid>.png",  # file_path
  2: 12345,              # file_size_bytes
  4: 1280,               # width?
  5: 720,                # height?
  6: "...",              # hash_sha256
  7: 1715789000          # created_at
}
```

**Logika:**
1. ownership: `cameras WHERE camera_id=? AND owner_addon_id=AddonState.id`,
2. `frame_storage().get(...)` - peek, brak remove,
3. weryfikacja `frame.metadata.camera_id == camera_id` (defense-in-depth),
4. `save_snapshot_rgb24(...)` → PNG na dysku,
5. `INSERT INTO recordings` z `kind='snapshot'` + retention,
6. `audit_log_with_risk(...)` z `risk = retention_class`.

### 15.2 `recording_save_segment_v1` (write, risk A)

**Input `RecordingSaveSegmentInput`:**
```text
{0: "cam_<uuid>", 1: 5, 2: 2}   # camera_id, duration_secs (1..=60), retention_class?
```

`source_url` jest **wyprowadzane host-side** z wiersza `cameras.url` dla
`camera_id` przypisanego do wolajacego addona - addon nigdy nie podaje go
sam, co eliminuje wektor czytania dowolnych plikow hosta przez segment.
W F1a akceptujemy wylacznie `vendor='fake_file'`. Plik segmentu jest zawsze
najpierw zapisywany do `<final>.mp4.tmp` i atomowo (`rename`) promowany do
`<final>.mp4` dopiero po pomyslnej finalizacji `mp4mux` - niepelnych mp4
nie ma na dysku.

**Output:** identyczny `SaveRecordingOut` jak snapshot, z `duration_ms`
(klucz 3) zamiast `width/height`. Brak `pixel_format` (mp4 nie probujemy probowac w F1a).

### 15.3 `recording_get_url_v1` (read, risk B)

**Input `RecordingGetUrlInput`:**
```text
{0: "snap_...", 1: 300}         # recording_ref ("snap_..." lub "clip_..."), ttl_secs (60..=3600)
```

**Output `UrlOut`:**
```text
{0: "/recordings/snap_xxx?token=<b64>&exp=<ms>&ref=snap_xxx", 1: 1715789300000}  # url, expires_unix_ms
```

### 15.4 `recording_get_stream_v1` (read, risk B)

Input `RecordingRefInput {0: recording_ref}`. Output `GetStreamOut
{0: data_b64, 1: file_size_bytes, 2: hash_sha256}`: bajty inline w polu
`data_b64`. Calosc odpowiedzi CBOR jest hard-capped
8 MiB (`PayloadKind::ServiceCall`). Po uwzglednieniu rozszerzenia base64
(`ceil(N/3)*4`) + ~256 B na pozostale pola i hash, praktyczny limit to ~6 MiB
surowego pliku → ~8 MiB odpowiedzi. Host odrzuca request **przed** odczytem
pliku z dysku jesli oszacowany rozmiar odpowiedzi przekracza limit
(`AbiError::PayloadTooLarge`, audit `error / payload_too_large`). Wieksze
artefakty trzeba pobierac przez `recording_get_url_v1` + HTTP handler.
Hash z DB jest dolaczany do odpowiedzi, zeby addon mogl zweryfikowac
integralnosc po dekodzie.

### 15.5 `recording_purge_v1` (write, risk A)

Input `RecordingRefInput {0: recording_ref}`, output `PurgeOut {0: purged}`.
Idempotent: usuwa plik na dysku (NotFound z systemu plikow nie jest bledem) +
`UPDATE recordings SET purged_at = ?`. Powtorne wywolanie na tym samym ref
zwraca `AbiError::NotFound` (wiersz juz nie jest aktywny).

### 15.6 `recording_stats_v1` (read, risk B)

**Input `RecordingStatsInput`:**
```text
{0: "cam_<uuid>"}               # camera_id? (opcjonalny filtr); bez filtra {}
```

**Output `StatsOut`:**
```text
{
  0: {0: 12, 1: 3, 2: 5123456},              # stats: total_snapshots, total_segments, total_size_bytes
  1: [{0: "cam_xxx", 1: 10, 2: 2, 3: 4096000}]  # per_camera: camera_id, snapshots, segments, size_bytes
}
```

### 15.7 `frame_url_v1` (read, risk B)

**Input `FrameUrlInput`:**
```text
{0: "frame_<uuid>", 1: 120}     # frame_ref, ttl_secs (60..=600)
```

**Output `UrlOut`:**
```text
{0: "/frames/<frame_ref>?token=<b64>&exp=<ms>&ref=<frame_ref>", 1: 1715789120000}  # url, expires_unix_ms
```

**Logika:** weryfikacja ze frame istnieje (peek przez `frame_storage.get`,
brak remove), nastepnie weryfikacja ownership posrednio: `cameras WHERE
camera_id = frame.metadata.camera_id AND owner_addon_id = AddonState.id`. URL
jest multi-use az do `exp` - addon moze pobrac frame wiele razy w obrebie TTL.

### SDK example (Rust addon)

```rust
use tentaflow_addon_sdk::{
    recording_save_snapshot, recording_get_url, recording_stats,
    recording_purge, frame_url, stream_subscribe, stream_next, StreamNextMessage,
};

fn capture_and_share(camera_id: &str) -> Result<(), Box<dyn std::error::Error>> {
    let stream_id = stream_subscribe(&format!("camera:{}", camera_id), Some(5))?;
    if let StreamNextMessage::Frame(meta) = stream_next(&stream_id, 1000)? {
        // 1. Wez signed URL na ramke (np. dla zewnetrznego service'u OCR).
        let url = frame_url(&meta.frame_ref, 120)?;
        log_info(&format!("frame_url: {} (exp={})", url.url, url.expires_unix_ms));

        // 2. Zapisz snapshot do trwalej pamieci.
        let saved = recording_save_snapshot(camera_id, &meta.frame_ref, None)?;
        log_info(&format!("snapshot ref={} ({}B)", saved.recording_ref, saved.file_size_bytes));

        // 3. Wystaw long-TTL URL na zapis.
        let signed = recording_get_url(&saved.recording_ref, 600)?;
        log_info(&format!("recording_url: {}", signed.url));

        // 4. Stats + purge po skopiowaniu do storage.
        let stats = recording_stats(Some(camera_id))?;
        log_info(&format!("total snapshots={}", stats.total_snapshots));
        recording_purge(&saved.recording_ref)?;
    }
    Ok(())
}
```

## 16. Vector API (F1c P3 - TentaVision)

Embedded HNSW per-addon per-namespace vector indexes backed by
[`usearch`](https://github.com/unum-cloud/usearch) with mmap on-disk
persistence. Default metric is cosine; `euclidean` and `dot` are
available per-namespace via the manifest.

Per-addon hard quotas in F1c (configurable in F2+):
- 10 namespaces per addon
- 1 000 000 vectors per addon (summed across all its namespaces)

Required permissions:

| Permission | Gates |
|------------|-------|
| `vector.read` | `vector_search_v1` |
| `vector.write` | `vector_upsert_v1`, `vector_delete_v1` |

Every namespace must be declared in the addon manifest under
`[[vector_namespace]]` - dim + metric + optional gate are pinned at
install time, addons cannot create ad-hoc namespaces at runtime.

```toml
[[vector_namespace]]
name = "faces"
dimensions = 512
distance = "cosine"      # cosine | euclidean | dot
data_class = "B"
gate = "d4-historical"   # optional - when present, vector_search MUST
                         # carry a non-empty gate_claim_id
```

### Wire format

All calls use CBOR maps with integer keys (`protocol/vector.rs`) for input
and output; the field name follows each key as a comment. Vector payloads
(`vector_b64`, `query_b64`) are base64-encoded little-endian f32 bytes
- a 512-dim vector encodes to ~2.7 KB, well within the `VectorItem`
1 MiB payload limit.

### `vector_upsert_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32`

Input `VectorUpsertInput`:
```text
{
  0: "faces",            # namespace
  1: 17,                 # ref_id
  2: "AAAAQAAAAAA...",   # vector_b64
  3: [...],              # fields? (filterable scalar fields)
  4: {...}               # sparse? (SparseVector)
}
```

Output `VectorUpsertOutput`:
```text
{0: "faces", 1: 17, 2: 12453}   # namespace, ref_id, count (vectors in the namespace after upsert)
```

Replaces the vector under `ref_id` if it already existed (usearch
`multi=false` semantics, implemented as remove-then-add inside the
backend). Persists synchronously to disk before returning. Risk
class B; audited as `vector.upsert`.

### `vector_search_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32`

Input `VectorSearchInput`:
```text
{
  0: "faces",            # namespace
  1: "AAAAQAAAAAA...",   # query_b64
  2: 10,                 # k
  3: "claim_abc123",     # gate_claim_id? (required only if the namespace declares a gate)
  4: {...},              # filter?
  5: ["camera_id"]       # output_fields?
}
```

Output `VectorSearchOutput`:
```text
{
  0: "faces",                                  # namespace
  1: [{0: 17, 1: 0.0234}, {0: 42, 1: 0.0731}]  # hits: ref_id, score, 2: fields?
}
```

`k` is capped at 1000. `score` is the raw metric distance - lower means
closer for cosine/euclidean; for `dot` it is `1 - dot product`. Risk
class B; audited as `vector.search`. Returns `GateNotSatisfied` (code
22) when the namespace declares a gate and the claim id is missing or
empty (P3 enforces structural presence; P4 will validate the claim
against `policy_claims`).

### `vector_delete_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32`

Input `VectorDeleteInput`:
```text
{0: "faces", 1: 17}             # namespace, ref_id
```

Output `VectorDeleteOutput`:
```text
{0: "faces", 1: 17, 2: true, 3: 12452}  # namespace, ref_id, removed (false when the key did not exist), count
```

Risk class B; audited as `vector.delete`.

### SDK wrappers

```rust
use tentaflow_addon_sdk::prelude::*;

// Upsert - returns the namespace count after the write.
let embedding: [f32; 512] = compute_face_embedding(&frame);
let count = vector_upsert("faces", 17, &embedding)?;

// Search - gate_claim_id is None when the namespace declares no gate.
let hits: Vec<VectorHit> = vector_search("faces", &embedding, 10, None)?;
for h in &hits {
    log_info(&format!("ref={} distance={:.4}", h.ref_id, h.score));
}

// Search a gated namespace.
let hits = vector_search("faces_historical", &embedding, 10, Some(&claim_id))?;

// Delete returns true when the key existed.
let removed = vector_delete("faces", 17)?;
```

### Error codes

| AbiError | Code | Meaning |
|----------|------|---------|
| `Permission` | 1 | Missing `vector.read` / `vector.write` |
| `NotFound` | 2 | Namespace not declared in manifest, or `vector_delete`/`vector_search` against a namespace that has never been written |
| `Operation` | 5 | Invalid payload, bad b64, dim mismatch, invalid namespace name, k=0 or k>1000 |
| `OutputBufferTooSmall` | 6 | `out_cap` retry - `out_len_ptr` holds the required size |
| `QuotaExceeded` | 11 | Per-addon namespace count > 10 or total vectors > 1 000 000 |
| `PayloadTooLarge` | 21 | Input > 1 MiB or output > 1 MiB |
| `GateNotSatisfied` | 22 | Namespace declares a gate; `gate_claim_id` missing or empty |


## 17. Policy / Gate API (F1c P4 - TentaVision)

Addon-facing API for verifying DPIA / FRIA / legal-grant / consent claims
issued by an administrator. Used to gate D4 face re-identification and any
vector namespace whose manifest declares `[[vector_namespace]].gate`.

### 17.1 gate_check_v1

```
ABI: gate_check_v1(input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
Permission: policy.read
Risk class: B (read-only inspection of regulated policy artifact)
```

Input `GateCheckInput`:
```text
{
  0: "d4-historical",          # gate_id: id of [[gate]] declared in manifest
  1: "claim-dpia-faces-2026",  # claim_id: issued via `tentaflow-cli policy issue`
  2: "faces"                   # resource_scope? (vector namespace / alias id)
}
```

Output `GateCheckOutput`:
```text
{
  0: true,                                     # valid
  1: "claim-dpia-faces-2026",                  # claim_id
  2: "dpia",                                   # claim_type
  3: "2030-01-01T00:00:00Z",                   # valid_until
  4: [{0: "dpo", 1: "alice"}, {0: "supervisor", 1: "bob"}]  # signers: role, user
}
```

When the claim fails validation:
```text
{0: false, 1: "claim-x", 2: "", 3: "", 4: [], 5: "claim revoked: claim-x (reason: audit fail)"}
```

Errors:
- `AbiError::Permission` (1) - addon lacks `policy.read`.
- `AbiError::NotFound` (2) - `gate_id` not declared in manifest.
- `AbiError::Operation` (5) - malformed CBOR input (`protocol/gate.rs`).

### 17.2 Implicit enforcement in vector_search_v1

When a `[[vector_namespace]]` declares a `gate`, `vector_search_v1`
denies with `AbiError::GateNotSatisfied` (22) unless the addon passes
`gate_claim_id = "<claim>"` AND the engine accepts it. Denial reason
codes (in audit `details`):

- `gate_claim_id_missing` - namespace gated but no claim passed.
- `gate_not_declared_in_manifest` - manifest gate id missing (should
  not happen post-install).
- `claim_not_found` - claim id not in `policy_claims`.
- `claim_revoked` - claim was revoked via `tentaflow-cli policy revoke`.
- `claim_outside_validity` - `valid_from..valid_until` does not contain
  current UTC time.
- `claim_type_mismatch` - claim's `claim_type` does not match the gate's
  required type.
- `claim_scope_mismatch` - claim was narrowed to a different addon /
  namespace.
- `missing_required_signer` - no signer with a required role.

### 17.3 SDK wrappers

```rust
let result = tentaflow_sdk::gate_check("d4-historical", "claim-dpia-faces-2026")?;
if !result.valid {
    return Err(format!("policy gate denied: {}",
        result.reason.unwrap_or_default()));
}
// or with explicit scope:
let result = tentaflow_sdk::gate_check_scoped(
    "d4-historical", "claim-dpia-faces-2026", Some("faces"))?;
```

A `valid=false` return is NOT an `AbiError` - the addon explicitly
asked for an inspection and may decide to surface the denial to the
operator (e.g. as a UI toast) before retrying with a different claim.

### 17.4 Audit

Every call emits one audit row:
- `action='policy.gate_check'`, risk class B, `related_claim_id=<claim_id>`.
- `result='gate_ok'` on success, `result='gate_denied'` on policy
  rejection. `details` carries the reason code listed in 17.2.
- Pre-engine errors (missing permission, unknown gate id, payload
  invalid) use `result='denied'` with reasons `missing_permission`,
  `gate_not_declared_in_manifest`, `invalid_payload`, `payload_too_large`.

### 17.5 Issuance (admin only)

Claims are issued via `tentaflow-cli policy issue` - there is no
addon-side ABI for creating, revoking, or signing claims. See
`docs/POLICY_CLAIMS.md` (forthcoming) or the F1c implementation note
`notes/tentavision-f1c-implementation.md` Phase 4 for the full CLI
surface.

## 18. Bus API (M3b - TentaBus addon host functions, PLAN §6.4)

Five host functions bridging `tentaflow-bus`'s topic/partition log to
addons: one batch-publish call and a handle+batch consume quartet
(`open` once, drain repeated `next` batches, `commit`, `close`). Same
"nigdy per komunikat" discipline as the Streaming API (§14): the WASM
boundary costs ~1-5us per crossing, so every call here carries a BATCH,
never a single message. Wire format is CBOR (`tentaflow-sdk-spec::
protocol::bus`), not the TOML shown below - TOML is used only as a
readable illustration of the shape, same convention §14/§17 use.

### Wybor instancji TentaBus

TentaBus nie jest singletonem - organizacja moze miec wiecej niz jedna
zainstalowana instancje. Id instancji ma ksztalt `tentabus-<8 malych
znakow hex>` (`bus::instance::BusInstanceId::parse`). Dlatego
`bus_publish_v1` i `bus_consume_open_v1` przyjmuja opcjonalne
`instance_id`. Pozostale trzy funkcje go NIE maja: konsument jest juz
zwiazany z instancja, na ktorej zostal otwarty (`register_consumer`
zapisuje `svc.instance_id()` obok handle'a).

Rozstrzyganie robi `host_functions/bus.rs::resolve_bus_instance`:

| `instance_id` | Zachowanie |
|---------------|------------|
| podane | `BusInstanceId::parse`, potem `app_gate::instance_enabled` - id o zlym ksztalcie, niezainstalowane albo wylaczone konczy sie `Operation` (5) |
| pominiete | `app_gate::sole_enabled_instance` - sukces TYLKO gdy dokladnie jedna instancja jest wlaczona |

Gdy `instance_id` jest pominiete, a wlaczonych instancji jest zero
(`SoleInstanceError::None`/`Disabled`), wiecej niz jedna (`Ambiguous(n)`)
albo samo zapytanie o liste instancji zawiodlo (`Lookup`) - host NIE
zgaduje i zwraca `Operation` (5). Ten sam kod dostaje wywolanie
wskazujace instancje wlaczona, ktorej silnik nie jest uruchomiony
(`bus::instance()` zwraca `None`).

Przy niejednoznacznosci host loguje `bus: {n} enabled TentaBus instances
- set instance_id`, ale addon dostaje sam kod `Operation` (5) - nazwy
instancji NIE przechodza przez ABI. Addon, ktory ma dzialac w
organizacji z wieloma instancjami, musi wiec znac `instance_id` z
wlasnej konfiguracji; nie da sie go wyciagnac z odpowiedzi hosta.

Pole jest `#[cbor(default)]` (`tentaflow-sdk-spec::protocol::bus`), wiec
payload z SDK sprzed jego wprowadzenia dekoduje sie do `None`, czyli na
sciezke `sole_enabled_instance` - stary addon dziala bez zmian, dopoki
wlaczona jest dokladnie jedna instancja.

Nierozstrzygnieta instancja jest audytowana jako `result = "error"`,
`reason = "bus_instance_unresolved"`. Rozstrzyganie idzie PO sprawdzeniu
uprawnienia, wiec brak uprawnienia nadal wygrywa i daje `Permission` (1).

Zatrzymanie instancji zamyka jej konsumentow: `bus::native` wola
`close_consumers_for_instance`, ktore usuwa z rejestru hosta wylacznie
wpisy tej instancji - konsumenci pozostalych instancji zyja dalej.

### `bus_publish_v1`

| Pole | Wartosc |
|------|---------|
| Permission | `bus.publish`, resource = `topic` |
| Risk | B |
| Input | `topic`, `records: [{key?, headers?, payload}]` (do 1000 rekordow / 8 MB - `PayloadKind::BusBatch`), `create_if_missing?`, `instance_id?` (patrz "Wybor instancji TentaBus") |
| Output | `published = <u32>` (`PublishResult::accepted`, zsumowane po wszystkich partycjach), `schema_rejected = <u32>` (`PublishResult::schema_rejected` - rekordy odrzucone przez walidacje schematu i przekierowane do `__dlq.<topic>` przy `validation = dlq`, PLAN-F3 §4.5; `0` dla tematu bez schematu; liczy tylko rekordy, ktorych kopie zapisano w DLQ), `schema_dropped = <u32>` (`PublishResult::schema_dropped` - rekordy odrzucone przez walidacje, ktorych kopii nie udalo sie zapisac w DLQ: utracone, ani opublikowane, ani w DLQ) |

```toml
topic = "orders.created"
create_if_missing = false
[[records]]
key = "order-1"          # bstr - surowe bajty, nie string
payload = "..."          # bstr
[[records.headers]]
name = "content-type"
value = "application/json"
```

Korelacja (TB-02): naglowek rekordu `correlation-id` (ASCII
`[A-Za-z0-9][A-Za-z0-9._:-]{0,127}`) broker waliduje i zapisuje jako
`tf.correlation_id`. Rekord bez waznego naglowka dostaje id przebiegu flow,
w ktorym dziala blok addonu (`invoke_block` przekazuje je z kontekstu flow);
poza przebiegiem host nadaje kazdemu rekordowi wlasne id (UUID v7).
Konsument, ktory publikuje dalej rekord przeczytany z tematu, musi odeslac
wartosc `tf.correlation_id` jako `correlation-id` - broker usuwa kazdy
naglowek `tf.*` przysłany przez wolajacego.

Audytowane KAZDE wywolanie (`ok`/`denied`/`error`) - to jest granica
"open"-owa dla publish (nie ma osobnego `bus_publish_open`), nie
per-rekord w srodku batcha. Bledy: `NotFound` (2, temat nie istnieje i
`create_if_missing=false`), `Permission` (1), `PayloadTooLarge` (21,
>1000 rekordow lub >8 MB), `QuotaExceeded` (11), `Backpressure` (17,
throttling producenta, a tez partycja, ktora w tej chwili nie ma lidera
mogacego przyjac zapis: trwajaca elekcja, za malo replik w ISR, brak
przypisania - nic nie zapisano, mozna powtorzyc po chwili), `Timeout` (4,
zapis MOGL trafic do logu: wyslany do lidera na innym wezle bez odpowiedzi
albo repliki nie potwierdzily go w czasie - nie powtarzac bez klucza
idempotencji tematu lub tozsamosci producenta, bo powtorka moze zapisac
rekordy drugi raz), `Operation` (5, `instance_id` nierozstrzygniety).

Zapis na wezle, ktory nie prowadzi partycji tematu, jest przekazywany do jej
lidera (TB-04); addon nie musi wiedziec, ktory wezel prowadzi temat.

### `bus_consume_open_v1`

| Pole | Wartosc |
|------|---------|
| Permission | `bus.subscribe`, resource = kazdy z `topics` (fail-closed - jeden odmowiony temat blokuje caly `open`) |
| Risk | B |
| Input | `topics: [string]`, `group`, `commit_mode?` (`"auto_after_success"` domyslnie \| `"explicit"` \| `"at_most_once"`), `instance_id?` (patrz "Wybor instancji TentaBus") |
| Output | `consumer_id = "busc_<uuid>"` |

Otwiera `ConsumerHandle` (jedna `bus_groups` DB row per grupa/temat,
offset cursor) i rejestruje go w per-addon rejestrze hosta. Limity:
8 rownoleglych konsumentow na addon, 128 globalnie
(`AbiError::QuotaExceeded`). Idle-reaper zamyka konsumenta bez
`next`/`commit` przez 300s - crashniety addon nie zostawia trwale
otwartego cursora. `Operation` (5) gdy `instance_id` nie da sie
rozstrzygnac.

Konsument addonu NIE jest przekazywany do lidera (TB-04, P7): jego uchwyt
zyje na jednym wezle. `open` na wezle, ktory nie prowadzi tematu, odmawia
kodem `NoAvailableTarget` (3) - nie `Backpressure`, bo powtorzenie tego samego
wywolania na tym wezle nic nie zmieni - a wiersz audytu `bus.consume.open`
(`error`) nazywa wezel lidera (`leader_node_id=...`; "not known yet" gdy
przypisanie jeszcze nie dotarlo). Addon z konsumentem dziala na wezle lidera
tematu albo ponawia `open` po zmianie przypisania.

### `bus_consume_next_v1`

| Pole | Wartosc |
|------|---------|
| Permission | `bus.subscribe`, resource = kazdy temat konsumenta - sprawdzane PONOWNIE na kazdym wywolaniu, nie tylko przy `open` |
| Risk | B |
| Input | `consumer_id`, `max_records` (clamp 1..1000), `max_wait_ms` (clamp 0..5000) |
| Output | `kind = "batch" \| "empty"` + `records: [{topic, partition, offset, timestamp_ms, key?, headers?, payload}]` |

`fetch` jest ograniczony bajtami, nie liczba rekordow - zwrocona liczba
rekordow moze byc wieksza lub mniejsza niz `max_records`, nigdy nie
zakladac dokladnego dopasowania. `kind = "empty"` (pusty `records`)
oznacza ze okno long-poll uplynelo bez nowych danych - normalny wynik,
NIE blad, addon ma po prostu zapytac ponownie.

**NIE audytowane na sukces** - ani `batch`, ani `empty` (PLAN §8.2:
zakaz audytu per-wiadomosc/per-batch dla busa). Odmowa uprawnienia
(gdy `bus.subscribe` zostal cofniety w trakcie sesji) JEST audytowana
za kazdym razem - to jest test bezpieczenstwa bramki P12 ("brak
uprawnienia = odmowa na `open` i na kazdym `next`").

Uchwyt zyje na wezle, na ktorym zostal otwarty (konsument addonu nie jest
przekazywany do lidera, TB-04 P7). Gdy ten wezel przestal prowadzic temat
(zmiana lidera pod otwartym uchwytem) albo partycja nie ma uzywalnego lidera,
`next` (i `commit`) zwraca `NoAvailableTarget` (3), nie `Backpressure`:
konsument nie ma tu celu. Addon zamyka uchwyt i otwiera nowy na wezle lidera;
niezatwierdzone rekordy dostarcza sie ponownie.

### `bus_consume_commit_v1`

| Pole | Wartosc |
|------|---------|
| Permission | `bus.subscribe`, resource = kazdy temat konsumenta |
| Risk | B |
| Input | `consumer_id`, `offsets: [{topic, partition, offset}]` |
| Output | `committed = true` |

Trwale przesuwa zatwierdzony offset. Wymagane przy `commit_mode =
"explicit"` przed `close` (inaczej niezatwierdzone rekordy dostarcza
sie ponownie kolejnemu konsumentowi w tej samej grupie). Rownie
NIE audytowane na sukces (per-batch, ten sam hot-path co `next`).

### `bus_consume_close_v1`

| Pole | Wartosc |
|------|---------|
| Permission | `bus.subscribe` (bez resource - plaska kontrola, symetrycznie z `stream_close_v1`) |
| Risk | B |
| Input | `consumer_id` |
| Output | `closed = true` |

Usuwa konsumenta z rejestru hosta. Kolejne `next`/`commit` z tym samym
`consumer_id` zwracaja `NotFound` (2). Audytowane zawsze (`ok` na
zamkniecie, `denied` gdy `consumer_id` juz nie istnieje - terminalne
zdarzenie cyklu zycia handle'a, ta sama konwencja co `stream_close_v1`).

### SDK wrappers

```rust
let record = tentaflow_sdk::BusRecord {
    key: Some(b"order-1".to_vec()),
    headers: vec![],
    payload: b"{}".to_vec(),
};

// Dokladnie jedna wlaczona instancja - host rozstrzyga ja sam.
let published = tentaflow_sdk::bus_publish("orders.created", &[record.clone()], false)?;

// Wiecej niz jedna wlaczona instancja - trzeba ja nazwac, inaczej
// `Operation` (5). `bus_publish_on` zwraca pelny `BusPublishOutcome`
// (`published`, `schema_rejected`, `schema_dropped`), tak jak `bus_publish_ex`.
let outcome = tentaflow_sdk::bus_publish_on(
    "tentabus-1a2b3c4d",
    "orders.created",
    &[record],
    false,
)?;

let consumer_id = tentaflow_sdk::bus_consume_open_on(
    "tentabus-1a2b3c4d",
    &["orders.created"],
    "billing",
    None,
)?;
loop {
    let batch = tentaflow_sdk::bus_consume_next(&consumer_id, 1000, 1000)?;
    if batch.is_empty() { continue; }
    let offsets: Vec<(String, u32, u64)> = batch.iter()
        .map(|r| (r.topic.clone(), r.partition, r.offset + 1))
        .collect();
    tentaflow_sdk::bus_consume_commit(&consumer_id, &offsets)?;
}
```

---

## 19. Rekordy formatek prowadzonych procesem

Addon ogłasza formatkę w manifeście (`[[process_form]]`: sekcje, pola, etapy, przyciski). Rekordy trzyma Core, a kto
co widzi, wypełnia i zatwierdza, ustawia proces BPMN. Addon tego nie decyduje i nie może obejść.
Pełny opis: `docs/APP_FORMS_PLAN.md`. Ekran rekordów to komponent `ProcessRecords`
(`docs/ADDON_UI_COMPONENT_CATALOG_v1.md`, tag `0x070D`).

Funkcje nie wymagają uprawnienia w manifeście, bo addon może nazwać tylko własne formatki.

### `process_record_put_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

`ProcessRecordPutInput {0: form_id, 1: external_key, 2: values}` -> `ProcessRecordPutOutput {0: record_id}`.
Otwiera rekord dla obiektu addonu (`external_key`) w imieniu użytkownika wywołania. Dopóki rekord jest otwarty, kolejne
wywołanie z tym samym kluczem zwraca ten sam rekord i niczego nie zmienia. Po końcu sprawy otwiera nowy.
Wywołanie bez użytkownika (zadanie w tle, `on_event`) -> `Permission`.

### `process_record_get_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`

`ProcessRecordGetInput {0: form_id, 1: external_key}` -> `ProcessRecord`. Brak rekordu -> `NotFound`.

### Eksport `on_process_record`

Wejście: `ProcessRecord {0: form_id, 1: record_id, 2?: external_key, 3: title, 4: values, 5?: stage, 6: state,
7: author, 8: revision}`. Core woła go po każdej zmianie rekordu, bez użytkownika. `0` = przyjęte, inny kod = Core
ponowi później. Ten sam stan może przyjść dwa razy, a stany pośrednie mogą nie przyjść wcale, więc addon zapisuje stan,
a nie różnicę. Addon bez tego eksportu nie dostaje rekordów i to nie jest błąd.

### SDK

```rust
let record_id = tentaflow_sdk::process_record_put("company_check", &company_id, values)?;
let record = tentaflow_sdk::process_record_get("company_check", &company_id)?; // Option<ProcessRecord>

#[no_mangle]
pub extern "C" fn on_process_record(ptr: i32, len: i32) -> i32 {
    let Ok(record) = tentaflow_sdk::read_process_record(ptr, len) else { return 1 };
    // zapis stanu po stronie addonu
    0
}
```

### Podpowiedzi z innego addonu

Pole tekstowe z `lookup = "<pakiet>.<narzędzie>"` podpowiada wartości z narzędzia innego addonu. Narzędzie dostaje
`{query, limit}` i odpowiada `{"suggestions": [{"value": "...", "hint": "..."}]}`. Wywołanie idzie z prawami osoby, która
pisze, więc potrzebuje ona uprawnienia `llm` (narzędzia dodatku) i praw, z których korzysta samo narzędzie. Bez nich pole
wypełnia się ręcznie, bez podpowiedzi.
