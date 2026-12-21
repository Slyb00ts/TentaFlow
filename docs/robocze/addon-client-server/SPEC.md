# Addon: kod klienta i funkcje serwera - specyfikacja (2026-12-16, rewizja 27)

Status: ZATWIERDZONA do implementacji po przeglądzie 26 (§13.2); rewizja 27 nanosi kalibrację z P0
(§13.1), bez nowego projektu. Po decyzjach właściciela z
2026-12-16 (§13.12) i dwudziestu sześciu przeglądach Astra. Bez zmian w kodzie. Dotyczy kanału UI addonów
(`docs/ADDON_BINARY_PROTOCOL_v1.md` §4.3, §6, §8, §10, §20), SDK Rust
(`tentaflow-core/addon-sdk/sdk`), SDK C# (`tentaflow-sdk-dotnet/`), Core (`tentaflow-core/src/addon/`,
`src/dispatch/ui_channel.rs`, `ui_lanes.rs`, `src/collab/`), runtime przeglądarki
(`tentaflow-core/www/js/sdk-runtime/`, `www/js/modules/addon-app.js`, `www/js/lib/collab/`) i addonu
Notatki.

Jeden dokument, jedno rozwiązanie docelowe: kod addonu dzieli się na `#[client]` (moduł
`client.wasm` w przeglądarce) i `#[server]` (funkcje serwera w `addon.wasm` w Core). Budowane od
razu, bez bramek pomiarowych. Części:

- **§2 Fundament** - to, czego kod klienta potrzebuje i co działa bez niego: przeglądarka sama
  otwiera dokument collab (ramki 35-37, uchwyt `requested`/`granted`/`ceiling`, księga długu ramek),
  uchwyty wydawane przez serwer, rezerwacja i zajęcie szkicu z tagiem HMAC, reguły folderu,
  procedura gorącej aktualizacji. Przeglądarka trzyma tylko dokument otwartej notatki (§2.5).
- **§3-§9 Kod klienta i funkcje serwera** - makra SDK, build dwóch modułów, runtime przeglądarki,
  protokół `ServerCall`/`ServerReply`, stan, bezpieczeństwo, podział Notatek.
- **§10 Plan pakietów**, **§11 Ryzyka**, **§12 Kontrakt bezpieczeństwa i cyklu życia** (K9-K14,
  przyjęty), **§13** poprawki po przeglądach i decyzje, **§14** decyzje domyślne do potwierdzenia.

Kolejność: P0 (krótkie sprawdzenie łańcucha narzędzi, §9) jako pierwszy krok, potem pakiety W1-W10
(§10). Kod klienta najpierw tylko dla addonów wbudowanych; Worker i paczki spoza drzewa to etap C.

## 0. Streszczenie decyzji

| # | Decyzja | Uzasadnienie w skrócie |
|---|---|---|
| D1 | Jedna specyfikacja docelowa (fundament §2 + kod klienta §3-§9), bez bramek pomiarowych; P0 tylko jako sprawdzenie łańcucha narzędzi; kod klienta najpierw tylko w addonach wbudowanych | decyzja właściciela 2026-12-16 (§13.12); kontrakt §12 przyjęty |
| D2 | `CollabFrame::Open = 35`, `Opened = 36`, `OpenRefused = 37`; `request_id` (u32, przeglądarka) i `handle` (u64, Core) rozłączne | ostatni wariant to `Reset = 34` (`wire-numbers.lock:1904`); odmowa nie ma uchwytu |
| D3 | `Opened` wychodzi dopiero po pozytywnym potwierdzeniu; KAŻDE zamknięcie nieopublikowanego uchwytu `Browser` (odmowa, termin, cofnięcie, błąd ładowania pokoju, `close_addon`, zamknięcie panelu) rozstrzyga żądanie przez `OpenRefused`, nigdy `Closed` ani `Resync` | `Effects::close` zawsze emituje `Closed`, a `handles()`/`close_where` obejmują uchwyty oczekujące (`room.rs:111-121`, `680-715`; `collab/mod.rs:1418-1425`); kolejność "Opened, potem Closed" ujawniałaby istnienie (`notes/src/drafts.rs:1-10`) |
| D4 | Uchwyt: `requested`, `ceiling` (obniżane przez `restrict` przed publikacją), `granted` = min(odpowiedź, `ceiling`) liczone w tej samej sekcji krytycznej co publikacja; przeglądarka blokuje tylko ponowne podniesienie istniejącego uchwytu `Read`, utrata uchwytu znosi blokadę | `restrict` porównuje dziś `h.access` także dla oczekujących (`collab/mod.rs:1673-1685`, `hooks.rs:417-425`) |
| D5 | Kolejność blokad `S → O → R → G → Q` zgodna z kodem; publikacja jako jedna operacja `publish_browser` pod `O`, `Opened` i `Hello` wstawiane do `Q` przed zwolnieniem `G`; lustro paneli tylko ze stanu zatwierdzonego; rezerwacja przed potwierdzeniem; lustro paneli `opening`/`ready`; księga kontrolna długu (odpowiedzi + jeden slot `Hello`/`Closed` na uchwyt dowolnego pochodzenia, zadanie `rehello`) (do pobrania przez wątek wysyłający) jako źródło odbudowy, limit 64 i zamknięcie 4009 | kod bierze `G` pod `R` (`room.rs:641-646`, `537-601`) i zabrania odwrotnie (`handles.rs:206-216`); `push_batch` odrzuca przed wstawieniem (`handles.rs:382-400`), a `deliver` pomija resztę dostawy (`collab/mod.rs:1540-1557`) |
| D6 | `RichEditor` klucze 16-24, `DocHistory` 2-4, osobna macierz walidacji, `DocHistory` typowany w `walk.rs`; `doc_path`/`version_path` bez zmiany znaczenia | ostatni klucz `RichEditor` to 15, `DocHistory` 0-1 (`schema/data.rs:7852-7896`); `walk.rs:1015-1021` typuje tylko `RichEditor` |
| D7 | Przeglądarka otwiera sama tylko dokumenty z kolekcji; resztę wydaje serwer przez `reissue_action_id` ze stanami `requesting` / `issued_waiting_hello` / `live` / `retry` i zajęciem uchwytu przed `Hello`, wynik tylko przez mapę z `nonce`, przejścia dla każdego statusu ack; trigger `AFTER INSERT ON notes` usuwa zużyte szkice; zamknięcie karty i wygaśnięcie szkicu zwalniają jeden uchwyt przez przeglądarkę, nigdy `collab_revoke` | UI i collab opróżniane niezależnie (`ws_binary.rs:474-509`); SQL addonu nie zwraca wierszy z zapisu (`storage_sql_exec.rs:683-738`); `collab_revoke` zamyka wszystkie uchwyty użytkownika (`host_functions/collab.rs:216-230`) |
| D8 | `DocStore` trzyma tylko dokument otwartej notatki i wpisy z niezapisanymi zmianami (do zapisu albo decyzji użytkownika); bez retencji, LRU i magazynu przeglądarki; bieżący dokument (widoczność / transport / zapis `clean`-`pending`) oddzielony od wersji odłożonej (bez uchwytu, bez automatycznej synchronizacji), zainteresowanie anulowane przy każdej zmianie `doc_id`, odzyskanie wszystkich wpisów `pending` po powłoce panelu (≤ 8 `Open`, `reissue` po 16), wsteczne ciśnienie na nowe edycje, obie kolejności delta / `Closed{Revoked}` z jednym ponownym otwarciem | bramka wymaga powłoki w bieżącej epoce, nie pokazania dokumentu (`addon-app.js:320-330`, §2.2 krok 3); Notatki zamykają też uchwyty z zachowanym odczytem (`access.rs:253-270`) |
| D9 | Jedna procedura zamiany runtime dla aktualizacji i reconcile; `runtime_failed`; `PanelReset` jako odpowiedź hosta, scalany per panel; generacja sprawdzana na wykonawcy i przy zimnym starcie; `PanelError{AddonUnloaded}` kończy sesję JS; uchwyty `Addon` rejestrowane pod `O` | rollback i rejestracja mogą zawieść (`addon/mod.rs:2517-2537`); zimny start (`ui_channel.rs:404-436`); `collab::open` sprawdza tylko połączenie (`collab/mod.rs:347-357`) |
| D10 | `#[server]` / `#[client]` z eksportem per funkcja (`tf_srv__`, `tf_auth__`, `tf_cli__`), `ServerCall`/`ServerReply` przez te same tory, stempel i kolejkę co `Action`, `SupersedeKey { Action, ServerFn }`, termin oczekiwania w kolejce egzekwowany przez Core (10 s), zakończenia hosta na osobnej ścieżce, mutacje z jedną próbą i pełnym buforem wyniku | kontrakt w §5 i §12 |
| D11 | `ADDON_WIRE_REV` = 3 (jedno podbicie w W1 dla całości), `SCHEMA_VERSION` = 35 | reguła `tentaflow-sdk-spec/src/lib.rs:33-46`; §5.5 |
| D12 | C#: tylko strona serwera (`[ServerFn]`) | NativeAOT-LLVM: moduł wielu MB; decyzja Q6 |
| D13 | Nic nowego w magazynie przeglądarki: moduł `client.wasm`, dane dokumentów, wyniki RPC, szkice, znaczniki tworzenia tylko w pamięci strony; w `localStorage` wyłącznie obecna lista ścieżek `__ui` Notatek, karty jako `{id, kind}`, każdy zapis sprawdzany | decyzja Q7; §2.5, §4.1, §4.6, §14 |
| D14 | Reguła jednej klatki: akcja lokalna, odcinek kodu klienta i zastosowanie odpowiedzi serwera ≤ 16 ms p95 wątku głównego | §1.4, §2.9 |

## 1. Cel, zakres, kryteria

### 1.1 Problem

Każdy handler addonu działa w Core (wasmtime, na telefonie wasmi). Lokalnie działa tylko
deklaratywny zbiór `LocalAction` (22 warianty), `__ui`, wiązania dwukierunkowe, `CollectionQuery`
na kolekcjach w przeglądarce i edycja Yjs. `open_from_list` i `switch_tab_warm` w Notatkach mają
p50 ok. 22-23 ms przy RTT bliskim zera, z czego ok. 15,6 ms to droga akcji przez Core
(`docs/robocze/notatki-n4/plan-n4.md`, R8h). Przy RTT 150-300 ms każde otwarcie notatki kosztuje
co najmniej RTT.

Dziś w Notatkach: otwarcie z listy (`open_note_here_handler`, `addons/notes/src/ui.rs`) zmienia karty
lokalnie, ale kończy się akcją `open_note`; aktywacja sąsiedniej karty też woła `open_note`
(`tab_activate_handler`, `ui_workspace.rs:727-745`); `PanelOpen` renderuje edytor na serwerze
(`restore_active_tab`, `ui.rs:1228-1256`). Edytor dostaje uchwyt przez stan addonu `ed.doc` wydany
przez `collab_open_v1` (`open_room`, `ui_workspace.rs:4034-4049`).

### 1.2 Cel

Nawigacja (otwarcie notatki, zmiana karty, przełączenie paneli, dialogi) bez rundy przez addon.
Dane, których przeglądarka nie ma, przychodzą z widocznym stanem ładowania. Addon deklaruje w kodzie
Rust, gdzie działa funkcja: `#[client]` w przeglądarce, `#[server]` w Core.

### 1.3 Poza zakresem

- Praca offline, retencja dokumentów i jakikolwiek magazyn przeglądarki (IndexedDB, Cache API,
  nowe klucze `localStorage`) dla danych addonu i modułów.
- Przeniesienie do przeglądarki autoryzacji, walidacji domenowej, SQL, sekretów, HTTP, LLM.
- Zmiana kontraktu kolekcji (§6.9), rewizji stanu (§6.4) i collab (§20) poza §2.
- Glue wasm-bindgen dla addonów; strona kliencka addonów C#.
- Zastąpienie `LocalAction`.
- `client.wasm` z paczek spoza drzewa i Worker - etap C.

### 1.4 Kryteria odbioru

Bez bramek pomiarowych i bez macierzy RTT. Odbiór pakietu = jego testy (§2.10, §9, K9-K14) plus:

- **Reguła jednej klatki** (§2.9): każda akcja lokalna, odcinek handlera `#[client]` i zastosowanie
  `ServerReply`/komunikatów UI mieści się w jednej klatce - ≤ 16 ms p95 czasu wątku głównego w
  `tests/e2e/addon-action-budget.spec.js` (Chromium i WebKit, release-fast, RTT 0, 3 przebiegi × 30
  próbek po 5 rozgrzewkowych). Paliwo odcinka i limit 50 ms (§4.4) to zabezpieczenie, nie cel.
- **Nawigacja bez rundy**: e2e sprawdza na poziomie ramek, że otwarcie notatki z listy, zmiana karty i
  dialogi Notatek nie wysyłają `Action` ani `ServerCall` przed pokazaniem chrome; dokument przychodzi
  ramkami collab (`Open` → `Opened`/`Hello`).
- **Budżety C.8** (`addon-action-budget.spec.js`) bez regresji.

## 2. Fundament: dokumenty collab, szkice, cykl życia

### 2.1 Zmiany na drucie

**`CollabFrame`** - wpisy w `wire-numbers.lock` po `CollabFrame.Reset = 34`:

```
CollabFrame.Open = 35
CollabFrame.Open.request_id = 1
CollabFrame.Open.addon_id = 2
CollabFrame.Open.panel_id = 3
CollabFrame.Open.panel_epoch = 4
CollabFrame.Open.doc_id = 5
CollabFrame.Open.want = 6
CollabFrame.Opened = 36
CollabFrame.Opened.request_id = 1
CollabFrame.Opened.handle = 2
CollabFrame.Opened.access = 3
CollabFrame.OpenRefused = 37
CollabFrame.OpenRefused.request_id = 1
CollabFrame.OpenRefused.reason = 2
CollabOpenRefusal.Unavailable = 0
CollabOpenRefusal.RateLimited = 1
CollabOpenRefusal.HandleLimit = 2
CollabOpenRefusal.Busy = 3
CollabOpenRefusal.Cancelled = 4
```

- `CollabOpenRefusal` rejestrowane w `ALL_WIRE_ENUMS` (`tentaflow-sdk-spec/src/protocol/ui/walk.rs:32`),
  warianty w `ALL_WIRE_UNIONS` jak pozostałe `CollabFrame`; bez tego `wire_numbers_are_append_only`
  ich nie widzi.
- `addon_id` w ramce, bo panel sesji jest kluczowany `(addon_id, panel_id)`. Magazyn nie jest polem:
  to jedyny `[[collab_store]]` addonu.
- `from_client()` (`tentaflow-sdk-spec/src/protocol/collab.rs:1004`) obejmuje `Open`; `Opened` i
  `OpenRefused` tylko od Core. Codec przeglądarki (`tentaflow-protocol-wasm/src/collab.rs:272`) i
  `collab/validate.rs:186`: nowy wariant w liście.
- Ręczne ścisłe dekodery (styl `wire_union.rs`, `wire_union.rs:174`).
- `request_id` jest ściśle rosnący na połączenie collab (nadaje `CollabClient`, zaczyna od 1 po każdym
  połączeniu, nowe połączenie przed 2^31). Core podnosi maksimum przy każdym rozpatrzonym `Open`, także
  odmówionym; `Open` z `request_id` ≤ maksimum jest ignorowane bez odpowiedzi. Core nie pamięta
  odpowiedzi już wysłanych (§2.2 "Rejestr").

Powody: `Unavailable` - dokument nie istnieje, brak dostępu, brak uprawnienia, brak potwierdzenia w
terminie, błąd ładowania pokoju, zamknięcie addonu; nierozróżnialne. `RateLimited` - limit tempa albo
limit oczekujących. `HandleLimit` - limit uchwytów połączenia. `Busy` - pokój pełny, tylko po
pozytywnym potwierdzeniu dostępu. `Cancelled` - panel / epoka już nie bieżące (w tym panele zamknięte
przez aktualizację addonu, §2.8). Żaden z nich nie zależy od dokumentu przed potwierdzeniem dostępu.

**`RichEditor` (0x0613)** - nowe opcjonalne pola (wpisy w `schema/data.rs` po kluczu 15,
`text_io.rs`, katalog §8 0x0613):

| klucz | pole | typ | znaczenie |
|---|---|---|---|
| 16 | `doc_id` | `Option<BindRef>` | id dokumentu do pokazania; tekst albo null |
| 17 | `writable` | `Option<BindRef>` | bool z kolekcji; null = elementu nie ma w kolekcji (jeszcze albo wcale) |
| 18 | `handles_path` | `Option<StatePath>` | mapa stanu addonu `doc_id → HandleEntry` (§2.4) |
| 19 | `version_map_path` | `Option<StatePath>` | korzeń mapy `__ui` kluczowanej `doc_id`; wersja porównywana = `<root>.<doc_id>` |
| 20 | `pending_title` | `Option<BindRef>` | tekst w miejscu tytułu do gotowości wpisu (`entry.ready`, §2.6 reguła 4) |
| 21 | `access_path` | `Option<StatePath>` | ścieżka `__ui`, pod którą renderer pisze `"write"`, `"read"` albo null: `granted` żywego uchwytu bieżącego dokumentu |
| 22 | `reissue_action_id` | `Option<String>` | akcja serwera, którą renderer woła z `{doc_ids: [..], nonce}` po uchwyt dla dokumentów, których przeglądarka nie może otworzyć sama (§2.4) |
| 23 | `creating_path` | `Option<StatePath>` | ścieżka `__ui` z id dokumentu, który właśnie tworzy akcja addonu; renderer nie wysyła dla niego `reissue` (§2.4 "Tworzenie") |
| 24 | `create_action_id` | `Option<String>` | akcja addonu tworząca dokument (`new_note`), której wynik kończy stan `creating` |

**`DocHistory` (0x0614)** - klucz 2 `doc_id: Option<BindRef>`, 3 `handles_path: Option<StatePath>`,
4 `version_map_path: Option<StatePath>`.

**Macierz walidacji** (typowana, `validate()` każdego komponentu; `walk.rs:1015-1021` dekoduje typowo
`RichEditor` - dochodzi `DocHistory::TAG`, żeby jego `validate` też działało przy walidacji drzewa):

| reguła | `RichEditor` | `DocHistory` |
|---|---|---|
| `doc_id` obecne ⇒ wymagane | `writable`, `handles_path`, `reissue_action_id` | `handles_path` |
| `version_map_path` | pod `__ui`; wyklucza `version_path` (pole opcjonalne) | pod `__ui`; gdy obecne, wymagane kodowaniem `version_path` (klucz 1) jest ignorowane, nie wykluczane |
| `pending_title`, `access_path` | tylko przy `doc_id`; `access_path` pod `__ui` | - |
| `reissue_action_id`, `create_action_id` | muszą być w `declared_actions` panelu (jak każde `*_action_id`) | - |
| `creating_path` | pod `__ui`; wymaga `create_action_id` i odwrotnie | - |
| bez `doc_id` | zachowanie dzisiejsze (`doc_path`, `version_path`) | zachowanie dzisiejsze |

Przy `doc_id` pole `doc_path` (wymagane kodowaniem) nie jest czytane.

**Bez zmian kodowania**: `PanelReset.reason` dostaje wartość `"addon_updated"`; `PanelError.code` =
`AddonUnloaded` (0x1F04). Codec wasm przekazuje dziś do JS z `PanelError` tylko `message`, a z
`PanelReset` tylko epokę (`tentaflow-protocol-wasm/src/lib.rs:1101-1115`); spec dodaje pola `code`
i `reason` do obiektów JS (bez zmiany bajtów).

### 2.2 Core: otwarcie dokumentu z przeglądarki

**Kolejność blokad** (zagnieżdżanie tylko w tę stronę, zgodnie z kodem): `S` sesja UI połączenia
(`ui_session`) → `O` rejestr otwarć połączenia (`collab::BrowserOpens`) → `R` wnętrze pokoju → `G`
brama uchwytu (`Handle::gate`) → `Q` kolejka collab połączenia (z księgą kontrolną). Kod już bierze `G`
pod `R` (`room.activate`, `room.rs:641-646`; `fx.close` przy instalacji, `room.rs:537-601`), zabrania
`R` pod `G` (`handles.rs:206-216`) i wstawia do `Q` pod `G` (odpowiedź na `Join` przez `while_open`,
`collab/mod.rs:540-549`; odpowiedzi połączenia, `ws_binary.rs:474-514`). Pod `Q` nie wolno brać `O`,
`R` ani `G`, także synchronicznie z odbudowy po przepełnieniu wywołanej z tych ścieżek (odbudowa niżej
nie bierze żadnej z nich; ponowne `Hello` robi osobne zadanie). Zamknięcie panelu bierze `S → O`.

**Lustro paneli w `O`.** `BrowserOpens` trzyma dla każdego `(addon_id, panel_id)` bieżącą epokę i jej
stan: `opening` (`PanelOpen` przyjęty, powłoki nie ma) albo `ready` (powłoka zatwierdzona). Lustro
odzwierciedla wyłącznie ZATWIERDZONY stan sesji: operacja sesji (przyjęcie `PanelOpen`, partia z
powłoką w `prepare_batch`, zamknięcie) zbiera zmiany lustra w liście lokalnej i stosuje je pod
`S → O` dopiero po swoim zatwierdzeniu; przywrócenie punktu kontrolnego (`state.restore`, błąd
późniejszego elementu partii albo limit rozmiaru, `host_functions/ui.rs:1420-1441`,
`ui_session.rs:1242-1257`) odrzuca listę, więc collab nigdy nie widzi przejściowego `ready`.
`PanelOpen` odrzucony po `open_panel` (`ui_channel.rs:191-211`: epoka istnieje od rejestracji, przed
uruchomieniem addonu; błąd startu, `PanelError`) usuwa wpis `opening` pod `S → O` w tej samej
operacji, która usuwa panel z sesji. Usunięcia
pod `S → O`: `PanelClose`, nowa epoka, `reset_panel` (także `collection_gap`,
`host_functions/ui.rs:852-860`), `close_all_panels` przy przepełnieniu, zamknięcie przez aktualizację
(§2.8), usunięcie sesji połączenia (lustro czyszczone w całości). Każde usunięcie woła
`close_panel_handles` (§2.3). Każde sprawdzenie "panel żywy" w collab czyta lustro pod `O`.

**Rejestr.** `BrowserOpens`: `high_request_id` (podnoszony przez każde przyjęte do rozpatrzenia `Open`,
także odmówione; `Open` z `request_id` ≤ `high_request_id` jest ignorowane), `pending: request_id →
{handle_id, panel, epoch}` (najwyżej 8), lustro paneli, kubeł tempa (20 `Open`/s, zryw 40, odmowy też).
`CollabClient` zaczyna od 1 na każdym połączeniu i otwiera nowe połączenie collab, zanim licznik
przekroczy 2^31. Rejestr nie pamięta odpowiedzi już wysłanych.

**Kroki** (`collab::open_from_browser`):

1. Kubeł tempa i `request_id` (wyżej). Pełny kubeł → `RateLimited`.
2. `open_gate` (uprawnienie `collab`, deklaracja, SQL lokalny, organizacja,
   `host_functions/collab.rs:251-268`), addon włączony i widoczny → inaczej `Unavailable` (nie zależy
   od dokumentu).
3. Pod `O`: panel w lustrze w stanie `ready` z tą epoką (inaczej `Cancelled`; addon w `updating` nie
   ma paneli w lustrze, §2.8, więc też `Cancelled`); `pending.len() < 8` (inaczej `RateLimited`);
   limit uchwytów połączenia (inaczej `HandleLimit`); rezerwacja wpisu `pending`; rejestracja uchwytu
   nieaktywnego (`handles.insert`, `room.add_handle` pod `R`) z `origin = Browser{request_id, panel,
   epoch}`, `requested = want`, `ceiling = want`, `published = false`. Uchwyt oczekujący `Browser` nie
   liczy się do `MAX_HANDLES_PER_ROOM`.
4. Po zwolnieniu `O`: `spawn_load` i `spawn_confirm`. Potwierdzenie startuje więc po istnieniu wpisu
   `pending` (dzisiejsze `open()` startuje je przed powrotem, `collab/mod.rs:435-443`; ścieżka
   przeglądarki ma osobne wejście).
5. `confirm_handle` (`hooks.rs:292-345`) dla `Browser`: bez wyjątku szkicu; odczytuje `allowed`
   (bez porównań), potem woła publikację.
6. **Publikacja** - jedna operacja `Room::publish_browser(handle, allowed)`, wołana pod `O` (wpis
   `pending` nadal istnieje i panel nadal `ready`, inaczej rozstrzygnięcie `Cancelled`). Kolejność
   sprawdzeń pod `R → G` jest ustalona i nie zależy od zapełnienia pokoju przed decyzją o dostępie:
   (a) uchwyt zamknięty → rozstrzygnięcie wg przyczyny zamknięcia; (b) `granted = min(allowed,
   ceiling)`, puste → zamknięcie bez ramek, `OpenRefused{Unavailable}`; (c) dopiero przy niepustym
   `granted` limit pokoju (`room.rs:625-627`, liczony pod trzymanym `R`), pełny → zamknięcie bez
   ramek, `OpenRefused{Busy}`. Pełny pokój bez dostępu daje więc `Unavailable`, nie `Busy`. Dalej:
   ustawienie `granted`, `published`, `active`, przejście do uczestników, i - NADAL POD `G` -
   wstawienie do `Q` (z zapisem długu w księdze) `Opened{request_id, handle, access = granted}`, a gdy
   dokument pokoju jest załadowany, także `Hello` i stanu. Dopiero potem zwolnienie `G`, `R`, usunięcie
   wpisu `pending` i zwolnienie `O`. Każde zamknięcie opublikowanego uchwytu (`restrict`, cofnięcie,
   zamknięcie panelu) bierze `G` (`Handle::close`, `handles.rs:200-204`), więc jego `Closed` trafia do
   `Q` po `Opened` i `Hello` publikacji. Pozostałe efekty (flush, `fx.unpublished`) idą po zwolnieniu
   blokad.
   **Zimny pokój:** gdy dokument nie jest załadowany, publikacja wstawia samo `Opened`, a `Hello`
   powstaje przy instalacji dokumentu (`room.rs:530-601`). Instalacja wstawia `Hello` każdego
   uczestnika do `Q` pod jego `G` (`while_open`, jak odpowiedź na `Join`), więc uchwyt zamknięty
   wcześniej nie dostaje `Hello` po `Closed`, a publikacja (która ustawia uczestnictwo pod `R`) jest
   zawsze przed instalacją albo po niej, nigdy w środku.
   Późniejsze sprawdzenia zapisu używają `granted` (`can_write`, `Hello.access`, `recheck_access`).

**Zamknięcie nieopublikowanego uchwytu.** Każda droga zamknięcia przechodzi przez `Effects::close`
(`room.rs:111-121`), a `close_where` / `handles()` obejmują uchwyty oczekujące (`room.rs:680-715`):
`recheck_access` / `restrict`, `close_unconfirmed`, nieudane ładowanie pokoju
(`collab/mod.rs:1418-1425`), `close_addon`, `drop_connection`. Dla uchwytu `Browser` z
`published = false` `Effects::close` NIE tworzy `Closed`, tylko dopisuje `(handle, przyczyna)` do
`fx.unpublished`. `apply` rozstrzyga je po zwolnieniu `R`/`G`: bierze `O` (albo używa `O` trzymanego
przez wołającego - `apply_with_opens(&mut OpensGuard, fx)` dla ścieżek, które już go mają) i zamienia
wpis `pending` na `OpenRefused`: `Cancelled` dla zamknięcia panelu, `Unavailable` dla każdej innej
przyczyny; `drop_connection` nic nie wysyła. Uchwyty opublikowane i `origin = Addon` dostają `Closed`
jak dziś. `Resync` nigdy nie dotyczy nieopublikowanych.

**`restrict` przed publikacją** (`CollabService::restrict`, `collab/mod.rs:1673-1685`, porównuje dziś
`h.access`): pod `R → G`, dla nieopublikowanego `Browser`: `allowed = None` → zamknięcie (`fx.unpublished`,
`Unavailable`); `allowed = Read` → `ceiling = Read`; `Write` → nic. Dla opublikowanego: porównanie z
`granted`. Ponieważ `ceiling` i `granted` zmieniają się tylko pod `G`, obniżenie trafia albo do
`min()` publikacji, albo zamyka opublikowany uchwyt `Write`.

**Księga kontrolna i przepełnienie kolejki collab.** Księga połączenia trzyma DŁUG ramek, których
utrata zatrzymałaby uzgadnianie, od zapisu (przed wstawieniem do `Q`, pod `Q`) do pobrania przez wątek
wysyłający:

- **odpowiedzi**: `Opened`, `OpenRefused` (`request_id` → ramka);
- **sloty uchwytów** (dowolne pochodzenie, `Browser` i `Addon`): każde wymagane `Hello` (pierwsze, po
  `Reset` przebudowanego dokumentu, `room.rs:1839-1851`, po odnowieniu klienta w `Join`, które nie
  zmienia `load_token`, `room.rs:761-778`) albo `Closed` uchwytu, który miał `Opened`/`Hello`.
  Slot żyje do pobrania ramki, także gdy uchwyt zniknął już z rejestru (`collab/mod.rs:1563-1568` usuwa
  go przed dostarczeniem `Closed`), więc nowy uchwyt nie zwalnia miejsca starego.
  `Closed{NotFound}` dla numerów, które nigdy nie miały uchwytu na tym połączeniu
  (`collab/mod.rs:1248-1263`), nie jest długiem: to odpowiedź na błąd przeglądarki, którą wolno zgubić.

**Wersje slotów.** Każdy zapis długu w slocie dostaje numer wersji (licznik połączenia). Nowe `Hello`
zastępuje dług `Hello` (wyższa wersja); `Closed` zastępuje każdy dług slotu i anuluje oczekujące
`rehello`. Pobranie ramki przez wątek wysyłający usuwa dług tylko, gdy wersja ramki równa się wersji
slotu; odbudowa i `rehello` też porównują wersję. Starsza ramka nie kasuje więc nowszego długu.

Księga, nie kolejka, jest źródłem odbudowy, więc obejmuje backlog czyszczony przez `reset`, ramkę
odrzuconą przez `push_batch` (`Overflow` przed wstawieniem, `handles.rs:382-400`) i resztę dostawy
pomijaną po przepełnieniu - zarówno w `deliver` (`collab/mod.rs:1540-1557`), jak i w `push_to`
(`collab/mod.rs:1231`, odpowiedzi połączenia); obie ścieżki wołają tę samą odbudowę.

Odbudowa po przepełnieniu, pod `Q` i bez `O`, `R`, `G` (bywa wywołana pod `G`):

1. kolejka czyszczona;
2. odpowiedzi z księgi - wstawiane ponownie w kolejności zapisu; sloty z `Closed` - wstawiane z
   bieżącą wersją;
3. sloty z długiem `Hello` → `(uchwyt, wersja)` dopisywane do zbioru `rehello` połączenia (klucz =
   uchwyt; wyższa wersja zastępuje niższą, więc ponowne przepełnienie nie mnoży wpisów); jeśli zadanie
   `rehello` połączenia nie jest zaplanowane, jest planowane (najwyżej jedno na połączenie);
4. `Resync` dla żywych uchwytów bez długu (jak dziś).

Zadanie `rehello` (osobne, nigdy synchronicznie w `deliver` ani `push_to`): dla każdego wpisu bierze
`R → G`; uchwyt zamknięty albo wersja slotu inna niż we wpisie (dług już zastąpiony) → pominięty;
inaczej świeże `Hello` (stan tylko gdy się mieści) do `Q` z nową wersją slotu. Każde kolejne
przepełnienie, przy którym dług `Hello` nadal istnieje, odbudowuje je ponownie, także w tej samej
generacji dokumentu. Klient w `awaitingHello` ignoruje `Resync` (`doc-store.js:215-235`), więc tylko
ten mechanizm odblokowuje go po utracie `Hello` (protokół §20, `ADDON_BINARY_PROTOCOL_v1.md:2091-2097`).

**Twardy limit księgi.** `COLLAB_CONTROL_MAX = 64` wpisów długu na połączenie ŁĄCZNIE: odpowiedzi
(także `RateLimited`) i wszystkie niepobrane sloty, w tym `Closed` uchwytów już usuniętych z rejestru.
Dług ponad limit = zamknięcie połączenia collab kodem 4009 `collab_control_overflow` (metryka, log bez
treści); przeglądarka łączy się ponownie i odzyskuje wpisy (§2.5). Brak historii ramek wysłanych.

**Termin.** `close_unconfirmed` (`room.rs:1600-1615`, 15 s) dla `Browser` = rozstrzygnięcie
`Unavailable`. Przeglądarka: §2.6 reguła 6.

### 2.3 Core: uchwyty wiązane z panelem

**Uchwyty `origin = Addon`** (`collab_open_v1`). Dziś epoka jest sprawdzana przed wejściem do handlera
(`ui_channel.rs:683-729`), host fn sprawdza stempel i bilet (`host_functions/collab.rs:67-90`), a
`collab::open` tylko połączenie i użytkownika (`collab/mod.rs:347-357`) - handler może więc otworzyć
uchwyt po zamknięciu panelu. Nowa reguła: rejestracja uchwytu `Addon` odbywa się pod `O` połączenia
stempla, ze sprawdzeniem lustra: stempel `Action` i `ServerCall` wymaga epoki w stanie `ready`
(`ServerCall` przechodzi ponadto to samo sprawdzenie lustra `ready` przy przyjęciu i przed startem,
§5.3), stempel `PanelOpen`
akceptuje swoją epokę w stanie `opening` albo `ready` (uchwyt otwierany w `on_panel_open` przed
rejestracją powłoki). Inaczej `collab_open_v1` zwraca `NotUiCall`. Rejestracja i zamknięcie panelu są
więc szeregowane przez `O`.

**Zamknięcie panelu.** `collab::close_panel_handles(connection, addon_id, panel_id)` pod `S → O`, wołane
przez `PanelClose`, nową epokę, `close_all_panels` (`ui_session.rs:1300-1326`) i aktualizację (§2.8):
usuwa panel z lustra; wpisy `pending` → `Cancelled`; opublikowane uchwyty `Browser` i wszystkie uchwyty
`Addon` tego panelu → `Closed{Expired}` (`doc-store.js:299-307`: dokument zostaje, czeka na nowy
uchwyt). Uchwyt `Addon` zarejestrowany pod `O` przed zamknięciem jest przez nie zamykany; po zamknięciu
nie da się go zarejestrować. `PanelOpen` wygaszony w kolejce (`QueueWaitExpired`, §5.3) sprząta
dokładnie jak inne odmowy otwarcia (`fail_panel_open`, `ui_channel.rs:300-335`): `PanelError` z
korelacją, potem `close_panel` epoki, czyli usunięcie z lustra i `close_panel_handles`.

### 2.4 Uchwyty wydane przez serwer: szkice i dokumenty spoza kolekcji

`HandleEntry` w mapie `handles_path` (stan addonu, pisze tylko serwer, wyłącznie w odpowiedzi na
akcję, więc tylko do połączenia stempla - uchwyt jest ważny tylko na nim):

- `{note_id, handle, nonce?}` - uchwyt wydany przez serwer;
- `{note_id, gone: true, nonce}` - ani czytelna notatka, ani szkic tego użytkownika (jedna odpowiedź);
- `{note_id, retry: true, nonce}` - serwer nie zdołał wydać uchwytu.

`nonce` (16 B losowe zakodowane jako 32 znaki hex, bo parametry akcji przechodzą przez JSON; nadaje
renderer w parametrach `reissue`) wiąże wpis z JEDNĄ próbą: renderer pamięta per `d` bieżącą próbę
`{nonce, panel_epoch}`. Wpis mapy jest brany pod uwagę (także przed `claim`) tylko, gdy jego `nonce`
równa się bieżącej próbie, a epoka panelu się nie zmieniła; spóźniony wynik poprzedniej próby nigdy
nie zastępuje bieżącego uchwytu - jeśli niesie inny numer uchwytu, renderer wysyła dla niego `Leave`.
Wpisy z `new_note` nie mają `nonce` i są brane tylko w stanie `creating` tego `d` (niżej). Wynik per dokument podróżuje WYŁĄCZNIE przez mapę: `ActionAck`
nie niesie wyniku handlera (`Ok(_)` → `ActionStatus::Ok`, `ui_channel.rs:739-771`; pola `ActionAck`,
`action.rs:280-293`).

**Stany id `d` w edytorze (pierwszeństwo od góry):**

| stan | warunek | edytor |
|---|---|---|
| `live` | wpis `DocStore` z żywym uchwytem po `Hello` | treść |
| `issued_waiting_hello` | `HandleEntry{handle}`, uchwyt zajęty (claim), bez `Hello` | ładowanie |
| `doc` | `writable` ≠ null | `Open(d, want)` (albo pokazanie istniejącego wpisu tego `d` z zapisem ≠ `clean`, §2.5) |
| `gone` | `HandleEntry{gone}` | "notatka niedostępna" |
| `retry` | `HandleEntry{retry}` albo lokalny stan `retry` (niżej) | "nie udało się otworzyć" + ponów |
| `creating` | `d` równe wartości `creating_path` | ładowanie, nic nie wysyła |
| `requesting` | `reissue` wysłane, brak odpowiedzi | ładowanie, nic nie wysyła |
| `awaiting` | żadne z powyższych | renderer wysyła `reissue` i przechodzi w `requesting` |

**Zajęcie uchwytu.** Gdy w mapie pojawia się `{handle}`, `DocEntry` zajmuje numer od razu
(`client.claim`, `collab-client.js:61`, `doc-store.js:197-200`), także przed `Hello`. UI i collab są
opróżniane przez niezależne zadania (`api/dashboard/ws_binary.rs:474-509`), więc `Hello` może przyjść
przed mapą - wtedy czeka w buforze ramek nieprzypisanych (`UNCLAIMED_MAX_FRAMES = 256`,
`UNCLAIMED_TTL_MS = 120 000`, `collab-client.js:21-23`) - albo po niej. Ta sama reguła dla `new_note`.

**Zainteresowanie dokumentem (jedna reguła dla `Open`, `reissue` i `new_note`).** Panel ma zbiór
`wanted` = {`d` pokazany w edytorze} ∪ {`d` wpisów, które muszą zachować uchwyt: niezapisane zmiany
(zapis `pending`, w tym szkic źródła `editing`/`saving`, §2.5)}. Każde żądanie uchwytu (`Open`, `reissue`, `new_note`)
zapamiętuje swoje `d`. Przy KAŻDEJ zmianie `doc_id` (lista, karta, link, graf / wyszukiwanie →
null, zamknięcie karty) zainteresowanie poprzednim `d` jest anulowane w tej samej klatce, chyba że
`d` zostaje w `wanted`. Odpowiedź, która później niesie uchwyt dla `d` spoza `wanted` - `Opened`,
wpis mapy `{handle}` z `reissue` (z bieżącym `nonce`) albo bez `nonce` z `new_note` - powoduje
natychmiastowe `Leave` tego uchwytu i `CollabClient.discard(handle)`: usunięcie wpisu z bufora ramek
nieprzypisanych (`collab-client.js:189-220` buforuje `Hello` z treścią dokumentu przed zajęciem
numeru) razem z ramkami, które przyjdą do `Leave`. Wyjątek: `d` wróciło do `wanted`, zanim odpowiedź
przyszła (użytkownik wrócił do karty) - żądanie w locie jest wtedy znowu "swoje" i jego uchwyt
zostaje przyjęty (deduplikacja: najwyżej jedno żądanie w locie na `d`). Dla `new_note` anulowanie
zainteresowania nie cofa utworzenia: uchwyt dostaje `Leave` jak przy zamknięciu karty szkicu, a
szkic albo notatka zostaje po stronie serwera. Bufor nieprzypisanych z TTL 120 s zostaje tylko
zabezpieczeniem dla numerów, których nikt nie zażądał.

**Przejścia `reissue`** (renderer wysyła akcję z dynamicznymi parametrami `{doc_ids, nonce}`, jak dziś
`link_action_id` z `{title}`; komunikaty wywołania przychodzą przed jego ackiem, bo ack idzie po nich tą
samą kolejką):

| ze stanu | zdarzenie | do stanu |
|---|---|---|
| `awaiting` | renderer wysyła `reissue_action_id({doc_ids, nonce})` | `requesting` (najwyżej jedno w locie na `d`) |
| `requesting` | ack `ok` i wpis mapy dla `d` z tym `nonce`: `{handle}` / `{gone}` / `{retry}` | `issued_waiting_hello` / `gone` / `retry` |
| `requesting` | ack `ok` bez wpisu z tym `nonce` | `retry` z jednym automatycznym ponowieniem po 1 s, potem ręczne |
| `requesting` | ack `rate_limited{retry_after_ms}` (pełny tor, `ui_channel.rs:635-649`, `ui_lanes.rs:221-223`) | ponowienie po `retry_after_ms` z nowym `nonce`, najwyżej 4 razy, potem `retry` ręczne |
| `requesting` | ack `error` (`InternalError`, `AddonTimeout`, `Unavailable` toru) | `retry` z jednym automatycznym ponowieniem po 1 s, potem ręczne |
| `requesting` | ack `rejected` `StalePanelEpoch` / `UnknownPanel` | `awaiting`, rozstrzygane ponownie po nowej powłoce (transport wpisu `none` do tego czasu) |
| `requesting` | inny `rejected` (np. `UnknownAction`) | `retry` ręczne |
| `requesting` | brak ack w `ACTION_ACK_TIMEOUT_MS` (30 s) | `retry` ręczne |
| `issued_waiting_hello` | `Hello` | `live` |
| `issued_waiting_hello` | `Closed` przed `Hello` | `awaiting` (jedno automatyczne ponowienie; drugie `Closed` przed `Hello` → `retry` ręczne) |
| `issued_waiting_hello` | 20 s bez `Hello` | `Leave` zajętego numeru, `retry` ręczne |
| `live` | `Closed{Expired}` / reconnect | `awaiting` przez odzyskanie po nowej powłoce (§2.5) |
| `live` | `Closed{Revoked}` | §2.5 "Cofnięcie" |

`doc` ma pierwszeństwo przed `gone`/`retry`: gdy dostęp wraca, element wraca do kolekcji.

**Tworzenie (`new_note`).** Dwie sekwencje tworzą notatkę pod wcześniej wydanym id `SP_NEW_ID`
(`ws.new_id`, `ui.rs:80`): "Nowa notatka" (`new_note_handler`, `ui_workspace.rs:627-633`) i "Utwórz" z
wiki-linku (`create_from_link`, `ui_links.rs:607-614`). Obie aktywują kartę, a dopiero potem wysyłają
`new_note`, a powiadomienia magazynu są synchroniczne (`state-store.js:1352-1364`) - renderer bez wpisu
mapy i bez elementu kolekcji wysłałby `reissue` przed `new_note`. `reissue` przeczytałby szkic, zanim
`new_note` zapisze `folder_id`, a pokój bierze pierwszy `create_row` i ignoruje kolejne
(`room.rs:628-631`), więc pierwszy zapis trafiłby poza wybrany folder. Reguła dla obu sekwencji:
po bramce wydanego id ("Jednorazowość `SP_NEW_ID`" niżej) mają `set_from(UI_NEW_SPENT,
bound(SP_NEW_ID))`, potem `set_from(UI_ED_CREATING, bound(SP_NEW_ID))` - oba PRZED `add_tab` - a
`RichEditor.creating_path = UI_ED_CREATING`, `create_action_id = "new_note"`.

**Wiązanie wyniku z wywołaniem.** Host panelu (`addon-app.js`) już zapisuje `intent` w oczekującym ack
(`addon-app.js:1387-1403`). Nowe API hosta przeglądarki (bez zmian na drucie), obok istniejącego
`onOutcome` akcji, które zostaje bez zmian:

- `ctx.onActionSent(create_action_id, cb)` - wołane z `{intent, panel_epoch}` PO `s.acks.set` i PRZED
  `sendRequestFrame`, więc wynik nie może wyprzedzić powiadomienia. Błąd budowy lub wysłania ramki
  przed `s.acks.set` (`addon-app.js:1380-1385`) nie woła `onActionSent`; renderer w `creating` ma wtedy
  własny limit `ACTION_ACK_TIMEOUT_MS` liczony od wejścia w `creating` (wiersz "brak wyniku" niżej).
- `ctx.onActionOutcome(intent, cb)` - wynik TEGO wywołania tymi samymi drogami co `onOutcome`: ack
  (`handleActionAck`), `no_ack` z timera i błąd transportu (`onActionFailure`), `addon-app.js:1395-1455`.
- Zmiana epoki panelu (`dropPendingAcks` nie raportuje wyniku) usuwa wszystkie subskrypcje
  `onActionSent` / `onActionOutcome` tego panelu; rozstrzyga wiersz "nowa epoka" niżej.

Wchodząc w `creating` dla `d`, renderer bierze pierwsze `onActionSent` dla `create_action_id` w bieżącej
epoce jako swoje i odtąd przyjmuje tylko wynik tego `intent`; wyniki innych wywołań (nakładające się
kliknięcia) i innych epok są ignorowane.

| zdarzenie w `creating` | wynik |
|---|---|
| wpis mapy `{handle}` dla `d` (bez `nonce`) | renderer czyści `creating_path`, `issued_waiting_hello` |
| wynik `ok` swojego `intent` bez wpisu dla `d` | czyści `creating_path`, `awaiting` → `reissue` |
| wynik `rate_limited` / `error` / `rejected` swojego `intent` (akcja nie wykonała się albo nie dokończyła) | czyści `creating_path`, `awaiting` → `reissue`; `note_reissue` otwiera szkic z `folder_id`, jeśli `new_note` zdążył go zapisać, inaczej bez folderu (a dla wiki-linku bez tytułu); nieudane kliknięcie widać przez `on_failure` toast |
| brak wyniku w `ACTION_ACK_TIMEOUT_MS` | jak wyżej |
| nowa epoka panelu (resync, reconnect) | czyści `creating_path`, rozstrzygnięcie po nowej powłoce; `note_reissue` używa zapisanego `folder_id` |

`new_note` zapisuje `folder_id` w tej samej instrukcji, która zajmuje szkic (`drafts::claim`,
"Rezerwacja a szkic" niżej), przed otwarciem pokoju, więc każde otwarcie po jego wykonaniu widzi
folder.

**Folder, gdy inna karta otworzyła pokój pierwsza.** `UI_TABS` jest w `localStorage`, więc karta B może
odtworzyć `d1` i zająć go (`claim(d1, None)`, krok 3) przed opóźnionym `new_note(d1, F)` z karty A.
Pokój bierze pierwszy `create_row` i ignoruje kolejne (`room.rs:628-631`), a `persist_queue` wykonuje
ten zapamiętany (`collab/mod.rs:2219-2226`), więc notatka powstałaby bez F. Odczyt folderu z
`note_drafts` w chwili zapisu nie wchodzi w grę: `create_row` wykonuje Core w przechwyconej transakcji
(`store.rs:385-399`, `storage_sql_exec.rs:816-849`), a wstawienie do replikowanego `notes` czytające
lokalne `note_drafts` to `MixedLocalAndReplicated` i odtwarzałoby się inaczej na każdym węźle. Dwie
małe zmiany:
1. **Core:** `Room::add_handle` zastępuje oczekujący `create_row` nowszym od tego samego użytkownika,
   dopóki wiersz nie powstał (`create_row` jeszcze w pokoju, `draft_owner == handle.user_id`); inni
   użytkownicy nie otwierają cudzego szkicu (krok 1-3 sprawdzają właściciela). Opóźniony
   `new_note(d1, F)` otwiera pokój z `create_row` z F, który zastępuje `create_row` bez folderu
   z karty B, jeśli B jeszcze nic nie zapisała. Zastąpienie odbywa się pod tym samym
   `room.first_write_lock()` co dzisiejsze sprawdzenie `parent_exists` i rejestracja
   (`collab/mod.rs:383-414`), więc nie wchodzi między pierwszy zapis a utworzenie wiersza.
2. **Notatki:** jeśli B zdążyła zapisać (notatka `d1` istnieje bez folderu), `new_note(d1, F)` dla
   notatki tego użytkownika otwiera ją jak krok 2 `note_reissue` i przenosi ją do F przez
   `folders::move_note` (`folders.rs:629-646`: właściciel, nie w koszu, `check_destination` dla F,
   nowy stempel `folder_ms`/`folder_by`) tylko wtedy, gdy folderu nikt jeszcze nie zmieniał: stempel
   folderu jest wciąż stemplem wstawienia, który `insert_note_stmt` nadaje jednakowo wszystkim polom
   (`db.rs:743-772`), czyli `folder_ms = content_ms AND folder_by = content_by`. Samo
   `folder_id IS NULL` nie odróżnia "nigdy nie miała folderu" od "użytkownik przeniósł ją z powrotem
   do korzenia"; każde przeniesienie podnosi `folder_ms` (`next_stamp`), więc warunek stempla tak.
   **Kolejność:** zapis B może wejść między odczyt Notatek a otwarcie pokoju (`new_note` zapisuje F w
   szkicu i nie widzi notatki, potem pierwsza partia B tworzy notatkę bez folderu, a `collab_open_v1`
   widzi już wiersz i pomija nowy `create_row`, `collab/mod.rs:387-411`, `2219-2227`). Dlatego
   `new_note(d1, F)` sprawdza wiersz notatki ponownie PO udanym otwarciu pokoju i stosuje tę samą
   regułę przeniesienia; przed otwarciem tylko wtedy, gdy notatka już istnieje. Po otwarciu pokój
   ma już `create_row` z F albo notatka istnieje - trzeciej możliwości nie ma.

**Jednorazowość `SP_NEW_ID`.** Niezmiennik: **kliknięcie tworzenia nigdy nie używa id, które
przeglądarka już włożyła do jakiejkolwiek karty.** Egzekwuje go przeglądarka (id zużywane lokalnie przed
`add_tab`, brak tworzenia bez niezużytego id), a serwer podpiera rezerwacją per panel, która nigdy nie
cofa się do wcześniejszego id.

Dlaczego przy źródle, a nie w przypadkach. Pierwsze id każdy panel dostaje w swojej powłoce
(`ui.rs:1205-1213`, `ui_workspace.rs:296-299`), następne wydaje `new_note`
(`ui_workspace.rs:4199-4204`); `SP_NEW_ID` jest stanem PANELU, odpowiedź akcji trafia tylko do
połączenia ze stempla (`host_functions/ui.rs:623-653`). Pełny tor odmawia, zanim handler ruszy
(`ui_lanes.rs:221-223`), więc po `rate_limited` `SP_NEW_ID` dalej wskazuje id już włożone do karty, a
`ListAdd` z istniejącym id wybiera istniejący element (`local-actions.js:195-198`, `703-708`). Karty
(`UI_TABS`, `UI_ACTIVE_TAB`) są utrwalane w `localStorage` pod kluczem bez epoki i bez id karty
przeglądarki (`ui_workspace.rs:422-431`, `addon-app.js:1307-1311`, `state-store.js:519-532`), więc
druga karta przeglądarki odtwarza szkic pierwszej, `drafts::is_open` sprawdza tylko właściciela
(`drafts.rs:45-60`), Core współdzieli istniejący pokój (`collab/mod.rs:1347-1355`), a treść wpisana
w drugiej karcie wraca do kolekcji pierwszej przez `fan_out` (`feed.rs:13-16`). Każda poprawka
"po stronie serwera, po fakcie" przegrywa z lokalnym `ListAdd`, który działa przed odpowiedzią.

**Przeglądarka (źródło niezmiennika).**
- Nowa ścieżka lokalna `UI_NEW_SPENT` (`__ui.ws.new_spent`, NIE w `persist`) - ostatnie id, które ten
  panel włożył do karty. Ścieżki spoza `persist` też przeżywają reconnect i resync, bo `UiState` panelu
  zostaje (`addon-app.js:249-252`, `741-760`); znacznik jest więc nieszkodliwy tylko dlatego, że bramka
  nigdy nie tworzy bez obecnego `SP_NEW_ID` (niżej).
- Obie sekwencje tworzenia ("Nowa notatka", `new_note_handler`, `ui_workspace.rs:627-633`; "Utwórz" z
  wiki-linku, `create_from_link`, `ui_links.rs:600-615`) mają bramkę jako KORZEŃ handlera, a dzisiejszą
  sekwencję w gałęzi. Walidator odrzuca `Sequence` zagnieżdżony w `Sequence`, także przez `Conditional`
  (`handler.rs:1113-1133`), a `Conditional` w korzeniu przekazuje gałęziom `inside_sequence = false`:
  ```
  conditional(is_falsy(SP_NEW_ID),
    then: refresh,
    else: conditional(equals_path(UI_NEW_SPENT, SP_NEW_ID),
      then: refresh,
      else: sequence[set_from(UI_NEW_SPENT, bound(SP_NEW_ID)),
                     set_from(UI_ED_CREATING, bound(SP_NEW_ID)),
                     add_tab, follow_active, ..., new_note]))
  refresh = backend_handler("new_id_refresh", [], &[UI_NEW_SPENT])   // tor serial
  ```
  Zewnętrzny warunek jest konieczny: bez `SP_NEW_ID` (np. nowa powłoka po reconnect, gdy zapis
  `TabRecord` się nie udał) porównanie `d1 != null` wybrałoby gałąź tworzenia, `set_from` i `add_tab`
  pominęłyby `null`, ale sekwencja szłaby dalej i `new_note` dostałby stare `UI_ACTIVE_TAB = d1`
  (`local-actions.js:655-663`, `694-708`; `ui_workspace.rs:627-633`). `equals_path` sprawdzane jest
  więc tylko przy obecnym id. Bramka wykonuje się synchronicznie przed `add_tab`. Toast nie jest
  w bramce: `toast` to `Command` wykonawcy, nie `LocalAction` (`local-actions.js:69-80`), więc
  wysyła go `new_id_refresh` (`notes.workspace.new_pending`, klucz we wszystkich pięciu locale) razem
  z patchem `SP_NEW_ID`.
- Panel wkłada do kart tylko id: istniejących notatek, szkiców przywróconych z `localStorage` i
  własnych `SP_NEW_ID`. Własne `SP_NEW_ID` zmienia się tylko na id świeżo wydane TEMU panelowi (reguły
  serwera niżej), a każde zużywa przed `add_tab`, więc jeden znacznik `UI_NEW_SPENT` wystarcza: id
  włożone do karty jest albo starszym `SP_NEW_ID` (serwer go już nie zaproponuje), albo bieżącym
  (bramka blokuje).
- Bramka wymaga porównania dwóch ścieżek: `StateCondition` (`tentaflow-sdk-spec/src/protocol/ui/
  validation.rs:192-205`) zna tylko porównanie z literałem. Dochodzą `EqualsPath = 4 { path = 1,
  other = 2: StatePath }` i `NotEqualsPath = 5` (wpisy w `wire-numbers.lock` po
  `StateCondition.NotEquals.value`, `:1381-1390`), walidacja ścieżek jak dla `path`, projekcja nazw
  `equals_path` / `not_equals_path` w codec wasm (`state_condition_to_js`,
  `tentaflow-protocol-wasm/src/lib.rs:2019`) i `evaluateCondition` w `local-actions.js:117-128`
  (nadal O(1)), `walk.rs:823-835` odwiedza OBIE ścieżki (`path`, `other`) jako `PathUse::Read`, C# i
  złote wektory. To dodatek addon → Core, którego stare addony nie wysyłają: bez
  podbicia `ADDON_WIRE_REV` ponad D11.

**Serwer (podpora: rezerwacja nigdy się nie cofa).**
- `TabRecord` (host KV `Ephemeral`, klucz `tab:<user_id>:<panel_epoch>`, `ui.rs:1025-1057`; epoki
  unikalne w procesie, `ui_session.rs:143-149`) dostaje pole `new_id` - bieżącą rezerwację panelu.
  `store_tab` zwraca `Result` (dziś `let _ = state_set(...)`), `load_tab` zwraca
  `Result<Option<TabRecord>>` zamiast ukrywać błąd odczytu za domyślnym rekordem (`ui.rs:1039-1049`).
- **Rezerwacja a szkic - dwa osobne cykle życia.** Dziś każde wydane id jest od razu wierszem
  `note_drafts` (`drafts::issue`, `drafts.rs:34-39`), a `drafts::expire` z ticka (`lib.rs:253`) usuwa
  wiersze starsze niż `DRAFT_TTL_SECS` = 7 dni (`drafts.rs:20`, `62-76`). Panel otwarty dłużej niż 7 dni
  z niewykorzystanym `SP_NEW_ID` przechodzi obie bramki i tworzy kartę id, którego szkic już nie
  istnieje: `UPDATE folder_id` trafia w 0 wierszy, `create_note_with_id` z wiki-linku zwraca
  `UnknownDraft` (`db.rs:843-847`), otwarcie szkicu nie znajduje dokumentu
  (`ui_workspace.rs:4104-4133`), a `reissue` kończy się `gone`. Wygaśnięcie nie może pytać "czy ten
  wiersz jest czyjąś żywą rezerwacją": rezerwacja leży w KV `Ephemeral` (nie da się jej złączyć w SQL
  ani sprawdzić w jednej instrukcji z `DELETE`), a addon nie dostaje zdarzenia zamknięcia panelu, więc
  nie zna żywych epok. Dlatego **niewykorzystana rezerwacja nie jest szkicem**:
  - `drafts::reserve(ctx)` tylko generuje id i NIE pisze `note_drafts`; `open_panel`, rotacja i
    odtworzenie rezerwacji używają go, a `drafts::issue` znika.
  - **Dowód wydania jedzie z id**, nie leży w stanie panelu. Id rezerwacji to
    `note_<32 hex losowe>_<8 hex t>_<16 hex tag>` (63 znaki, hex małymi literami, mieści się w `valid_note_id` ≤ 64,
    `ui.rs:1173-1179`), gdzie `t` = czas wydania (sekundy Unix, u32) z zegara węzła, a `tag` =
    pierwsze 8 bajtów HMAC-SHA256(klucz węzła, `user_id || 0x00 || losowe || t`). Klucz: 32 losowe
    bajty (`node::random_hex`) w nowej tabeli lokalnej `note_draft_key (id INTEGER PRIMARY KEY CHECK
    (id = 1), k TEXT NOT NULL)` (`[[local_table]]` w `manifest.toml`, nigdy w sync; tworzona
    `INSERT OR IGNORE` przy pierwszym użyciu, potem odczyt). `drafts::verify(ctx, d)` najpierw sprawdza
    dokładny kształt (długość 63, segmenty 32/8/16 hex) - `Mac::verify_truncated_left` przyjąłby też
    krótszy tag - potem tag porównaniem stałoczasowym (`verify_truncated_left`; zależności `hmac`,
    `sha2` z korzenia workspace) i zwraca `t`. Klucz i zegar są lokalne dla węzła, tak jak
    `note_drafts`. Dzięki temu "zajmij id, które serwer wydał TEMU użytkownikowi" nie zależy od
    `TabRecord`, epoki ani rotacji. Nadal nikt nie zajmie id cudzego ani zmyślonego i nie dowie się z
    odmowy, które id istnieją. `TabRecord.new_id` zostaje wskaźnikiem "które id panel ma teraz w
    `SP_NEW_ID`" dla rotacji.
  - **Tag nie odróżnia niezajętej rezerwacji od wygasłego szkicu** - wygaśnięcie usuwa wiersz razem z
    `folder_id`, a ponowne zajęcie bez folderu przeniosłoby pierwszy zapis poza wybrany folder
    (`insert_note_stmt`, `db.rs:743-762`, pisze `folder_id` z pokoju). Dwie reguły, bez tabeli
    nagrobków:
    1. **Zajęcie samym tagiem tylko w oknie TTL od wydania:** `now - t < DRAFT_TTL_SECS` (oraz
       `t <= now + 300` na wypadek zegara wydawcy przesuniętego do przodu). Każde dotknięcie szkicu
       odnawia `issued_at` i nigdy go nie cofa: `claim` zapisuje `MAX(now, t)` (przy konflikcie
       `MAX(note_drafts.issued_at, excluded.issued_at)`), a otwarcie w kroku 1 `note_reissue` robi
       `UPDATE note_drafts SET issued_at = MAX(issued_at, ?) WHERE id = ? AND user_id = ?` (tabela
       lokalna), więc każdy zapis daje `issued_at >= t`. Wygaśnięcie usuwa tylko wiersze z
       `issued_at < now - DRAFT_TTL_SECS - EXPIRE_MARGIN_SECS` (`EXPIRE_MARGIN_SECS` = 1 dzień, "Wygaśnięcie"
       niżej). Dowód: usunięcie w chwili `X` oznacza `X > issued_at + TTL + margines >= t + TTL +
       margines`; późniejsze zajęcie tagiem wymaga `now' - t < TTL`, czyli `now' < X - margines` -
       zegar musiałby cofnąć się o więcej niż margines. Margines wystarcza, bo zegar węzła cofa się o
       sekundy-minuty (NTP, ręczna korekta); cofnięcie większe niż 1 dzień jest poza zakresem, a
       najgorszy skutek to pusty szkic poza folderem (treść nie ginie: szkic z treścią jest już
       notatką i nie wygasa). Trwały niemalejący próg w stylu K12 (§12) nie jest potrzebny: margines
       jest poprawny dla każdego cofnięcia mniejszego niż on i nie wymaga nowego stanu. Szkic otwarty
       w karcie nie wygasa, dopóki karta go otwiera ponownie (reconnect, restart, przełączenie).
    2. **Zajęcie przez `TabRecord` bez limitu wieku:** gdy `d == TabRecord.new_id` własnej epoki
       (rezerwacja panelu otwartego dłużej niż TTL, przegląd 11), wiek się nie liczy. To jest
       bezpieczne, bo `TabRecord.new_id == d` oznacza, że `d` nigdy nie dostało folderu:
       `ensure_reservation` zapisuje rotację w `TabRecord` PRZED zajęciem (niżej), więc jedyne zajęcie
       z folderem (`new_note`) odbywa się, gdy rekord wskazuje już następne id, a zajęcia tagiem i z
       `new_id_refresh` niosą `folder = None`, które `COALESCE` zachowuje.
    Skutek: id zużyte w przeglądarce, niezajęte i starsze niż TTL, które nie jest już rezerwacją
    panelu (np. stare `SP_NEW_ID` po reconnect), kończy się `gone` dla pustej karty - nigdy nie
    miało uchwytu ani treści.
  - `drafts::claim(d, folder)` zamienia wydane id w szkic: najpierw `verify`, potem jedna instrukcja
    na tabeli lokalnej `INSERT INTO note_drafts (id, user_id, issued_at, folder_id) VALUES (?, ?,
    MAX(?, ?), ?) ON CONFLICT(id) DO UPDATE SET issued_at = MAX(note_drafts.issued_at, excluded.issued_at), folder_id =
    COALESCE(excluded.folder_id, note_drafts.folder_id) WHERE note_drafts.user_id = excluded.user_id`.
    Wymagane `rows_affected == 1`: konflikt z wierszem innego właściciela kończy się sukcesem SQL z 0
    wierszy i jest traktowany jak zły tag - `note_reissue` daje `{gone}`, `new_note` i
    `new_id_refresh` zwracają `fail(UnknownDraft)`, nic nie jest publikowane.
  - **Każda rotacja zajmuje id, które przesuwa:** `ensure_reservation` przy `spent == new_id`
    najpierw rezerwuje `n` i zapisuje `TabRecord.new_id = n`, potem woła `claim(spent, folder)` (zajęcie
    przez regułę 2 wyżej, sprawdzone przed zapisem rekordu; w `new_id_refresh` `folder = None`, bo id
    już zużyto lokalnie i karta istnieje), a publikuje dopiero po obu. Błąd zapisu rekordu = nic nie
    zajęte, nic nie opublikowane; błąd `claim` po zapisie rekordu = nic nie opublikowane, `spent`
    zostaje do zajęcia tagiem w oknie TTL, a następne odświeżenie oddaje `n` bez nowej rotacji. Rotacje nowej epoki i odtworzenia nie widzą
    poprzedniego id, więc nie mogą go zająć - te przypadki pokrywa tag: `note_reissue(d)` w nowej
    epoce zajmuje `d` sam (krok 3 niżej, w oknie TTL). Zajęcie w odświeżeniu jest
    konieczne dla rezerwacji starszej niż TTL (po rotacji tag już jej nie zajmie), a dla młodszej
    zakłada wiersz szkicu najwcześniej, jak się da; kolejność `new_id_refresh` / `note_reissue`
    niczego nie zmienia.
  - Wyścig z wygaśnięciem rozstrzyga sama instrukcja: `claim` ustawia `issued_at = now`, a `DELETE`
    wygaśnięcia jest warunkowy (`... AND issued_at < cutoff`, "Wygaśnięcie" niżej), więc po `claim`
    żaden przebieg `expire` nie usunie szkicu przez 7 dni, a `expire` przed `claim` nie ma czego usunąć,
    bo niezajęte id nie ma wiersza. Zapisy SQLite są szeregowane, więc trzeciej kolejności nie ma.
  - `claim` nie czyta `notes` (zapis lokalny czytający tabelę replikowaną to `MixedLocalAndReplicated`).
    Notatka o niezajętym id nie może powstać równolegle (bez wiersza nie ma uchwytu ani pokoju), a po
    zajęciu w innej karcie (krok 3 niżej) okno między odczytem notatki a `claim` może zostawić wiersz
    dla już istniejącej notatki; dlatego `is_open_stmt` NADAL czyta `notes` (sam `SELECT`, dozwolony),
    a taki wiersz jest martwy i wygasa po TTL.
  - TTL 7 dni liczy się więc od zajęcia, nie od wydania - dotyczy tylko porzuconych szkiców, czyli
    id, które ktoś włożył do karty. Niewykorzystane rezerwacje nie zostawiają w SQLite niczego, więc
    nie ma czego sprzątać po zamkniętych panelach.
  - Id rezerwacji sprzed migracji (bez tagu) żyją tylko w otwartych kartach przeglądarki; aktualizacja
    restartuje Core, więc panel dostaje nową powłokę z id z tagiem. Takie stare id zużyte, ale
    niezajęte, kończy się `gone` dla pustej karty bez treści (raz, przy aktualizacji).
- `open_panel` rezerwuje id (`drafts::reserve`), zapisuje je w `TabRecord.new_id` i dopiero potem wysyła powłokę z tym
  `SP_NEW_ID`; błąd zapisu = powłoka bez `SP_NEW_ID` (zewnętrzny warunek bramki kieruje każde
  kliknięcie do `new_id_refresh`, które przy braku rekordu odtwarza rezerwację) i błąd jak dziś.
- Jedna reguła `ensure_reservation(spent: Option<&str>)`, wołana przez `new_note(d)` (`spent = d`),
  `note_reissue(d)` (`spent = d`) i `new_id_refresh` (`spent` = `UI_NEW_SPENT` z `include_state`):
  - rekord jest i `new_id != spent` → bez zmiany (rezerwacja niezużyta); patch `SP_NEW_ID = new_id`
    tylko w `new_id_refresh` i w `new_note` (odzyskanie zgubionej publikacji po udanej rotacji);
  - rekord jest i `new_id == spent` → rotacja `drafts::reserve` i zapis `TabRecord.new_id`, potem
    `drafts::claim(spent, folder)` we wszystkich trzech wywołaniach (`new_id_refresh` z `folder =
    None`), a po obu patch `SP_NEW_ID`; drugie odświeżenie po udanej rotacji trafia w gałąź
    `new_id != spent` i pozostaje idempotentne;
  - brak rekordu (wyparcie `Ephemeral` przy limicie, `state_store.rs:67-71`) → odtworzenie: nowe id,
    nowy rekord (locale z `PanelOpenContext` niedostępny poza `open_panel`, więc `FALLBACK_LOCALE` jak
    dziś), patch `SP_NEW_ID`;
  - błąd odczytu albo zapisu rekordu → wywołanie przerywa się przed publikacją czegokolwiek:
    `note_reissue` zapisuje `{retry, nonce}`, `new_note` i `new_id_refresh` zwracają `fail`.
  Rezerwacja zmienia się więc tylko na świeżo wydane id i nigdy nie wraca do starszego; rotacja tylko
  przy `new_id == spent` nie unieważnia tworzenia już wysłanego pod niezużytą rezerwacją.
- `new_note(d)` dla otwartego szkicu użytkownika, który NIE jest rezerwacją panelu (np. wysłany
  przed utratą rekordu), tworzy notatkę `d` zwyczajnie - to otwarcie istniejącego szkicu, nie drugie
  użycie id; nie ma odpowiedzi `stale draft id`.
- Kolejność publikacji: jeden `StatePatch` w `one_message`, najpierw `SP_NEW_ID`, potem
  `ed.handles.<d>`; `one_message` zachowuje kolejność, Core przygotowuje i wycofuje paczkę w całości
  (`ui.rs:820-870`, `host_functions/ui.rs:1420-1433`), przeglądarka stosuje ją synchronicznie
  (`state-store.js:1010-1042`).
- Wszystkie karty przeglądarki jednego użytkownika dzielą jeden tor FIFO panelu (`ui_lanes.rs`), więc
  `new_note(d)` wysłany przed `new_id_refresh` jest wykonany przed nim.

**Odtworzenie w innej karcie jest nieszkodliwe.** Karta B otwierająca `d1` z `localStorage` robi
`reissue(d1)`; `d1` nie jest rezerwacją B, więc B nie rotuje. Jeśli A już zajęła `d1` (`new_note`
albo jej `reissue`), to zwykłe otwarcie istniejącego szkicu tego samego użytkownika (krok 1); jeśli
jeszcze nie, B zajmuje `d1` sama, bo tag należy do tego samego użytkownika (krok 3). W obu przypadkach
pokój jest współdzielony, a treść w obu kartach jest tą samą notatką - zamierzenie. Karta A ma
`UI_NEW_SPENT = SP_NEW_ID = d1`, więc następne "Nowa notatka" w A nie dotyka kart: `new_id_refresh`
z `spent = d1` rotuje rezerwację A (`new_id == d1`), a dopiero kolejne kliknięcie tworzy z nowym id.
Gdy rotacja w A już się udała, a jej publikacja zginęła, `new_id_refresh` oddaje bieżącą rezerwację
bez nowej rotacji.

**Zgubiona odpowiedź `new_id_refresh`.** `no_ack` ma `failed: false` (`addon-app.js:1395-1400`), więc
toast `on_failure` się nie pokaże, a toast `new_pending` wysyła sam handler. Bez odpowiedzi stan
przeglądarki się nie zmienia (bramka nadal kieruje do `new_id_refresh`), a `new_id_refresh` jest
idempotentne: drugie kliknięcie po udanej, lecz niedostarczonej rotacji dostaje tę samą bieżącą
rezerwację bez nowej rotacji, więc użytkownik nie utyka i nic nie trafia do kart. Odpowiedź ginie przy
utracie połączenia, którą pokazuje wskaźnik połączenia hosta, a reconnect przynosi nową powłokę z
własną rezerwacją. Spec nie dodaje osobnego komunikatu dla `no_ack`.

**Okno przed odpowiedzią.** Dopóki uchwyt `d` nie dotarł, `d` nie ma treści (edytor w
`creating`/`awaiting`/`requesting`/`issued_waiting_hello` nie przyjmuje edycji). Renderer ignoruje
wejście w `creating` dla `d`, które ma już wpis `DocStore` z uchwytem albo wpis mapy. Spec nie wprowadza
odmowy "pokój już istnieje": `collab_open_v1` otwiera istniejący pokój
(`host_functions/collab.rs:80-92`, `collab/mod.rs:1347-1355`) i jednorazowość nie zależy od tego.

**`note_reissue` w Notatkach** (tor `serial`; ≤ 16 id na wywołanie; każdy id dostaje wpis mapy z `nonce`
wywołania):

1. otwarty szkic tego użytkownika (`drafts::is_open`, `drafts.rs:42-55`) → dotknięcie `issued_at`
   (reguła 1, "Rezerwacja a szkic") → `open_room(..., draft = true)` z folderem szkicu (kolumna `note_drafts.folder_id TEXT NULL` w nowej migracji Notatek;
   `note_drafts` pozostaje `[[local_table]]`, `manifest.toml:288`; `new_note` zapisuje tam `UI_FOLDER`,
   a `db::create_row` sprawdza folder ponownie i pomija go, gdy nie należy już do użytkownika; gdy
   `d` jest rezerwacją `TabRecord.new_id` tej epoki albo rekordu brak, najpierw `ensure_reservation`
   i ten sam `StatePatch` `SP_NEW_ID` → `ed.handles.<d>`, "Jednorazowość `SP_NEW_ID`" wyżej) →
   `{handle}`;
2. notatka czytelna dla użytkownika (ten sam odczyt ACL co `on_collab_access`) → `collab_open_v1` z
   dostępem użytkownika → `{handle}`; to obejmuje notatki poza kolekcją (reset kolekcji ładuje
   najwyżej `COLLECTION_MAX_ITEMS = 10 000`, `feed.rs:553-555`, `collection.rs:21`);
3. id bez wiersza i bez notatki, które ten użytkownik może zająć: poprawny tag wydany w oknie TTL
   (`drafts::verify`, reguła 1) ALBO własna rezerwacja panelu `d == TabRecord.new_id` w dowolnym
   wieku (reguła 2, np. `new_note` odrzucony przez pełny tor w panelu otwartym dłużej niż TTL; wtedy
   najpierw `ensure_reservation`); zużyte w
   przeglądarce, ale niezajęte, np. `new_note` odrzucony przez pełny tor, a w międzyczasie rotacja
   przez `new_id_refresh`, nową epokę albo odtworzenie `TabRecord`) → `drafts::claim(d, None)` (z
   `rows_affected == 1`) i dalej jak w kroku 1;
4. inaczej `{gone}`; błąd wydania → `{retry}`.

**Zamknięcie karty i wygaśnięcie szkicu - bez `collab_revoke`** (zamyka wszystkie uchwyty
użytkownika dla dokumentu i odbiera dostęp do załączników, `host_functions/collab.rs:216-230`):

- Zamknięcie karty: `Backend.params` są statyczne (`backend_handler`, `notes/src/ui.rs:291-310`), więc
  sekwencja przycisku (`ui_workspace.rs:1931-1944`) zaczyna się od `set_from(UI_TAB_CLOSING,
  bound("__item.id"))` (`ui.rs:353-362`; element karty to `{id, kind}`, `ui.rs:379`), potem `ListRemove`,
  `follow_active`, `tab_activate_handler`, a na końcu `backend_handler("tab_close", [],
  &[UI_TAB_CLOSING])`. Serwer usuwa `handles.<id>`. Zniknięcie wpisu mapy dla dokumentu, który nie jest pokazany, sprawia, że
  `DocStore` zwalnia jego uchwyt dzisiejszą drogą `release` (najpierw zapis niezapisanych zmian,
  potem `Leave` tego jednego uchwytu, `doc-store.js:837-855`). Uchwyt zajęty bez `Hello`
  (`claimedHandle`, bez `this.handle`) jest zwalniany jawnym `Leave` numeru zajętego, bo `detachHandle`
  wysyła `Leave` tylko dla `this.handle` (`doc-store.js:196-211`). Inne karty i połączenia użytkownika
  nie są dotykane.
- **Migracja Notatek** (nowa): `ALTER TABLE note_drafts ADD COLUMN folder_id TEXT NULL`; `DELETE FROM
  note_drafts WHERE id IN (SELECT id FROM notes)` (wydane id istniejących notatek, `drafts.rs:42-50`);
  `CREATE TRIGGER note_drafts_spent AFTER INSERT ON notes BEGIN DELETE FROM note_drafts WHERE id =
  new.id; END`. Statement piszący `notes` (replikowane) uruchamia trigger piszący lokalne
  `note_drafts` - to jest dozwolone; odwrotnie (zapis lokalny czytający replikowane, także w
  podzapytaniu) host odrzuca jako `MixedLocalAndReplicated` (`storage_sql_exec.rs:515-581`, test
  `3281-3294`). Jednorazowe czyszczenie w migracji przechodzi przez `execute_batch` migratora
(`addon/migrations.rs:283-286`), nie przez autoryzator zapisów addonu; najbliższy wzór triggera to
`notes_view_legacy_ai` w `migrations/007_collab.sql:212-218`. Po
  migracji wiersz `note_drafts` istnieje co do zasady tylko dla szkicu bez notatki; `is_open_stmt`
  mimo to nadal czyta `notes` (martwy wiersz po wyścigu zajęcia w innej karcie, "Rezerwacja a szkic").
  Ta sama migracja tworzy lokalną `note_draft_key` (klucz tagu id).
- Wygaśnięcie (`drafts::expire`, dziś jeden `DELETE`, `drafts.rs:62-76`; SQL addonu nie zwraca wierszy
  z zapisu, `storage_sql_exec.rs:683-695`, `724-738`, `host_functions/sql.rs:192-195`): `SELECT id,
  user_id FROM note_drafts WHERE issued_at < ? LIMIT 256` (tylko tabela lokalna), dla każdego
  `DELETE FROM note_drafts WHERE id = ? AND user_id = ? AND issued_at < ?` (tylko tabela lokalna; próg
  w obu = `now - DRAFT_TTL_SECS - EXPIRE_MARGIN_SECS`, reguła 1 w "Rezerwacja a szkic") i przy
  `rows_affected == 1` usunięcie `handles.<id>` u tego użytkownika (`ui_render_cbor_to_v1` do jego
  otwartych paneli; zwolnienie uchwytu przez przeglądarkę jak wyżej). Pierwszy zapis ścigający się z
  wygaśnięciem rozstrzyga transakcja SQLite: albo trigger usunął wiersz przed `DELETE` wygaśnięcia
  (`rows_affected == 0`, nic się nie dzieje), albo wygaśnięcie było pierwsze, a pierwszy zapis i tak
  tworzy notatkę (`create_row` uchwytu szkicu) - wpis mapy znika, przeglądarka zapisuje zmiany i
  zwalnia uchwyt; notatka jest w kolekcji.
- Pierwszy zapis szkicu (`collab.created`) nie zmienia wpisu ani uchwytu.
- Mapa: najwyżej 64 wpisy; przy przekroczeniu serwer usuwa najstarsze `gone`/`retry`, potem wpisy
  dokumentów spoza `__ui.tabs` (z `include_state`).
- Wpis z martwym uchwytem jest dla renderera stanem wg tabeli, więc nieaktualna mapa nie blokuje
  otwarcia.

### 2.5 `DocStore`: tylko otwarty dokument

**Zakres pamięci (decyzja Q7).** Przeglądarka trzyma wyłącznie dokument Yjs notatki pokazanej w
edytorze (jeden na panel: `RichEditor` i `DocHistory` dzielą wpis) oraz wpisy z niezapisanymi
zmianami do ich zapisu albo do decyzji użytkownika. Do tego istniejące kolekcje replikowane (lista
notatek, N3a). Nie ma retencji, LRU ani "rezydentów"; nic nie trafia do magazynu przeglądarki.

**Klucz i panel.** Wpis kluczowany `(user_id, addon_id, doc_id)` (dziś `addon\0doc`,
`doc-store.js:822`). Wpis ma najwyżej jeden uchwyt i zapamiętuje panel,
do którego należy (panel uchwytu albo panel, w którym był pokazany).

**Bieżący dokument i odłożona wersja.** Wpis ma bieżący dokument (ten, który edytor pokazuje i który
synchronizuje się z Core) i najwyżej jedną odłożoną wersję. Rozdział już istnieje: `refuseSync`
odkłada odrzucony dokument do `syncRefused` i zaczyna świeży od Core (`doc-store.js:597-625`).

| wymiar bieżącego dokumentu | wartości | znaczenie |
|---|---|---|
| widoczność | `shown` / `hidden` | czy edytor panelu pokazuje ten `d` |
| transport | `live` (uchwyt po `Hello`) / `opening` (żądanie w locie albo uchwyt bez `Hello`) / `none` | stan uchwytu na bieżącym połączeniu |
| zapis | `clean` / `pending` | `pending` = niezapisane aktualizacje Yjs (`pending`, `doc-store.js:562-583`) albo szkic źródła w stanie `editing` / `saving` (`tf-rich-editor.js:757-777`, `886-899`; `doc-store.js:643-683`) - zwykłe pisanie, zapis bez decyzji użytkownika |

**Odłożona wersja** (`shelved`): `syncRefused`, szkic źródła w stanie `refused` albo niezapisane zmiany
po `Closed{Revoked}` / utracie możliwości zapisu (`gone`, `OpenRefused{Unavailable}`, zejście do
`Read`). Nie ma uchwytu ani transportu, NIGDY nie synchronizuje się sama i czeka na decyzję
użytkownika (przywróć przy odzyskanym `Write`, skopiuj, odrzuć - dzisiejsze `restoreSourceDraft` /
`discardRefused`). Jest widoczna na liście "niezapisane zmiany" panelu, także gdy notatka nie jest
pokazana. Odłożenie nie dotyka bieżącego dokumentu: ten może mieć zwykły uchwyt (np. jeden nowy
`Read` po obniżeniu dostępu, "Cofnięcie" niżej).

Odłożenie zachowuje dzisiejszą ochronę (`refuseSync`, `doc-store.js:592-605`): PIERWSZA wersja
odłożona nigdy nie jest nadpisywana - kolejna odmowa przed decyzją użytkownika nie tworzy drugiej.
Zostaje też dzisiejsza blokada edycji: dopóki istnieje wersja odłożona z `syncRefused`, bieżący
dokument nie jest edytowalny (`editable` / zapis wymagają `!syncRefused`, `doc-store.js:183-191`) aż do
decyzji użytkownika - bez tego druga odmowa zniszczyłaby nowe zmiany.
Gdy w chwili odłożenia istnieją niezapisane aktualizacje Yjs i szkic źródła, wersja odłożona
zachowuje OBIE części (dokument Yjs i tekst szkicu z jego `base`).

Wpis istnieje, dopóki `shown`, zapis `pending` albo ma wersję odłożoną. `wanted` (§2.4) = `shown` ∪
zapis `pending` - wersja odłożona sama nie trzyma uchwytu. Szkic źródła w `editing` / `saving`
trzyma uchwyt jak każda zmiana `pending`; tylko `refused` albo realna utrata możliwości zapisu
przenosi go do wersji odłożonej. **Aktualizacje Yjs i szkic źródła naraz:** szkic jest zapisywany
(`applySource` względem `base`) dopiero po `Saved` wszystkich aktualizacji Yjs wysłanych przed nim;
do tego czasu zostaje w `editing` (podgląd tylko do odczytu, jak dziś przy `saving`). Zapis szkicu
uruchamia DocStore, nie widok: po każdym `Saved` i po udanym `Join` po nowym `Hello` (odzyskanie;
`request()` odmawia `offline` przed `joined`, `doc-store.js:421-422`, `537-545`) wpis sprawdza, czy
szkic czeka, i zapisuje go także wtedy, gdy edytor jest już odpięty (`hidden`, wpis "bez
panelu" przejęty przez nową powłokę). Wpis jest
`clean` dopiero, gdy obie części są zapisane; konflikt `base` po zapisie Yjs daje dzisiejsze
`refused` (wersja odłożona), nigdy cichą utratę.

**Zmiana `doc_id`** (lista, karta, link, graf / wyszukiwanie → null, zamknięcie karty): w tej samej
klatce poprzedni wpis staje się `hidden` i jest odpinany od widoku, lokalny stan Awareness
czyszczony, a zainteresowanie anulowane wg §2.4. `hidden` + `clean` bez wersji odłożonej → `Leave` i
zniszczenie (`destroy()`, `doc-store.js:732-747`); `hidden` + `pending` → dzisiejsza droga `release`
(najpierw zapis, potem `Leave` tego jednego uchwytu, `doc-store.js:837-855`); `hidden` + `clean` z
wersją odłożoną → `Leave`, zostaje tylko wersja odłożona. Nowy dokument jest zawsze otwierany od nowa
(`Open` albo `reissue`, §2.4), także przy powrocie do karty opuszczonej przed chwilą. Wyjątek:
istniejący wpis tego samego `d` z zapisem `pending` zostaje pokazany ponownie zamiast nowego żądania
(istnieje i tak do zapisu, więc to nie retencja).

**Presja pamięci (wsteczne ciśnienie).** Wpisów z niezapisanymi zmianami nie ogranicza liczba
(niezapisanych zmian nie wolno porzucić). DocStore utrzymuje licznik `pendingBytes` = bajty
niezapisanych aktualizacji Yjs + tekst szkiców źródła + rozmiar wersji odłożonych, aktualizowany przy
KAŻDEJ zmianie: `localUpdate` (dodanie), `saved` (usunięcie potwierdzonych), `compact` (zastąpienie
scalonym), `refuseSync` (zerowanie `pending` bieżącego dokumentu i doliczenie wersji odłożonej,
`Y.encodeStateAsUpdate` raz przy odłożeniu), `discardRefused` / porzucenie szkicu (odjęcie),
`destroy()`, a dla szkicu źródła każda zmiana tekstu i stanu w `editSourceDraft` /
`saveSourceDraft` / `restoreSourceDraft` - liczona tam bezpośrednio, nie przez `notify()`, które
`editSourceDraft` woła tylko przy pojawieniu się albo zniknięciu szkicu (`doc-store.js:646-651`).
`PENDING_EDIT_MAX_BYTES = 16 MiB` albo 16 wpisów `hidden` z niezapisanymi zmianami to
próg, który WSTRZYMUJE nowe edycje (edytor pokazanego dokumentu tylko do odczytu z komunikatem
"zapisywanie zaległych zmian"; otwieranie i czytanie działa), a nie limit całej pamięci Yjs (dokument
pokazany i stan zapisany nie są liczone); poniżej 12 MiB i 12 wpisów edycja wraca. Stałe w jednym
miejscu (`doc-store.js`).

**Odzyskanie po reconnect.** Core zamyka wszystkie uchwyty połączenia (`collab/mod.rs:327-337`);
każdy bieżący dokument dostaje transport `none` (widoczność, zapis i wersje odłożone bez zmian),
przeglądarka robi resync panelu (`addon-app.js:320-330`). Odzyskanie zależy WYŁĄCZNIE od powłoki panelu
wpisu: bramka `Open` wymaga panelu w stanie `ready` w bieżącej epoce (§2.2 krok 3), a nie tego, że
panel pokazuje `d`. Po zastosowaniu nowej `PanelShell` panelu do kolejki odzyskiwania tego panelu
trafiają wszystkie jego wpisy z transportem `none` i (`shown` albo zapis `pending`): najpierw pokazany,
potem `pending` od najstarszej zmiany. Wersje odłożone nie są odzyskiwane. Kolejka:

- dokumenty z kolekcji → `Open(d, want)`, najwyżej 8 w locie (limit oczekujących Core, §2.2);
- dokumenty z uchwytem wydanym przez serwer (szkic, notatka spoza kolekcji) → `reissue` w paczkach po
  najwyżej 16 id (limit akcji, §2.4), jedna paczka w locie na panel, dalej §2.4;
- odzyskany uchwyt → `Hello` → `Join` z dotychczasowymi `priorClientIds` (`doc-store.js:524-537`);
  `hidden` + `pending` po `Saved` → `Leave` i zniszczenie (albo tylko wersja odłożona zostaje);
- `gone` / `OpenRefused{Unavailable}` dla wpisu z niezapisanymi zmianami → zmiany przechodzą do wersji
  odłożonej, bieżący dokument wg tabeli §2.4;
- pokazany wpis bez uchwytu jest tylko do odczytu z oznaczeniem "aktualizowanie" do `Hello`.

**Zamknięcie panelu ≠ koniec sesji.** Dwa różne zdarzenia:

- **Koniec sesji** (`endSession`, `doc-store.js:863-876`, wołane przez `ApiBinary.onSessionChange`,
  `api-binary-shim.js:293-301`: wylogowanie, inne logowanie, zastąpienie sesji) pozostaje
  BEZWARUNKOWYM wymazaniem: każdy wpis, niezapisane aktualizacje, szkice źródła i wersje odłożone
  znikają (`drop` → `destroy()`, `732-745`). Nic nie przechodzi między sesjami ani użytkownikami.
- **Świadome wylogowanie** (przycisk "Wyloguj" dashboardu) najpierw pyta: gdy DocStore ma
  niezapisane zmiany albo wersje odłożone, dialog pokazuje ich listę z wyborem "poczekaj na zapis"
  (dla `pending` z żywym uchwytem, do `Saved` aktualizacji Yjs ORAZ `Written` szkicu źródła -
  `Saved` potwierdza tylko aktualizacje Yjs, Markdown kończy `Written`, `doc-tasks.js:38-48` - albo
  10 s), "skopiuj treść" i "porzuć"; dopiero decyzja
  kończy sesję. Wylogowanie wymuszone (wygaśnięcie, inne logowanie, odwołanie sesji) nie ma tej
  chwili - wymazanie jest wtedy jedyną bezpieczną odpowiedzią. KAŻDA droga do ekranu logowania woła
  `endSession` (przez `notifySessionChanged`, `doc-store.js:874-876`): także odrzucenie uwierzytelnienia
  przy ponownym połączeniu po wygaśnięciu tokenu (`api-binary-shim.js:87-90` → `app.js:231-233`), które
  dziś pokazuje logowanie bez zakończenia sesji, więc dokumenty i wersje odłożone zostawały w pamięci.
  `notifySessionChanged` jest wołane PRZED usunięciem JWT (dziś `onAuthRejected` najpierw usuwa
  token), bo `teardown` panelu zapisuje `__ui` pod kluczem bieżącego użytkownika (`addon-app.js:72-83`).
- **Zamknięcie panelu** (nawigacja, inny addon, `teardown`, `addon-app.js:374-405`) kończy tylko panel.
  Sesja addonu w karcie przeglądarki jest jedna, więc między zamknięciem panelu a otwarciem
  następnego może nie być żadnego panelu. Wpisy `pending` zamykanego panelu przechodzą w tej samej
  sesji do DocStore strony (pamięć strony) jako "bez panelu", z kluczem (użytkownik, `addon_id`
  instancji). Przejmuje je wyłącznie następna powłoka tej samej instancji addonu W TEJ SAMEJ sesji, po
  utracie starego uchwytu (zamknięcie panelu zamyka uchwyty, §2.3), i tylko panel, który deklaruje
  `reissue_action_id` dla dokumentów spoza kolekcji (dla dokumentów z kolekcji wystarcza `Open`).
  Powłoka bez `reissue` dla szkicu → zmiany przechodzą do wersji odłożonej w tej sesji. Wpis "bez
  panelu" nie trzyma uchwytu i nie wysyła nic; podlega licznikowi wstecznego ciśnienia; koniec sesji
  go wymazuje.

**Cofnięcie i zmiana uprawnień.** Notatki zamykają przy obniżeniu dostępu wszystkie uchwyty
użytkownika dla dokumentu, także te z zachowanym odczytem (`revoke_user`,
`addons/notes/src/access.rs:253-270`). Reguła: po `Closed{Revoked}` niezapisane zmiany bieżącego
dokumentu przechodzą do wersji odłożonej (`refuseSync`, `doc-store.js:597-625`), a bieżący dokument
startuje od nowa i nie ma niezapisanych zmian. Wpis `hidden` bez wersji odłożonej jest niszczony
(`destroy()`, `732-747`). Dla wpisu `shown` renderer wykonuje DOKŁADNIE jedno odzyskanie bieżącego
dokumentu (utrata uchwytu kończy blokadę ponownej próby `Write`, §2.6 reguła 7): `Open` z `want` wg
bieżącego `writable` (po obniżeniu: jeden nowy uchwyt `Read`), gdy element jest w kolekcji, albo
`reissue`, gdy go nie ma; wersja odłożona nie jest wysyłana. Obie kolejności:

- delta kolekcji (`writable` false) przed `Closed`: uchwyt `Write` jeszcze żyje → edytor tylko do
  odczytu lokalnie; `Closed{Revoked}` → jedno `Open(d, Read)`;
- `Closed` przed deltą: jedno `Open(d, want)` wg dotychczasowego `writable`; jeśli wróci `Read` przy
  `want = Write`, blokada ponownego podniesienia obowiązuje dla tego uchwytu i tokenu; delta albo
  kolejna utrata uchwytu ją znosi.

Deduplikacja żądań w locie jest osobna: najwyżej jedno `Open` albo `reissue` w locie na dokument.

**Limity uchwytów.** `HandleLimit` (32 na połączenie, `handles.rs:45`) → czekanie na zwolnienie
uchwytu przez najstarszy wpis `hidden` + `pending` z transportem `live` (zapis w toku, `Saved`
oczekiwane), najwyżej 10 s, potem jedno ponowienie. Wersje odłożone nie mają uchwytu, więc nigdy nie
są tym, na co się czeka. Bez takiego wpisu albo po terminie - stan "nie udało się otworzyć" z
ręcznym ponowieniem. `Busy` (pokój) → stan "dokument zajęty" z ręcznym ponowieniem.

**Rozdzielczość dokumentu wspólna dla edytora i historii.** `DocStore.resolve(addonId, docId,
handlesMap)` zwraca ten sam wpis dla `RichEditor` i `DocHistory`. Historia woła `ListVersions` na
uchwycie wpisu (czeka, gdy wpis nie jest `live`). Przy zmianie `doc_id` renderer historii odpina
subskrypcję starej ścieżki wersji, wiąże `<version_map_path>.<nowy doc>` i zeruje lokalne `picked`
(`specialized-doc-history-renderer.js:83-93`). Id dokumentu musi spełniać gramatykę `PathSegment`;
inne id = porównanie wersji wyłączone (`valid_note_id` Notatek spełnia ją).

### 2.6 Renderer `RichEditor` (z `doc_id`)

Rozstrzygane przy każdej zmianie `doc_id`, `writable`, wpisu `handles_path.<d>`, stanu wpisu i
tokenu uprawnień.

1. Zmiana `d`: poprzedni wpis odpinany od widoku w tej samej klatce, widok czyszczony, pokazany
   `pending_title` i stan ładowania; `access_path` = null.
2. `d` null → stan pusty.
3. Stan wg tabeli §2.4. `doc`: `want = Write`, gdy `writable == true`, inaczej `Read`. Wpis `live`
   z `granted ≥ want` albo objęty blokadą podniesienia (reguła 7) → pokazany od razu; wpis bez
   żywego uchwytu → `Open(d, want)` zawsze (po reconnect przez odzyskanie, §2.5).
4. Gotowość: `pending_title` widoczny do `entry.ready` - przy `Hello` ze stanem od razu, przy `Hello`
   bez stanu do odpowiedzi na `Join` (`doc-store.js:490-505`); potem tytuł z Yjs. `access_path` =
   `granted` po `Hello` potwierdzającym żywy uchwyt dla wskazanego dokumentu.
   Samo `Opened` rezerwuje uchwyt. Jeśli nie nadejdzie `Hello`, pola edycji
   pozostają niedostępne i `access_path` pozostaje puste.
5. `OpenRefused{Unavailable}` → "notatka niedostępna". `Cancelled` → nic (panel się zmienił; transport
   `none`, ponowne rozstrzygnięcie po nowej powłoce, §2.5). `RateLimited` → ponowienia po 250 ms,
   500 ms, 1 s, 2 s; po czwartym stan "nie udało się otworzyć" z ręcznym ponowieniem. `HandleLimit`,
   `Busy` → §2.5.
6. Termin przeglądarki: `CollabClient` uzbraja `setTimeout` 20 s na żądanie (nie sprawdzanie przy
   kolejnej ramce); po nim stan jak po wyczerpaniu ponowień i anulowane zainteresowanie; spóźnione `Opened` → `Leave`
   i `discard` (§2.4 "Zainteresowanie").
7. **Blokada podniesienia.** Token uprawnień = obiekt elementu kolekcji dla `d` (magazyn podmienia
   obiekt przy każdej delcie elementu; elementy przeżywają nową powłokę, `collection-store.js:697-719`)
   albo `null`. Gdy `Open(d, Write)` zwróciło uchwyt `Read`, wpis zapamiętuje `upgradeBlocked =
   {handle, token}`. Blokuje to WYŁĄCZNIE kolejne `Open(d, Write)` w celu podniesienia ISTNIEJĄCEGO
   uchwytu `Read`, dopóki żyje ten uchwyt i token się nie zmienił. Utrata uchwytu (`Closed`,
   reconnect, zwolnienie) usuwa blokadę, więc odzyskanie (§2.5) nigdy nie jest zablokowane.
   **Podniesienie:** wpis `live` z uchwytem `Read`, gdy token się zmienia i `writable == true`, a
   blokady nie ma (albo dotyczyła starego tokenu): jedno `Open(d, Write)`, stary uchwyt `Read` żyje i
   pokazuje treść do odpowiedzi. `Opened{Write}` → `Hello` nowego uchwytu, wpis przechodzi na nowy
   uchwyt (`Join` z dotychczasowymi `priorClientIds`), stary dostaje `Leave`. `Opened{Read}` → nowy
   uchwyt dostaje `Leave`, wpis zostaje na starym, `upgradeBlocked = {stary uchwyt, nowy token}`.
   Odmowa → wpis zostaje na starym uchwycie, ta sama blokada. Uchwyt
   `Write` przy `writable` → false: tylko do odczytu lokalnie, Core zamknie go przez `recheck_access`.
   Niezapisane zmiany przy zejściu do `Read` - `refuseSync` (`doc-store.js:592-605`).
8. `Closed{Revoked}` → §2.5 "Cofnięcie".
9. Kolekcja niezaładowana daje `writable = null`, czyli `awaiting` → `reissue`, nigdy samodzielne
   "niedostępna". "Niedostępna" wyłącznie z `OpenRefused{Unavailable}` i `gone`.

Dyktowanie: dok widoczny tylko przy `granted = Write`; `dictation_disabled_reason` = `Match` na
`ws.stt_ready` ustawianym w `PanelShell.initial_state` i z ticku (`ui_workspace.rs:3383-3386`).

### 2.7 Notatki

Slot edytora renderowany raz, w powłoce. `doc_id` = `Match(on: __ui.active_tab, cases: [search →
null, graph → null], otherwise: Bound(__ui.active_tab))`; `writable` = `CollectionField(notes,
__ui.active_tab, can_write)`; `handles_path` = `ed.handles`; `version_map_path` = `UI_ED_VERSION`;
`pending_title` = `CollectionField(notes, __ui.active_tab, title)`; `access_path` = `__ui.ed_access`;
`reissue_action_id` = `note_reissue`; `creating_path` = `UI_ED_CREATING`; `create_action_id` = `new_note`. `DocHistory` dostaje te same `doc_id`, `handles_path`,
`version_map_path`.

**Widoczność historii** zależy od uprawnienia potwierdzonego przez otwarty dokument.
`TabItem.visible_when` w `Tabs` obserwuje `__ui.ed_access` aktywnego edytora lub odpowiedni
stan drugiego panelu. Karta Historia jest dostępna przy `write`. Po cofnięciu prawa zapisu
widok przełącza się na dostępną kartę. `RichEditor` i `DocHistory` jedynie odczytują
`handles_path`. Walidator K11 nadal wymaga lokalnej przestrzeni nazw dla pól, do których
komponenty zapisują, w tym dla wybranej wersji.

**Nagłówek i panel szczegółów** korzystają z odrębnych fragmentów. Po wybraniu notatki
`show_ctx` w kliencie WASM pobiera `note_ctx` na torze `latest`. Sprawdza identyfikator
aktywnej karty i stan dostępu także po odebraniu odpowiedzi. Porównuje fragmenty z już
zamontowanymi i zmienia wyłącznie te, które się różnią. Nagłówek trafia do
`ws-ed-meta-ctx` w odpowiednim panelu. Stały `ws-ctx` zawiera przycisk powrotu na telefonie,
pusty stan bez otwartej notatki oraz pasek kart. `Tabs.content_slot` wskazuje na
`ws-ctx-body`. Zmiana dokumentu zachowuje pasek i od razu ukrywa poprzednie szczegóły.

Warunkiem pokazania szczegółów jest zgodność identyfikatora fragmentu z `__ui.active_tab`
i `__ui.ctx_ready`. Dane folderu, projektu, powiązań oraz spisu treści mają ścieżki
`ctx.data.<id>.*`. Serwer publikuje jedną taką mapę. Spóźniona aktualizacja innego dokumentu
nie zasila bieżących pól. Jeśli usunie aktualny rekord, klient wycofuje gotowość i wznawia
odczyt. Komunikat o braku dostępu wymaga potwierdzenia dla wybranego identyfikatora.
Po zamknięciu ostatniej notatki klient zwalnia szczegóły i subskrypcję lokalnego grafu.
`watch_panel` obserwuje zmiany projektów, udostępnień i magazynu przez cały czas życia
panelu, również w trakcie nawigacji.

**Aktualizacje pól** korzystają z kolekcji `notes` i stanu dokumentu. Pierwszy zapis
szkicu uaktywnia kontrolki przez `ed.created.<id>` i `__ui.ctx_created`. Właściciel
udostępnionej notatki otrzymuje znacznik `recipients` zależny od liczby widocznych
odbiorców i pierwszych trzech awatarów. Służy wyłącznie do odświeżenia nagłówka.
Przypięcie i wpisanie tagu nie zmieniają tego znacznika.

Pole `tags` zawiera sumę tagów ręcznych i rozpoznanych w treści. Pierwsze
`explicit_tags` pozycji stanowi część ręczną. Brak licznika oznacza zero. Klient
obserwuje oba pola bieżącego wiersza. Ręczne tagi trafiają do `__ui.ctx_tags`.
Nagłówek korzysta z `__ui.meta_tags`, czyli pierwszych 12 tagów w porządku
alfabetycznym. Zmiana treści notatki dostarcza etykiety razem z wierszem kolekcji.
Serwer wysyła osobno tylko rewizję wyszukiwania. Jeśli w momencie otwarcia brakuje
wiersza, `note_ctx` dołącza etykiety po sprawdzeniu prawa odczytu. Zamknięcie
ostatniej notatki czyści oba pola.

`TagInput.Change` wskazuje dodany lub usunięty tag. `edit_tags` nakłada oczekujące
zmiany na najnowsze potwierdzone dane, a `commit_tags` wysyła je kolejno przez
`save_tag`. Serwer sprawdza prawo zapisu i stosuje pojedynczą zmianę do bieżących
właściwości notatki. Odrzucenie jednego tagu pozostawia pozostałe zmiany w kolejce.

| Przejście | Dziś | Cel |
|---|---|---|
| otwarcie z listy | zmiany kart + `open_note` | zmiany kart, edytor przez wiązanie; `note_ctx` (tor `latest`) tylko dla kontekstu i meta |
| wiki-link rozwiązany | `open_note_handler` + `open_note` | jak wyżej |
| wiki-link nierozwiązany | `open_link` | bez zmian (`wikilinks.rs:68-106`) |
| aktywacja karty | `open_note` | dokument poprzedniej karty zwalniany, nowej otwierany od nowa (§2.5); `note_ctx` przez kod klienta (§8) |
| zamknięcie karty | lokalnie | lokalnie + `tab_close` (§2.4) |
| zamknięcie ostatniej karty | `open_note` bez karty | `doc_id` null → stan pusty |
| graf / wyszukiwanie | edytor ukryty | `doc_id` null: dokument zwalniany (§2.5) |
| reload | `render_note` | edytor z `__ui.active_tab`; `note_ctx`; dokument spoza kolekcji / szkic przez `reissue` |
| nowa notatka | uchwyt w `ed.doc` | uchwyt w `ed.handles.<id>`, folder w `note_drafts.folder_id` |
| notatka spoza kolekcji (link, karta) | `open_note` | `awaiting` → `reissue` → uchwyt serwera |
| utrata dostępu / zmiana `can_write` | zamknięcie przez Core + `send_meta` | §2.5, §2.6 reguła 7 |
| przypięcie | literał `note_id` i `!pinned` (`ui_workspace.rs:3854`) | `Handler::Client` z `include_state: [__ui.active_tab]` (wartość z chwili zdarzenia, §3.2), serwer odwraca stan |

`note_ctx` i `note_reissue` zastępują `open_note` (zasada 3). Wszystkie zapisy zostają na serwerze.

### 2.8 Aktualizacja, wyłączenie, odinstalowanie, zamiana przy reconcile

Jedna procedura `swap_runtime(addon_id, kind)` dla `update_instance` (`addon/mod.rs:2495-2537`) i dla
zamiany przy reconcile z mesh (`unregister` → materializacja → rejestracja, `1968-1990`):

1. Pod `addon_op_lock`: stan `updating`; zapis listy (połączenie, panel) z otwartymi panelami addonu;
   zamknięcie tych paneli po stronie Core (`close_panel_handles` §2.3, sesje paneli usunięte).
2. Zamiana (DB, materializacja, rejestracja) jak dziś.
3. Wynik:
   - sukces albo udany rollback (stary runtime zarejestrowany) → stan `ready`, `PanelReset{reason:
     "addon_updated"}` do zapisanych paneli;
   - rejestracja nowego runtime nie powiodła się po zatwierdzeniu DB (`2533-2534`), rollback się
     nie powiódł (`2522-2528`) albo `upgrade_core` zawiódł po `COMMIT` (`lifecycle.rs:2333-2365`), a
     poprzednia wersja nie została faktycznie przywrócona → stan terminalny `runtime_failed` (w
     pamięci + `__node_status/<node>` = `runtime_failed`, widoczny w panelu administracyjnym); do
     zapisanych paneli `PanelError{AddonUnloaded}`; kolejne `PanelOpen` → `PanelError{AddonUnloaded}`;
     wyjście ze stanu tylko przez udaną rejestrację (restart, ponowna aktualizacja, reconcile).
4. Wyłączenie i odinstalowanie: krok 1, potem `PanelError{AddonUnloaded}` do zapisanych paneli.

**Zakres.** §2.8 dotyczy wyłącznie paneli i uchwytów wokół zamiany runtime. Sama aktualizacja,
rollback, reconcile z mesh, uruchamianie usług, konfiguracja i reguły sieciowe zostają jak dziś;
potwierdzone w przeglądach 19-24 defekty tych ścieżek (m.in. brak restartu usługi po reconcile z
mesh i po rollbacku, wyprowadzenie manifestu po zatrzymaniu starej instancji, nieodwracalna migracja
przy rollbacku) są w `LIFECYCLE-FINDINGS.md` jako osobny projekt (decyzja PM po przeglądzie 24).

**W trakcie `updating`:** `PanelOpen` czeka w Core na koniec stanu najwyżej 8 s (w pracy zadania toru,
mniej niż 20 s pracy w terminie otwarcia przeglądarki 30 s, §5.3), potem jest obsługiwany albo dostaje `PanelError{AddonUnloaded}`;
`Action` → ack `rejected AddonUnloaded`; `Open` → `OpenRefused{Cancelled}` od razu (panele addonu
zostały usunięte z lustra w kroku 1, więc §2.2 krok 3 daje `Cancelled` - jedna reguła dla obu
sekcji).

**Przeżycie przepełnienia.** `PanelReset` aktualizacji i terminalny `PanelError` muszą dotrzeć, choć
panel jest już usunięty z sesji (późniejsze `close_all_panels` go nie odtworzy,
`ui_session.rs:1300-1326`). `OutboxItem::is_host_answer` (`ui_session.rs:471-476`) obejmuje każde
`PanelReset` (dziś tylko `ActionAck` i `PanelError`), więc `reset_pending` (`540-556`) je zachowuje.

Dwa rodzaje `PanelError` (bez zmiany kodowania - `PanelError` nie ma epoki): **skorelowany** (koperta
z `correlation_id` = intencja `PanelOpen`, odpowiedź na to otwarcie) i **terminalny cyklu życia**
(bez `correlation_id`, kod `AddonUnloaded`, wysyłany przez §2.8 kroki 3-4). Kolejka scala wyłącznie
pozycje końcowe panelu: nowy `PanelReset` dla `(addon, panel)` zastępuje oczekujący `PanelReset` tego
panelu o niższej epoce; terminalny `PanelError` usuwa oczekujący `PanelReset` tego panelu i nie jest
zastępowany przez późniejszy reset. Skorelowanych `PanelError` scalanie nie dotyka (to zwykłe odpowiedzi
hosta).

**Limit pozycji zachowanych.** Liczba różnych `(addon, panel)` nie wynika z manifestów: `PanelOpen`
rejestruje podany `panel_id` przed uruchomieniem addonu, sprawdzając tylko dostępność addonu
(`ui_channel.rs:191-211`), a limit sesji liczy panele otwarte jednocześnie (`ui_session.rs:1441-1450`),
nie zamknięte. `reset_pending` trzyma odpowiedzi hosta poza zwykłą pojemnością kolejki
(`ui_session.rs:540-556`). Spec wprowadza więc własny, niezależny od K13 limit:
`UI_RETAINED_MAX = 64` pozycji zachowywanych poza pojemnością (pozycje końcowe po scaleniu i
skorelowane `PanelError`) na połączenie. Przekroczenie = zamknięcie połączenia WebSocket kodem 4010
`ui_retained_overflow` (metryka, log bez treści); przeglądarka łączy się ponownie i robi resync każdego
panelu, co zastępuje dostarczenie zachowanych pozycji (nowe połączenie nie ma paneli). Limit jest
częścią W2.

**Przypięcie generacji do wykonawcy.** Zadanie toru (`Action` i `PanelOpen`) zapamiętuje generację
addonu przy przyjęciu. `acquire_instance` (`addon/mod.rs:2862-2882`) dostaje
`expected_generation: Option<u64>`: wykonawca z innej generacji jest zwracany do puli i wywołanie
kończy się `AddonUnloaded`, zamiast budować wykonawcę w następnej generacji (dzisiejsza pętla
`GENERATION_RACE_RETRIES` dla tych wywołań nie przechodzi do nowej generacji). Sprawdzenie jest więc
na rzeczywistym wykonawcy (`4370-4381`), dla `run_action` i `run_panel_open` (`ui_channel.rs:340-343`).
Zimny start w `open_in_addon` (`ui_channel.rs:404-436`: `start_addon`, potem `call_panel_open`)
sprawdza generację przed `on_start` (start w innej generacji = `PanelError{AddonUnloaded}` bez
`on_start`) i ponownie na wykonawcy `call_panel_open`.

**Przeglądarka.** Dziś `PanelError` jest obsługiwany bez sprawdzenia intencji otwarcia
(`addon-app.js:650-675`). Nowa reguła: skorelowany `PanelError`, którego `correlation_id` nie jest
bieżącym `openIntent`, jest ignorowany (odpowiedź na stare otwarcie); terminalny (bez korelacji,
`code = AddonUnloaded`) kończy sesję panelu: `showError`
(`addon-app.js:1507-1512`) plus oznaczenie sesji `ended`, które wyłącza resync przy następnym
połączeniu (`onLifecycle`, `addon-app.js:320-330`) i zamyka wpisy `DocStore` panelu bez niezapisanych
zmian. `PanelReset` z `reason = "addon_updated"` → resync jak dziś.

### 2.9 Budżet jednej klatki

Pomiar czasu wątku głównego, nie RTT: `action-perf.js` (już mierzy akcje) dostaje odcinki kodu klienta
(`client-host.js`, od wejścia do eksportu do zastosowania jego efektów) i zastosowanie `ServerReply`.
`addon-action-budget.spec.js` sprawdza ≤ 16 ms p95 dla: lokalnego odpięcia widoku przy otwarciu
notatki z listy (klik → odpięcie poprzedniego dokumentu i stan ładowania), zmiany karty, dialogu
Notatek, odcinka `show_ctx`, zastosowania odpowiedzi `note_ctx` i zastosowania `Hello` (wczytanie
stanu Yjs do edytora). Przekroczenie = błąd testu. Osobną liczbą, raportowaną obok i nigdy nie
sumowaną z odpięciem, jest **pełne otwarcie** (klik → treść widoczna po `Hello`), mierzone na tym
samym stanowisku dla notatki 10 KB i 200 KB; nie jest bramką, ale raport pakietu podaje obie liczby,
żeby "lokalne odpięcie" nie udawało pełnego otwarcia. Pomiary RTT nie są częścią odbioru.

### 2.10 Testy fundamentu (zasada 10)

Kontrakt: wektory złote nowych ramek collab, `RichEditor` 16-24, `DocHistory` 2-4; test odrzucenia
nieznanego klucza dla ramek collab; `wire_numbers_are_append_only` (po rejestracji w `ALL_WIRE_ENUMS`).

Bezpieczeństwo:
- `Open` dokumentu nieistniejącego i istniejącego bez dostępu → identyczny ciąg ramek;
- nieudane ładowanie pokoju, `close_addon` i cofnięcie w trakcie potwierdzenia → `OpenRefused`, nigdy
  `Closed` ani `Resync` dla nieopublikowanego uchwytu;
- `Open` id szkicu przez właściciela → `Unavailable`;
- `Open` bez uprawnienia / w starej epoce / dla panelu bez powłoki → odmowa bez rejestracji;
- obniżenie do `Read` w trakcie potwierdzenia `Write` → `Opened{Read}`, zapis odrzucany;
- walidacja drzewa odrzuca `DocHistory` z `doc_id` bez `handles_path`.

Algorytmy i regresje:
- przepełnienie wywołane przez KAŻDĄ z czterech ramek uzgadniania z osobna (`OpenRefused`, `Opened`,
  pierwsze `Hello`, `Closed` jako ramka odrzucona przez `push_batch`), oraz z ramką uzgadniania w
  backlogu i w pominiętej reszcie dostawy → przeglądarka kończy w stanie zgodnym z Core (w tym
  `Opened` wysłane + `Hello` przepełnia → świeże `Hello`, nie `Resync`);
- zatrzymany odbiorca: test Core nie opróżnia `CollabOutbox` (wstrzymanie samego odbiornika TCP nie
  wystarcza, bo kolejka transportu mieści 256 ramek, `ws_binary.rs:37`); 100 `Open` → zamknięcie 4009
  po 64 długach odpowiedzi; po ponownym połączeniu wszystkie wpisy odzyskane;
- utrata `Hello` po `Reset` przebudowanego dokumentu i `Hello` uchwytu `Addon` → `rehello`, klient
  wychodzi z `awaitingHello`; drugie przepełnienie w trakcie odbudowy → jedno zadanie, jedno `Hello`
  na uchwyt;
- partia z powłoką wycofana przez błąd późniejszego elementu i `collection_gap` → `Open` w tej epoce
  dostaje `Cancelled`;
- przeglądarka: atomowy `Batch` `PanelShell` + `StateSnapshot` przy `awaitingShell` → panel
  otwarty bez resync; `initial_state {items: []}` + `StatePatch` 0→1 `append_array` → przyjęte;
  powłoka z epoką 1 po restarcie Core przy zapamiętanej epoce 120 → przyjęta; ten sam `Batch` z
  błędnym drugim elementem albo z obcą intencją → nic nie jest zatwierdzone, resync albo odrzucenie;
- `restrict` równolegle z publikacją → `Opened` (i `Hello`) zawsze przed `Closed`; 200 `Open` w 20 s przy normalnym odbiorcy →
  każde dostaje odpowiedź;
- kolejność blokad: publikacja równolegle z zamknięciem panelu, instalacją dokumentu pokoju i
  `restrict` (test z wieloma wątkami, bez zakleszczenia, `Closed` zawsze po `Opened`);
- `collab_open_v1` z handlera, którego panel zamknięto w trakcie → `NotUiCall`, brak żywego uchwytu;
  `collab_open_v1` w `on_panel_open` przed rejestracją powłoki → działa;
- oczekujące uchwyty `Browser` nie zapełniają pokoju;
- aktualizacja: brak `PanelReset` przed końcem rejestracji; zadanie przyjęte przed zamianą →
  `AddonUnloaded` na wykonawcy nowej generacji; zimny start w innej generacji → bez `on_start`;
  `PanelReset` przeżywa przepełnienie `UiOutbox` i jest scalany per panel; nieudana rejestracja →
  `runtime_failed` i `PanelError`;
- `DocStore`: zmiana karty zwalnia poprzedni dokument (`Leave`), powrót otwiera go od nowa; wpis z
  niezapisanymi zmianami zostaje (`hidden` + `pending`) do `Saved`, potem `Leave`; edycja A, przejście
  na B, utrata połączenia przed `Saved(A)` → po nowej powłoce A odzyskane i zapisane, choć żadna
  powłoka go nie pokazuje; reconnect z 12 wpisami `pending` → najwyżej 8 `Open` naraz, wpisy szkiców
  w paczkach `reissue` po 16, wszystkie zapisane i zwolnione; `Opened` / wpis mapy dla `d`
  porzuconego przed odpowiedzią (także `new_note`) → `Leave`, a buforowane `Hello` z treścią usunięte;
  powrót do `d` przed odpowiedzią → uchwyt przyjęty; `HandleLimit` przy samych wersjach odłożonych →
  "nie udało się otworzyć" bez czekania; powyżej `PENDING_EDIT_MAX_BYTES` edycja wstrzymana, licznik
  zgodny po `saved`, `compact`, `refuseSync` i `discardRefused`; pisanie w trybie źródła trzyma uchwyt
  i zapisuje szkic po `Saved` aktualizacji Yjs; obniżenie `Write` → `Read` z niezapisanymi zmianami →
  zmiany odłożone, pokazany dokument dostaje jeden nowy uchwyt `Read`, wersja odłożona nic nie wysyła;
  zamknięcie panelu z wpisem `pending` i otwarcie tej samej instancji w tej samej sesji → zmiany
  zapisane; koniec sesji (inny użytkownik, zastąpienie sesji) → DocStore pusty, także wersje
  odłożone; świadome wylogowanie z niezapisanymi zmianami → dialog przed końcem sesji; wygaśnięcie
  tokenu w trakcie ponownego łączenia (`auth-rejected`) → ekran logowania i pusty DocStore; wpis z niezapisanymi zmianami
  po ostatnim udanym `Write`, reconnect bez zmiany kolekcji → odzyskany z `Write`; obie kolejności
  delta / `Closed{Revoked}` → dokładnie jedno ponowne otwarcie; po zamknięciu wszystkich kart
  `DocStore` jest pusty; żaden zapis do IndexedDB, Cache API ani nowych kluczy `localStorage`;
- pełny pokój bez dostępu i pusty pokój bez dostępu → ten sam `OpenRefused{Unavailable}` (w teście
  nierozróżnialności odmów);
- zatrzymany odbiorca, powtarzane `Open` tego samego dokumentu i zamknięcie każdego uchwytu PRZEZ CORE
  (`restrict` z odmową albo `close_panel_handles`; `Leave` przeglądarki usuwa uchwyt bez `Closed`,
  `collab/mod.rs:581-589`, więc nie tworzy długu) → najwyżej 64 długi łącznie ze slotami `Closed`
  usuniętych uchwytów, potem 4009; `Closed{NotFound}` nie zajmuje księgi;
- starsza ramka `Hello` pobrana po zapisie nowszego długu nie kasuje go; `Hello` po odnowieniu klienta
  w `Join` (ten sam `load_token`) odbudowane po przepełnieniu, także dwukrotnie;
- przepełnienie z `push_to` (odpowiedź połączenia) → ta sama odbudowa;
- 4010: test Core nie opróżnia `UiOutbox`, zapełnia go ponad `UI_OUTBOX_CAPACITY = 1024`
  (`ui_session.rs:100`), żeby faktycznie zadziałało `reset_pending`, i powtarza otwarcie / zamknięcie
  70 różnych paneli z kolejnymi przepełnieniami → 65. pozycja zachowana poza pojemnością = 4010 i resync;
- "Nowa notatka" w folderze: brak `reissue` przed `new_note`, pierwszy zapis tworzy notatkę w
  wybranym folderze; `new_note` z ackiem `rate_limited` → `reissue`, notatka otwarta;
- regresja: `new_note` `rate_limited` → `reissue` szkicu → druga "Nowa notatka" → dwa RÓŻNE id, dwa
  pokoje, treść wpisana w drugą nie pojawia się w pierwszej; to samo dla "Utwórz" z wiki-linku;
- regresja dwóch kart przeglądarki jednego użytkownika (wspólny `localStorage`): A dostaje `d1`,
  "Nowa notatka" `rate_limited`, odzyskanie zajmuje `d1` (`claim` udany), a dopiero potem kończy się
  `retry` (np. błąd otwarcia pokoju); B otwiera się z `d2` i odtwarza `d1`, `reissue(d1)` w B bez
  rotacji otwiera szkic, użytkownik pisze w B; wariant bez zajęcia w A: `reissue(d1)` w B zajmuje
  `d1` przez tag i otwiera go; następne "Nowa notatka" w A nie zmienia kart
  (bramka, `new_id_refresh`), kolejne tworzy notatkę o id różnym od `d1` i `d2`, a treść z B jest tylko
  w `d1`;
- utracona publikacja rotacji → `new_id_refresh` zwraca bieżącą rezerwację bez nowej rotacji;
  usunięty `TabRecord` → odtworzenie rezerwacji przed publikacją uchwytu; błąd zapisu rekordu → brak
  uchwytu `d`;
- regresja kolejności odzyskania (SQLite ze wszystkimi migracjami): `new_note(d1)` odrzucony przez
  pełny tor przed handlerem, potem obie kolejności - `note_reissue(d1)` → `new_id_refresh(d1)` oraz
  `new_id_refresh(d1)` (zapis rotacji do `d2` w `TabRecord`, potem `claim(d1)`) → `note_reissue(d1)` - dają otwarty szkic
  `d1`, rezerwację `d2` i żadnego `gone`; to samo, gdy pierwsze `note_reissue` też dostało
  `rate_limited`; reconnect między odrzuconym `new_note(d1)` a `note_reissue(d1)` (nowa epoka, inna
  rezerwacja) → `d1` zajęte przez tag i otwarte; id z cudzym albo zmyślonym tagiem → `gone`;
  konflikt właściciela w `claim` (0 wierszy) → `gone` / `fail`, brak publikacji; tag skrócony albo
  wydłużony (inna długość segmentu) → odmowa przed `verify_truncated_left`;
- regresja cofnięcia zegara: szkic `d1` usunięty przez `expire` (próg z marginesem), zegar cofnięty
  o 120 s, restart Core, przywrócona karta `d1` → `gone`, żadna notatka poza F; każdy zapis
  `issued_at` (`claim`, dotknięcie) daje `issued_at >= t` i nigdy nie maleje;
- regresja drugiej karty: A tworzy `d1` w F z opóźnionym `new_note`, B odtwarza `d1` i zajmuje go
  pierwsza → (a) B nic nie zapisała: `new_note(d1, F)` zastępuje `create_row`, pierwszy zapis tworzy
  notatkę w F; (b) B zapisała pierwsza: `new_note(d1, F)` przenosi notatkę do F; (b') partia B
  zatwierdzona między odczytem w `new_note` a otwarciem pokoju → kontrola po otwarciu przenosi do F;
  (c) użytkownik przeniósł notatkę ręcznie (także z powrotem do korzenia) przed `new_note`: folder nie
  jest nadpisany; notatka w koszu albo F usunięty → bez przeniesienia; drugi użytkownik nie zastępuje
  `create_row`;
- regresja TTL + restart (SQLite ze wszystkimi migracjami, `insert_note_stmt`): szkic `d1` zajęty w
  folderze F, otwarty ponownie w dniu 6 (dotyka `issued_at`), potem bez otwarcia ponad TTL,
  `expire`, restart Core, przywrócona karta `d1` → `note_reissue(d1)` daje `gone` (tag starszy niż
  TTL), żaden zapis nie tworzy notatki poza F; wariant: otwieranie co kilka dni przez 3 tygodnie →
  szkic żyje i pierwszy zapis tworzy notatkę w F; rezerwacja panelu otwartego ponad TTL (reguła 2)
  nadal tworzy notatkę w wybranym folderze; błąd `claim` po zapisie rotacji → brak publikacji, `d1`
  zajmowalne tagiem w oknie TTL;
- regresja TTL (SQLite ze wszystkimi migracjami Notatek + migracją §2.4): panel z niewykorzystaną
  rezerwacją `d1`, zegar przesunięty o więcej niż `DRAFT_TTL_SECS`, `drafts::expire` uruchomione →
  "Nowa notatka" w folderze tworzy notatkę `d1` w tym folderze, a "Utwórz" z wiki-linku tworzy notatkę
  z tytułem linku (bez `UnknownDraft`, bez `gone`); wyścig `claim` / `expire` (`expire` wybrał
  kandydata, `claim` przed jego `DELETE`) → szkic zostaje; zajęty i porzucony szkic po TTL nadal
  wygasa;
- regresja reconnect (prawdziwe `UiState`, `StateStore`, `LocalActionExecutor`): panel zużył `d1`,
  `d1` zostaje aktywną kartą, reconnect z zachowanym `UI_NEW_SPENT = d1`, zapis `TabRecord` w
  `open_panel` nieudany → powłoka bez `SP_NEW_ID`; "Nowa notatka" i "Utwórz" z wiki-linku nie zmieniają
  kart i nie wysyłają `new_note`, tylko `new_id_refresh`; po odtworzonej rezerwacji następne kliknięcie
  tworzy notatkę o id różnym od `d1`;
- nakładające się kliknięcia "Nowa notatka": `creating` bierze wynik tylko swojego `intent`;
- `reissue`: spóźniony wpis poprzedniego `nonce` nie zastępuje bieżącego uchwytu;
- `reissue`: mapa przed `Hello` i `Hello` przed mapą → `live`; ack `rate_limited` → ponowienie po
  `retry_after_ms`; ack `error` → jedno ponowienie; ack `ok` bez wpisu z `nonce` → `retry`; `Closed`
  przed `Hello` → jedno ponowienie;
- Notatki: zapisy `note_drafts` przechodzą przez autoryzator hosta (bez `MixedLocalAndReplicated`);
  pierwszy zapis szkicu ścigający się z wygaśnięciem → jedna notatka, brak osieroconego wpisu;
  `tab_close` nie zamyka uchwytów innej karty przeglądarki;
- e2e Notatek: dwa szkice, zamknięcie karty szkicu, wygaśnięcie szkicu, szkic z niezapisanymi
  zmianami po reconnect, notatka spoza kolekcji z linku, historia wersji po zmianie karty, szybkie
  przełączanie kart z niezapisanymi zmianami (każda zmiana zapisana, wszystkie uchwyty zwolnione).

Testy pomocnicze z developmentu usuwane przed zamknięciem pakietu.

## 3. Model programowania i build

Pozycje §12 (K9-K14) mają pierwszeństwo przed tekstem §3-§9; tu jest ich realizacja.

### 3.1 Atrybuty i makra

```rust
use tentaflow_addon_sdk::prelude::*;

fn ctx_fragment(ctx: &NoteCtx) -> Component { /* wspólne: ui_v1 z danych */ }

#[client(lane = "latest")]
async fn show_ctx(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError> {
    let id: String = cx.state_read("__ui.active_tab")?;
    cx.render_slot(SLOT_CTX, ctx_loading())?;                 // stan ładowania przed await
    match note_ctx(NoteCtxArgs { note_id: id }).await {
        Ok(Ok(ctx)) => cx.render_slot(SLOT_CTX, ctx_fragment(&ctx)),
        Ok(Err(e)) => cx.render_slot(SLOT_CTX, ctx_error(&e)),
        Err(ServerError::Superseded) => Ok(()),
        Err(e) => cx.render_slot(SLOT_CTX, ctx_unavailable(&e)),
    }
}

#[server(lane = "latest", max_arg_bytes = 1024)]
fn note_ctx(cx: &ServerCx, args: NoteCtxArgs) -> Result<NoteCtx, NotesError> {
    let ctx = db::resolve_user_ctx(cx.user_id())?;             // autoryzacja zawsze tu
    links::ctx_for(&ctx, &args.note_id)
}

#[server(lane = "serial", mutates, replay = may_pin)]
fn set_pinned(cx: &ServerCx, args: PinArgs) -> Result<(), NotesError> { /* ... */ }

fn may_pin(cx: &ServerCx, args: &PinArgs) -> Result<(), NotesError> { /* ta sama autoryzacja */ }
```

Jeśli serwer buduje cały komponent, funkcja `#[server]` może zwrócić
`tentaflow_addon_sdk::client::SlotFragment` przez `component.into()`. Po sprawdzeniu,
czy odpowiedź nadal dotyczy aktywnego elementu i bieżących uprawnień, klient przekazuje
ją do `cx.render_slot(slot_id, fragment)`. Przy przeniesieniu między slotami może użyć
`fragment.clone()`, który w przeglądarce współdzieli te same bajty.

Format na łączu pozostaje taki sam jak dla `Component`. Klient zachowuje pojedynczą
mapę z kanonicznego CBOR odpowiedzi. Dzięki temu do `client.wasm` nie trzeba dołączać
dekoderów całego drzewa, w tym obsługi zdarzeń. Walidator hosta `checkRender` odczytuje
typowany `SlotContent`, sprawdza właściciela slotu, panel, epokę oraz dopuszczalne
operacje w drzewie. Obowiązuje ten sam zakaz `state_overlay` co dla komponentów
zbudowanych lokalnie. O tym, które elementy DOM zachować, decyduje wspólny renderer.

- **Crate makr.** Nowy `tentaflow-addon-macros` (proc-macro) w `tentaflow-core/addon-sdk/macros/`,
  członek workspace, zależności `syn`, `quote`, `proc-macro2` z korzenia; SDK re-eksportuje
  `client` i `server` w `prelude` (bez makr agregujących: każda funkcja ma własny eksport).
- **`#[server(...)]`** na `fn(&ServerCx, A) -> Result<T, E>`, gdzie `A`, `T`, `E` implementują
  `minicbor::Encode`/`Decode` z kluczami liczbowymi. Build serwera: funkcja + wrapper dekodujący `A`
  ścisłym czytnikiem i kodujący `Result<T, E>`. Build klienta: stub
  `async fn(A) -> Result<Result<T, E>, ServerError>`. Parametry: `lane = serial | latest | stream`
  (domyślnie `serial`), `max_arg_bytes` (domyślnie 16 KiB, ≤ 512 KiB), `max_reply_bytes` (domyślnie
  32 KiB, ≤ 64 KiB dla każdej funkcji - jedna granica z limitem wyniku w kolejce K13 i w tabeli
  K12), `mutates` (włącza K12; wymaga `replay = <fn>`, brak = błąd kompilacji), `rate = "N/s"`.
- **Eksport per funkcja (wiązanie deskryptora z modułem).** `#[server]` emituje eksport
  `tf_srv__<name>(args_ptr, args_len, out_ptr, out_cap, out_len_ptr) -> i32`; przy `mutates` także
  `tf_auth__<name>(args_ptr, args_len) -> i32` z funkcji `replay` (`authorize_replay`, K12: 0 =
  dozwolone, 1 = odmowa, każda inna wartość albo pułapka = odmowa; wywoływany ze stemplem
  powtarzającego wywołania, bez wykonania mutacji). `#[client]` emituje `tf_cli__<name>(in_ptr, in_len)
  -> i32`. Nie ma wspólnego dyspozytora (`on_server_call` / `tentaflow_client_event` nie istnieją),
  więc walidator sprawdza deskryptor przeciw tabeli eksportów bez wykonania (§3.4, K10). C# emituje
  te same nazwy przez `UnmanagedCallersOnly(EntryPoint = "tf_srv__<name>")`.
- **Skąd `ServerCx`.** Nowa funkcja hosta `tentaflow.call_context_v1(out_ptr, out_cap, out_len_ptr)
  -> i32` zwraca zaufany kontekst BIEŻĄCEGO wywołania ze stempla Core: `CallContext {0: user_id tstr,
  1: panel_epoch u64, 2: panel_id tstr, 3?: locale tstr, 4: kind u8 (0 action, 1 server_call,
  2 auth_replay, 3 panel_open, 4 job, 5 completion)}`. Źródła: `user_id` - użytkownik wywołania
  w stanie instancji (`AddonState.user_id`, czytany dziś obok stempla w `host_functions/ui.rs:269-270`),
  nie pole `UiCallStamp`; `panel_epoch`, `panel_id`, rodzaj - stempel (`call_provenance.ui`);
  `locale` - locale zapisany przy `PanelOpen` w panelu sesji (`ui_session.rs:645`), odczytany z
  rejestru po połączeniu i epoce stempla (brak panelu = pole nieobecne); bez stempla UI (tick, event) - kod
  `ABI_ERR_OPERATION`. Wrapper `#[server]` i `tf_auth__` czyta go PRZED kodem użytkownika i buduje
  `ServerCx`; argumenty nie niosą epoki ani użytkownika (dzisiejsze `__panel_epoch` w parametrach akcji,
  `ui_channel.rs:942-959`, zostaje tylko dla akcji). Instancje z puli trzymają w statykach poprzednie
  wywołanie (Notatki: `ui.rs:82-110`, `lib.rs:281-308`), więc W9 ustawia kontekst Notatek
  (`set_session_user`, `set_call_epoch`, locale) z `ServerCx` przed KAŻDYM wywołaniem istniejących
  funkcji Notatek z `tf_srv__*` i `tf_auth__*`. Bez tego `empty_trash` zapisałby w parametrach joba
  epokę poprzedniej karty (`notes/src/jobs.rs:55`) i jego `StatePatch` byłby odrzucony jako
  `epoch_mismatch` (`host_functions/ui.rs:1144-1162`). Nowa funkcja hosta nie wymaga podbicia rewizji
  (wyjątek reguły), a i tak wchodzi z rewizją 3.
- **`#[client(...)]`** na `async fn(&ClientCx, EventDetail) -> Result<(), ClientError>`. Build serwera:
  ciało usunięte, zostaje `pub const SHOW_CTX: ClientHandlerRef` do użycia w `Handler::Client`.
  `lane = latest | serial` (kolejność w instancji klienta, §3.2).
- **Deskryptor.** Każde `#[server]` / `#[client]` emituje `#[used] #[link_section =
  "tentaflow.server_fns" | "tentaflow.client_fns"] static` z jednym elementem CBOR
  `{0: name tstr, 1: lane u8, 2: max_arg_bytes u32, 3: max_reply_bytes u32, 4: mutates bool, 5?: rate_per_s u16}`
  (klient: `{0: name, 1: lane}`); wasm-ld skleja sekcje o tej samej nazwie w ciąg elementów. build.rs
  wyciąga sekcję do pliku paczki `server_fns.cbor` / `client_fns.cbor` (K10). Elementy deskryptora
  muszą powstać w SAMYM crate addonu (makra rozwijają się tam): element w zależności rlib, do której
  nic się nie odwołuje, wasm-ld pomija bez błędu (P0, `P0-WYNIKI.md` §5); sekcje `tentaflow.*`
  przeżywają `strip = true`. Kontraktem Core są
  pliki, nie sekcje - generator C# pisze ten sam plik (§3.8). Zbiór nazw pliku musi być RÓWNY zbiorowi
  eksportów `tf_srv__*` (a nazwy `mutates` - zbiorowi `tf_auth__*`; `client_fns.cbor` - zbiorowi
  `tf_cli__*`), z sygnaturami; sprawdza to walidator (§3.4) niezależnie od języka addonu.
- Eksporty cyklu życia tylko w buildzie serwera, pod `#[cfg(not(feature = "client"))]`.

### 3.2 Przypinanie handlerów i async

- `Handler.Client = 3 { 1: handler tstr, 2: params CborMap, 3?: include_state Array<StatePath> }`
  (§5.4); `include_state` jak w `Backend`/`Both` (tylko ścieżki `__ui`). Host bierze wartości W CHWILI
  ZDARZENIA, przed kolejką `init`, kolejką `serial` i `Debounce` (to samo, co dziś
  `includeStateHandlers` / `sendHandlerAction` robią dla `Backend`/`Both`, `local-actions.js:401-413`,
  `addon-app.js:1092-1119`, rozszerzone o `client`), i podaje je w `ClientEvent.state`; handler czyta
  cel z `ev.state`, nie z `state_read` (który daje stan z chwili wykonania). Notatki: przypięcie,
  cel dialogu (folder, tagi, menu notatki) i zapis tagów używają `include_state: [__ui.active_tab]`
  (i ścieżek pól dialogu) - kliknięcie "przypnij" na A w trakcie ładowania modułu i przejście na B
  przypina A. `validate_handler`
  (`handler.rs:1019-1040`) liczy go jak `Backend`. Ważność deklaracji jest oddzielona od prawa do
  uruchomienia (K9): powłoka z `Handler::Client` musi mieć DOKŁADNIE jedno z `PanelShell.client`
  (moduł dopuszczony, `handler` musi być w jego `client_fns`) albo `PanelShell.client_unavailable`
  (addon wbudowany z kodem klienta, którego K9 nie dopuścił; `handler` sprawdzany tylko gramatyką
  `[a-z0-9_]{1,64}`, deklaracja ważna, ale nieuruchamialna). Bez żadnego z nich `Handler::Client` =
  odmowa powłoki (zwykły addon bez kodu klienta go nie emituje).
- `LocalActionExecutor._runHandler` → `clientHost.dispatch(handler, detail, ctx)` → eksport
  `tf_cli__<handler>`; nie zużywa licznika intencji. Instancja w `fetching`/`compiling`/`initializing`
  → zdarzenie czeka w kolejce zdarzeń instancji (§4.1); instancja `failed`/`trapped`/`destroyed` →
  zdarzenie odrzucone z toastem `addon.client_unavailable`.
- Async przez jednowątkowy executor SDK w module klienta; `ServerReply` budzi zadanie przez
  `tentaflow_client_wake`. Efekty lokalne odcinka (zapisy `__ui`, render slotów, `run_local`) są
  stosowane razem na jego końcu, w jednej klatce.
- `lane` klienta: `latest` - nowe zdarzenie tego handlera porzuca poprzednie zadanie w executorze
  modułu: upuszczenie przyszłości stubu woła `server_call_drop(wake_id)` / `timer_drop(wake_id)`
  (§4.2), host oznacza te `wake_id` jako porzucone i nigdy ich nie budzi; Core wypiera wywołanie w
  kolejce przez `SupersedeKey::ServerFn` (§5.3); `serial` - zadania handlera w kolejce, najwyżej 16.

### 3.3 Build dwóch modułów

| | serwer | klient |
|---|---|---|
| target | `wasm32-wasip1` | `wasm32-unknown-unknown` |
| features | domyślne | `client` |
| `CARGO_TARGET_DIR` | `target-addon-wasm` | `target-addon-client-wasm` |
| profil | `release-wasm` | `release-wasm` |
| importy | `tentaflow` (+ WASI) | wyłącznie `tentaflow_client` |
| plik paczki | `addon.wasm`, `server_fns.cbor` | `client.wasm`, `client_fns.cbor` |

- Feature `client` w SDK wycina oba bloki importów `tentaflow` (`addon-sdk/sdk/src/lib.rs:139`,
  `ui_v1/mod.rs:17`) i dodaje blok `tentaflow_client` (§4.2); `now_ms()` / `random_bytes()` idą z
  importów (bez `SystemTime` i `getrandom` w kliencie - backend `getrandom` "custom" w SDK woła
  `random_bytes`); `compile_error!` dla złej pary target/feature.
- `tentaflow-core/build.rs`: dla addonu Rust, którego `manifest.toml` ma tabelę `[client]`, drugi
  `cargo build --locked --target wasm32-unknown-unknown --features client --profile release-wasm` z
  `shared_wasm_target("target-addon-client-wasm")` i tymi samymi `env_remove` co build serwera
  (`build.rs:255-351`); potem `tentaflow-addon-wasm-check` (§3.4) dla obu modułów, wyciągnięcie
  deskryptorów, kopia do katalogu paczki. Błąd = panika builda (jak dziś dla `addon.wasm`).
- Maksimum pamięci ustawiane przy linkowaniu: build klienta dostaje `-C link-arg=--max-memory=<max_memory_mb
  × 1 MiB>` i `-C link-arg=-zstack-size=262144` (przez `CARGO_ENCODED_RUSTFLAGS` tylko dla
  `target-addon-client-wasm`); dzisiejsze artefakty `release-wasm` nie mają maksimum, więc wymóg
  walidatora (§3.4) dotyczy wyłącznie `client.wasm`. Stos 256 KiB daje 320 KiB pamięci początkowej na
  instancję (z domyślnym stosem 1 MiB: 1088 KiB). wasm-ld wymaga, by `--max-memory` było
  wielokrotnością 64 KiB i nie mniejsze od pamięci początkowej (P0); build sprawdza oba warunki przed
  linkowaniem i odmawia z jasnym błędem.
- Feature `client` wyłącza eksporty `alloc` / `dealloc` SDK (`lib.rs:5019-5032`) i zostawia
  `tentaflow_client_alloc` / `tentaflow_client_free`.
- **Rewizja jako sekcja statyczna (K10).** Po linkowaniu `tentaflow-addon-wasm-check stamp` dopisuje
  do KAŻDEGO modułu addonu (`addon.wasm` Rust i C#, `client.wasm`) sekcję własną `tentaflow.wire_rev`
  = 4 bajty u32 LE. Jedno miejsce wywołania: `tentaflow-core/build.rs`, gdy artefakt już istnieje -
  po buildzie Rust (`build.rs:298-331`) i po publikacji C# (`656-675`, także w kontenerze na macOS);
  `scripts/dotnet-addons/` ma tylko Dockerfile i niczego nie stempluje. Reguły stempla:
  - **numer = rewizja SDK faktycznie użytego do budowy**: Rust i C# budują się z
    `tentaflow-sdk-spec` tego samego drzewa (C# przez wygenerowane `AddonWire.Rev`,
    `tentaflow-sdk-gen/src/gen_csharp.rs:39-42`), a klucz cache artefaktu (katalog celu Rust, cache publikacji C#) zawiera
    `ADDON_WIRE_REV`, więc trafienie w cache nigdy nie łączy modułu starej rewizji z nowym numerem;
  - **idempotentny**: usuwa istniejące sekcje `tentaflow.wire_rev` i dopisuje jedną; te same wejścia =
    te same bajty, plik zapisywany tylko przy zmianie treści (zasada deterministycznych generatorów,
    CLAUDE.md "Build & Run"), więc trafienie w cache nie zmienia mtime;
  - **przeżywa instrumentację**: instrumentator (§3.6) przepisuje sekcje własne bez zmian, a walidator
    pliku pochodnego wymaga tej samej sekcji o tej samej wartości.
  Publikacja C# w kontenerze na macOS (`build.rs:921-959`) kopiuje dziś tylko `.wasm`; kopiuje też
  `server_fns.cbor`. Core i przeglądarka czytają sekcję bez instancjonowania. Eksport `tentaflow_wire_rev`
  znika w rewizji 3 (SDK Rust `lib.rs:5008`, C# `AddonRuntime.cs:242-247`): w NativeAOT każde wejście
  w eksport uruchamia konstruktory WASI (`__wasm_call_ctors` → `environ_sizes_get`), więc funkcji nie
  da się wywołać przed `_initialize`. Węzeł sprzed rewizji 3 odrzuca taki moduł jako "missing", czyli
  poprawnie. Jeden kontrakt dla wszystkich języków.
- Manifest: `[client] max_memory_mb = 16` (1-64; przy stosie 256 KiB każda wartość z zakresu
  spełnia warunki wasm-ld), `[client] handlers` niepotrzebne (deskryptor).
- `compute_bundle_hash` (`addon/bundled.rs:309-333`) obejmuje `client.wasm`, `server_fns.cbor`,
  `client_fns.cbor` (K9).

### 3.4 Walidator modułów

Nowy crate `tentaflow-addon-wasm-check` w `tentaflow-core/addon-wasm-check/` (członek workspace;
`wasmparser` i `wasm-encoder` 0.251 - dziś przechodnie przez wasmtime - dochodzą jako bezpośrednie
zależności korzenia). Używany przez `build.rs` (build-dependency, zastępuje minimalny parser
`validate_wasm_imports`, `build.rs:3634`) i przez Core przy każdym przyjęciu paczki i `enable`.

- `client.wasm`: rozszerzenia dozwolone `mutable-global`, `sign-ext`, `bulk-memory`, `multi-value`,
  `nontrapping-float-to-int`, `reference-types` (zbiór domyślny przypiętego rustc dla
  `wasm32-unknown-unknown`; P0 potwierdza listę); zakazane `simd128`, `threads`, `memory64`,
  `exceptions`, `tail-call`, `gc`. Dokładna lista importów (`tentaflow_client`, §4.2) i eksportów
  (§4.2) z sygnaturami; jedna pamięć zdefiniowana z OBOWIĄZKOWYM maksimum ≤ `[client].max_memory_mb`
  (§3.3); ≤ 1 tabela z OBOWIĄZKOWYM maksimum ≤ 10 000 elementów; brak `start`; segmenty danych ≤ 4 MiB;
  moduł ≤ 2 MiB; eksporty `tf_cli__*` równe `client_fns.cbor`; sekcja `tentaflow.wire_rev` dokładnie
  jedna, 4 bajty.
- **Dwa przebiegi walidacji eksportów.** Przed instrumentacją (paczka): dokładny zbiór eksportów §4.2
  BEZ `__tf_fuel_set` / `__tf_fuel_get` i bez importu `tentaflow_client.fuel_exhausted` (moduł, który
  je ma, jest odrzucany - nie może podszyć się pod instrumentację); jedynym eksportem niefunkcyjnym
  jest `memory` - eksport rodzaju `global` albo `table` = odmowa (P0: linker nie eksportuje żadnych
  globali, tabela nigdy nie jest eksportowana i ma maksimum równe minimum). Po instrumentacji (plik pochodny): ten sam zbiór
  plus dokładnie `__tf_fuel_set`, `__tf_fuel_get` i import `fuel_exhausted`, sprawdzany przed zapisem
  pliku pochodnego.
- `addon.wasm`: zakaz importu `tentaflow_client`; eksporty `tf_srv__*` / `tf_auth__*` równe
  `server_fns.cbor` (§3.1) z sygnaturami; maksimum pamięci nie jest wymagane.
- Deskryptor: elementy ściśle zdekodowane, nazwy unikalne, `[a-z0-9_]{1,64}`, limity w zakresach §3.1;
  `client_fns.cbor` niepusty tylko z `client.wasm`. Deskryptor wskazujący nieistniejący eksport albo
  eksport bez wpisu = odmowa paczki.

### 3.5 Paczka i zatwierdzenie

K9 w całości: kod klienta (`client.wasm`, `client_fns.cbor`, `server_fns.cbor`, `[client]`) tylko z
addonów wbudowanych w lokalną binarkę, zatwierdzany istniejącym przepływem `bundle_hash`; paczka
wgrana albo dostarczona z mesh z kodem klienta jest odrzucana przy walidacji kodem
`client_code_bundled_only` do etapu C (Q9).

### 3.6 Instrumentacja paliwa i pliki pochodne

- Instrumentator w `tentaflow-addon-wasm-check` (`instrument_fuel`, stała `INSTRUMENTER_VERSION`),
  własny przebieg `wasmparser` → `wasm-encoder`: bloki liczone zaczynają się TYLKO na wejściu funkcji
  i na instrukcji po `loop`, `if`, `else`, `end` (cele skoków i wejścia warunkowe), nie po `br`/`br_if`/
  `br_table`/`call`; na początku bloku kontrola wpisana w miejscu (nie wywołanie funkcji pomocniczej)
  odejmuje statyczny koszt CAŁEGO bloku (liczba instrukcji, wywołanie = 10) od wewnętrznego globalu
  `i64`. Wykonany wcześniej `br`/`br_if` albo pułapka w wywołaniu zawyża koszt, nigdy go nie zaniża
  (paliwo jest limitem, nie rozliczeniem). P0: +31-36% raw / +10-12% gzip i szybciej w każdym silniku
  niż granica po każdym skoku i wywołaniu (+118-120% / +21-22%), kontrola w funkcji pomocniczej jest
  mniejsza, ale 2,1× wolniejsza w WebKit i do +151% w wasmi; przed instrukcjami o koszcie zależnym od rozmiaru (`memory.copy`,
  `memory.fill`, `memory.init`, `table.copy`, `table.fill`, `table.init`, `memory.grow`, `table.grow`) dodatkowo
  odejmuje `len / 64` (strony `× 1024` dla `memory.grow`, elementy `× 16` dla `table.grow`; `table.grow`
  jest w tej grupie) z operandu skopiowanego do lokalnej, liczone w `i64` po rozszerzeniu BEZ znaku
  (`i64.extend_i32_u`: długość `0xFFFFFFFF` to 4 GiB, nie -1); wartość
  < 0 → wywołanie importu `tentaflow_client.fuel_exhausted` (host rzuca pułapkę) i `unreachable`. Dodaje eksporty `__tf_fuel_set(i64)` i `__tf_fuel_get() -> i64`,
  przez które host ustawia licznik przed każdym wejściem i pobiera koszt importów (§4.4).
- Plik pochodny zachowuje z sekcji własnych tylko `tentaflow.*`; `name` i `.debug_*` są usuwane (po
  przesunięciu indeksów funkcji mają nieaktualne indeksy i przesunięcia). Moduł bez sekcji importów
  albo globali dostaje ją we właściwym miejscu kolejności sekcji.
- Core instrumentuje bajty osadzone w binarce (K9) przy pierwszym użyciu po starcie; wynik w `<data>/addon-derived/<source_sha256>/
  <INSTRUMENTER_VERSION>/client.wasm`, poza archiwum i replikacją; `client_sha256` = hash wyniku;
  zmiana wersji instrumentatora = nowy plik pochodny, bez ponownego zatwierdzania (wejście się nie
  zmieniło).

### 3.7 Budżet rozmiaru

- `client.wasm` Notatek po linkowaniu i instrumentacji ≤ 768 KB raw / 256 KB gzip (przy narzucie §3.6
  to ok. 565 KB raw przed instrumentacją) - sprawdzane w CI
  przez `scripts/check-wasm-size.sh` (nowa pozycja obok codec wasm, który zużywa 392 457 B z 420 KB
  gzip, `check-wasm-size.sh:10-12`); twardy limit walidatora 2 MiB.
- Walidator fragmentów UI dla przeglądarki to osobny moduł `tentaflow-ui-validate-wasm` (nowy crate,
  wasm-bindgen, `validate_tree` z `tentaflow-sdk-spec`), ładowany tylko dla paneli z
  `PanelShell.client`, z własnym budżetem w `check-wasm-size.sh` (≤ 200 KB gzip).

### 3.8 C# (tylko serwer)

`TentaFlow.Sdk` (`tentaflow-sdk-dotnet/TentaFlow.Sdk`): atrybut `[ServerFn(Lane, MaxArgBytes,
MaxReplyBytes, Mutates, Replay)]`, generator źródeł tworzący dla każdej funkcji eksport
`tf_srv__<name>` (i `tf_auth__<name>` przy `Mutates`) przez `UnmanagedCallersOnly(EntryPoint = ...)`,
oraz plik `server_fns.cbor` w wyniku `dotnet publish` wywoływanego przez `tentaflow-core/build.rs`
(także w kontenerze na macOS); stempel rewizji - §3.3. Strona klienta C# nie istnieje (Q6); addon C# może mieć `client.wasm`
tylko z crate Rust w tej samej paczce - poza zakresem tej specyfikacji.

## 4. Runtime przeglądarki

### 4.1 Dostarczenie i instancje

- `PanelShell.client` (klucz 13, wypełnia wyłącznie Core): `ClientModuleRef {0: sha256 bstr32,
  1: size u32, 2: wire_rev u32, 3: generation u64, 4: local_caps Array<u32>, 5: max_memory_mb u16,
  6: server_fns Array<ServerFnInfo>, 7: client_fns Array<tstr>}`; `local_caps` = dyskryminatory
  `LocalAction` z `wire-numbers.lock` dozwolone w `run_local`. `ServerFnInfo {0: name, 1: lane u8,
  2: mutates bool, 3: max_arg_bytes u32, 4: max_reply_bytes u32}` to rzut ZATWIERDZONEGO
  `server_fns.cbor` (K9), `client_fns` - zatwierdzonego `client_fns.cbor`. Host przeglądarki bierze z
  nich sprawdzenie nazwy i rozmiaru argumentów przed wysłaniem, decyzję o kluczu idempotencji
  (`mutates`) i termin (z `lane`, K14); Core i tak sprawdza wszystko ponownie (§5.3).
- Pobranie binarnym protokołem (Q3; dashboard nie używa REST): `MessageBody::AddonClientModuleRequest
  {addon_id, sha256}` → ciąg `MessageBody::AddonClientModuleChunk {sha256, offset u32, total u32,
  data bstr ≤ 512 KiB, last bool}`; Core odpowiada tylko, gdy `sha256` = `client_sha256` bieżącej
  generacji zatwierdzonego addonu widocznego dla sesji, inaczej jedna odmowa `Unavailable`.
  Przeglądarka liczy SHA-256 przed `WebAssembly.compile`; niezgodność = instancja `destroyed`.
- **Bez magazynu przeglądarki** (Q7): skompilowany `WebAssembly.Module` trzymany w pamięci strony w
  mapie po `sha256` (nowa karta / przeładowanie = ponowne pobranie); żadnego IndexedDB ani Cache API.
- Instancja per (karta, panel, epoka, generacja), limit 8 na stronę (dziewiąta = najstarsza
  niewidoczna niszczona). Stany: §12 K14.
- **Gotowość nie wstrzymuje renderera.** Komunikaty po `PanelShell` (stan zatwierdzony,
  `CollectionDelta`, `SlotContent` slotów serwera, polecenia) renderer stosuje od razu, niezależnie od
  stanu instancji - Notatki wysyłają kolekcję i drzewo folderów zaraz po powłoce, a reset 10k to wiele
  kawałków do 960 KiB. Do `init` czeka WYŁĄCZNIE dostarczanie zdarzeń do modułu: kolejka zdarzeń
  instancji (zdarzenia użytkownika dla `Handler::Client`, każde już z `state` zebranym w chwili
  zdarzenia) ≤ 16, najstarsze ponad limit odrzucane z toastem; po `init` kolejka jest oddawana w kolejności, a `watch` modułu i tak widzi stan bieżący (moduł
  rejestruje obserwacje dopiero w `init`). Nie ma bufora komunikatów ani resyncu z jego powodu.
- **Błąd pobrania, SHA-256, kompilacji albo `init`**: kolejka zdarzeń odrzucana z jednym toastem
  `addon.client_unavailable`, instancja `failed` (handlery klienta panelu wyłączone do nowej powłoki),
  renderer i akcje serwera działają dalej; ponowna próba tylko z nową powłoką.
- Pliki: `www/js/sdk-runtime/client-host.js` (instancje, dyspozycja, executor zadań),
  `client-module-loader.js` (pobranie, SHA-256, kompilacja, mapa modułów), `client-imports.js`
  (importy §4.2), `client-limits.js` (stałe paliwa i czasu, jedno miejsce).

### 4.2 ABI klienta

Konwencja `(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32` (kody jak `ABI_*` SDK), CBOR z
kluczami liczbowymi, ścisły czytnik. `ABI_OUTPUT_BUFFER_TOO_SMALL` z jednym ponowieniem dotyczy
wyłącznie importów czytających (`state_read`, `collection_item`, `collection_query`, `i18n`), które nic nie zmieniają;
importy ze skutkiem zwracają tylko kod i liczbę.

Rewizja: sekcja `tentaflow.wire_rev` (§3.3), czytana przez `WebAssembly.Module.customSections` po
kompilacji i PRZED instancjonowaniem; inna niż `ClientModuleRef.wire_rev` = instancja `failed`.

Eksporty modułu: `tentaflow_client_alloc(len) -> ptr`, `tentaflow_client_free(ptr, len)`,
`tentaflow_client_init(in, len) -> i32` (`ClientInit {0: addon_id, 1: panel_id, 2: epoch, 3: locale}`),
`tf_cli__<name>(in, len) -> i32` dla każdego handlera (`ClientEvent {0: params CborMap, 1: detail,
2: state CborMap}`; `state` = wartości `include_state` z chwili zdarzenia, §3.2),
`tentaflow_client_wake(in, len) -> i32` (`ClientWake {0: wake_id u32, 1: kind u8 (0 reply, 1 timer,
2 watch), 2?: reply ServerReplyBody, 3?: watch_id u32}`), plus `__tf_fuel_set` / `__tf_fuel_get` z
instrumentacji. Eksport `memory`. Nic innego (walidator).

`ServerReplyBody {0: outcome ServerOutcome u8, 1?: result bstr, 2?: error u16 (ErrorCode), 3?:
retry_after_ms u32}` buduje host przeglądarki z `ServerReply` albo sam (porzucenie, utrata połączenia).
`ServerOutcome` (nowy enum w lock, tylko ABI klienta): 0 `Ok` (`result` = `Result<T, E>`),
1 `Superseded`, 2 `RateLimited`, 3 `Unavailable`, 4 `AddonUnloaded`, 5 `Disconnected` (wynik nieznany),
6 `QueueOverflowed` (wynik nieznany), 7 `StaleKey`, 8 `Protocol`, 9 `Rejected`, 10 `QueueExpired`
(TA próba nie wykonała się; przy `retry_of` wcześniejsza próba z tym kluczem mogła), 11 `Error`.
**Reguła ponowień (jedna dla §4.2, K12, K13, K14).** SDK i host nigdy nie ponawiają automatycznie.
Jawne `retry_of` jest dozwolone TYLKO po wyniku nieznanym albo niewykonanym: `Disconnected`,
`QueueOverflowed`, `QueueExpired`; po `Ok`, `Rejected`, `RateLimited`, `StaleKey`, `Superseded`,
`Unavailable`, `AddonUnloaded`, `Protocol`, `Error` - odmowa importu (nowe wywołanie z nowym kluczem
jest decyzją kodu modułu). Ponowienie używa TEGO SAMEGO klucza, więc przy `mutates` najwyżej jedno
wykonanie (K12). Klucz pierwotny po wygaśnięciu ponowienia (`QueueExpired`) zostaje ważny dla
kolejnego `retry_of`, dopóki K12 go przyjmuje (`key_time ≥ now - KEY_MAX_AGE`, 23 h); później Core
odpowiada `StaleKey` i jedyną drogą jest odczyt stanu. Host trzyma klucze zakończonych wywołań tylko
w pamięci instancji (do 64 ostatnich); po zniszczeniu instancji `retry_of` jest niemożliwe. Mapowanie `ActionStatus` + `ErrorCode` → `ServerOutcome` jest
jedną tabelą w `client-host.js` i w SDK (`ServerError`).

**Budzenie.** Host trzyma `wake_id → {rodzaj, nazwa, intencja, porzucone}`. `ServerReply` dla
`wake_id` porzuconego (`server_call_drop`, zniszczenie instancji) rozlicza intencję i nie budzi
modułu; timer porzucony przez `timer_drop` jest czyszczony (`clearTimeout`); pozostałe budzą
`tentaflow_client_wake` jako osobny odcinek.

| import `tentaflow_client.*` | zakres |
|---|---|
| `state_read(path)` | to, co mogą czytać wiązania; stan zatwierdzony |
| `state_write(ops)` | tylko `__ui`, `__draft`, `__optimistic` (K11) |
| `collection_item(collection, id, fields)` | dokładny identyfikator, 1 do 32 pól zatwierdzonego wiersza, `null` przy braku wiersza, koszt jednego elementu i bajtów |
| `collection_query(q)` | wynik ≤ 256, ≤ 8 zapytań na odcinek, stan zatwierdzony; koszt pobierany z góry (§4.4) |
| `render(UiPayload)` | `SlotContent`/`SlotClear` tylko do slotów `owner = client`, bez `state_overlay`; `SlotShow`/`SlotHide` jako lokalne dotknięcie; `Command` tylko `Toast`, `Focus`, `Scroll`, `Copy` (gdy zatwierdzone) |
| `run_local(Handler)` | `Local` z `local_caps`; `Backend` tylko dla akcji z `declared_actions`, bez `optimistic`; `Both` i `Client` odrzucone |
| `server_call(name, args, retry_of u32) → wake_id` | §5.1; nazwa i rozmiar wg `ClientModuleRef.server_fns`; klucz idempotencji (`mutates`) wydaje WYŁĄCZNIE host (`client-host.js`): 8 B `Date.now()` + 8 B `crypto.getRandomValues`, nowy na każde wywołanie; `retry_of` ≠ 0 ponawia zakończone wywołanie tej samej funkcji z identycznymi bajtami argumentów i używa JEGO klucza - wyłącznie po `Disconnected`, `QueueOverflowed` albo `QueueExpired` (reguła ponowień niżej; inaczej odmowa importu); moduł nigdy nie widzi klucza |
| `server_call_drop(wake_id)`, `timer_drop(wake_id)` | porzucenie (upuszczona przyszłość, §3.2) |
| `timer(ms) → wake_id` | 10 ms - 60 s, ≤ 16 aktywnych |
| `now_ms`, `random_bytes(n ≤ 256)` | - |
| `watch(path) → id`, `watch_item(collection, id, fields) → id`, `unwatch(id)` | ≤ 32 obserwacji; zmiana = `ClientWake{kind = 2, watch_id}` |
| `i18n(key, args)` | tabela addonu z powłoki |
| `log(level, msg ≤ 1 KiB)` | konsola, ≤ 100 / s |
| `fuel_exhausted()` | wołane tylko przez instrumentację |

### 4.3 Odświeżanie, walidacja, wiele kart

Fragmenty klienta używają tych samych `BindRef`; delty kolekcji odświeżają je bez kodu klienta.

**`declared_actions` w przeglądarce.** Core rozszerza zbiór akcji panelu przy każdym `SlotContent`
addonu (`extend_declared_actions`, `ui_session.rs:1135-1149`, tor z najnowszej deklaracji). Host
przeglądarki utrzymuje lustro tym samym algorytmem: zbiór = akcje powłoki ∪ akcje każdego
zastosowanego fragmentu serwera (`SlotContent`, `Batch`), a dla powłoki CAŁA powłoka tak jak
`walk_shell` w Core (układ, fragmenty statyczne, szablony, skróty i paleta, `host_functions/ui.rs:1019-1026`),
liczone wspólnym
`walk_component` z `tentaflow-ui-validate-wasm` w kolejności `UiOutbox` (`msg_id`) dla KAŻDEGO przyjętego
komunikatu bieżącej epoki, PRZED filtrem świeżości renderu (`s.freshness.admitSlot`,
`addon-app.js:690`) - komunikat, którego renderer nie narysuje, bo jest nieświeży, i tak rozszerzył
zbiór w Core. Po komunikacie `n` lustro równa się zbiorowi Core po tym samym komunikacie; nowa powłoka / `PanelReset` liczy je od
nowa. Fragmenty KLIENTA nigdy go nie rozszerzają. Lustro służy tylko odrzuceniu `run_local(Backend)` i
pól `*_action_id` przed wysłaniem (K11); rozstrzyga zawsze Core (`UnknownAction`).

Każdy fragment z `render` przechodzi `validate_tree` w `tentaflow-ui-validate-wasm` (§3.7) i reguły
K11 przed zastosowaniem; odrzucenie = błąd odcinka (log, toast `addon.client_error`). Każda karta ma
własną instancję i `__ui`; funkcje serwera kart użytkownika jadą wspólnym torem (§5.3).

### 4.4 Paliwo, czas, pamięć, izolacja

- Paliwo na odcinek `CLIENT_FUEL_PER_SEGMENT = 20 000 000` jednostek instrumentacji (P0: ok. 1,3 ms
  ciasnej pętli w V8 i JSC, 18-34 ms w interpreterze wasmi); host ustawia licznik (`__tf_fuel_set`)
  przed każdym wejściem do modułu.
- Import pobiera swój koszt PRZED pracą: bazowy 1 000, + 1 na bajt wejścia i wyjścia, dla
  `collection_item` + 500 na odczyt jednego wiersza,
  `collection_query` + 500 na element przeszukiwanej kolekcji (`sortIds`/`filterIds` pracują po całej
  kolekcji, `collection-query.js:336-368`; P0 zmierzył 107-917 ns na element, więc 20 było tańsze o 2-3
  rzędy, a 500 ogranicza pracę hosta w odcinku do ok. 40 000 elementów). Brak paliwa = odmowa importu
  bez wykonania i pułapka po powrocie. Stałe w `client-limits.js`; koszt na bajt kalibruje pakiet
  `client-imports.js` (§9, otwarte).
- Paliwo ≠ czas ściany: runtime mierzy odcinki PO ich powrocie (wątek główny nie przerwie
  działającego eksportu, więc jedynym ograniczeniem wewnątrz odcinka jest paliwo); trzy kolejne
  > 50 ms albo pułapka → instancja
  `trapped` (§12 K14), handlery klienta panelu wyłączone do nowej powłoki, toast
  `addon.client_disabled`. Reszta panelu (komponenty, akcje serwera) działa dalej. Przy JIT 20 M
  paliwa mieści się w ok. 1,3 ms, więc regułę 3 × 50 ms osiąga praktycznie tylko koszt importów, nie
  kod modułu.
- Pamięć: maksimum z `ClientModuleRef.max_memory_mb`; `memory.grow` ponad nie zawodzi.
- Wątek główny tylko dla addonów wbudowanych (Q9); Worker z `terminate()` dla niezaufanych - etap C.

### 4.5 Mobile i desktop

WKWebView / Android WebView ładują dashboard z lokalnego Core; `client.wasm` działa w JIT webview,
funkcje serwera na wasmi jak akcje (bez twardego terminu, §12 K14). Lockdown iOS wyłącza WebAssembly
(codec wasm wymaga go już dziś). WebKitGTK bez JIT: ten sam kod, wolniej; reguła jednej klatki
mierzona tylko na Chromium i WebKit z JIT.

### 4.6 Co wolno utrwalić w przeglądarce (reguła D13)

- W `localStorage` zostaje wyłącznie mechanizm `persist` powłoki (`addon-app.js:743`,
  `UiState.attachPersistence`) z OBECNĄ listą ścieżek Notatek (`ui_workspace.rs:422-439`: układ
  paneli, sortowanie, rozwinięte foldery, `__ui.tabs`, `__ui.active_tab`, zaznaczenie listy, tryby).
  Nowe ścieżki na tej liście wymagają zmiany tej specyfikacji.
- Rekord karty to `{id, kind}` (`tab_element`, `ui.rs:386-393`) - bez tytułu, treści i stanu
  tworzenia.
- **Kształt per ścieżka.** `UiDecl` dostaje klucz 2 `persist_shapes: Array<PersistShape>` równoległy
  do `persist` (§5.4). `PersistShape` (unia): 0 `Bool`, 1 `Int {1: min i64, 2: max i64}`, 2 `Enum {1:
  values Array<tstr>}`, 3 `Id`, 4 `List {1: max_len u16, 2: element (Id | Enum | OneOf)}` (tablica wartości skalarnych bez powtórzeń), 5 `Records {1: max_len u16, 2: fields}`
  (tablica map), 6 `Record {1: fields}` (jedna mapa), 7 `OneOf {1: Array<PersistShape>}` (tylko
  kształty skalarne); `fields` = `Array<RecordField {0: key tstr, 1: shape (Bool | Int | Enum | Id |
  OneOf), 2: optional bool}>` - mapa ma dokładnie zadeklarowane klucze (obowiązkowe zawsze, opcjonalne
  może pominąć), nic więcej.
- **Gramatyka `Id`** (nowa, sprawdzana przez Core, wasm codec i `state-store.js`; `PathSegment` jej nie
  ma - `bind.rs:95-121` przyjmuje dowolny tekst, `state-store.js:94-107` wyklucza tylko klucze
  zastrzeżone): `^[a-z][a-z0-9]{0,15}_[0-9a-f]{32}(_[0-9a-f]{8}_[0-9a-f]{16})?$`. Pasują do niej id
  Notatek (`new_id`: prefiks + 32 hex, `db.rs:2341-2345`; notatki `note_`, foldery `folder_`) i id
  szkiców (§2.4, 63 znaki); krótki tytuł ani zdanie do niej nie pasują.
- **Notatki** (lista `ui_workspace.rs:422-439`): `__ui.tabs` = `Records{max_len = MAX_TABS, fields = [id:
  OneOf[Id, Enum[search, graph]], kind: Enum[note, draft, search, graph]]}`; `__ui.active_tab` =
  `OneOf[Id, Enum[search, graph]]`; `__ui.list_selected` = `OneOf[Id, Enum[search, graph]]` (zaznaczenie listy przyjmuje też karty specjalne,
  `notes/src/ui.rs:366-375`, `ui_workspace.rs:669-670`, `717-718`); `__ui.tree_expanded` = `List{element = Id}` id
  folderów (dziś tablica tekstów, `data-tree-empty-renderer.js:146-148`, `232-239`);
  `__ui.side_width` / `__ui.ctx_width` = `Record{kind: Enum[px], value: Int{0, 10000}}` (rozmiar
  `Split` zapisywany jako `{kind: "px", value: n}`, `layout-containers-renderers.js:1200-1205`,
  `993-1016`; `ui_workspace.rs:281-289`, `2553-2561`); `__ui.ph` = `Record{side?, main?, editor?,
  ctx?: Bool}` (`PhoneZone::value`, `ui.rs:424-440`); przełączniki = `Bool`; tryby, sortowanie,
  zakładka kontekstu = `Enum` z wartościami przypiętymi w teście W9.
- **sdk-showcase** utrwala `__ui.tree_expanded` z id węzłów `workspace`, `panels`, `collections`, ...
  (`sdk-showcase/src/n2.rs:944-969`, `1573-1578`): `List{element = Enum[...]}` z jego stałą listą id,
  ustawione w W1.
- **Walidacja schematu** (Core przy powłoce i wasm codec): `persist_shapes` obecne i tej samej długości
  co `persist` (kompletność), ścieżki `persist` unikalne i pod `__ui`, klucze `fields` unikalne,
  `min ≤ max` i oba w ±2^53, `Enum` 1-64 unikalnych wartości ≤ 64 B, `max_len` 1-256, `OneOf` 2-8
  kształtów skalarnych bez zagnieżdżeń, `List.element` skalarny; błąd = odrzucenie powłoki jak dziś `UiDecl::validate`
  (`panel.rs:196-200`). Codec wasm przekazuje kształty do JS (`tentaflow-protocol-wasm/src/lib.rs:2328-2332`
  rzutuje dziś tylko `persist`).
- **Zapis.** `state-store.js` sprawdza KAŻDY zapis utrwalanej ścieżki z jej kształtem; wartość
  niezgodna zostaje w pamięci i nie jest zapisywana (log bez treści), łącznie ≤ 16 KiB na panel.
- **Pierwszy odczyt po powłoce.** Kształty przychodzą dopiero z powłoką (`addon-app.js:739-744`), a
  `keptValues` jest czytane przed `PanelOpen` (`addon-app.js:440-456`, `state-store.js:541-551`).
  Reguła: przed powłoką zapisane wartości idą do addonu wyłącznie jako `PanelOpenContext.ui_state` -
  NIEZAUFANE wejście addonu, jak każdy parametr z przeglądarki: addon sprawdza je sam (id karty musi
  wskazywać notatkę, do której użytkownik ma dostęp) i nie opiera na nich autoryzacji; odtworzenie
  widoku, np. aktywnej karty, działa bez zmian - ale wartości NIE trafiają do magazynu stanu. Wczytanie do magazynu następuje w
  `attachPersistence` po zastosowaniu zwalidowanej powłoki, wartość po wartości z kształtem; niezgodne
  są pomijane i usuwane z `localStorage`. Gdy odczytana wartość różni się od tej, którą addon dostał w
  `ui_state`, wygrywa wartość z magazynu po walidacji albo domyślna powłoki.
- **Czego to nie dowodzi.** Zgodność ze strukturą nie dowodzi, że wartość nie przyszła z wyniku RPC:
  id notatki z wyniku wyszukiwania ma poprawny kształt i może zostać zapisany - to zamierzone, id nie
  jest treścią. Reguła gwarantuje tylko, że żaden kształt nie mieści dowolnego tekstu (tytułu,
  fragmentu, odpowiedzi funkcji serwera).
- Tylko w pamięci strony: dane dokumentów Yjs, wyniki RPC, `__draft`, znaczniki tworzenia
  (`UI_NEW_SPENT`, `UI_ED_CREATING`), moduły `client.wasm`, kolejki i stany instancji klienta. Kod
  klienta nie ma importu do magazynu przeglądarki.
- Test Notatek: lista `persist` i jej kształty równe przypiętej liście, `tab_element` daje tylko
  `{id, kind}`; zapis tablicy kart z dodatkowym kluczem albo tekstem spoza gramatyki nie trafia do
  `localStorage`; zapisana szerokość `{kind: "px", value: 320}` przeżywa przeładowanie; wartość w
  `localStorage` spoza kształtu nie trafia do magazynu po powłoce i znika z `localStorage`.

## 5. Protokół

### 5.1 `ServerCall` / `ServerReply`

| Tag | Nazwa | Kierunek | Pola |
|---|---|---|---|
| 0x0132 | `ServerCall` | przeglądarka → Core | `{0: addon_id, 1: panel_id, 2: panel_epoch u64, 3: name tstr, 4: args bstr, 5?: idempotency_key bstr16, 6: user_gesture bool}` |
| 0x0133 | `ServerReply` | Core → przeglądarka, `host_only_tag` | `{0: addon_id, 1: panel_id, 2: panel_epoch, 3: name, 4: status ActionStatus, 5?: result bstr}` (`ActionStatus` niesie `ErrorCode` i `retry_after_ms` jak w `ActionAck`) |
| 0x0134 | `CancelRead` | przeglądarka → Core | `{0: addon_id, 1: panel_id, 2: panel_epoch u64, 3: intent u64}` |

Intencja = `correlation_id` ramki transportu; `ServerReply` kończy intencję. `idempotency_key` tylko
dla `mutates` (K12; brak przy `mutates` = `rejected TypeMismatch`), wydaje go host przeglądarki
(§4.2). `user_gesture` ustawia host przeglądarki z rzeczywistego zdarzenia; to deklaracja klienta,
NIGDY dowód autoryzacji - Core i funkcja serwera nie opierają na nim żadnej decyzji o dostępie (K11).
`result` = zakodowany `Result<T, E>` funkcji przy `status = Ok`; inny status = błąd hosta, mapowany na
`ServerOutcome` (§4.2).

Dla wysłanego odczytu `latest` z `mutates = false` host wysyła `CancelRead`
po porzuceniu zadania, upływie limitu oczekiwania lub zakończeniu modułu.
Pole `intent` wskazuje `correlation_id` pierwotnego wywołania. Core sprawdza
deskryptor funkcji, połączenie, użytkownika, panel i epokę. Usuwa odczyt
z kolejki lub sygnalizuje przerwanie uruchomionego zadania. Zamknięcie epoki
przerywa wszystkie takie odczyty panelu. Wiadomość nie ma osobnego
potwierdzenia. Spóźniona odpowiedź porzuconego zadania nie budzi modułu.

### 5.2 Ścisłe kodowanie

Ręczne dekodery w stylu `wire_union.rs` dla wszystkich nowych struktur; argumenty i wyniki: Core
sprawdza kanoniczność CBOR i rozmiar (`max_arg_bytes`, `max_reply_bytes`), wrapper i stub dekodują
ściśle; pola struktur pilnują wektory złote.

### 5.3 Przyjęcie i wykonanie

- **Macierz `UiCallKind::ServerCall` w funkcjach hosta** (W5; każde `matches!` na `UiCallKind` staje
  się wyczerpującym `match`, żeby następny rodzaj wymusił decyzję):

| miejsce | `ServerCall` |
|---|---|
| `host_functions/ui.rs:627-633` (korelacja, basis) | jak `Action`: `(Some(intent), Some(intent))` |
| `host_functions/state.rs:292` (klucz efemeryczny panelu) | jak `Action` |
| `host_functions/files.rs:392` (`file.grant`) | jak `Action` |
| `host_functions/collab.rs:70` (`collab.open`) | jak `Action` |
| `background/jobs.rs:464-467` (`job_start_v1`) | dozwolony (Notatki: `dialog_submit`, `empty_trash`); `on_complete` joba nadal biegnie jako `StreamCompletion` z `__host_completion`, nieosiągalne z przeglądarki (`HostCompletions`) |
| `ui_stream.rs:584` (`ui_stream_bind_llm_v1`) | odmowa `Operation` (strumień panelu wiąże tylko `Action`) |
| `background/jobs.rs:606` (tylko `Background`) | bez zmian |
| nowe `call_context_v1` (§3.1) | `kind = 1`; dla `tf_auth__` `kind = 2` z tym samym stemplem |

- `ServerCall` wymaga uprawnienia `ui`, tak jak renderowanie panelu. Uprawnienie `llm` dotyczy modeli i agentów.
- Te same sprawdzenia przy przyjęciu i po wyjściu z toru: sesja, addon włączony i widoczny, panel w
  epoce z powłoką (lustro, §2.2), generacja przypięta do zadania (§2.8), `client_code_admitted` i
  zgodność bajtów modułu wykonawcy (K9, także przed `tf_auth__` i przed wydaniem zapisanego wyniku),
  funkcja w deskryptorze, rozmiar argumentów; limity (`rate`, tor) liczone także dla odmów.
- Tor = `lane` z deskryptora, ten sam `ui_lanes.rs` co akcje (wspólny tor FIFO kart użytkownika per
  panel). `SupersedeKey { Action(String), ServerFn(String) }` zastępuje `LaneJob.action_id` i
  `UiCallStamp.action_id`, także dla strumieni; `UiCallKind::ServerCall`. Zakończenia hosta na osobnej
  ścieżce (`StreamCompletion`, joby, `HostCompletions`) - funkcja serwera nigdy nie jest zakończeniem.
- **Termin oczekiwania w kolejce egzekwuje Core, aktywnie.** Każde zadanie przeglądarki na torze
  (`Action`, `PanelOpen`, `ServerCall`) dostaje przy przyjęciu `queue_deadline = przyjęcie +
  LANE_QUEUE_WAIT_MAX (10 s)`. Sprawdzenie tylko przy starcie nie wystarcza: wykonawca toru bierze
  następne zadanie dopiero po `spawn_blocking(job.run).await` (`ui_lanes.rs:278-305`), więc za
  60-sekundowym strumieniem odpowiedź przyszłaby po 60 s. Dlatego `UiLanes` ma jedno zadanie
  wygaszające (tokio, niezależne od wykonawców torów): śpi do najbliższego `queue_deadline` (kopiec
  terminów), a potem pod `self.lanes` (ten sam mutex co przyjęcie, start w `work`, wypieranie i
  `drop_connection`) wyjmuje z kolejek zadania po terminie do listy lokalnej, a ich
  `reject(Rejection::Expired)` woła PO zwolnieniu mutexu (jak dzisiejsze `rejected` przy przyjęciu,
  `ui_lanes.rs:209-248`): `reject` wstawia do `UiOutbox` i zamyka panele, więc nie może biec pod
  `self.lanes`.
  **Wyścig jest atomowy:** zadanie opuszcza kolejkę dokładnie raz, pod tym mutexem, a kto je wyjął,
  ten odpowiada: start (`work` → `running`), wypieranie (`Superseded`), wygaszenie (`Expired`) albo
  zamknięcie połączenia (`drop_connection`, bez odpowiedzi). Start sprawdza dodatkowo termin pod tym
  samym mutexem (zadanie po terminie, którego wygaszacz jeszcze nie dotknął, jest wygaszane zamiast
  startu). Odpowiedź `Expired`:
  - `Action` → `ActionAck` `rejected` z `QueueWaitExpired` (0x120A);
  - `ServerCall` → `ServerReply` `rejected` z `QueueWaitExpired` (`ServerOutcome::QueueExpired`);
  - `PanelOpen` → `fail_panel_open` (`ui_channel.rs:299-335`) z kodem `QueueWaitExpired`:
    skorelowany `PanelError`, potem `close_panel` epoki (lustro, `close_panel_handles`, §2.3).
  Zadania hosta (`host_only`) terminu kolejki nie mają. Czas pracy ogranicza termin toru
  (`action_deadline`, `ui_lanes.rs:50-55`: 2 s / 120 s, desktop pułapką epoki); `PanelOpen` nie ma
  twardego terminu pracy (CLAUDE.md, "Hard action deadline").
- **Termin otwarcia panelu w przeglądarce i anulowanie po intencji.** `PANEL_OPEN_TIMEOUT_MS` (dziś
  10 s, `addon-app.js:461-464`) obejmuje kolejkę i pracę: 10 s + 20 s = 30 s. Epokę nadaje Core
  (`allocate_panel_epoch`, `ui_session.rs:1449-1454`), a przeglądarka poznaje ją dopiero z powłoki
  (`addon-app.js:238`, `739`); `PanelClose` z nieznaną epoką jest ignorowany (`ui_session.rs:1457-1475`),
  więc `PanelClose(0)` po 30 s nic by nie zamknął, a powłoka z 35. sekundy zarejestrowałaby uchwyty.
  Dlatego anulowanie idzie po intencji otwarcia:
  - `PanelClose` dostaje klucz 4 `open_intent?: u64` (§5.4); Core zapisuje przy przyjęciu `PanelOpen`
    w panelu sesji `open_intent` (= `correlation_id` ramki), związany z połączeniem, panelem i nadaną
    epoką; `PanelClose{open_intent}` zamyka panel tego połączenia, którego `open_intent` się zgadza,
    w dowolnym stanie (`opening` albo `ready`) - ta sama droga co `close_panel` (lustro,
    `close_panel_handles`, §2.3);
  - powłoka jest rejestrowana W TRAKCIE wywołania funkcji hosta przez addon
    (`register_shell`, `host_functions/ui.rs:1231-1246`; Notatki wysyłają ją przed odtworzeniem
    kolekcji, `notes/src/ui.rs:1213-1227`), a `run_panel_open` tylko sprawdza po powrocie, że istnieje
    (`ui_channel.rs:354-368`). Dlatego sprawdzenie `opening` jest w ZATWIERDZENIU powłoki: przy
    `register_shell` (także gdy powłoka jest członkiem `Batch`), pod `S → O` w tej samej operacji
    sesji co przejście lustra `opening → ready` (§2.2). Epoka zamknięta albo inna → odmowa
    zatwierdzenia (`stale_epoch`), nic nie trafia do `UiOutbox` ani lustra. Po powrocie handlera
    `run_panel_open` sprawdza DOKŁADNĄ epokę otwarcia w stanie `ready` (nie samo "jakaś powłoka
    istnieje"); inaczej `PanelError{StalePanelEpoch}` z korelacją, a uchwyty `Addon` otwarte w
    `on_panel_open` są zamykane przez `close_panel_handles` tej epoki;
  - przeglądarka wysyła `PanelClose{panel_epoch = 0, open_intent}` przy KAŻDYM porzuceniu oczekującego
    otwarcia: po terminie, przy `teardown` (nawigacja, inny addon - dziś `teardown` czyści timer,
    zapomina intencję i zamyka tylko znaną epokę, `addon-app.js:398-405`) i przy zastąpieniu
    oczekującego otwarcia nowym (resync, ponowienie); potem zapomina intencję (`forgetOpenRequest`) i
    ignoruje każdą spóźnioną odpowiedź z tą korelacją (powłokę, `PanelError`, komunikaty). Gdy epoka
    jest już znana (powłoka przyszła), zostaje dzisiejsze `PanelClose{panel_epoch}`;
  - przeglądarka przyjmuje ATOMOWY `Batch` otwierający panel (powłoka jako członek, np.
    `PanelShell` + `StateSnapshot`, test Core `host_functions/ui.rs:2169-2184`). Dziś `preflightBatch`
    zwraca `drop`, gdy `s.awaitingShell || !s.store` (`addon-app.js:573-598`), więc panel zostaje w
    `awaitingShell` i poprawne otwarcie jest anulowane po 30 s. Reguła: gdy panel czeka na powłokę, a
    `Batch` zawiera `PanelShell`, przeglądarka sprawdza najpierw intencję (`correlation_id` =
    oczekujący `open_intent`, inna albo zapomniana = odrzucenie całości) i epokę. Epoka jest sprawdzana tylko w obrębie
    BIEŻĄCEGO połączenia: licznik epok jest per proces i startuje od 1 (`ui_session.rs:143-149`), a
    przeglądarka trzyma sesje paneli przez ponowne połączenie i resync (`addon-app.js:320-330`), więc
    po restarcie Core poprawna epoka 1 jest mniejsza od zapamiętanej 120. Zapamiętana dolna granica
    epoki panelu jest zerowana w `beginConnection()`; w obrębie połączenia epoka powłoki musi być
    większa od każdej epoki tego panelu widzianej na tym połączeniu, a o przynależności do otwarcia
    rozstrzyga intencja. Potem przeglądarka buduje TYMCZASOWY stan nowej powłoki: drzewo
    (`validate_tree`), magazyn stanu zasiany `PanelShell.initial_state` jako migawką rewizji 0 (jak
    zatwierdzenie powłoki, `addon-app.js:764-771`; pusty magazyn odrzucałby poprawne łaty, np.
    `initial_state {items: []}` + `StatePatch` 0→1 `append_array`, które Core przyjmuje,
    `host_functions/ui.rs:1328-1346`, a powtarzana odpowiedź addonu dawałaby pętlę resync), bez
    odczytu utrwalonego `__ui`; osobny `UiFreshness` po resecie (bo `admitSlot` zmienia stan,
    `ui-freshness.js:189-195`); symulację kolekcji po zastosowaniu deklaracji nowej powłoki z
    zachowaniem istniejących kursorów (bo `declare` zmienia limity i przynależność,
    `collection-store.js:703-729`). Względem tego stanu waliduje KAŻDY pozostały element w
    kolejności (`stateRev`, wymagany stan przed łatą, kolekcje, sloty). Dopiero
    gdy wszystkie przejdą, cały `Batch` jest zatwierdzany: najpierw powłoka (z odczytem utrwalonego
    stanu po walidacji, §4.6), potem reszta; jakikolwiek błąd = nic nie jest zatwierdzane i
    następuje resync (PanelClose + PanelOpen) jak dla `PatchRejected`. Więcej niż jedna powłoka w
    jednym `Batch` = odrzucenie całości. `Batch` bez powłoki przy `awaitingShell` dalej jest
    pomijany.
  Aktywne wygaszanie zadań w kolejce (wyżej) zostaje bez zmian; termin przeglądarki dotyczy pracy już
  rozpoczętej.
- Wykonanie: eksport `tf_srv__<name>(args_ptr, args_len, out_ptr, out_cap, out_len_ptr) -> i32` w
  instancji z puli (stempel `UiCallKind::ServerCall`, macierz host fns w W5). Bufor wyniku ma od razu
  pełne `max_reply_bytes`; `ABI_OUTPUT_BUFFER_TOO_SMALL` NIE powoduje ponownego wywołania (inaczej niż
  `call_tool`, `lib.rs:998-1037`, które ponawia całe wywołanie): wywołanie kończy się `Error` z
  `MessageTooLarge`, a przy `mutates` wpis K12 przechodzi w `unknown` (mutacja mogła się wykonać).
  Pułapka, paliwo, termin = ten sam koniec bez ponowienia.
- `ServerReply` przez `push` z `completes`: `complete_intent` i `enqueue` pod jedną blokadą
  (`ui_channel.rs:117-130`), po komunikatach UI wywołania na tej samej kolejce.
- Idempotencja mutacji: K12; limity kolejki: K13; terminy i porzucenie: K14.

### 5.4 Numery na drucie (sprawdzone w kodzie)

| Pozycja | Numer | Stan dziś |
|---|---|---|
| `CollabFrame.Open/Opened/OpenRefused`, `CollabOpenRefusal` | 35/36/37, 0-4 | ostatni `Reset = 34` (`wire-numbers.lock:1904`) |
| `RichEditor` klucze, `DocHistory` klucze | 16-24, 2-4 | ostatnie 15 i 1 (`schema/data.rs:7852-7896`) |
| `StateCondition.EqualsPath` / `NotEqualsPath` | 4 / 5 | ostatni `NotEquals = 3` (`wire-numbers.lock:1388`) |
| `Handler.Client` (`handler = 1`, `params = 2`, `include_state = 3`) | 3 | ostatni `Both = 2` (`wire-numbers.lock:1208`) |
| `UiDecl.persist_shapes`; `PersistShape` (unia 0 `Bool`, 1 `Int`, 2 `Enum`, 3 `Id`, 4 `List`, 5 `Records`, 6 `Record`, 7 `OneOf`), `RecordField` (0-2) | klucz 2; nowe w lock | `UiDecl` klucze 0-1 (`panel.rs:185-193`) |
| `CallContext` (0-4), `ClientEvent` (0-2), sekcja `tentaflow.wire_rev` | nowe | ABI, nie drut przeglądarki |
| `PanelClose.open_intent` | klucz 4 | `PanelClose` klucze 0-3 (`panel.rs:350-361`) |
| `SlotDecl.owner` (klucz), `SlotOwner.Server` / `Client` (nowy enum w lock) | 6; 0 / 1 | `SlotDecl` klucze 0-5 (`slot.rs:198-208`) |
| `PanelShell.client` | klucz 13 | ostatni `palette` = 12 (`panel.rs:166-167`) |
| `PanelShell.client_unavailable`, `ClientUnavailable` (nowy enum w lock: 0 `NotAdmitted`) | klucz 14; 0 | wyklucza się z kluczem 13 |
| `UiTag::ServerCall` / `ServerReply` | 0x0132 / 0x0133 | ostatni `ActionAck = 0x0131` (`ui_payload.rs:42-43`) |
| `ErrorCode::CallInProgress` / `StaleIdempotencyKey` / `QueueWaitExpired` | 0x1208 / 0x1209 / 0x120A | ostatni `ActionSuperseded = 0x1207` (`error_code.rs:51`); `QueueOverflowed = 0x1602` już jest; `MessageTooLarge = 0x1101` używany dla wyniku ponad `max_reply_bytes` |
| `ClientModuleRef` klucze 0-7, `ServerFnInfo` 0-4 | nowe struktury | - |
| `ServerOutcome` (ABI klienta) | 0-11 (§4.2) | nowy enum w lock |
| `ClientWake.kind` | 0 reply / 1 timer / 2 watch | nowy enum w lock |
| `MessageBody::AddonClientModuleRequest` / `AddonClientModuleChunk` | nowe warianty na końcu (tagi po nazwie) | append-only |

Każdy nowy enum i unia rejestrowane w `ALL_WIRE_ENUMS` / `ALL_WIRE_UNIONS` (`walk.rs:32`), wpisy w
lock dopisywane na końcu swojej grupy, wektory złote regenerowane
(`TENTAFLOW_PRINT_DOTNET_GOLDEN=1`).

### 5.5 `ADDON_WIRE_REV` i `SCHEMA_VERSION`

- **`ADDON_WIRE_REV` = 3**, jedno podbicie w W1 dla całej specyfikacji: nowy eksport wołany przez Core
  (`tf_srv__*`, `tf_auth__*`) i nowe pozycje w tym, co addon dekoduje, nie mieszczą się w wyjątkach reguły
  (`lib.rs:33-46`). Wszystkie addony wbudowane przebudowane w tej samej wersji binarki.
- **`SCHEMA_VERSION` = 35** bez zmian (`envelope.rs:324-331`: komunikaty przeglądarki append-only nie
  podbijają).
- Starszy węzeł: parser manifestu ignoruje nieznaną tabelę `[client]` i odmawia przez rewizję, ALE
  jego `boot_instance` wykonuje `_start`/`_initialize` z dołączonymi funkcjami hosta PRZED
  sprawdzeniem rewizji (`addon/mod.rs:2750-2771`, dla adapterów z `needs_wasi_start`: NativeAOT,
  CPython). Addon C# w rewizji 3 może więc na starym węźle wykonać swój init, zanim zostanie
  odrzucony jako "missing" (rewizja 3 nie ma eksportu `tentaflow_wire_rev`, §3.3); addon Rust (bez
  WASI init) nie wykonuje niczego. Gwarancja K10 obowiązuje
  od węzła z W4. Węzeł sprzed W4 w mesh z węzłem rewizji 3 to stan przejściowy, który wyklucza
  zasada aktualizacji wszystkich węzłów mesh razem (CLAUDE.md, "rebuild all mesh nodes together");
  ta specyfikacja nie obiecuje dla niego więcej niż powyższe.

## 6. Stan i spójność

| Obiekt | Pisze | Czyta klient |
|---|---|---|
| korzenie addonu | wyłącznie Core | tak |
| `__ui`, `__draft`, `__optimistic` | przeglądarka (z ograniczeniami K11) | tak |
| kolekcje | wyłącznie Core | tak, stan zatwierdzony |
| treść slotów `owner = server` / `client` | Core / wyłącznie kod klienta | - |
| widoczność slotów | Core i lokalne dotknięcie | - |
| dokumenty collab | Yjs + Core (§2), tylko bieżący dokument (§2.5) | przez `RichEditor` |

Kursor kolekcji zapisuje numer i opcjonalny znacznik magazynu `origin` nadany przez Core.
Zmiana magazynu wymaga resetu danej kolekcji. Raportowanie kursora w `PanelOpen`,
wstępne sprawdzenie paczki oraz jej wycofanie zachowują parę razem. Dopóki klient
nie zatwierdzi ostatniej porcji, nie zgłasza kursora nowego magazynu.

Jeden właściciel treści slotu (Q2): Core odrzuca `SlotContent`/`SlotClear` addonu do slotu klienta,
także w `Batch` i we fragmentach statycznych `PanelShell` (`validate_slot_ownership`,
`ui_session.rs:1068-1087`, dostaje właściciela). Resync niszczy instancję; `__draft` nie przeżywa nowej
powłoki (`addon-app.js:741-760`). Wywołania serwera z kodu klienta nie są trzymane ani odtwarzane;
`flush_debounce` przy przełączeniu edytora pozostaje obowiązkowe. Kod klienta nie ma własnego
magazynu: wszystko, co ma przeżyć resync, jest w stanie addonu na serwerze albo w `__ui`.

## 7. Bezpieczeństwo

Model zagrożeń: (1) użytkownik przeciw serwerowi - kontroluje przeglądarkę, `client.wasm` i ramki;
(2) addon przeciw użytkownikowi - kod addonu w origin dashboardu; (3) węzeł mesh / paczka bez
zatwierdzenia. Autoryzacja i walidacja domenowa zawsze w funkcji serwera; tożsamość z hosta; brak
sekretów w kliencie; Core nigdy nie przyjmuje od klienta tożsamości, epok innych niż bieżąca, toru,
klucza wypierania, nazw zakończeń, ścieżek stanu addonu do zapisu, fragmentów UI, `state_overlay`,
kursorów kolekcji, poziomu dostępu do dokumentu (tylko `want`). CSP: przy zaostrzeniu `script-src`
potrzebne `'wasm-unsafe-eval'` (dotyczy już codec wasm). Iframe (`www/js/addon-ui-host.js`)
odrzucony: bez wspólnych rendererów, stanu i kolekcji. Kontrakt K9-K14 (§12) obowiązuje w całości.

## 8. Notatki

Zmiany fundamentu (§2.4, §2.7) plus podział:

| Handler dziś | Cel |
|---|---|
| nawigacja (lista, karty, linki rozwiązane) | `LocalAction` + fundament (§2.7), bez rundy |
| `note_ctx` | `#[client] show_ctx` + `#[server] note_ctx` (`latest`), sloty `ws-ed-meta-ctx` i `ws-ctx-body` z `owner = client` |
| `new_note`, "Utwórz" z wiki-linku | bez zmian względem §2.4 (bramka `SP_NEW_ID` + akcja): chrome jest już lokalny, a ścieżka tworzenia jest zamknięta przeglądami 7-16 |
| `note_reissue`, `new_id_refresh`, `tab_close` | akcje serwera (§2.4); woła je renderer albo sekwencja deklaratywna |
| `open_link` | akcja serwera |
| `folder_dialog`, `tag_dialog`, `note_menu` | `#[client]` (dialog z danych kolekcji, bez rundy) |
| `dialog_submit`, `save_tag`, `set_pinned`, `move_note`, `trash_note`, `restore_note`, `purge_note`, `empty_trash` | `#[server(lane = "serial", mutates, replay = ...)]`, wołane z handlerów `#[client]`; `dialog_submit` i `empty_trash` startują joby (`job_start_v1` dozwolony dla `ServerCall`, §5.3), zakończenie joba bez zmian |
| `fts_search` | `#[server(lane = "latest")]` + render klienta |
| `palette_fts` | zostaje akcją serwera: `PaletteBackend` ma obowiązkowe `action_id` wysyłane przy każdym tekście, a jego `handler` jest wyborem wyniku (`palette.rs:82-104`, `panel-palette.js:71-79`, `ui_workspace.rs:611-617`); kontrakt palety bez zmian |
| `run_search`, `search_*` | zostają akcjami `stream` |
| `JOB_DONE` | akcja (zakończenie hosta), nigdy funkcja serwera |

Skróty i statyczne pozycje palety mogą wskazywać `Handler::Client` od początku (Q11); backend palety
nie (wyżej). Funkcja serwera, która zastąpiła
akcję, usuwa ją z `declared_actions` (zasada 3 i 5).

## 9. P0 - sprawdzenie łańcucha narzędzi

Wykonane; wyniki: `P0-WYNIKI.md` (sonda poza produkcją, kod szkieletu zastępuje W6). Potwierdzone na
desktopie (rustc 1.100.1, Chromium 149, WebKit 26.5, wasmi 1.1): build `wasm32-unknown-unknown` z
`--max-memory`, zbiór rozszerzeń §3.4, eksporty per funkcja w Rust, sklejanie sekcji deskryptora i ich
przeżycie `strip = true`, stempel i statyczny odczyt `tentaflow.wire_rev` także dla artefaktów C#,
wasmi z importami-pułapkami, instrumentacja własnym przebiegiem, `compile`/`instantiate` w
przeglądarkach. Wniesione poprawki: §3.1 (deskryptor w crate addonu), §3.3 (stos 256 KiB, warunki
`--max-memory`), §3.4 (jedyny eksport niefunkcyjny `memory`), §3.6 (granice bloków, plik pochodny),
§3.7 (ok. 565 KB raw przed instrumentacją), §4.4 (`collection_query` 500 na element).

Otwarte (do sprawdzenia w pakietach, które dostarczą brakujące elementy):
- iOS na fizycznym urządzeniu: `compile`/`instantiate` instrumentowanego `client.wasm` i
  `customSections` w WKWebView, szybkość paliwa i pętla do pułapki 20 M, odczyt `tentaflow.wire_rev`
  przez Core (wasmi w procesie) dla artefaktów C#;
- koszt importu na bajt (`+1 / B`) - po powstaniu `client-imports.js` (W8), tym samym harnessem;
- eksporty `tf_srv__*` / `tf_auth__*` z NativeAOT - po powstaniu generatora `[ServerFn]` (W6, §3.8);
- prawdziwy podział Notatek (`show_ctx` / `note_ctx`) z featurem `client` SDK i backendem `getrandom`
  custom dla `wasm32-unknown-unknown` (W6, W9);
- silnik bez JIT w WebKit (jedyna liczba: wasmi).

Testy kodu klienta (zasada 10; poza K9-K14, które mają własne kryteria): wektory złote nowych struktur
i deskryptora; deskryptor niezgodny z eksportami → odmowa paczki; moduł z niedozwolonym importem,
rozszerzeniem albo `start` → odmowa; instrumentacja: pętla bez końca → pułapka paliwa w odcinku,
import bez paliwa → bez wykonania; trzy odcinki > 50 ms → handlery wyłączone; `render` do slotu
`owner = server` i fragment z wiązaniem `TwoWay` do korzenia addonu → odmowa; `ServerCall` funkcji
spoza deskryptora / w starej epoce / innej generacji → odmowa bez wykonania; moduł z niezgodnym
SHA-256 → brak instancji; żaden zapis do IndexedDB / Cache API; deskryptor z nazwą bez eksportu
`tf_srv__*` → odmowa paczki; wynik `mutates` większy niż `max_reply_bytes` → dokładnie jedno wykonanie
i `unknown`; `ServerCall` i `PanelOpen` czekające za 60-sekundowym strumieniem → `QueueWaitExpired` po 10 s (nie po
końcu strumienia), bez wykonania; `PanelOpen` wygaszony → `PanelError` z korelacją, epoka usunięta z
lustra; wyścig wygaszenie / start / wypieranie / zamknięcie połączenia → dokładnie jedna odpowiedź;
"przypnij" na A w trakcie ładowania modułu, potem przejście na B → przypięte A; `empty_trash` z
karty o innej epoce niż poprzednie wywołanie instancji z puli → `StatePatch` joba przyjęty;
init modułu trwający podczas resetu kolekcji 10k → kolekcja zastosowana, bez resyncu; błąd kompilacji
→ kolejka zdarzeń odrzucona, renderer działa; `server_call_drop` → odpowiedź nie budzi modułu;
`ServerCall` uruchamia job, `bind_llm_stream` z `ServerCall` → odmowa; `on_panel_open` trwający 35 s,
`PanelClose{open_intent}` po 30 s → powłoka porzucona, uchwyty `Addon` zamknięte, spóźnione odpowiedzi
zignorowane przez przeglądarkę; `retry_of` po `Ok` → odmowa importu, po `QueueExpired` → ten sam
klucz.

## 10. Plan pakietów

Zasada każdego pakietu: reguła jednej klatki (§1.4) nie może się pogorszyć; testy pomocnicze usuwane
przed zamknięciem (zasada 10); dokumentacja protokołu w tym samym pakiecie co zmiana drutu.

| Pakiet | Zakres | Pliki | Zależy od |
|---|---|---|---|
| P0 | §9 | szkielet poza produkcją | - |
| W1 Kontrakt drutu | §2.1, §5.4, `StateCondition` 4/5, `Handler.Client.include_state`, `UiDecl.persist_shapes` + `PersistShape` (§4.6), `ClientModuleRef`/`ServerFnInfo`, `ServerCall`/`ServerReply`, `ServerOutcome`, `ClientWake`, struktury ABI klienta (§4.2), lock, `ALL_WIRE_*`, złote, codec wasm (`code`/`reason`, `retryAfterMs`, `state_condition_to_js`, nowe ramki), lustro C#. Nowe pola `PanelShell.client` i `SlotDecl.owner` opcjonalne, więc W1 aktualizuje WSZYSTKIE miejsca konstrukcji i każdy wyczerpujący `match` na `PanelShell`, `SlotDecl`, `Handler` i `ErrorCode` w tym samym pakiecie (grep `PanelShell {` / `SlotDecl {`: addony `contacts/src/lib.rs:218`, `notes/src/ui_workspace.rs:321`, `rag/src/ui.rs`, `tentavision/src/lib.rs`, `sdk-showcase/src/{lib.rs,n2.rs}`, Core `addon/background/jobs.rs`, `addon/host_functions/ui.rs`, spec `ui_payload.rs`, `walk.rs`, `panel.rs`, `slot.rs`, testy `ui_v1_roundtrip.rs`, `dotnet_golden.rs`, C# `Ui/Messages.cs`); `Handler::Client` do czasu W8 odrzucany przez Core jako `UnknownAction` (żaden addon go jeszcze nie emituje). Konstruktory `UiDecl` (z `persist_shapes` i kształtami Notatek oraz sdk-showcase ustawionymi już tu, bo walidacja wymaga kompletności): `sdk-showcase/src/n2.rs:1560-1579`, `sdk-showcase/src/lib.rs:1171`, `notes/src/ui_workspace.rs:398`, `src/addon/host_functions/ui.rs:2325`, `tentaflow-sdk-spec/tests/dotnet_golden.rs:173`, testy `panel.rs:558`, `665-670`; rzut `persist_shapes` w codec wasm (`tentaflow-protocol-wasm/src/lib.rs:2328-2332`); `PanelClose.open_intent`, `PanelShell.client_unavailable` + `ClientUnavailable`. Cały workspace i testy C# zielone po W1 | `tentaflow-sdk-spec/src/{protocol/collab.rs,protocol/ui/{handler,slot,panel,ui_payload,error_code,validation,walk,action}.rs,protocol/ui/schema/data.rs}`, `wire-numbers.lock`, `tentaflow-protocol/src/` (`MessageBody`), `tentaflow-protocol-wasm/src/{lib.rs,collab.rs,ui_plan.rs}`, `tentaflow-sdk-dotnet/` (spec + golden), miejsca konstrukcji wyżej | - |
| W2 Core: collab, kanał UI, cykl życia | §2.2, §2.3, `add_handle` (§2.4), §2.8, K13, `UI_RETAINED_MAX`, lustro paneli w operacjach sesji (wspólny kontrakt collab i kanału UI: lustro zatwierdzonych paneli i `close_panel_handles` - dlatego jeden pakiet), `LANE_QUEUE_WAIT_MAX`, aktywne wygaszanie z `Rejection::Expired` (odrzucenia po zwolnieniu mutexu), `PanelClose{open_intent}` i odrzucenie powłoki zamkniętej epoki, i `QueueWaitExpired` dla akcji i `PanelOpen` (§5.3), `validate_slot_ownership` z właścicielem | `tentaflow-core/src/collab/{mod.rs,room.rs,handles.rs,hooks.rs,store.rs}`, `src/api/dashboard/ws_binary.rs`, `src/addon/host_functions/collab.rs`, `src/dispatch/{ui_channel.rs,ui_lanes.rs}`, `src/addon/{ui_session.rs,mod.rs}` | W1 |
| W4 Paczka i moduł klienta | §3.4-§3.6, K9 (kod klienta i funkcje serwera tylko z `BundledAddon` lokalnej binarki, `compute_bundle_hash` z plikami klienta, warunek `client_code_admitted` z niepustym zatwierdzonym hashem sprawdzany też przy przyjęciu i starcie `ServerCall`, przed `tf_auth__` i przed zapisanym wynikiem, porównanie bajtów `addon.wasm` z `BundledAddon.wasm_bytes` przy kompilacji wykonawcy, `client_unavailable` w powłoce, odmowa `client_code_bundled_only` dla paczek wgranych i z mesh), K10 (rewizja z sekcji, statycznie, wszystkie ścieżki łącznie z `link_failure`; usunięcie `instantiate_with_trap_imports`), stempel `tentaflow.wire_rev` w `build.rs` (Rust i C#, kopia `server_fns.cbor` z kontenera macOS). Usunięcie eksportu i bramki rewizji wszędzie, gdzie występuje: CLAUDE.md "Addon UI channel" (tekst bramki ABI, dziś ok. linii 558-568), SDK Rust `addon-sdk/sdk/src/lib.rs:5008`, addony z własnym eksportem `phone/src/lib.rs:75` i `go2/src/lib.rs:3173`, C# `AddonRuntime.cs:246` i generator `tentaflow-sdk-gen/src/gen_csharp.rs:39-42` (`AddonWire.Rev` zostaje jako źródło numeru stempla), `tentaflow-core/build.rs:3712-3749` (sprawdzenie eksportu w buildzie → sprawdzenie sekcji), stała `ADDON_WIRE_REV_EXPORT` (`tentaflow-sdk-spec/src/lib.rs:25`), wspólny moduł testowy WAT (`addon/mod.rs:5513`, `5550`: eksport → sekcja), testy odmowy ABI `addon/mod.rs:5847`, `tests/addon_dotnet_e2e.rs:26-33`. Włączenie nadal odmawia przy KAŻDYM innym błędzie startu (statyczny odczyt rewizji nie dowodzi, że importy się łączą), dostarczenie §4.1 po stronie Core | `tentaflow-core/addon-wasm-check/` (nowy), root `Cargo.toml`, `src/addon/{bundled.rs,lifecycle.rs,mod.rs,runtime/runtime_wasmi.rs}`, `tentaflow-core/build.rs` (`BundledAddon`), obsługa `MessageBody` modułu w dispatch | W1 |
| W5 Core funkcje serwera | §5.1-§5.3 (eksporty per funkcja, bufor `max_reply_bytes`, macierz `UiCallKind`, funkcja hosta `call_context_v1`), sprawdzenia K9 przy przyjęciu i starcie wykonania, przed `tf_auth__` i przed zapisanym wynikiem, K12 (tabela, próg, `tf_auth__`), `SupersedeKey` | `src/dispatch/{ui_channel.rs,ui_lanes.rs}`, `src/addon/{ui_session.rs,mod.rs,ui_stream.rs}`, `src/addon/background/jobs.rs`, `src/addon/host_functions/{ui.rs,state.rs,files.rs,collab.rs}`, migracja `addon_idempotency` + `addon_idempotency_floor` | W2, W4 |
| W6 SDK i build | §3.1-§3.3, §3.8, executor klienta, stuby, `getrandom` custom, `--max-memory` i `-zstack-size=262144` przy linkowaniu (P0), wyłączenie `alloc`/`dealloc` w buildzie klienta | `tentaflow-core/addon-sdk/macros/` (nowy), `addon-sdk/sdk/{Cargo.toml,src/lib.rs,src/client/,src/server_fn.rs,src/ui_v1/mod.rs}`, `tentaflow-core/build.rs`, `tentaflow-sdk-dotnet/TentaFlow.Sdk` (generator), `scripts/dotnet-addons/` | W1, W4 |
| W7 Przeglądarka: collab i edytor | §2.4-§2.6 (zainteresowanie, renderer, stany `reissue`, `creating`), zamknięcie panelu ≠ koniec sesji, dialog wylogowania i `endSession` na każdej drodze do logowania, w tym `auth-rejected` (`www/js/protocol/api-binary-shim.js`, `www/js/app.js`) (§2.5), anulowanie otwarcia po `open_intent` (§5.3), `DocStore` z trzema wymiarami i wstecznym ciśnieniem (§2.5), `CollabClient.discard`, `ctx.onActionSent` / `ctx.onActionOutcome`, `evaluateCondition`, reguła utrwalania i kształty §4.6, `PANEL_OPEN_TIMEOUT_MS` 30 s z `PanelClose` (§5.3), atomowy `Batch` z powłoką: walidacja na tymczasowym stanie nowej powłoki (magazyn zasiany `initial_state`, osobny `UiFreshness`, symulacja kolekcji) z kontrolą intencji i epoki w obrębie połączenia (granica zerowana w `beginConnection()`), zatwierdzenie całości (§5.3), `notifySessionChanged` przed usunięciem JWT i dialog zapisu czekający na `Written` szkicu źródła (§2.5) | `www/js/lib/collab/{collab-client.js,doc-store.js}`, `www/js/sdk-runtime/{specialized-rich-editor-renderer.js,specialized-doc-history-renderer.js,local-actions.js,state-store.js}`, `www/js/modules/addon-app.js` | W1, W2 |
| W8 Przeglądarka: runtime klienta | §4, `client_unavailable` (toast przy pierwszym użyciu, ukryte pozycje palety, K9), K11 (walidator fragmentów, lustro `declared_actions` §4.3), `include_state` dla `Handler::Client` zbierane w chwili zdarzenia (§3.2), maszyna stanów K14, `Handler.Client` w `LocalActionExecutor` (Core przestaje go odrzucać), pomiar §2.9 | `www/js/sdk-runtime/{client-host.js,client-module-loader.js,client-imports.js,client-limits.js}` (nowe), `local-actions.js`, `action-perf.js`, `addon-app.js`, `tentaflow-ui-validate-wasm/` (nowy), `src/addon/host_functions/ui.rs` (`validate_handler`) | W1, W5, W6, W7 |
| W9 Notatki | §2.4 (część Notatek), §2.7, §8, kontekst Notatek z `ServerCx` przed każdym wywołaniem (§3.1), `include_state` przypięcia, dialogów i tagów, `persist_shapes`, migracja `note_drafts` + `note_draft_key`, `[client]` w manifeście, i18n we wszystkich pięciu locale | `tentaflow-core/addons/notes/{manifest.toml,migrations/,i18n/,src/{lib.rs,ui.rs,ui_workspace.rs,ui_links.rs,drafts.rs,db.rs,folders.rs,feed.rs}}` | W2, W6, W7 (część klienta: W8) |
| W10 Odbiór i dokumentacja | §1.4, e2e §2.10 i §9, budżety, rozmiary | `tests/e2e/addon-action-budget.spec.js`, nowe e2e Notatek, `scripts/check-wasm-size.sh`, `docs/ADDON_BINARY_PROTOCOL_v1.md` (§6.2, §6.5.2, §20.2-§20.3, nowa sekcja kodu klienta), `docs/ADDON_UI_COMPONENT_CATALOG_v1.md`, `CLAUDE.md` ("Addon UI channel") | W9 |
| W11 Core: synchronizacja tożsamości i uprawnień (dopisany 2026-12-18 na polecenie właściciela; błędy istniejące przed tym planem, znalezione w W2 czytaniem kodu) | (a) Operacja rdzenia, KV i plików, której zastosowanie nie powiodło się przez stan węzła (główna baza zajęta, pełny dysk, błąd wejścia/wyjścia), czeka na ponowienie, a nie trafia do konfliktów; konflikt tylko dla operacji, której ten węzeł nigdy nie zastosuje. (b) `GroupMember`, `OrgMembership`, `UserIdentityKey`, `NodeUserAssignment`: późniejsze usunięcie nie może zostać wyprzedzone przez wcześniejsze dodanie czekające na brakujący wiersz (użytkownika, grupę, organizację, węzeł). Najpierw test odtwarzający każdy z błędów, potem poprawka. Bez regresji W2: ograniczone okno listy, brak zagłodzenia innych autorów, odświeżenie `PermissionChecker` po zwolnieniu blokady zapisu | `tentaflow-core/src/sync/{runtime.rs,core_materializer.rs,core_registry.rs}`, `src/sync/ledger/` | W5 (tylko kolejność edycji Core) |

Kolejność: W1, potem równolegle W2 i W4; W5 i W6 po nich; W7 po W2; W8 po W5-W7; W9 może zacząć część
fundamentu po W2 + W7, a część klienta po W8. Numer W3 nie jest używany (scalony z W2: lustro paneli
i `close_panel_handles` to jeden kontrakt, którego nie da się dostarczyć połową).

**Wydanie rewizji 3.** Podbicie `ADDON_WIRE_REV` do 3 trafia do drzewa w W1, ale żadne wydanie
(`scripts/release.sh`, tag) nie powstaje między W1 a ukończeniem W4: rewizja 3 wychodzi do
użytkowników dopiero razem z K9 (kod klienta tylko z binarki, `bundle_hash` z plikami klienta,
odmowa dla paczek wgranych i z mesh) i K10 (deskryptor sprawdzany bez wykonania, rewizja z sekcji
statycznej); ponowne zatwierdzenie addonów wbudowanych idzie dzisiejszym przepływem `bundle_hash`. Każdy pośredni stan gałęzi buduje się i przechodzi testy (zasada pakietów).

## 11. Ryzyka

| Ryzyko | Ograniczenie |
|---|---|
| Rozmiar `client.wasm` i walidatora UI | budżety CI (§3.7), P0 mierzy wcześnie |
| Wątek główny a ciężkie importy | koszt pobierany przed pracą, pomiar czasu ściany, wyłączenie po 3 × 50 ms |
| Rozjazd kodu wspólnego między targetami | importy czasu i losowości, `compile_error!` dla złej pary |
| Ponowne zatwierdzenie addonów wbudowanych po zmianie hasha | jednorazowe, istniejący przepływ `bundle_hash` (K9) |
| Defekty cyklu życia instancji i replikacji mesh | poza zakresem, backlog `LIFECYCLE-FINDINGS.md` |
| Każde przełączenie notatki to zimne otwarcie (brak retencji) | `Open` bez rundy przez addon; ładowanie widoczne; świadoma decyzja Q7 |
| Notatka spoza 10 000 w kolekcji i szkic po utracie uchwytu kosztują rundę (`reissue`) | przyjęte (Q13) |
| Złożoność odtwarzania przy przepełnieniu collab | ograniczona liczba ramek uzgadniania; test każdej pary zdarzeń (§2.10) |
| Mobile (wasmi) bez twardego terminu funkcji serwera | porzucenie po terminie K14, wynik `Disconnected` = "mogło się wykonać" |

## 12. Kontrakt bezpieczeństwa i cyklu życia (przyjęty)

Każda pozycja: wymagana własność, projekt, kryterium akceptacji (testy pakietu, §10). Przyjęte w
przeglądzie 5; "Kierunek" jest projektem do realizacji, a nie propozycją.

### K9. Kod klienta tylko z addonów wbudowanych w lokalną binarkę (do etapu C)

Zakres zawężony decyzją PM po przeglądzie 24: domyślna decyzja Q9 mówi, że do etapu C kod klienta
istnieje wyłącznie w addonach wbudowanych, więc K9 nie obejmuje paczek wgranych ani dostarczonych z
mesh. Defekty cyklu życia instancji i replikacji ujawnione przy próbach szerszego K9 są w
`LIFECYCLE-FINDINGS.md`.

- **Stan dziś.** Bramka wykonania porównuje hash katalogu z `installed_bundle_hash` instancji, ale
  pusty zatwierdzony hash przepuszcza (`addon/mod.rs:5213-5237`); hash jest pusty po uploadzie i
  odbiorze z mesh (`lifecycle.rs:930-938`, `1668-1680`) i nie jest replikowany
  (`sync/core_materializer.rs:654-702`). Materializator sync nadpisuje `manifest_json`
  (`core_materializer.rs:654-672`). `compute_bundle_hash` (`addon/bundled.rs:309-333`) obejmuje
  `addon.wasm`, manifest, `SKILL.md`, `DESCRIPTION.md`, `blocks.json`, migracje, przepływy i i18n.
  Upload i odbiór z mesh parsują paczkę w `lifecycle.rs:75` i `1645`.
- **Własność**, osobno dla każdego artefaktu, bo addon wbudowany C# z `[ServerFn]` ma
  `server_fns.cbor` bez `client.wasm` (§3.8):
  - `client.wasm` + `client_fns.cbor`: Core serwuje moduł i podaje `PanelShell.client` tylko dla
    addonu wbudowanego w LOKALNĄ binarkę, którego `bundle_hash` jest lokalnie zatwierdzony dla tej
    instancji;
  - `server_fns.cbor` + eksporty `tf_srv__*` / `tf_auth__*`: Core wykonuje funkcję serwera tylko pod
    tym samym warunkiem i tylko w module skompilowanym z bajtów `addon.wasm` tego addonu w binarce.
  Replikowane wiersze, `manifest_json` i pliki z mesh nie mogą tego zmienić. Każdy błąd sprawdzenia
  zamyka (fail-closed).
- **Kierunek.**
  - `BundledAddon` (generowany w `tentaflow-core/build.rs:1137`) dostaje `client_wasm_bytes`,
    `client_fns_cbor`, `server_fns_cbor` (puste bez kodu klienta), a `compute_bundle_hash` hashuje
    je jako nazwane fragmenty. Dodanie albo zmiana kodu klienta zmienia hash, więc przechodzi
    dzisiejsze zatwierdzenie (przebudowany addon wbudowany stoi do zatwierdzenia nowego hasha,
    "Aktualizuj") - to jest jednorazowe ponowne zatwierdzenie z Q5, bez osobnej migracji.
  - Warunek `client_code_admitted(addon_id)`: (a) `(package_id, package_version)` instancji to addon
    wbudowany obecny w lokalnej binarce; (b) `installed_bundle_hash` instancji jest NIEPUSTY i równy
    `compute_bundle_hash` tego addonu z binarki (nie hashowi katalogu z DB). Sprawdzany na bieżących
    danych przy: wypełnianiu `PanelShell.client`, obsłudze `AddonClientModuleRequest`, przyjęciu
    `ServerCall` (§5.3), STARCIE wykonania po wyjściu z toru, przed wywołaniem `tf_auth__` i przed
    wydaniem zapisanego wyniku powtórzenia (K12). Samo przyjęcie nie wystarcza: materializator sync
    zmienia `package_id`, wersję i manifest (`core_materializer.rs:662-672`), reconcile wraca przed
    wyrejestrowaniem starego runtime, gdy plików paczki brak (`addon/mod.rs:1952-1974`), a pula
    oddaje stary wykonawca (`2862-2864`). Odmowa = `ServerOutcome::Unavailable`, żaden eksport nie
    jest wywołany.
  - Moduł serwera: dziś wykonawca kompiluje `addon.wasm` z katalogu paczki według manifestu instancji
    (`addon/mod.rs:5210-5249`), a zgodność deskryptorów nie dowodzi tożsamości modułu. Dla addonu z
    niepustym `server_fns_cbor` w binarce kompilacja porównuje SHA-256 bajtów z dysku z
    `BundledAddon.wasm_bytes`. Wynik porównania jest metadaną SKOMPILOWANEGO MODUŁU, więc
    podróżuje z nim także przy trafieniu w cache `compiled_modules` i przy zmianie numeru generacji
    bez zmiany kodu (`addon/mod.rs:5198-5203`, `4052-4065`); wykonawca przejmuje go razem z
    generacją (§2.8). `ServerCall` sprawdza metadaną modułu przy przyjęciu, a po wzięciu wykonawcy
    potwierdza zgodność jego modułu i generację równą bieżącej; inaczej `Unavailable` bez wywołania
    eksportu (akcje i reszta addonu działają jak dziś).
  - Źródło: `client.wasm`, `client_fns.cbor`, `server_fns.cbor` i sekcja `[client]` są czytane z
    `BundledAddon` binarki (osadzony `manifest.toml`), nigdy z katalogu paczki na dysku ani z
    `manifest_json`; instrumentacja §3.6 bierze bajty osadzone. Przekształcenie manifestu instancji
    (`rewrite_manifest_for_instance`, `lifecycle.rs:720-758`) nie dotyka `[client]`.
  - Niespełniony warunek dla addonu wbudowanego z kodem klienta: Core wysyła powłokę z
    `client_unavailable = NotAdmitted` zamiast `client` (§3.2, §5.4); deklaracje `Handler::Client`
    są ważne i nieuruchamialne. Ta sama reguła obowiązuje we fragmentach `SlotContent`, w `Batch`,
    w skrótach i statycznych pozycjach palety. Status klienta jest per panel odbiorcy: zapisany w
    `PanelOwnership` (`ui_session.rs:631`) przy powłoce, a walidacja zależna od niego biegnie w
    `prepare` dla konkretnego odbiorcy, także w punkcie kontrolnym `prepare_batch`
    (`host_functions/ui.rs:1420-1432`), bo `inspect` działa przed wyborem odbiorcy
    (`ui.rs:620-625`); `inspect` sprawdza tylko część niezależną od statusu (`ui.rs:974-993`).
    W codec JS obecność pola sprawdzana jawnie (`clientUnavailable !== undefined`), bo
    `NotAdmitted = 0` jest fałszywe. Przeglądarka: zdarzenie lub skrót z
    `Handler::Client` → jeden toast `addon.client_unavailable` na panel przy pierwszym użyciu (nie przy
    otwarciu); statyczne pozycje palety z `Handler::Client` są ukryte; renderer, akcje serwera,
    `LocalAction` i kolekcje działają. Addon bez kodu klienta: brak obu pól, żadnego komunikatu.
  - Walidacja paczki wgranej (`lifecycle.rs:75`) i dostarczonej z mesh (`lifecycle.rs:1645`): plik
    `client.wasm`, `client_fns.cbor` albo `server_fns.cbor`, sekcja `[client]` albo eksport
    `tf_srv__*` / `tf_auth__*` / `tf_cli__*` w `addon.wasm` → odmowa ze stałym kodem
    `client_code_bundled_only`, do etapu C.
  - Cykl życia instancji, replikacja mesh, konfiguracja i reguły sieciowe - bez zmian.
- **Kryterium.** Testy: paczka wgrana i paczka z mesh z `client.wasm` albo eksportem `tf_srv__*` →
  `client_code_bundled_only`; instancja addonu wbudowanego z pustym `installed_bundle_hash` (wiersz z
  mesh) → powłoka z `client_unavailable`, `ServerCall` → `Unavailable`; zreplikowany `manifest_json` z innym
  `[client]` nie zmienia deklaracji użytej przez Core; zmiana `client.wasm` w binarce zmienia
  `bundle_hash` i do zatwierdzenia instancja nie dostaje nowego modułu; prawdziwa powłoka Notatek
  z PUSTYM `installed_bundle_hash` (niepusty niezgodny hash zatrzymuje już ładowanie całego addonu,
  `addon/mod.rs:5227-5237`) → przyjęta z `client_unavailable`, akcje serwera (np. `open_link`, `run_search`)
  działają, `Handler::Client` daje jeden toast; utrata zatwierdzenia przy otwartym panelu i
  istniejącym wykonawcy → następny `ServerCall` `Unavailable` bez wywołania eksportu; odmowa
  `AddonClientModuleRequest` po utracie zatwierdzenia; powtórzenie mutacji (`retry_of`) po utracie
  zatwierdzenia → `Unavailable`, bez `tf_auth__` i bez wydania zapisanego wyniku; `addon.wasm` na
  dysku różny od `BundledAddon.wasm_bytes` → funkcje serwera `Unavailable`.

### K10. Deskryptor i inicjalizacja bez wykonania kodu gościa przed sprawdzeniami

- **Stan dziś.** Odczyt rewizji wywołuje kod gościa (`verify_wire_rev`, `addon/mod.rs:2817-2831`), a
  `boot_instance` może uruchomić `_start`/`_initialize` przed sprawdzeniem rewizji (`2729-2772`).
  Rewizja 2 proponowała czytać deskryptory przez eksport.
- **Własność.** Przed przyznaniem jakichkolwiek uprawnień i przed sprawdzeniem rewizji żaden kod
  gościa nie wykonuje się z dostępem do funkcji hosta; deskryptor funkcji serwera i handlerów
  klienta jest znany bez wykonania modułu.
- **Kierunek.** Deskryptor jako statyczny artefakt paczki (`server_fns.cbor`, `client_fns.cbor`,
  §3.1) objęty hashem paczki, sprawdzany walidatorem przeciw tabeli eksportów modułu (nazwy i
  sygnatury: zbiór nazw = zbiór eksportów `tf_srv__*` / `tf_auth__*` / `tf_cli__*`, §3.1), bez
  instancjonowania. **Rewizja czytana statycznie** z sekcji `tentaflow.wire_rev` (§3.3) parserem
  `wasmparser`, bez instancjonowania i bez paliwa - na desktopie i mobile tak samo. Wywołanie
  eksportu przed `_initialize` nie działa: Astra uruchomiła istniejące artefakty HelloDotnet i
  Translator z importami-pułapkami i oba wpadły w pułapkę w `environ_sizes_get` przez
  `__wasm_call_ctors` (wejście w eksport NativeAOT uruchamia konstruktory WASI). Odczyt sekcji
  zastępuje `check_wire_rev` we WSZYSTKICH ścieżkach: `boot_instance` (przed `_start`/`_initialize`,
  `addon/mod.rs:2750-2771`), `link_failure` (`addon/mod.rs:1185-1227`, dziś woła `_initialize` w
  instancji z pułapkami - po zmianie nie instancjonuje nic), włączenie, start instancji i
  rejestracja przy boot / reconcile. `instantiate_with_trap_imports` (`runtime/runtime_wasmi.rs:520-549`
  i odpowiednik wasmtime) znika razem z ostatnim wołającym. Decyzja przed W4 (W4 ją realizuje).
- **Kryterium.** Test: moduł z niezgodną rewizją w sekcji nie jest instancjonowany (ani `_initialize`,
  ani żadna funkcja hosta), także przy błędzie linkowania; brak sekcji albo zły rozmiar = odmowa
  "missing"; prawdziwe artefakty C# (HelloDotnet, Translator) przechodzą odczyt rewizji;
  deskryptor z nazwą bez eksportu i eksport bez nazwy = odmowa przyjęcia paczki.

### K11. Granica zapisu stanu przez kod klienta i fragmenty klienta

- **Stan dziś.** Wiązania dwukierunkowe i `boundEdit` piszą poza korzeniami lokalnymi
  (`component-renderer.js:1398-1411`, `addon-app.js:1354-1367`, `walk.rs:673-675`, `1081-1095`);
  komponenty mają pola `*_action_id` wskazujące akcje serwera.
- **Własność.** Kod klienta i fragmenty, które renderuje, nie mogą zapisać ścieżki spoza
  `__ui`/`__draft`/`__optimistic` ani wywołać akcji serwera, której serwer nie zadeklarował w tym
  panelu; `user_gesture` w `ServerCall` ustawia wyłącznie host przeglądarki na podstawie
  rzeczywistego zdarzenia, nigdy moduł.
- **Kierunek.** Walidator fragmentów klienta odrzuca wiązania `TwoWay` i `boundEdit` do korzeni
  addonu i każde pole `*_action_id` spoza `declared_actions`; lista pól sprawdzana przez test
  przeglądający schemat (`schema/data.rs`), żeby nowe pole nie ominęło reguły. Każdy `Handler`
  i każdy krok `LocalAction` jest walidowany REKURENCYJNIE (sekwencje, `Both`, `Match`, handlery
  zagnieżdżone w komponentach, `on_failure`), także we fragmentach z `render` kodu klienta, a
  wymagane zdolności lokalne przechodzą przez `allow_report` jak dla `SlotContent` addonu
  (`host_functions/ui.rs:990-994`) przeciw `ClientModuleRef.local_caps`; `run_local` przechodzi tę samą
  ścieżkę; lustro `declared_actions` w przeglądarce wg §4.3. `user_gesture` liczony przez host z kolejki zdarzeń użytkownika to deklaracja klienta,
  nigdy dowód autoryzacji: żadna decyzja o dostępie po stronie Core ani funkcji serwera go nie
  czyta (służy tylko politykom UX przeglądarki, np. `Copy`).
- **Kryterium.** Test na każdą klasę (wiązanie, `boundEdit`, `*_action_id`, gest, zdolność lokalna
  w handlerze zagnieżdżonym) i test schematu wykrywający nieobjęte pole.

### K12. Idempotencja mutacji

- **Własność.** Mutacja z danym kluczem wykonuje się najwyżej raz przez cały czas życia węzła, także po
  usunięciu wpisu, po restarcie i po cofnięciu zegara; powtórzenie nigdy nie zwraca wyniku innej sesji
  ani wyniku, do którego wołający nie ma już dostępu; tabela ma ograniczony rozmiar.
- **Kierunek.**
  - Klucz = 8 B czasu wydania (ms) + 8 B losowe; wydaje go WYŁĄCZNIE host przeglądarki
    (`client-host.js`, §4.2) - nowy na każde wywołanie, ten sam tylko przy jawnym `retry_of` wg
    reguły ponowień §4.2 (po `Disconnected`, `QueueOverflowed`, `QueueExpired`) z identycznymi
    argumentami; moduł klienta klucza nie widzi ani nie podaje.
  - **Trwały próg przyjęcia** `accept_floor_ms` (SQLite, jeden wiersz, niemalejący). Sprzątanie
    tabeli i podniesienie progu to JEDNA transakcja: `floor = max(floor, cutoff)`, potem usunięcie
    wpisów z kluczem < `cutoff`, gdzie `cutoff = now - RETENTION (24 h)`. Klucz jest przyjmowany
    tylko, gdy `key_time ≥ floor` i `key_time ≥ now - KEY_MAX_AGE (23 h)` i `key_time ≤ now + 5 min`;
    inaczej `rejected StaleKey` bez wykonania. Każdy usunięty wpis ma klucz < `floor`, a próg nie
    maleje po restarcie ani po cofnięciu zegara, więc taki klucz nigdy nie wraca do ważności. Po
    cofnięciu zegara poniżej progu nowe klucze są odrzucane, dopóki zegar go nie dogoni (widoczne:
    metryka i log).
  - Unikalność wyłącznie na (org, użytkownik, addon, funkcja, klucz). Hash argumentów i sesja
    logowania to atrybuty zapisanej rezerwacji porównywane z nowym wywołaniem: inny hash →
    `rejected TypeMismatch`, inna sesja → `rejected` bez wyniku; nigdy druga rezerwacja tego klucza.
  - Powtórzenie w tej samej sesji: ponowne sprawdzenie autoryzacji eksportem
    `tf_auth__<name>(args_ptr, args_len) -> i32` (`authorize_replay`, §3.1; instancja z puli, stempel
    powtarzającego wywołania, paliwo i termin toru jak wywołanie; 0 = dozwolone, 1 = odmowa, inna
    wartość / pułapka / brak eksportu = odmowa), potem zapisany wynik; odmowa = `rejected
    PermissionDenied` bez wyniku.
  - Odczyt progu, sprawdzenie klucza i rezerwacja w JEDNEJ transakcji (`BEGIN IMMEDIATE`), więc
    sprzątanie podnoszące próg nie wchodzi między sprawdzenie a rezerwację.
  - Atomowe zajęcie (`INSERT ... ON CONFLICT DO NOTHING RETURNING`). Odmowa przed wejściem do
    eksportu zwalnia rezerwację. Poprawnie zakończona mutacja otrzymuje `done` także po wyparciu
    lub utracie panelu albo praw. Wydanie wyniku przy ponowieniu wymaga ponownego sprawdzenia
    dostępu i zgody `tf_auth__`. Błąd argumentów daje `failed`, a pułapka, przerwanie przez termin
    toru i nieudany zapis wyniku dają `unknown`. Sprzątanie pomija `running`. Po restarcie
    pozostałe wpisy `running` przechodzą w `unknown`.
  - Limit wierszy na (użytkownik, addon); wynik ≤ `max_reply_bytes` ≤ 64 KiB (jedna granica z §3.1
    i K13); ponad limit wierszy `rate_limited`; wynik ponad `max_reply_bytes` = `unknown` (§5.3).
- **Kryterium.** Testy: dwa równoległe wywołania z jednym kluczem → jedno wykonanie i jedna
  rezerwacja; ten sam klucz z innymi argumentami → `TypeMismatch` bez wykonania i bez drugiego wiersza;
  inna sesja → odmowa bez wyniku; po odebraniu dostępu → odmowa; po wygaśnięciu → `StaleKey`; sprzątanie,
  cofnięcie zegara o 48 h i restart → stary klucz nadal `StaleKey`; restart z `running` → `unknown`;
  limit tabeli działa.

### K13. Twardy limit pamięci kolejki UI

- **Stan dziś.** Odpowiedzi hosta są zachowywane poza limitem (`ui_session.rs:540-556`), limit to
  1024 komunikaty bez limitu bajtów; `close_all_panels` (`1300-1326`).
- **Własność.** Kolejka `UiOutbox` jednego połączenia zajmuje najwyżej `UI_OUTBOX_MAX_BYTES = 8 MiB`,
  liczone jako suma długości zakodowanych `UiChannelEnvelope` (CBOR po kodowaniu, z kopertą)
  wszystkich pozycji w kolejce, łącznie z odpowiedziami hosta i `PanelReset`; `PanelReset` nigdy nie
  ginie; przeglądarka odróżnia "odpowiedź utracona" od "mutacja nie wykonana".
- **Kierunek.** Z 8 MiB rezerwa 1 MiB tylko dla odpowiedzi hosta (`ActionAck`, `PanelError`,
  `PanelReset`, `ServerReply` bez `result`); wynik `ServerReply` ≤ 64 KiB w kolejce; przekroczenie 7
  MiB treści zwykłej = dzisiejsze przepełnienie (`PanelReset` per panel, odpowiedzi hosta zostają,
  `result` odcinany do statusu `QueueOverflowed`); wyczerpanie rezerwy 1 MiB = zamknięcie połączenia
  WebSocket kodem 4008 `ui_outbox_overflow`, licznik metryki `ui_outbox_reserve_exhausted`, wpis w
  logu bez treści; przeglądarka łączy się ponownie, robi resync każdego panelu i pokazuje toast
  `addon.queue_reset`. Po wyczerpaniu rezerwy zamknięcie 4008 i wymuszony resync ZASTĘPUJĄ dostarczenie
  oczekujących `PanelReset` (nie są już potrzebne: nowe połączenie nie ma paneli).
  `QueueOverflowed` w SDK = "wynik utracony, mutacja mogła się wykonać"; obowiązuje reguła ponowień
  §4.2.
- **Kryterium.** Test obciążeniowy: 100 odpowiedzi po 512 KiB → pamięć kolejki ≤ 8 MiB w każdej
  chwili; `PanelReset` przeżywa przepełnienie; wyczerpanie rezerwy → kod 4008 i resync; klient po
  `QueueOverflowed` nie powtarza mutacji.

### K14. Cykl życia RPC i instancji

- **Stan dziś.** Timeout ack 30 s (`addon-app.js:127`, `1395-1422`) jest krótszy niż strumień
  120 s plus kolejka toru (`ui_lanes.rs:25-55`, do 16 zadań w kolejce, `209-248`), a tor nie ma
  terminu oczekiwania: zadanie porzucone przez przeglądarkę wykonuje się później; rozliczenie intencji
  może nastąpić przedwcześnie; `PanelReady` to tylko telemetria.
- **Własność.** Każde wywołanie kończy się dokładnie jednym wynikiem dla zadania (wynik, `Superseded`,
  `QueueExpired`, `Disconnected`, błąd protokołu, `AddonUnloaded`), intencja jest rozliczana dokładnie
  raz i nie wcześniej niż odpowiedź albo jej definitywna utrata; Core nigdy nie zaczyna wykonania po
  terminie oczekiwania w kolejce; zdarzenia nie trafiają do modułu przed `init`, a renderer nie czeka na
  moduł; kompilacja/instancjonowanie z poprzedniej epoki nie dotyka nowej.
- **Kierunek.** Dwa terminy egzekwowane przez Core (§5.3): oczekiwanie w kolejce
  `LANE_QUEUE_WAIT_MAX = 10 s` od przyjęcia, sprawdzane przed startem (po nim `QueueWaitExpired`, bez
  wykonania), i czas pracy = termin toru (2 s / 120 s; desktop pułapka epoki). Dotyczy tak samo
  `ServerCall` i akcji, w tym `new_note` i `note_reissue` (§2.4). Przeglądarka ma tylko strażnika
  (`watchdog`), nie własny termin wykonania: serial/latest 10 s + 2 s + 18 s = 30 s
  (`ACTION_ACK_TIMEOUT_MS` bez zmiany wartości), stream 10 s + 120 s + 20 s = 150 s (akcje `stream`
  dostają ten sam termin ack zamiast dzisiejszych 30 s, `addon-app.js:127`). Strażnik odpala się tylko,
  gdy odpowiedź utknęła w transporcie dłużej niż margines albo na mobile (wasmi bez twardego cięcia),
  i daje `Disconnected` = wynik nieznany; reguły 30 s w §2.4 ("brak ack", "brak wyniku") są takim
  strażnikiem i zostają bez zmian. Token epoki sprawdzany po każdym `await` kompilacji; jedna reguła
  porzucania intencji dla akcji i `ServerCall`.
- **Zadanie (`ServerCall` z kodu klienta)** - wynik dla zadania / rozliczenie intencji:

| stan \ zdarzenie | `ServerReply` | odpowiedź po porzuceniu | błąd protokołu (odpowiedź nieczytelna) | status toru `rejected` (w tym `QueueWaitExpired`) / `error` / `rate_limited` | strażnik | `server_call_drop` | resync, `PanelReset`, nowa `PanelShell` | utrata połączenia | zmiana generacji |
|---|---|---|---|---|---|---|---|---|---|
| `queued` (przed końcem odcinka) | - | - | - | - | - | zadanie znika; intencji nie było | instancja niszczona, zadanie znika; intencji nie było | jak resync | jak resync |
| `sent` (ramka przekazana transportowi, ack zarejestrowany) | → `done`: wynik; intencja rozliczona | - | → `done`: `Protocol`; rozliczona | → `done`: `ServerOutcome` statusu; rozliczona | → `abandoned`: `Disconnected`; rozliczona jako porzucona | → `dropped`: moduł nie jest budzony | instancja niszczona; intencja rozliczona jako porzucona (`dropPendingAcks`) | jak resync; błąd zapisu do transportu → `done`: `Disconnected` | jak resync |
| `dropped` | intencja rozliczona, bez budzenia | - | rozliczona, bez budzenia | rozliczona, bez budzenia | rozliczona jako porzucona | - | jak `sent` | jak `sent` | jak `sent` |
| `done` | ignorowana | ignorowana | - | - | - | - | - | - | - |
| `abandoned` | - | ignorowana (bez drugiego rozliczenia) | - | - | - | - | - | - | - |

  `Disconnected` i `QueueOverflowed` znaczą "wynik nieznany, mutacja mogła się wykonać";
  `QueueExpired` znaczy "ta próba się nie wykonała" (przy `retry_of` wcześniejsza próba z tym kluczem
  mogła). Obowiązuje reguła ponowień §4.2.

- **Instancja klienta:**

| stan \ zdarzenie | pobranie zakończone | błąd pobrania / SHA-256 / kompilacji / `init` | kompilacja zakończona | `init` zakończony | pułapka, paliwo, 3 × 50 ms (po powrocie) | zdarzenie dla `Handler::Client` | komunikat UI po `PanelShell` | nowa `PanelShell` / `PanelReset` / resync | zmiana generacji |
|---|---|---|---|---|---|---|---|---|---|
| `fetching` | → `compiling` | → `failed` | - | - | - | do kolejki zdarzeń (≤ 16) | stosowany przez renderer od razu | → `destroyed` (token epoki), nowa instancja | jak nowa powłoka |
| `compiling` | - | → `failed` | token epoki zgodny → `initializing`; inny → odrzucona | - | - | do kolejki zdarzeń | stosowany od razu | → `destroyed` po `await` (token) | jak nowa powłoka |
| `initializing` | - | → `failed` | - | → `ready`, kolejka zdarzeń oddana w kolejności | → `trapped` | do kolejki zdarzeń | stosowany od razu | → `destroyed` | jak nowa powłoka |
| `ready` | - | - | - | - | → `trapped`: zadania porzucone, intencje rozliczone, handlery wyłączone | do modułu | stosowany od razu | → `destroyed` | jak nowa powłoka |
| `failed` | - | - | - | - | - | odrzucone z toastem | stosowany od razu | → `destroyed`, nowa instancja | jak nowa powłoka |
| `trapped` | - | - | - | - | - | odrzucone z toastem | stosowany od razu | → `destroyed`, nowa instancja | jak nowa powłoka |

  Wejście w `failed` odrzuca kolejkę zdarzeń z jednym toastem (§4.1). Testy na każde przejście
  nietrywialne: spóźniona odpowiedź po porzuceniu, stream dłuższy niż 30 s (brak przedwczesnego
  porzucenia), `ServerCall` za 60-sekundowym strumieniem → `QueueWaitExpired` bez wykonania, resync w
  trakcie kompilacji, reset kolekcji 10k w trakcie `init` (zastosowany, bez resyncu), błąd `init` z
  zdarzeniami w kolejce, `server_call_drop` przed odpowiedzią, pułapka z zadaniem w locie.

## 13. Poprawki po przeglądach Astra i decyzje

### 13.1 P0 - wyniki (rewizja 26 → 27)

Kalibracja z `P0-WYNIKI.md`, nie nowy projekt; status zatwierdzenia bez zmian.

| Wynik P0 | Zmiana |
|---|---|
| Granica po każdym `br`/`call`: +118-120% raw / +21-22% gzip; granice tylko na wejściu funkcji i po `loop`/`if`/`else`/`end`: +31-36% / +10-12%, szybciej wszędzie, koszt zawyżany, nigdy zaniżany | §3.6 (kontrola w miejscu), §3.7 (ok. 565 KB raw przed instrumentacją); plik pochodny bez `name`/`.debug_*`, moduł bez sekcji importów/globali |
| 20 M paliwa = ok. 1,3 ms w JIT | §4.4: 20 M zostaje; reguła 3 × 50 ms przy JIT osiągalna praktycznie tylko przez koszt importów |
| `collection_query` 107-917 ns na element | §4.4: 500 na element zamiast 20 |
| Sekcje `tentaflow.*` przeżywają `strip = true`; element deskryptora w nieużywanej zależności znika | §9 bez warunkowego `strip = debuginfo`; §3.1: deskryptor w crate addonu |
| `--max-memory`: wielokrotność 64 KiB, nie mniej niż pamięć początkowa; domyślny stos daje 1088 KiB | §3.3: `-zstack-size=256 KiB` (320 KiB początkowo), warunki sprawdzane w buildzie; 8 instancji / 16 MB bez zmian |
| Linker nie eksportuje globali, tabela nieeksportowana | §3.4: jedyny eksport niefunkcyjny `memory` |

Otwarte (§9): iOS na urządzeniu, koszt importu na bajt, `tf_srv__*` z C#, prawdziwy podział Notatek.

### 13.2 Przegląd 26 (rewizja 26, bez nowego numeru)

Wynik: "Spec gotowy do implementacji: tak" - specyfikacja zatwierdzona. B1 i B2 przeglądu 25
zamknięte, bez regresji, poprawki `LIFECYCLE-FINDINGS.md` potwierdzone. Uwagi nieblokujące
zastosowane w K9: status klienta w `PanelOwnership` i walidacja zależna od niego w `prepare` /
`prepare_batch` per odbiorca (`ui.rs:620-625`, `1420-1432`); wynik porównania bajtów jako metadana
skompilowanego modułu, także przy trafieniu w cache i zmianie generacji (`mod.rs:5198-5203`,
`4052-4065`); test B1 z pustym `installed_bundle_hash` (`mod.rs:5227-5237`); jawne sprawdzenie
obecności `NotAdmitted = 0` w codec JS.

### 13.3 Przegląd 25 (rewizja 25 → 26)

Przegląd 25 przyjmuje zawężenie K9 i rekomenduje jego utrzymanie. Zamknięte: punkty odmowy uploadu
i mesh, wyłączenie `manifest_json` i katalogu paczki jako źródeł, instrumentacja, bramka
`PanelShell.client` i pobranie modułu; ponowne zatwierdzenie Q5 wykonalne.

| # | Blokada | Poprawka |
|---|---|---|
| B1 | Powłoka bez dopuszczonego klienta nie przechodzi własnej walidacji (§3.2 wymagał `client` dla każdego `Handler::Client`, `host_functions/ui.rs:974-993`); brak `client` nie odróżnia odmowy K9 od zwykłego addonu | §3.2, §5.4, K9: ważność deklaracji oddzielona od prawa do uruchomienia; `PanelShell.client_unavailable` (klucz 14, `NotAdmitted`); to samo w `SlotContent`, `Batch`, skrótach i palecie; toast tylko przy pierwszym użyciu, zwykły addon bez komunikatu; test prawdziwej powłoki Notatek |
| B2 | `client_code_admitted` nie sprawdzany przy wykonaniu `ServerCall` ani `tf_auth__` (`core_materializer.rs:662-672`, `mod.rs:1952-1974`, `2862-2864`); moduł serwera ładowany z dysku (`mod.rs:5210-5249`) | K9, §5.3: sprawdzenie przy przyjęciu, starcie wykonania, przed `tf_auth__` i przed zapisanym wynikiem; kompilacja porównuje bajty z `BundledAddon.wasm_bytes`, wykonawca przypięty do generacji; odmowa `Unavailable` bez eksportu |

Uwagi (nieblokujące, zastosowane): §2.8 "częścią A1" → W2; wiersz B2 przeglądu 24 bez "starego
hasha" (`repository.rs:19081-19085`); zastrzeżenie historyczne obejmuje całą §13; K9 "Własność" per
artefakt (C# `[ServerFn]` bez `client.wasm`); Q5: nowa funkcja hasha zmienia hash wszystkich addonów
wbudowanych WASM; testy K9 (utrata zatwierdzenia z panelem i wykonawcą, odmowa pobrania modułu,
powtórzenie mutacji); poprawki `LIFECYCLE-FINDINGS.md` L1, L3-L6, L17, L24, L26.

### 13.4 Przegląd 24 + decyzja PM: zawężenie K9 (rewizja 24 → 25)

Przegląd 24 znalazł pięć blokad, wszystkie w cyklu życia instancji addonu i replikacji mesh. Decyzja
PM: to przeprojektowanie istniejącego modelu aktualizacji i replikacji, a nie podziału
klient/serwer; Q9 mówi, że do etapu C kod klienta istnieje tylko w addonach wbudowanych. K9
zawężony: kod klienta tylko z `BundledAddon` lokalnej binarki, zatwierdzany istniejącym przepływem
`bundle_hash`, paczki wgrane i z mesh z kodem klienta odrzucane (`client_code_bundled_only`).
Usunięte ze specyfikacji: podział stanu aktywnego i docelowego, kolumny `target_*`, promocja,
`reconcile_network_rules` przy każdej rejestracji, `connection_params` i `missing_params` w
aktualizacji, reguły aktualizacji z mesh, dwa parsery manifestu, start usługi po rejestracji
(§2.8 kroki 0, 5, 6 i K9 w poprzednim kształcie). Te i wcześniejsze potwierdzone defekty cyklu życia
(przeglądy 19-24) są w `LIFECYCLE-FINDINGS.md` z oznaczeniem, które są błędami dzisiejszego kodu.

| # | Blokada | Los |
|---|---|---|
| B1 | Jeden katalog na (`package_id`, `version`) bez hasha (`bundled.rs:409-411`) | przeniesione: `LIFECYCLE-FINDINGS.md` L22 |
| B2 | Brak kontraktu nadawcy stanu docelowego; `admin_only` / reseed emitują pełny `Insert` wiersza `addons` (dzisiejsze kolumny nie niosą hasha, `repository.rs:19081-19085`) | przeniesione: L24 |
| B3 | Parametry aktualizacji docierają jako zwykła zmiana konfiguracji przed paczką | przeniesione: L25 |
| B4 | `manifest_json` czytany przez `permissions.rs:658-694`, scheduler i walidację dashboardu | przeniesione: L28 |
| B5 | Rollback po nieodwracalnej migracji SQL addonu (go2 `0005_drop_tick_count.sql`) | przeniesione: L17 |

Spójność po cięciu: §2.8 (tylko panele i uchwyty wokół zamiany, kroki 1-4), §3.5, §3.6, §10 W4 i
"Wydanie rewizji 3", §11, K9 (Kryterium), §14 Q5 i decyzja domyślna 2. CAŁA dalsza historia §13
(od przeglądu 23 wstecz) opisuje stan z chwili danego przeglądu; poprawki dotyczące K9 w dawnym
kształcie (zatwierdzanie paczek z mesh i uploadu, `package_hash`, wiązanie manifestu instancji,
reguły sieciowe, stan docelowy, §2.8 kroki 0, 2, 5, 6) zastępuje ten wiersz.

### 13.5 Przegląd 23 (rewizja 23 → 24)

Zamknięte w przeglądzie 23: poprawki przeglądarki (`initial_state` rew. 0, epoki per połączenie,
izolowana świeżość i kolekcje), lokalne wstępne sprawdzenie, wyłączenie i odinstalowanie, start
usługi po rejestracji, klasyfikacja `runtime_failed`, `connection_params` na drucie (bez zmiany
`SCHEMA_VERSION` 35 i rewizji). Jedno pojęcie zamyka trzy blokady: stan docelowy oddzielony od
aktywnego (K9, §2.8 kroki 0, 2, 6).

| # | Blokada | Poprawka |
|---|---|---|
| B1 | `connection_params` zapisywane po rejestracji, każdy we własnej transakcji (`lifecycle.rs:2270-2295`, `2331-2334`, `mod.rs:2532-2537`, `repository.rs:19190-19236`); ponowienie tej samej wersji i hasha nic nie robi (`mod.rs:2462-2480`) | §2.8 krok 2: promocja w jednej transakcji (wersja, hash, manifest, kompletna konfiguracja z operacjami sync, reguły); `runtime_failed` z odtwarzalnymi wejściami; ponowienie omija skrót |
| B2 | Wstępne sprawdzenie z mesh po zmianie aktywnego wiersza (`core_materializer.rs:654-672`, `406-411`, `runtime.rs:3194-3219`, `3366-3376`, `mod.rs:2877-2880`) | K9 "stan docelowy a stan aktywny": mesh pisze tylko stan docelowy, promocja po wstępnym sprawdzeniu, ponawiana przy dojściu konfiguracji, plików, akceptacji i przy starcie; obejmuje zmianę treści pod tym samym numerem |
| B3 | Pierwszeństwo polityki paczki tylko w obrębie przebiegu (`runtime.rs:3105-3116`, `lifecycle.rs:2513-2531`) | §2.8 krok 6: przyczyna z różnicy aktywny/docelowy (z hashem), niezależnie od zdarzenia domykającego |

Uwagi (nieblokujące, zastosowane):

| Uwaga | Poprawka |
|---|---|
| `missing_params` bez miejsca w odpowiedzi (`message_body.rs:6188-6191`) | §2.8: `error_code` i `missing_keys` dopisane na końcu; `requests.js:187`, `codec.js:3633`, `addons.js:818` |
| Podwójny start usługi (`mod.rs:3175`, `3571`, `bootstrap.rs:615`) | §2.8 krok 3: idempotentny per generacja (generacja, `is_enabled`, brak działającej usługi) |
| `__node_status/` replikowane przez `addon_config` (`native_apps.rs:52-71`) | K9: odbiornik reaguje tylko na klucze parametrów połączenia |

### 13.6 Przegląd 22 (rewizja 22 → 23)

Zamknięte w przeglądzie 22: uzgadnianie reguł przed każdą rejestracją (algorytm zachowania
zatwierdzeń istnieje, `lifecycle.rs:5003-5106`), zachowanie akceptacji po zwykłej aktualizacji,
ręczne reguły administratora (`addon_network_config`), port przed zapisem, konfiguracja przed
wierszem instancji, restart po rollbacku, `notifySessionChanged`, `Written`, atomowa powłoka +
migawka.

| # | Blokada | Poprawka |
|---|---|---|
| B1 | Walidacja aktualizacji po zamknięciu paneli; wyłączenie i odinstalowanie wymagałyby kompletnego manifestu (`mod.rs:2267-2275`) | §2.8 krok 0: wstępne sprawdzenie pod `addon_op_lock` przed `updating` i zamknięciem paneli; wyłączenie i odinstalowanie bez niego |
| B2 | Udany reconcile z mesh zostawia usługę zatrzymaną (`mod.rs:1974-1979`, `2355-2363`, `2054-2065`; lokalnie `2420-2426`) | §2.8 krok 3: po każdej udanej rejestracji włączonej instancji z `runs_service()` usługa działa, także w odbiornikach mesh; `start_addon` po zwolnieniu lock (`mod.rs:3122-3128`) |
| B3 | Pusty magazyn tymczasowy odrzuca łaty zależne od `initial_state` (`addon-app.js:764-771`, `ui.rs:1328-1346`) | §5.3: magazyn zasiany `PanelShell.initial_state` jako rewizją 0; zakaz wcześniejszego odczytu `__ui` zostaje |
| B4 | Porównanie epok ignoruje restart Core (`ui_session.rs:143-149`, `addon-app.js:320-330`) | §5.3: monotoniczność tylko w obrębie połączenia, granica zerowana w `beginConnection()`, kontrola intencji zostaje |

Uwagi (nieblokujące, zastosowane):

| Uwaga | Poprawka |
|---|---|
| `admitSlot` zmienia stan (`ui-freshness.js:189-195`), `declare` zmienia kolekcje (`collection-store.js:703-729`) | §5.3: osobny `UiFreshness` po resecie, symulacja kolekcji z zachowaniem kursorów |
| `upgrade_core` może zawieść po `COMMIT` (`lifecycle.rs:2333-2365`) | §2.8: gałąź `runtime_failed`, gdy poprzednia wersja nie została faktycznie przywrócona |
| Nowy wymagany parametr: `AddonInstanceUpdateRequest` bez konfiguracji (`message_body.rs:6182-6185`) | §2.8 krok 0: `connection_params` w żądaniu, walidowane względem schematu docelowego, odmowa `missing_params` |
| Paczka i konfiguracja z mesh razem | §2.8 krok 6: wygrywa polityka aktualizacji paczki |

### 13.7 Przegląd 21 (rewizja 21 → 22)

Zamknięte w przeglądzie 21: B1a, B3, strona Core B2, anulowanie, kształty utrwalania, §3.8, W4,
K11, blokada edycji, zapis po `Join`, `ui_state`.

| # | Blokada | Poprawka |
|---|---|---|
| B1b | Reguły uzgadniał tylko odbiornik `core.addon_config`; bez zdarzenia konfiguracji zostają: zmiana IP odebrana przed aktualizacją TentaFlow (rejestracja przy starcie przed odbiornikiem, `bootstrap.rs:511-530`) i aktualizacja paczki zmieniająca cel (`handlers_addon_lifecycle.rs:2243-2245`, `INSERT OR IGNORE` `lifecycle.rs:1146-1182`); `http.rs:596-608` porównuje cały cel | K9: `reconcile_network_rules` warunkiem KAŻDEJ rejestracji z wyprowadzonego manifestu (start, aktualizacja paczki, dostarczenie plików, akceptacja, konfiguracja), niezmieniony cel zachowuje zatwierdzenie, polityka administratora wg przyczyny (konfiguracja jak `rebind_instance_connection`, aktualizacja paczki bez automatycznej akceptacji) |
| B1b | Nieudana aktualizacja zatrzymuje działającą usługę: wyprowadzenie po `unregister_addon_runtime` (`mod.rs:2500-2512`, `lifecycle.rs:2420-2424`), rollback wraca przed restartem usługi (`mod.rs:2517-2545`), rebind restartuje tylko działającą (`mod.rs:2578-2602`) | §2.8: kompletność konfiguracji i docelowy manifest przed zatrzymaniem (odmowa bez przerwy), rollback przywraca usługę wg `was_running`, spóźniona konfiguracja startuje usługę czekającą na nią |
| B2 | Przeglądarka odrzuca poprawny atomowy `Batch` z powłoką (`addon-app.js:573-598`), otwarcie anulowane po 30 s | §5.3 i W7: walidacja całego `Batch` na tymczasowym stanie nowej powłoki z kontrolą intencji i epoki, zatwierdzenie dopiero po przejściu wszystkich elementów |

Uwagi (nieblokujące, zastosowane):

| Uwaga | Poprawka |
|---|---|
| Port sprawdzany dopiero przy starcie, zapis konfiguracji przed rebind (`lifecycle.rs:582-589`, `handlers_addon_lifecycle.rs:1469`) | K9: walidacja portu 1-65535 przed zapisem |
| Odbiornik konfiguracji a brakujący wiersz instancji (`mod.rs:1853-1865` traktuje brak jak odinstalowanie) | K9: pominięcie, konfiguracja użyta przy rejestracji po dojściu instancji |
| `teardown` po usunięciu JWT zapisuje `__ui` pod złym kluczem (`addon-app.js:72-83`) | §2.5: `notifySessionChanged` przed usunięciem JWT |
| Dialog zapisu czekał tylko na `Saved` (Yjs), Markdown kończy `Written` (`doc-tasks.js:38-48`) | §2.5: `Saved` i `Written` |

### 13.8 Przegląd 20 (rewizja 20 → 21)

Zamknięte w przeglądzie 20: B4, B5 (gramatyka `Id` sprawdzona na wszystkich prefiksach `new_id`
Notatek: `note`, `folder`, `j`, `msug`, `merge` i 63-znakowych szkicach), `PanelClose` klucz 4, K11,
ponowienia, `call_context_v1`, `reject` po mutexie, §2.8, stempel w buildzie.

| # | Blokada | Poprawka |
|---|---|---|
| B1a | Ścisły parser portu odrzuciłby paczkę przed podstawieniem (jeden `parse_manifest_toml` dla szablonu i wyniku: `lifecycle.rs:75`, `137`, `1645`, `2404`, `2479`); `as u16` zawęża po cichu (`3013`, `2759`) | K9: `validate_package_template` (liczba 1-65535 albo zadeklarowany `"${param}"`) oddzielony od `parse_instance_manifest` (liczba 1-65535, także literał, sprawdzana w `i64` przed `u16`) |
| B1b | Zmiana konfiguracji z mesh nie odświeża reguł instancji (`repository.rs:19210-19234`, `sync/runtime.rs:3210-3219`, `3370-3382`, `INSERT OR IGNORE` `lifecycle.rs:1146-1164`) | K9 i W4: odbiornik `core.addon_config` ponownie wyprowadza manifest i uzgadnia reguły drogą `rebind_instance_connection` przed rejestracją runtime; obsługuje też konfigurację przychodzącą po instancji |
| B2 | Powłoka rejestrowana w trakcie funkcji hosta (`host_functions/ui.rs:1231-1246`, Notatki `ui.rs:1213-1227`), `run_panel_open` sprawdza po powrocie (`ui_channel.rs:354-368`); `teardown` zamyka tylko znaną epokę (`addon-app.js:398-405`) | §5.3: sprawdzenie `opening` przy zatwierdzeniu powłoki (także w `Batch`), po powrocie dokładna epoka w `ready`; `PanelClose{open_intent}` także przy `teardown` i zastąpieniu oczekującego otwarcia |
| B3 | Wymuszone wylogowanie (`auth-rejected`, `api-binary-shim.js:87-90` → `app.js:231-233`) nie woła `endSession` | §2.5: każda droga do logowania woła `endSession`; W7 obejmuje `api-binary-shim.js` i `app.js`; test wygaśnięcia tokenu w trakcie ponownego łączenia (§2.10) |

Uwagi (nieblokujące, zastosowane):

| Uwaga | Poprawka |
|---|---|
| sdk-showcase utrwala `tree_expanded` z id spoza `Id` (`n2.rs:944-969`, `1573-1578`) | §4.6: `IdList` → `List` z elementem `Id`, `Enum` albo `OneOf`; showcase `List{element = Enum}` w W1 |
| `__ui.list_selected` może być `search` / `graph` | §4.6: `OneOf[Id, Enum[search, graph]]` jak `active_tab` |
| §3.8 wspominał skrypt publikacji | §3.8: `dotnet publish` z `build.rs`, stempel §3.3 |
| W4: `ADDON_WIRE_REV_EXPORT` (`sdk-spec lib.rs:25`), wspólny moduł WAT (`mod.rs:5513`, `5550`) | §10 W4 |
| K11: `walk_shell` dla całej powłoki (`ui.rs:1019-1026`) | §4.3 |
| Blokada edycji do decyzji o pierwszej wersji odłożonej (`doc-store.js:183-191`, `592-605`) | §2.5 |
| Zapis szkicu po udanym `Join`, nie po samym `Hello` (`doc-store.js:421-422`, `537-545`) | §2.5 |
| `ui_state` przed powłoką to niezaufane wejście addonu | §4.6 "Pierwszy odczyt po powłoce" |

### 13.9 Przegląd 19 (rewizja 19 → 20)

Zamknięte w przeglądzie 19: K10 (stempel sekcji sprawdzony na 5 prawdziwych artefaktach: 3 Rust, 2
NativeAOT - kompilują się i dają rewizję 3 bez instancjonowania; decyzja 12 rekomendowana),
`sourceDraft`, obniżenie dostępu, `call_context_v1`, `include_state`, paliwo, `first_write_lock`,
właściciel slotu.

| # | Blokada | Poprawka |
|---|---|---|
| B1 | K9: paczki wbudowane też mają konfigurowalne instancje (`bundled.rs:24-31`, `134-154`; `lifecycle.rs:168-215`; Go2 `${ip}`); port jako tekst, odczyt jako liczba z domyślnym 443 (`lifecycle.rs:750-752`, `3013`) | K9: "wbudowany" = tylko pochodzenie zatwierdzonej paczki, każda instancja przez to samo przekształcenie; port jako zwalidowana liczba, parser bez domyślnego 443; jedna konfiguracja wejść (parametry połączenia); zachowany podział akceptacji deklaracji i polityki (`sync_network_rules` vs `rebind_instance_connection`, test 5353-5367); trzy bezpośrednie odczyty `manifest_json` w `addon/mod.rs` przez `load_addon_manifest` |
| B2 | Przeglądarka nie zna epoki do anulowania otwarcia (`ui_session.rs:1449-1475`, `addon-app.js:238`, `739`) | §5.3: `PanelClose.open_intent` (klucz 4), Core wiąże intencję z połączeniem, panelem i epoką; rejestracja powłoki sprawdza, że epoka jest nadal `opening`; spóźnione odpowiedzi ignorowane przez przeglądarkę |
| B3 | DocStore: sprzeczność przy zmianie użytkownika (`doc-store.js:863-876`, `api-binary-shim.js:293-301`) | §2.5: zamknięcie panelu ≠ koniec sesji; przekazanie i odkładanie tylko w jednej sesji; świadome wylogowanie pyta przed końcem sesji; `endSession` bezwarunkowo wymazuje; test §2.10 poprawiony |
| B4 | D13: szerokości to `{kind:"px", value}`, nie `Int` | §4.6: kształty `Record` (jedna mapa, pola opcjonalne) i `OneOf`; szerokości `Record{kind: Enum[px], value: Int}`, `__ui.ph` `Record` flag |
| B5 | D13: pierwszy odczyt bez kształtów; `Id` bez gramatyki | §4.6: wartości z `localStorage` przed powłoką tylko jako `ui_state` dla addonu, do magazynu dopiero po zwalidowanej powłoce (niezgodne usuwane); gramatyka `Id` zgodna z id Notatek; jawne zastrzeżenie, że struktura nie dowodzi braku pochodzenia z RPC |

Uwagi dodatkowe:

| Uwaga | Poprawka |
|---|---|
| Build: kopia `server_fns.cbor` z kontenera macOS (`build.rs:921-959`); stempel z `build.rs` (Rust 298-331, C# 656-675), idempotentny, z rewizją faktycznie użytego SDK, po instrumentacji | §3.3 "Rewizja jako sekcja statyczna" |
| W4: pełna lista miejsc eksportu i bramki rewizji; włączenie nadal odmawia przy innych błędach startu | §10 W4 |
| K11: lustro `declared_actions` przed filtrem świeżości (`admitSlot`, `addon-app.js:690`) | §4.3 |
| Paliwo: koszt po rozszerzeniu bez znaku do `i64` | §3.6 |
| Wsteczne ciśnienie: licznik szkicu niezależny od `notify()` (`doc-store.js:646-651`) | §2.5 "Presja pamięci" |
| Odkładanie: ochrona pierwszej wersji (`doc-store.js:592-605`); obie części w wersji odłożonej | §2.5 |
| Odroczony zapis szkicu źródła także po `Hello` / `Saved` przy odpiętym widoku | §2.5 |
| `retry_of`: które wyniki, los klucza pierwotnego | §4.2 "Reguła ponowień", K12, K13, K14 |
| `call_context_v1`: źródło użytkownika i locale | §3.1 (`AddonState.user_id`, locale z panelu sesji) |
| Kolejka: `reject` po zwolnieniu mutexu | §5.3 |
| §2.8: stara stała 10 s | §2.8 (8 s w pracy, termin otwarcia 30 s) |
| Decyzja 13: rzut w codec wasm, konstruktory `UiDecl` w W1, walidacja kompletności, unikalności, zakresów | §4.6 "Walidacja schematu", §10 W1 |

### 13.10 Przegląd 18 (rewizja 18 → 19)

Zamknięte w przeglądzie 18: B1, B3, B7, B8 (deskryptory), B10 (strukturalnie), pomiary; przyjęte
decyzje domyślne 10 i 11; 8 i 9 warunkowo. Bez regresji względem 1-16, bez kolizji numerów.

| # | Blokada | Poprawka |
|---|---|---|
| 1 | K10: sonda rewizji odrzuca poprawne addony C# (HelloDotnet, Translator: pułapka w `environ_sizes_get` przez `__wasm_call_ctors`, `AddonRuntime.cs:242-247`) | §3.3, K10: rewizja jako sekcja `tentaflow.wire_rev` (u32 LE) dopisywana po linkowaniu dla Rust, C# i `client.wasm`, czytana statycznie bez instancjonowania; eksport `tentaflow_wire_rev` usunięty w rewizji 3; ten sam odczyt w `boot_instance` i `link_failure` (`mod.rs:1185-1227`); `instantiate_with_trap_imports` usunięte; decyzja przed W4 |
| 2 | K9: manifest paczki ≠ manifest instancji (`rewrite_manifest_for_instance`, `lifecycle.rs:168-193`, `2411-2438`, `2482-2513`) | K9: zatwierdzany hash oryginalnej paczki; manifest instancji = deterministyczne przekształcenie (id, nazwa, `${key}` w regułach sieciowych) liczone przy ładowaniu z zatwierdzonego `manifest.toml` i bieżących wejść; zmiana konfiguracji bez ponownej akceptacji paczki, zmienione reguły sieciowe przez dzisiejszą akceptację reguł |
| 3 | B4: sprawdzenie przy starcie nie daje odpowiedzi po 10 s (`ui_lanes.rs:278-305`); `PanelOpen` | §5.3: aktywne wygaszanie (zadanie z kopcem terminów, niezależne od wykonawców), atomowe pod `self.lanes` względem startu, wypierania, wygaszenia i `drop_connection`; `PanelOpen` → `fail_panel_open` (`PanelError` + `close_panel`, §2.3); termin otwarcia w przeglądarce 30 s z `PanelClose` |
| 4 | B2: `sourceDraft` w `blocked` zabiera uchwyt zwykłego zapisu Markdown | §2.5: szkic źródła `editing`/`saving` = zapis `pending` z uchwytem; tylko `refused` albo utrata możliwości zapisu → wersja odłożona; szkic zapisywany po `Saved` aktualizacji Yjs |
| 5 | B2: sprzeczne reguły po obniżeniu `Write` → `Read` | §2.5: bieżący dokument oddzielony od wersji odłożonej (`syncRefused`, `doc-store.js:597-625`); wersja odłożona nigdy się nie synchronizuje, pokazany dokument dostaje jeden nowy uchwyt `Read`; stan `blocked` usunięty |
| 6 | B6: nowe ABI nie przekazuje zweryfikowanej epoki (`ui_channel.rs:942-959`, Notatki `lib.rs:281-308`, `ui.rs:82-110`, `jobs.rs:55`) | §3.1: funkcja hosta `call_context_v1` (użytkownik, epoka, panel, locale, rodzaj) ze stempla, czytana przez wrapper `#[server]` i `tf_auth__`; W9 ustawia kontekst Notatek przed każdym wywołaniem; macierz §5.3 |
| 7 | B5/B9: zdarzenie w kolejce przed `init` zmienia inną notatkę | §3.2, §4.1, §4.2: `Handler.Client.include_state` (klucz 3), wartości brane w chwili zdarzenia przed kolejką `init`, `serial` i `Debounce`, `ClientEvent.state`; przypięcie, cel dialogu i tagi w Notatkach (§2.7) |

Uwagi dodatkowe:

| Uwaga | Poprawka |
|---|---|
| K11: aktualność `declared_actions` w przeglądarce (`ui_session.rs:1135-1149`) | §4.3: lustro liczone tym samym przejściem w kolejności `msg_id`, fragmenty klienta go nie rozszerzają; K11 |
| Paliwo: `table.grow`, limit tabeli; walidacja eksportów przed i po instrumentacji | §3.4 (tabela z maksimum ≤ 10 000, dwa przebiegi), §3.6 |
| P0: automatyczne eksporty globali linkera; sekcje deskryptora a `strip = true` (`Cargo.toml:424-429`) | §9 (lista globali → lista walidatora; `CARGO_PROFILE_RELEASE_WASM_STRIP=debuginfo`, jeśli sekcje znikają) |
| D13: `__ui.tree_expanded` to tablica tekstów; długość tekstu nie wyklucza treści RPC | §4.6: `UiDecl.persist_shapes` z kształtem per ścieżka (`Records`, `List`, `Id`, `Enum`, `Int`, `Bool`), brak kształtu "dowolny tekst" |
| Wsteczne ciśnienie: licznik przy każdej zmianie; 16 MiB to próg, nie limit pamięci | §2.5 "Presja pamięci" |
| `ServerOutcome`: `QueueExpired` dotyczy tylko bieżącej próby; rozjazd K13 / K14 | §4.2 jedna reguła "bez automatycznego ponowienia", K13 i K14 ujednolicone |
| Właściciel slotu `ws-ed-meta-ctx` | §2.7: `owner = client`, jak §8 |
| §2.3: `ServerCall` a lustro `ready`; sprzątanie po wygaszonym `PanelOpen` | §2.3 |
| `first_write_lock` przy zastępowaniu `create_row` (`collab/mod.rs:383-414`) | §2.4 "Folder, gdy inna karta otworzyła pokój pierwsza" |
| Decyzja domyślna 8 (warunkowa) | §14: warunek aktywnego wygaszania i obsługi `PanelOpen` spełniony w §5.3 |
| Decyzja domyślna 9 (warunkowa) | §2.5 "Przekazanie wpisów bez panelu", §14: ten sam użytkownik i instancja, po utracie uchwytu, panel z `reissue`, także przez okres bez panelu |

### 13.11 Przegląd 17 (rewizja 17 → 18)

Werdykt "nie", 10 blokad plus uwagi; potwierdzone: niezmienniki 1-16 zachowane, usunięcie LRU spójne,
numery drutu bez kolizji.

| # | Blokada | Poprawka |
|---|---|---|
| B1 | Spóźnione `Opened` po zmianie dokumentu zostawia nieaktualny uchwyt; bufor nieprzypisanych trzyma `Hello` z treścią (`collab-client.js:189-220`) | §2.4 "Zainteresowanie dokumentem": zbiór `wanted`, anulowanie przy każdej zmianie `doc_id`, późna odpowiedź spoza `wanted` → `Leave` + `CollabClient.discard`, wyjątek powrotu do `d`; ta sama reguła dla `reissue` i `new_note`; §2.6 reguła 6 |
| B2 | Odzyskanie niezapisanych dokumentów niepełne (A edytowane, przejście na B, zerwanie przed `Saved(A)`) | §2.5: trzy wymiary wpisu (widoczność / transport / zapis `clean`-`pending`-`blocked`); odzyskanie wymaga tylko powłoki panelu (bramka §2.2 krok 3 nie wymaga pokazania); `reissue` w paczkach po 16; `blocked` bez uchwytu i bez automatycznego odzyskania; `HandleLimit` czeka ≤ 10 s tylko na zapis w toku; przekazanie wpisów panelu bez powłoki; testy §2.10 |
| B3 | Ponowienie ABI przy za małym buforze wykonuje mutację dwa razy (`lib.rs:998-1037`) | §5.3: bufor `max_reply_bytes` od razu, przekroczenie = `MessageTooLarge` bez ponownego wykonania, `unknown` w K12; ponowienie tylko dla importów czytających klienta (§4.2) |
| B4 | Termin 39 s przeglądarki sprzeczny z kolejką Core (`ui_lanes.rs:25-54`, `209-248`) | §5.3 i K14: `LANE_QUEUE_WAIT_MAX = 10 s` egzekwowany przez Core przed startem, `QueueWaitExpired` 0x120A (definitywnie niewykonane), osobny termin pracy toru; przeglądarka ma tylko strażnika (30 s / 150 s); dotyczy też `new_note` i `note_reissue` |
| B5 | Bufor przed `init` powoduje resynci (kolekcja i drzewo zaraz po powłoce, reset 10k) | §4.1, K14: renderer stosuje stan i kolekcje niezależnie od instancji; do `init` czeka tylko kolejka zdarzeń (≤ 16); stan `failed` dla błędu pobrania / kompilacji / `init` z odrzuceniem kolejki |
| B6 | Nowy rodzaj wywołania psuje joby Notatek (`jobs.rs:462-470`, `ui_stream.rs:584`) | §5.3 macierz `UiCallKind::ServerCall` dla każdej funkcji hosta (ui, state, files, collab, jobs, ui_stream), wyczerpujące `match`; `job_start_v1` dozwolony, zakończenia joba bez zmian; W5 obejmuje te pliki |
| B7 | `palette_fts` nie da się przenieść (`palette.rs:82-104`) | §8: `palette_fts` zostaje akcją serwera, kontrakt palety bez zmian; backend palety nie przyjmuje `Handler::Client` |
| B8 | K10 nie do sprawdzenia przy jednym dyspozytorze; brak ABI `authorize_replay` | §3.1, §3.4, K10: eksport per funkcja `tf_srv__<name>`, `tf_auth__<name>`, `tf_cli__<name>`; walidator porównuje zbiory nazw i sygnatur bez wykonania (Rust i C#); `tf_auth__` = `authorize_replay` z ABI w K12 |
| B9 | Przeglądarka nie zna deskryptorów; brak właściciela klucza; brak `ServerReplyBody`, budzenia timera i mapowania porzuceń | §4.1 `ClientModuleRef` 6-7 (`ServerFnInfo`, `client_fns` z zatwierdzonych plików); §4.2 klucz wydaje wyłącznie `client-host.js`, `retry_of`; `ServerReplyBody` + `ServerOutcome` 0-11; `ClientWake.kind`; `server_call_drop` / `timer_drop` i mapa `wake_id`; K12 |
| B10 | Plan W1-W4 zostawia system zepsuty między pakietami | §10: W1 aktualizuje wszystkie miejsca konstrukcji i wyczerpujące `match` (lista plików, w tym `contacts/src/lib.rs:218`, `notes/src/ui_workspace.rs:321`), `Handler::Client` odrzucany do W8; W2 i W3 scalone (wspólny kontrakt lustra i `close_panel_handles`); W7 po W2; wydanie rewizji 3 dopiero z K9, K10 i ponownym zatwierdzeniem |

Uwagi dodatkowe:

| Uwaga | Poprawka |
|---|---|
| K9: zatwierdzony manifest ≠ manifest runtime (`core_materializer.rs:666`, `mod.rs:5260`) | K9 "Wiązanie manifestu": `manifest_json` pisze tylko lokalna akceptacja, replikacja do `pending_manifest_json`, kontrola hasha przy `load_addon_manifest`; status addonu wbudowanego z lokalnej binarki |
| K11: rekurencyjna walidacja handlerów i zdolności lokalnych | K11: każdy `Handler` i krok rekurencyjnie, także we fragmentach klienta, `allow_report` jak `ui.rs:990-994`; `user_gesture` nigdy dowodem autoryzacji (§5.1, K11) |
| Paliwo: każdy wykonany blok i operacje zależne od rozmiaru; 3 × 50 ms dopiero po powrocie | §3.6, §4.4 |
| W6: maksimum pamięci przy linkowaniu; wyłączenie `alloc`/`dealloc` | §3.3 (`--max-memory`, tylko `client.wasm` wymaga maksimum), §3.4 |
| Starszy węzeł wykonuje init przed sprawdzeniem rewizji (`mod.rs:2750-2771`) | §5.5 poprawione; K10: `boot_instance` czyta rewizję z sondy przed init |
| Mobile: sonda bez prawdziwych funkcji hosta (`runtime_wasmi.rs:524-549`); P0 na WKWebView | K10 (osobny linker bez funkcji hosta w wasmtime i wasmi); §9 (rewizja NativeAOT przed `_initialize` na urządzeniu iOS) |
| Pomiary: "lokalne odpięcie" ≠ "pełne otwarcie"; `max_reply_bytes` 256 KiB vs 64 KiB K13 | §2.9 dwie osobne liczby; §3.1 `max_reply_bytes` ≤ 64 KiB dla wszystkich funkcji, K12 i K13 ta sama granica |
| Decyzja domyślna 3 (`__ui`) | §4.6 i D13: obecna lista ścieżek Notatek, karty `{id, kind}`, kontrola treści każdego zapisu; dane dokumentów, wyniki RPC, szkice, znaczniki tworzenia i moduły tylko w RAM |
| Decyzja domyślna 4 (wpisy bez limitu) | §2.5 "Presja pamięci": wstrzymanie nowych edycji powyżej 16 MiB / 16 ukrytych wpisów |

### 13.12 Decyzje właściciela 2026-12-16 (rewizja 16 → 17)

| # | Decyzja | Realizacja w rewizji 17 |
|---|---|---|
| 1 | Bez bramek pomiarowych; od razu rozwiązanie docelowe (kod klienta); Q1 rozstrzygnięte; P0 tylko jako sprawdzenie łańcucha narzędzi | etapy A i B scalone w jedną specyfikację; §1.4 bez RTT (reguła jednej klatki, §2.9); dawne §2.9 (proxy RTT), A4 i bramka Q1 usunięte; P0 = §9, pierwszy krok, nie bramka; §3-§9 jako kontrakt; plan pakietów W1-W10 (§10); K14 z kompletną tabelą przejść (§12) |
| 2 | Brak danych w przeglądarce ponad bieżące potrzeby (Q7) | retencja `DocStore` (LRU 8 / 32 MiB, rezydenci) usunięta; `DocStore` trzyma tylko bieżący dokument i wpisy `releasing` do zapisu (§2.5); przełączenie karty otwiera dokument od nowa; brak IndexedDB dla `client.wasm` - moduł w pamięci strony (§4.1); D8, D13; testy §2.10 |
| 3 | Q14 przyjęte (64 wpisy mapy, 16 id na `reissue`) | bez zmian w §2.4 |
| 4 | Pozostałe pytania B wg rekomendacji specyfikacji | Q2 (jeden właściciel slotu), Q3 (protokół binarny), Q4 (instrumentacja w Core, własny przypięty instrumentator), Q5 (lokalna akceptacja), Q6 (C# tylko serwer), Q8 (`ADDON_WIRE_REV` 3), Q9 (Worker w etapie C, kod klienta tylko w addonach wbudowanych), Q11 (`Handler::Client` w skrótach i palecie), Q13 (jedna runda dla notatek spoza 10 000 i szkiców po utracie uchwytu) - wpisane jako decyzje (§14); niepewne domyślne w §14 |

Niezmienniki przeglądów 1-16 zachowane; zamknięte blokery nie są otwierane ponownie (ścieżka
tworzenia notatki z §2.4 zostaje deklaratywna, §8).

### 13.13 Przegląd 15 (rewizja 15 → 16)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A2 | Pierwsza partia B zatwierdzona między odczytem w `new_note` a otwarciem pokoju; notatka zostaje poza F | `new_note(d1, F)` sprawdza wiersz notatki ponownie po udanym otwarciu pokoju i stosuje regułę przeniesienia (`move_note`: właściciel, kosz, F); regresja tej kolejności (§2.4, §2.10) |
| u | `folder_id IS NULL` nie odróżnia powrotu do korzenia | przeniesienie tylko gdy `folder_ms = content_ms AND folder_by = content_by` (stempel wstawienia) (§2.4) |
| u | SQL `claim` niezgodny z regułą 1 | `VALUES (?, ?, MAX(?now, ?t), ?)` (§2.4) |

Potwierdzone w przeglądzie 15: A1 zamknięty (margines do 86400 s włącznie); zamiana `create_row` w `add_handle` bezpieczna (`first_write_lock`, nowy `Some(create_row)`, `draft_owner` = uwierzytelniony `handle.user_id`); przeglądy 10-14 bez zmian.

### 13.14 Przegląd 14 (rewizja 14 → 15)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A1 | Cofnięcie zegara ożywia wygasły tag | `expire` z marginesem 1 dzień ponad TTL, akceptacja tagu dalej z TTL; dowód: ożywienie wymaga cofnięcia większego niż margines (poza zakresem, najgorzej pusty szkic poza folderem); `issued_at` zapisywane przez `MAX`, zawsze `>= t`; trwały próg K12 niepotrzebny (§2.4) |
| A2 | Druga karta otwiera pokój przed `new_note` pierwszej; pokój zamraża `create_row` bez folderu | odczyt folderu przy zapisie odrzucony (`MixedLocalAndReplicated`, różne odtworzenie na węzłach); Core: nowszy `create_row` tego samego użytkownika zastępuje oczekujący, póki wiersz nie powstał; Notatki: `new_note` dla już utworzonej notatki przenosi ją do F tylko przy `folder_id IS NULL` (§2.4) |
| u | Krok 3 `note_reissue` bez reguły 2; stara kolejność w regresji | krok 3 obejmuje rezerwację panelu starszą niż TTL; regresja: zapis rotacji, potem `claim` (§2.4, §2.10) |

Potwierdzone w przeglądzie 14: scenariusz przeglądu 13 zamknięty dla niemalejącego zegara; id 63 znaki (hex małymi literami); rotacja przed zajęciem, reconnect i odświeżenie.

### 13.15 Przegląd 13 (rewizja 13 → 14)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A1 | Tag nie odróżnia niezajętej rezerwacji od wygasłego szkicu; po TTL i restarcie `claim(d1, None)` gubi folder | czas wydania `t` w id i w HMAC; zajęcie samym tagiem tylko gdy `now - t < TTL`; otwarcie szkicu (krok 1) i `claim` dotykają `issued_at`, więc wygasły szkic ma zawsze tag starszy niż TTL; rezerwacja panelu (`d == TabRecord.new_id`) bez limitu wieku, bo rotacja zapisuje rekord przed zajęciem i takie `d` nigdy nie miało folderu; bez tabeli nagrobków; regresja TTL + restart (§2.4, §2.10) |
| u | `verify_truncated_left` przyjmuje krótszy tag | najpierw dokładny kształt id (63 znaki, segmenty 32/8/16) (§2.4) |

Potwierdzone w przeglądzie 13: blokada z przeglądu 12 zamknięta (120 permutacji odświeżenia, `reissue`, reconnect, wyparcia i `rate_limited`); projekt HMAC przyjęty; dłuższe id nadal mieści się w `valid_note_id`.

### 13.16 Przegląd 12 (rewizja 12 → 13)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A1 | `new_id_refresh` rotuje za zużyte, niezajęte id; późniejsze `note_reissue(d1)` daje `gone` | `ensure_reservation` zajmuje `spent` przed KAŻDĄ rotacją (`new_id_refresh` z `folder = None`); pozostałe ścieżki przesuwające rezerwację bez wiedzy o poprzednim id (nowa epoka po reconnect / resync, odtworzenie `TabRecord`) pokrywa dowód wydania w samym id (tag HMAC użytkownika, `drafts::verify`) i krok 3 `note_reissue`; regresja obu kolejności i reconnect (§2.4, §2.10) |
| u | `claim` wymaga `rows_affected == 1` (konflikt właściciela = 0 wierszy) | wynik jak zły tag: `gone` w `note_reissue`, `fail(UnknownDraft)` w `new_note` / `new_id_refresh`, bez publikacji (§2.4) |
| u | Regresja dwóch kart: ponowienie po udanym `claim` | doprecyzowane; dodany wariant bez zajęcia w A (B zajmuje przez tag) (§2.10) |

Potwierdzone w przeglądzie 12: A1 (TTL) zamknięty - migracja, UPSERT, kontrola właściciela i warunkowy `DELETE` sprawdzone w SQLite.

### 13.17 Przegląd 11 (rewizja 11 → 12)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A1 | Niewykorzystane `SP_NEW_ID` wygasa przy otwartym panelu (TTL 7 dni od wydania); kliknięcie tworzy kartę id bez szkicu (`UnknownDraft`, `gone`) | osobne cykle życia: niewykorzystana rezerwacja nie jest szkicem (`drafts::reserve` bez wiersza, tylko `TabRecord.new_id`); `drafts::claim` jedną instrukcją przy pierwszym użyciu z `issued_at = now` i `folder_id`; warunkowy `DELETE` wygaśnięcia nie trafia zajętego szkicu, a niezajętej rezerwacji nie ma w tabeli; wybór uzasadniony brakiem zdarzenia zamknięcia panelu i KV poza SQL; regresja TTL dla obu handlerów i wyścigu `claim`/`expire` (§2.4, §2.10) |
| u | `no_ack` dla `new_id_refresh` bez komunikatu | idempotentne `new_id_refresh`, stan bez zmian, kolejne kliknięcie powtarza; utratę połączenia pokazuje host (§2.4) |

Potwierdzone w przeglądzie 11: blokada reconnect zamknięta (bramka na prawdziwym `UiState`/`StateStore`/`LocalActionExecutor`, walidacja 13/14 kroków, głębokość 4).

### 13.18 Przegląd 10 (rewizja 10 → 11)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A1 | Po reconnect `UI_NEW_SPENT` zostaje (cały `UiState` przeżywa), powłoka bez `SP_NEW_ID` po nieudanym zapisie `TabRecord`; `d1 != null` wybiera tworzenie i `new_note` dostaje stare `UI_ACTIVE_TAB` | bramka w korzeniu: najpierw `is_falsy(SP_NEW_ID)` → `new_id_refresh`, `equals_path` tylko przy obecnym id; regresja reconnect z zachowanym `UI_NEW_SPENT` i nieudanym zapisem rezerwacji (§2.4, §2.10) |
| u | `walk.rs` obie ścieżki jako `Read`; codec `state_condition_to_js`; toast to `Command`, więc wysyła go `new_id_refresh`; bramka jako korzeń, sekwencja w gałęzi (zakaz zagnieżdżonego `Sequence`) | §2.4 "Jednorazowość" |

Potwierdzone w przeglądzie 10: blokada dwóch kart rozwiązana, `ADDON_WIRE_REV` 2, bramka synchronicznie przed `add_tab`.

### 13.19 Przegląd 9 (rewizja 9 → 10)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A1 | Inna karta przeglądarki odtwarza z `localStorage` szkic, który w pierwszej karcie jest wciąż `SP_NEW_ID`; następne tworzenie wybiera istniejący dokument | niezmiennik przy źródle: tworzenie nigdy nie używa id już włożonego do karty; przeglądarka zużywa `SP_NEW_ID` lokalnie (`UI_NEW_SPENT`) przed `add_tab`, bramka `equals_path` blokuje tworzenie bez niezużytego id i woła `new_id_refresh`; serwer: jedna reguła `ensure_reservation` (rotacja tylko przy `new_id == spent`, rezerwacja nigdy nie wraca do starszego id, utracona publikacja zwraca bieżącą); odtworzenie `d1` w karcie B to zwykłe otwarcie szkicu; `new_note` bez odmowy `stale draft id`; regresja dwóch kart (§2.4, §2.10) |
| u | `TabRecord` może zniknąć przy wyparciu `Ephemeral`, a `load_tab` ukrywa błąd | `load_tab` → `Result<Option<_>>`, `store_tab` → `Result`; brak rekordu = odtworzenie rezerwacji, błąd = brak publikacji (§2.4) |

Potwierdzone w przeglądzie 9: KV i epoki, współbieżność torów (wspólny tor FIFO panelu dla kart użytkownika).

### 13.20 Przegląd 8 (rewizja 8 → 9)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A1 | `SP_NEW_ID` jest stanem panelu, a test "najnowszego szkicu" - użytkownika; dwie karty i `issued_at` z rozdzielczością sekundy go łamią | rezerwacja `TabRecord.new_id` per (użytkownik, epoka) zapisywana przez `open_panel`; `new_note` i `note_reissue` porównują `d` z rezerwacją własnej epoki i rotują ją przed publikacją uchwytu; spóźniony `new_note` zwraca bieżącą rezerwację bez rotacji; nieudany zapis rezerwacji blokuje uchwyt; regresja z dwiema kartami (§2.4, §2.10) |
| u | jeden `StatePatch` (`SP_NEW_ID`, potem `ed.handles.<d>`); `onActionSent` po `s.acks.set`, przed `sendRequestFrame`; `onActionOutcome` obok `onOutcome` z timeoutem i błędem transportu, subskrypcje usuwane przy zmianie epoki; warunek "pokój już istnieje" usunięty (Core otwiera istniejący pokój) | §2.4 "Wiązanie wyniku"; §2.4 "Jednorazowość" |

### 13.21 Przegląd 7 (rewizja 7 → 8)

| # | Bloker / uwaga | Rozstrzygnięcie |
|---|---|---|
| A1 | Po `rate_limited` odzyskany szkic nadal trzyma id zarezerwowane dla następnej notatki | `note_reissue` dla najnowszego szkicu użytkownika wydaje w tym samym komunikacie świeże `SP_NEW_ID` przed uchwytem; do tego czasu szkic nie ma uchwytu ani treści; strażnik renderera i `new_note` odmawia nieaktualnego id z nowym `SP_NEW_ID`; regresja `rate_limited → reissue → druga nowa notatka` z dwoma id i niezależną treścią (§2.4, §2.10) |
| u | "Utwórz" z wiki-linku (`ui_links.rs:607-614`); wynik wiązany z `intent` i epoką; test długu z zamknięciem przez Core (`Leave` nie daje `Closed`); test 4010 przez rzeczywiste `reset_pending` (pojemność 1024) | §2.4 "Tworzenie"; §2.4 "Wiązanie wyniku"; §2.10 |

Potwierdzone w przeglądzie 7: A1, A2, A4 rewizji 7; klucze 16-24 wolne i spójne.

### 13.22 Przegląd 6 (rewizja 6 → 7)

| # | Bloker | Rozstrzygnięcie |
|---|---|---|
| A1 | `Busy` przed obliczeniem `granted` ujawnia istnienie | pod `R → G`: najpierw zamknięcie, potem `granted`, limit pokoju tylko przy niepustym `granted`; test "pełny pokój bez dostępu" w nierozróżnialności (§2.2 krok 6, §2.10) |
| A2 | Nieograniczona liczba slotów `Closed` | jeden twardy limit 64 na WSZYSTKIE niepobrane długi, w tym `Closed` uchwytów już usuniętych z rejestru; ponad limit 4009; `Closed{NotFound}` bez wcześniejszego uchwytu poza księgą; test powtarzanego `Open`/`Leave` z zatrzymanym odbiorcą (§2.2) |
| A3 | `new_note` i automatyczne `reissue` otwierają szkic z różnym folderem | stan `creating` ustawiany lokalnie przed aktywacją karty (`creating_path`, `create_action_id`, `ctx.onActionOutcome`); przejścia po wpisie mapy, `ok` bez wpisu, `rate_limited`/`error`/`rejected`, braku ack i nowej epoce; `folder_id` pierwszą instrukcją `new_note`; test pierwszego zapisu w folderze (§2.4) |
| A4 | Limit zachowanych `PanelReset` nie wynika z manifestów | niezależny `UI_RETAINED_MAX = 64` na połączenie w etapie A, przekroczenie = zamknięcie 4010 i resync zamiast dostarczenia (§2.8) |
| u | wersje slotów (`Join` odnawia klienta bez `load_token`); odbudowa z `deliver` i `push_to`; lustro przy nieudanym `PanelOpen`; `execute_batch` migracji i wzór `notes_view_legacy_ai`; `nonce` jako 32 hex, sprawdzany przed `claim`, związany z epoką, spóźniony wynik nie zastępuje uchwytu; `retry_after_ms` w codec i `onOutcome` | §2.2; §2.2; §2.2 lustro; §2.4; §2.4; A2 w §2.11 |

### 13.23 Przegląd 5 (rewizja 5 → 6)

| # | Bloker | Rozstrzygnięcie |
|---|---|---|
| A1 | Publikacja dopuszcza `Closed` przed `Opened` (`R`/`G` zwolnione przed `Q`) | `Opened` i dostępne `Hello`/stan wstawiane do `Q` pod `G` (porządek `O → R → G → Q`); każde zamknięcie bierze `G`, więc `Closed` jest po nich; zimny pokój: publikacja wstawia samo `Opened`, `Hello` z instalacji idzie pod `G` uczestnika (`while_open`), publikacja jest przed albo po instalacji (§2.2 krok 6) |
| A2 | Księga nie chroni `Hello` uchwytów `Addon` ani `Hello` po `Reset` | slot długu na każdy uchwyt dowolnego pochodzenia, każde wymagane `Hello` (pierwsze, po `Reset`, `room.rs:1839-1851`, po zmianie klienta); `rehello` zastępuje dług w slocie, najwyżej raz na (uchwyt, generacja), `Closed` je anuluje, jedno zadanie na połączenie i zbiór uchwytów, więc kolejne przepełnienie nie mnoży wpisów (§2.2) |
| A3 | Lustro ignoruje wycofanie partii i `collection_gap` | lustro stosuje zmiany dopiero po zatwierdzeniu operacji sesji pod `S → O`; `restore` je odrzuca; usunięcia przy `reset_panel` (w tym `collection_gap`), przepełnieniu, zamknięciu i usunięciu sesji (§2.2) |
| A4 | Oba `DELETE` szkiców łamią `MixedLocalAndReplicated` | migracja: usunięcie zużytych id i trigger `AFTER INSERT ON notes` usuwający wiersz `note_drafts` (wzór `007_collab.sql:155-178`); wygaśnięcie: `SELECT` i warunkowy `DELETE` tylko na tabeli lokalnej z `rows_affected`; wyścig z pierwszym zapisem rozstrzyga transakcja (§2.4) |
| A5 | `reissue` nie obsługuje faktycznych statusów ack | wynik tylko przez mapę z `nonce` wywołania; przejścia dla `ok` (z wpisem / bez), `rate_limited` z `retry_after_ms`, `error`, `rejected` epoki, innych `rejected`, braku ack (§2.4) |
| u | `Join`/odpowiedzi wstawiają pod `G`; test limitu bez opróżniania `CollabOutbox`; `Leave` zajętego numeru; `tab_close` przez `set_from` + `include_state`; przejście podniesienia `Read` → `Write`; `PanelError` skorelowany vs terminalny; K12 jedna transakcja; zależność od K13 | §2.2 (kolejność blokad, odbudowa bez `O`/`R`/`G`, osobne zadanie); §2.10; §2.4; §2.4; §2.6 reguła 7; §2.8; §12 K12; §2.8 (etap A nie zależy od rezerwy K13) |

§12 przyjęty w przeglądzie 5.

### 13.24 Przegląd 4 (rewizja 4 → 5)

| # | Bloker | Rozstrzygnięcie |
|---|---|---|
| A1 | Kolejność blokad `O→G→R→Q` sprzeczna z kodem, ponowne wzięcie `G` | `S → O → R → G → Q` (kod bierze `G` pod `R`, `room.rs:641-646`, `537-601`; `handles.rs:206-216`); publikacja, miejsce w pokoju i `granted` w jednej operacji `publish_browser`; efekty wymagające `O` rozstrzygane po zwolnieniu `R`/`G` albo pod `O` wołającego (`apply_with_opens`); odbudowa pod `Q` bez `R`, świeże `Hello` po zwolnieniu `Q` (§2.2) |
| A2 | Odbudowa gubi ramkę odrzuconą i resztę dostawy | księga kontrolna długu (zapis przed wstawieniem, usunięcie przy pobraniu przez wątek wysyłający) jako źródło odbudowy; obejmuje backlog, ramkę odrzuconą (`handles.rs:382-400`) i pominiętą resztę dostawy (`collab/mod.rs:1540-1557`); test każdej z czterech ramek jako przyczyny przepełnienia (§2.2, §2.10) |
| A3 | Brak stałego budżetu odpowiedzi | `COLLAB_CONTROL_MAX = 64` długów na połączenie, łącznie z `RateLimited`; ponad limit zamknięcie 4009 i odzyskiwanie; brak historii wysłanych; test zatrzymanego odbiorcy (§2.2, §2.10) |
| A4 | Późne otwarcie przez addon po zamknięciu panelu | rejestracja uchwytu `Addon` pod `O` ze sprawdzeniem lustra; stany epoki `opening` (bez powłoki, dla `PanelOpen`) i `ready` (§2.2, §2.3) |
| A5 | `reissue` bez stanu oczekiwania na `Hello` | stany `requesting` / `issued_waiting_hello` / `live` / `retry`; zajęcie numeru uchwytu od razu (bufor nieprzypisanych ramek); przejścia po `Closed`, odmowie akcji, braku ack, terminie; to samo dla `new_note` (§2.4) |
| A6 | `DELETE ... RETURNING` niedostępne; wydane id istniejących notatek; `collab_revoke` | ograniczony `SELECT` kandydatów + warunkowy `DELETE` z `rows_affected`; osobne usuwanie zużytych id bez dotykania uchwytów; `tab_close` i wygaśnięcie usuwają wpis mapy, a jeden uchwyt zwalnia przeglądarka (`release` → `Leave`); `collab_revoke` nieużywane (§2.4) |
| A7 | Pamięć próby `Write` blokuje odzyskanie | blokada tylko ponownego podniesienia istniejącego uchwytu `Read` z próby `Write` dla tego tokenu; utrata uchwytu ją znosi; osobna deduplikacja żądań w locie (§2.5, §2.6 reguła 7) |
| u | `request_id` przy odmowach, 2^31; `min` w sekcji publikacji; `shown_when` zamiast `Show`; migracja `folder_id`, `[[local_table]]`, `db::create_row`, `__item.id`; zimny start; `Unavailable` vs `Cancelled` w `updating`; scalanie `PanelReset` | §2.1; §2.2 krok 6; §2.7; §2.4; §2.8 |
| K12 | Cofnięcie zegara po sprzątaniu; hash i sesja w kluczu unikalności | trwały niemalejący `accept_floor_ms` podnoszony w transakcji sprzątania; unikalność tylko na kluczu, hash i sesja jako atrybuty; test cofnięcia zegara i restartu (§12) |
| K13 | Zachowanie po wyczerpaniu rezerwy | zamknięcie 4008 i wymuszony resync zastępują dostarczenie `PanelReset` (§12) |

K9-K11, K13 (kierunek) i K14 bez zmian (przegląd: w porządku).

### 13.25 Przegląd 3 (rewizja 3 → 4)

| # | Bloker | Rozstrzygnięcie |
|---|---|---|
| A1 | Droga odmowy nie obejmuje każdego zamknięcia (`Effects::close`, uchwyty oczekujące w `handles()`, błąd ładowania pokoju, `close_addon`) | `Effects::close` dla nieopublikowanego `Browser` nie emituje `Closed`, tylko `fx.unpublished` rozstrzygane pod rejestrem (`Unavailable` / `Cancelled`); brak `Resync` dla nieopublikowanych; `Closed` zostaje dla opublikowanych i `Addon` (§2.2) |
| A2a | Potwierdzenie startuje przed wpisem `pending`; brak wspólnego punktu z zamknięciem panelu | osobne wejście `open_from_browser`: rezerwacja i rejestracja pod `O`, potwierdzenie po zwolnieniu; lustro paneli w `O`; kolejność blokad `S → O → G → R → Q` (§2.2, §2.3) |
| A2b | `reset` gubi pierwsze `Hello`, `DocEntry` ignoruje `Resync` | `reset` zamienia porzucone `Hello` żywego uchwytu na świeże `Hello` (§2.2) |
| A2c | `reset` gubi `Closed` | `reset` odtwarza porzucone `Opened`/`OpenRefused`/`Closed` z samych porzucanych ramek; test każdej pary zdarzeń (§2.2, §2.10) |
| A3 | `granted` nie rozstrzyga `restrict` dla oczekującego; ponowne `Open(Write)` w pętli | `ceiling` obniżane przez `restrict` pod `G`, `granted = min(odpowiedź, ceiling)`; token uprawnień i `writeOutcome` także dla pierwszego otwarcia (§2.2, §2.6 reguła 7) |
| A4 | Brak wyjścia z `awaiting`; zamknięcie karty lokalne; `expire` bez adresatów; limit 10 000 w kolekcji; folder szkicu | renderer wysyła `reissue_action_id`; `note_reissue` wydaje uchwyt dla szkicu (z `note_drafts.folder_id`) i dla czytelnej notatki spoza kolekcji, inaczej `gone`, błąd = `retry`; `tab_close`; `expire ... RETURNING` z usunięciem wpisów; `doc` przed `gone` (powrót dostępu) (§2.4) |
| A5 | Sprzeczna walidacja `DocHistory`, brak w `walk.rs`, utrata widoczności historii | macierz walidacji per komponent, `DocHistory` typowany w `walk.rs`; `access_path` z faktycznym `granted` i `Show` historii z niego; ponowne wiązanie ścieżki wersji i zerowanie `picked` przy zmianie dokumentu (§2.1, §2.5, §2.7) |
| A6 | Odzyskiwanie po reconnect i kolejność cofnięcia | stany `live`/`detached`/`orphaned`; kolejka odzyskiwania po nowej `PanelShell`, ≤ 8 naraz, bez limitu liczby; wpisy źródła serwera przez `reissue`; obie kolejności delta / `Closed{Revoked}` z jednym ponownym otwarciem, także przy zamknięciu z zachowanym odczytem (§2.5) |
| A7 | Generacja przed wypożyczeniem wykonawcy; błąd rejestracji / rollbacku; utrata `PanelReset`; codec gubi `code`/`reason`; reconcile; `Open` po 8 s | `expected_generation` w `acquire_instance` dla akcji i `PanelOpen`; `runtime_failed` terminalny; `PanelReset` w `is_host_answer`; codec przekazuje `code`/`reason`, `AddonUnloaded` kończy sesję JS; `swap_runtime` też dla reconcile; `Open` w trakcie → `Cancelled` (§2.8) |
| A8 | Rejestr odpowiedzi ogranicza nawigację | brak pamięci odpowiedzi (rosnące `request_id`, odtwarzanie z porzucanych ramek); osobno: kubeł tempa 20/s zryw 40, limit 8 oczekujących, odmowy bez rezerwacji pamięci; ponowienia 250 ms - 2 s, potem ręczne; test 200 `Open` w 20 s (§2.2, §2.6, §2.10) |
| u | `pending_title` do `entry.ready`; `ALL_WIRE_ENUMS`; odwołanie protokołu w §2.11 | §2.6 reguła 4; §2.1; §2.11 (§6.2, §6.5.2) |
| K12 | Reguła powtórzenia po usunięciu i restarcie | klucz z czasem wydania, `KEY_MAX_AGE` 23 h < retencja 24 h, trwałe wpisy; testy: inne argumenty, inna sesja, po wygaśnięciu, restart (§12) |
| K13 | Brak liczbowego limitu | 8 MiB zakodowanych kopert, rezerwa 1 MiB, kod zamknięcia 4008, metryka, toast (§12) |
| K14 | Tabela przejść w B1 | tabela przejść jest warunkiem zamknięcia K14 przed Q1 (§12) |

K9-K11 bez zmian (przegląd: w porządku). Stary bloker 7 (`open_chrome`), numeracja i `wire_rev`
zamknięte w przeglądzie 3.

### 13.26 Przegląd 2 (rewizja 2 → 3)

| # | Bloker | Rozstrzygnięcie |
|---|---|---|
| 1 | `OpenRefused` vs `Opened`→`Closed` ujawnia istnienie dokumentu | `Opened` dopiero po pozytywnym potwierdzeniu; każda odmowa dokumentu i termin = `OpenRefused{Unavailable}`; bramka bez `parent_exists`; wyjątek szkicu nie dla przeglądarki; `Busy` tylko po zgodzie (§2.1, §2.2) |
| 2 | Kolejność `Opened`/potwierdzenie niekontrolowana; brak atomowości z panelem; przepełnienie; terminy | rejestr otwarć pod jedną blokadą z zamknięciem panelu; `Opened` przed efektami aktywacji; odpowiedzi ponawiane przy `reset`; termin Core przez krok publikacji, timer przeglądarki 20 s (§2.2, §2.3, §2.6) |
| 3 | Jedno niezmienne `access`; obniżenie i podniesienie dostępu | `requested` + `granted` (raz, przy aktywacji), `can_write`/`Hello`/`recheck` z `granted`; `Read` trwa do zamknięcia; podniesienie nowym `Open` po zmianie `writable`, bez pętli; niezapisane przez `refuseSync` (§2.2, §2.6) |
| 4 | Szkice | stany `server-handle`/`gone`/`doc`/`awaiting`; mapa `handles_path`; brak `Open` dla id spoza kolekcji; uchwyty z `new_note`/`note_ctx`/`restore_active_tab`; wiązanie z epoką panelu; dwa szkice, wypchnięcie, pierwszy zapis (§2.4) |
| 5 | `DocHistory` | wspólna rozdzielczość `DocStore.resolve`; `DocHistory` klucze 2-4; `version_path` bez zmiany znaczenia, nowe `version_map_path` (§2.1, §2.5) |
| 6 | Retencja vs uchwyty, reconnect, cofnięcie, klucz, rozmiar, limity | kopia oddzielona od uchwytu (`detached`); reconnect z `priorClientIds`; po cofnięciu stan dzisiejszy; klucz z użytkownikiem; zdefiniowany pomiar bajtów; zachowanie przy samych chronionych; `HandleLimit` vs `Busy` (§2.5) |
| 7 | `open_chrome` | pole `pending_title` (nie placeholder treści); odpięcie poprzedniego widoku w tej samej klatce; kolekcja niezaładowana = `awaiting`; tagi i folder w slocie serwera z samobramką, bez `folder_name` w elemencie (§2.6, §2.7) |
| 8 | Hot update | stan `updating`, zamknięcie paneli przed zamianą, `PanelReset` po rejestracji/rollbacku, `PanelError{AddonUnloaded}` przy wyłączeniu/odinstalowaniu, przypięcie generacji (§2.8) |
| 9 | Zatwierdzenie na odbiorcy mesh, pliki usunięte | odroczone: §12 K9 |
| 10 | Deskryptor przez eksport wykonuje kod gościa przed sprawdzeniami | odroczone: §12 K10 |
| 11 | `TwoWay`/`boundEdit`/`*_action_id`/gest | odroczone: §12 K11 |
| 12 | Idempotencja | odroczone: §12 K12 |
| 13 | Limit 8 MiB nie jest twardy | odroczone: §12 K13 |
| 14 | Cykl życia RPC/async | odroczone: §12 K14 |
| u | Numery B wolne; klucze 16+ `RichEditor` + metadane; zakres testu lock; plan Q5; klasyfikacja RTT po `Hello.state`, `L` osobno od `C`, liczba próbek; P0 `sortIds`/`filterIds`; koszt przed ciężką operacją; Q12 | §5.4; §2.1; §2.10; K9; §1.4; §9; §4.4; §5.5 |

Zachowane bez zmian (oceny pozytywne): `SupersedeKey`, osobne zakończenia hosta, jedna próba
mutacji, `complete_intent` + `enqueue` pod jedną blokadą, kolejność A → pomiar/P0 → decyzja → Worker
w C.

### 13.27 Przegląd 1 (rewizja 1 → 2), skrót

| # | Bloker | Rozstrzygnięcie |
|---|---|---|
| 1 | Kolizja numerów `CollabFrame` | 35-37 (zamknięte w przeglądzie 2) |
| 2 | Otwarcie omija `collab_decl` | `open_gate` (doprecyzowane w 13.26 #1-2) |
| 3 | Brak pełnej ścieżki deklaratywnej | tabela przejść (doprecyzowana w 13.26 #4, #7) |
| 4 | Nieistniejąca retencja | `DocStore` LRU (doprecyzowane w 13.26 #6) |
| 5 | Brak zatwierdzenia kodu klienta | K9 |
| 6 | Paliwo a wątek główny | §4.4 (zamknięte dla B tylko z addonami wbudowanymi) |
| 7 | Własność slotu | §6, K11 |
| 8 | Kontrakt RPC | §5.3, K12-K14 |
| 9 | Cykl async i aktualizacja paczki | §2.8, K14 |
| 10 | "Bez podbicia" zbyt kategoryczne | §5.5 (zamknięte z warunkami) |

## 14. Decyzje i decyzje domyślne

**Rozstrzygnięte** (właściciel 2026-12-16): Q1 - tak, od razu kod klienta, bez bramek; Q2 - jeden
właściciel treści slotu (§6); Q3 - dostarczanie modułu protokołem binarnym (§4.1); Q4 - instrumentacja
paliwa w Core przypiętym instrumentatorem (§3.6); Q5 - lokalna akceptacja na każdym węźle i
jednorazowe ponowne zatwierdzenie addonów wbudowanych (K9; dla kodu klienta: lokalna binarka plus
istniejący przepływ `bundle_hash`; zmiana funkcji hasha w W4 zmienia hash WSZYSTKICH addonów
wbudowanych WASM, także bez kodu klienta, więc każdy przechodzi jednorazowe ponowne zatwierdzenie); Q6 - C# tylko serwer (§3.8); Q7 - bez
retencji i bez magazynu przeglądarki (§2.5, §4.1); Q8 - `ADDON_WIRE_REV` 3 (§5.5); Q9 - Worker w
etapie C, do tego czasu kod klienta tylko w addonach wbudowanych (§4.4); Q11 - `Handler::Client` w
skrótach i statycznych pozycjach palety od początku, backend palety bez zmian (§8); Q13 - jedna runda (`reissue`) dla notatek spoza 10 000 w kolekcji
i szkiców po utracie uchwytu (§11); Q14 - 64 wpisy mapy, 16 id na `reissue` (§2.4). Wcześniej
zamknięte: Q10 (WebSocket domyślny), Q12 (§5.5, skutek w K10).

**Decyzje domyślne - do potwierdzenia** (specyfikacja nie miała jednoznacznej rekomendacji albo
decyzja wymagała wyboru szczegółu; wybrano najprostszy bezpieczny wariant):

1. **Instrumentator paliwa** (Q4): własny przebieg w `tentaflow-addon-wasm-check` (`wasmparser` +
   `wasm-encoder`), bez zewnętrznego crate instrumentującego (§3.6).
2. **Polityka zaufania mesh** (Q5): brak; każdy węzeł zatwierdza sam, nic nie jest replikowane jako
   zatwierdzone; kod klienta wyłącznie z lokalnej binarki (K9, zawężenie decyzją PM po przeglądzie 24).
3. **Utrwalanie `__ui`** (reguła D13, §4.6): w `localStorage` zostaje wyłącznie obecna lista ścieżek
   Notatek (`ui_workspace.rs:422-439`), rekordy kart ograniczone do `{id, kind}`, a każdy zapis jest
   sprawdzany co do treści; dane dokumentów, wyniki RPC, szkice, znaczniki tworzenia i moduły tylko w
   pamięci strony.
4. **Wpisy z niezapisanymi zmianami bez limitu liczby, z wstecznym ciśnieniem** (§2.5): niezapisanych
   zmian nie wolno porzucić; powyżej 16 MiB niezapisanych aktualizacji albo 16 ukrytych wpisów nowe
   edycje są wstrzymane do zapisu zaległych (histereza 12 MiB / 12).
5. **Deskryptor jako plik paczki** (§3.1, K10), produkowany przez build.rs z sekcji wasm (Rust) albo
   przez generator (C#); Core czyta tylko plik.
6. **Stałe runtime klienta** (§4.2, §4.4): paliwo 20 M na odcinek, koszty importów, limity `timer` /
   `watch` / `log`, 8 instancji na stronę, `max_memory_mb` domyślnie 16 - wartości startowe (P0
   potwierdził 20 M, 8 instancji i 16 MB; `collection_query` 500 na element; koszt na bajt otwarty).
7. **Ścieżka tworzenia notatki** zostaje deklaratywna, nie przechodzi do kodu klienta (§8): przeszła
   przeglądy 7-16, a kod klienta niczego w niej nie skraca.
8. **Termin oczekiwania w kolejce 10 s dla każdego zadania przeglądarki** (§5.3, K14), także dla
   akcji - pod warunkiem (przegląd 18) aktywnego wygaszania niezależnego od zajętego wykonawcy toru i
   obsługi `PanelOpen` (`PanelError` + zamknięcie epoki, termin otwarcia w przeglądarce 30 s).
9. **Przekazanie niezapisanych wpisów panelu, który nie dostał nowej powłoki** (§2.5): tylko w tej
   samej sesji logowania i tej samej instancji addonu, po utracie starego uchwytu, panelem z `reissue`
   dla szkiców; działa przez okres bez żadnego panelu (jedna sesja addonu w karcie,
   `addon-app.js:374-405`); inaczej wersja odłożona w tej sesji. Koniec sesji (`endSession`) wymazuje
   wszystko bezwarunkowo; świadome wylogowanie najpierw pyta o niezapisane zmiany.
10. **`palette_fts` zostaje akcją serwera** (§8) - przyjęte w przeglądzie 18.
11. **Eksport per funkcja zamiast dyspozytora** (§3.1): jedyne wiązanie deskryptora z modułem, które
    walidator sprawdzi bez wykonania dla Rust i C# - przyjęte w przeglądzie 18.
12. **Rewizja jako sekcja `tentaflow.wire_rev` dla wszystkich języków** (§3.3, K10), eksport
    `tentaflow_wire_rev` usunięty w rewizji 3 - rekomendowane w przeglądzie 19 (sprawdzone na 5
    prawdziwych artefaktach).
13. **Kształty utrwalanych ścieżek na drucie** (`UiDecl.persist_shapes`, §4.6) zamiast reguł
    zaszytych w przeglądarce dla Notatek - przyjęte w przeglądzie 19 pod warunkiem B4 i B5 (spełnione
    w rewizji 20: `Record`, `OneOf`, gramatyka `Id`, odczyt po powłoce).
