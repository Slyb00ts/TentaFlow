# W2 - Core: collab, kanał UI, cykl życia - wynik

Pakiet W2 specyfikacji `SPEC.md` (rev 27): §2.2, §2.3, `add_handle` (§2.4), §2.8, K13,
`UI_RETAINED_MAX`, lustro paneli w operacjach sesji, `close_panel_handles`,
`LANE_QUEUE_WAIT_MAX` z aktywnym wygaszaniem, `PanelClose{open_intent}`, odrzucenie powłoki
zamkniętej epoki, `QueueWaitExpired` dla akcji i `PanelOpen`, `validate_slot_ownership` z
właścicielem. Niczego nie zatwierdzono w Git.

## Co się zmieniło

### `collab/handles.rs`
- Stałe `COLLAB_CONTROL_MAX = 64`, `COLLAB_CONTROL_CLOSE_CODE = 4009`
  (`collab_control_overflow`), `OPENS_PENDING_MAX = 8`, `OPEN_RATE_PER_SEC = 20`,
  `OPEN_BURST = 40`; licznik `control_overflow_total()`.
- `PanelRef`, `Origin { Addon(PanelRef), Browser { request_id, panel } }`, `min_access`.
- `Handle`: zamiast pola `access` są `origin`, `requested`, prywatne `ceiling`, `granted`,
  `published`; `access()`, `ceiling()`, `lower_ceiling()` (pod bramką, tylko przed
  publikacją), `lock_gate()`, `close_gated()`, `publish_gated()`. Uchwyt przeglądarki rodzi się
  z `granted = none` i nieopublikowany; uchwyt addonu ma `granted = requested`.
- `CollabOutbox` z rejestrem długów: odpowiedzi (`Opened`, `OpenRefused`, zapisane bajty), sloty
  (`Hello` z wersją, `Closed` uchwytu powitanego albo mającego slot, poza `NotFound`). `pop`
  rozlicza dług przy zgodnej wersji; `rebuild` przy przepełnieniu odkłada odpowiedzi i `Closed`,
  `Hello` przenosi do zbioru `rehello`, pozostałym żywym uchwytom daje `Resync`; więcej niż 64
  długi zamykają połączenie kodem 4009. `push_batch`, `note_skipped`, `take_rehello`,
  `push_rehello`, `close_code`. Usunięto dawne `reset`.
- `BrowserOpens` (blokada O): przyjęcie `Open` (`admit`: `Stale` / `RateLimited`), lustro paneli
  (`panel_opening`, `commit_ready`, `remove_panel`, `is_live`), oczekujące otwarcia (`reserve`,
  `pending`, `take_pending`, `bind`). `OpenGate` i `BrowserSide` w `CollabConnection.browser`.

### `collab/room.rs`
- `Effects.unpublished` i `Effects.greetings`: zamknięcie nieopublikowanego uchwytu przeglądarki
  nigdy nie daje `Closed`, tylko trafia do `unpublished`; powitania (`Hello` + stan) idą osobno.
- `install` i `activate` witają przez `fx.greet`.
- `add_handle`: nieopublikowany uchwyt przeglądarki nie liczy się do `MAX_HANDLES_PER_ROOM`;
  oczekujący `create_row` właściciela szkicu jest zastępowany nowszym od tego samego użytkownika,
  a `first_write_lock` zostaje (trzymany przez wywołującego).
- `publish_browser` (R, potem G): `granted = min(dozwolony, sufit)`; brak → `Unavailable`, pełny
  pokój → `Busy`, inaczej publikacja i `Opened` (+ `Hello` i stan, gdy dokument jest
  załadowany) pod bramką uchwytu. `regreet` dla zadania `rehello`.

### `collab/hooks.rs`
- `confirm_handle(&Arc<Handle>)`: uchwyt przeglądarki nie ma zwolnienia szkicu, po odczycie
  dostępu woła `global().publish(handle, allowed)`; uchwyt addonu porównuje z `requested`.

### `collab/mod.rs`
- `OpenRequest.panel` i `OpenRequest.accept_opening`; `open` wymaga `BrowserOpens` połączenia i
  żywej epoki panelu w lustrze (ready, albo opening dla wywołania `PanelOpen`), rejestruje uchwyt
  pod blokadą O i wiąże go z panelem (`bind`).
- `attach_browser`, `open_from_browser` (kroki 1-6 §2.2), `publish`, `close_panel_handles`
  (oczekujące `Open` → `OpenRefused{Cancelled}`, uchwyty → `Closed{Expired}`, efekty po zwolnieniu
  O), `resolve_unpublished` (`OpenRefused{Unavailable}`, gdy nikt nie rozstrzygnął wcześniej),
  `queue`, `rebuild`, `rehello` (zawsze osobne zadanie), `deliver_greetings`.
- `on_frame` obsługuje `CollabFrame::Open` (W1 odrzucał go jako `Malformed`).
- `push_to` i `deliver` przy przepełnieniu przebudowują kolejkę; `restrict` obniża sufit
  nieopublikowanego uchwytu zamiast go zamykać.

### `addon/host_functions/collab.rs`
- `collab_open_v1` podaje panel i epokę ze stempla wywołania, `accept_opening` tylko dla
  `PanelOpen`.
- `browser_open_gate`: addon włączony, widoczny dla sesji, uprawnienie `collab`, zadeklarowany
  magazyn z lokalnym SQL (`storage_authority`).

### `addon/host_functions/sql.rs` (poza listą plików W2)
- Wydzielone `storage_authority(db, router, org, addon, type, id)`, którego używa
  `central_storage_target` i bramka `Open`. Zmiana bez zmiany zachowania.

### `api/dashboard/ws_binary.rs`
- Zadania opróżniające kanał UI i collab wysyłają ramkę zamknięcia z kodem kolejki (4008, 4009,
  4010), gdy kolejka została zamknięta przez przepełnienie, i kończą się przy błędzie wysyłki.
- Po rejestracji połączenia collab: `attach_browser` z `BrowserOpens` sesji UI i bramką
  (`resolve_org_context` + `browser_open_gate`).

### `addon/ui_session.rs`
- K13: `UI_OUTBOX_MAX_BYTES = 8 MiB`, `UI_HOST_RESERVE_BYTES = 1 MiB`, `UI_RETAINED_MAX = 64`,
  kody `UI_OUTBOX_CLOSE` (4008) i `UI_RETAINED_CLOSE` (4010), liczniki
  `reserve_exhausted_total()` i `retained_overflow_total()`. Odpowiedzi hosta (`ActionAck`,
  `PanelError`, `PanelReset`, `ServerReply`) nie liczą się do pojemności, mieszczą się do 8 MiB;
  zwykłe wiadomości do 7 MiB. `PanelReset` i terminalny `PanelError` scalają się per panel.
  Wynik `ServerReply`, który się nie mieści, jest obcinany do `Error{QueueOverflowed}`.
- `PanelOwnership.client_slots` i `open_intent`; `SessionError::SlotOwnedByClient`;
  `validate_slot_write`.
- `SessionState` trzyma `BrowserOpens` połączenia; każde zamknięcie panelu (`close_panel`,
  `close_panel_epoch`, `close_panel_by_intent`, `close_all_panels`, `close_addon_panels`) usuwa
  go z lustra i woła `close_panel_handles`. `open_panel` wpisuje `opening`.
- Zatwierdzenie powłoki: `register_shell` notuje powłokę, `commit_shells` przenosi lustro
  `opening → ready` w tej samej operacji sesji i odmawia, gdy epoki już nie ma; punkt kontrolny
  sesji cofa także listę powłok. `is_ready_at` sprawdza dokładną epokę.
- `SessionRegistry`: `opens`, `close_panel_by_intent`, `close_addon_panels`,
  `reset_closed_panel` (`PanelReset` z nową epoką), `unload_closed_panel`
  (`PanelError{AddonUnloaded}` bez korelacji); `set_panel_context` zapisuje `open_intent`.
- `LaneTicket.pin` / `pinned`: generacja kodu addonu przypięta do wywołania.

### `addon/host_functions/ui.rs`
- `deliver`: punkt kontrolny przy partii z powłoką; zatwierdzenie (`commit_shells`) albo
  wycofanie z odmową `stale_epoch`.
- `PanelShell`: sloty z właścicielem klienta (`client_slots`), odmowa slotu klienta z domyślną
  treścią statyczną (`slot_owned_by_client`); `SlotContent` / `SlotClear` przez
  `validate_slot_write`.

### `addon/mod.rs`
- `PoolGeneration.code_since` (podnosi tylko `advance_generation`; zatrzymanie zostawia),
  `code_generation`, `runs_pinned_code`.
- `AddonUnloaded`, `RuntimeState { Updating, Failed }`, `PANEL_OPEN_SWAP_WAIT = 8 s`,
  `runtime_states` z condvarem, `runtime_state`, `wait_runtime`.
- `begin_swap` (stan `Updating`, zamknięcie paneli addonu po stronie Core), `finish_swap`
  (zarejestrowany runtime → `PanelReset{addon_updated}`; brak → `runtime_failed` w pamięci i w
  `__node_status`, `PanelError{AddonUnloaded}`), `unload_panels` (wyłączenie, odinstalowanie).
  `update_instance` i ścieżka włączenia w `reconcile_synced_addon` (nowe
  `register_reconciled`, `materialize_reconciled`) wymieniają runtime między `begin_swap` a
  `finish_swap`; udana `register_addon_runtime` zdejmuje `runtime_failed`.
- `acquire_instance` odmawia `AddonUnloaded`, gdy przypięta generacja wywołania UI nie jest kodem
  wykonawcy (wykonawca wraca do puli); `start_addon_pinned` sprawdza przypięcie pod blokadą
  operacji przed `on_start`.

### `dispatch/ui_lanes.rs`
- `LANE_QUEUE_WAIT_MAX = 10 s`, `Rejection::Expired`. Zadanie przeglądarki dostaje termin startu
  przy przyjęciu; jedno zadanie tokio na `UiLanes` (`expire_loop`, słaba referencja, kopiec
  terminów, `Notify`) wyjmuje przeterminowane zadania pod `self.lanes` i odrzuca je po zwolnieniu
  mutexu. `work` przy starcie też sprawdza termin pod tym samym mutexem. Zadania hosta terminu nie
  mają.

### `dispatch/ui_channel.rs`
- `PanelClose{open_intent}` zamyka panel po intencji, bez niej po epoce.
- `PanelOpen`: odmowa `AddonUnloaded` przy `runtime_failed`; `open_intent` w kontekście;
  przypięcie generacji przy przyjęciu (przy `Updating` dopiero po zakończeniu zamiany);
  `Expired` → `fail_panel_open(QueueWaitExpired)`.
- `run_panel_open`: panel zamknięty w kolejce → `StalePanelEpoch`; czekanie do 8 s na zamianę,
  potem `AddonUnloaded` albo przypięcie; zimny start przez `start_addon_pinned`; po powrocie
  dokładna epoka w `ready`, inaczej `StalePanelEpoch` (panel zamknięty) albo `InternalError`
  (brak powłoki), zawsze z korelacją i zamknięciem epoki.
- Akcja: odmowa `AddonUnloaded` w trakcie zamiany lub po nieudanej; przypięcie generacji;
  `Expired` → `rejected(QueueWaitExpired)`; błąd `AddonUnloaded` z wykonawcy →
  `rejected(AddonUnloaded)`.

### `services/metrics_export/mod.rs`, `assets/zabbix-template.xml` (poza listą plików W2)
- Metryki wymagane przez §2.3 / K13: `tentaflow_addon_ui_outbox_reserve_exhausted_total`,
  `tentaflow_addon_ui_retained_overflow_total`, `tentaflow_collab_control_overflow_total`, z
  pozycjami szablonu Zabbix.

## Niezmienniki i ich egzekwowanie

- **Kolejność blokad S → O → first_write_lock → R → G → Q.** Operacje sesji (S) wołają lustro
  (O); `open` / `open_from_browser` biorą O, potem `first_write_lock` i pokój (R); publikacja
  `publish_browser` bierze R, potem bramkę uchwytu (G) i dopiero pod nią kolejkuje (Q). Pod Q nic
  nie jest brane. Nikt nie bierze O, trzymając `first_write_lock`: potwierdzenie, ponowne
  sprawdzenie, wycofanie, instalacja i zapisy stosują efekty po zwolnieniu tych blokad
  (`apply`, `resolve_unpublished`).
- **`Opened` tylko po pozytywnym potwierdzeniu.** Uchwyt przeglądarki rodzi się nieopublikowany i
  bez dostępu; `Opened` kolejkuje wyłącznie `publish_browser` pod bramką, po odczycie dostępu w
  `confirm_handle`.
- **Zamknięcie nieopublikowanego uchwytu → `OpenRefused`, nigdy `Closed` / `Resync`.**
  `Effects::close` kieruje taki uchwyt do `unpublished`; `rebuild` nie daje mu `Resync`;
  zamknięcie panelu odpowiada `Cancelled`, pozostałe drogi `Unavailable`; `drop_connection` nie
  wysyła nic.
- **requested / granted / ceiling.** `granted = min(dozwolony, sufit)`, sufit tylko obniżany
  (`restrict` przed publikacją); `Opened` niesie `granted`.
- **Rejestr długów.** Odpowiedzi i sloty liczone w `CollabOutbox`; przebudowa przy przepełnieniu
  nigdy ich nie gubi; ponad 64 długi → zamknięcie 4009 i licznik.
- **`first_write_lock` przy zastąpieniu `create_row`.** `add_handle` podmienia oczekujący
  `create_row` tego samego właściciela pod blokadą trzymaną przez wywołującego; blokada nie jest
  zwalniana ani przejmowana.
- **Zatwierdzenie powłoki.** `commit_shells` sprawdza `opening` tej epoki i przenosi lustro do
  `ready` w tej samej operacji sesji, także dla powłoki w `Batch`; odmowa wycofuje partię.
- **`run_panel_open` po powrocie** sprawdza dokładną epokę w `ready` (`is_ready_at`).
- **Kolejka toru.** Zadanie opuszcza kolejkę dokładnie raz pod `self.lanes` (start, wypieranie,
  wygaszenie, `drop_connection`); `reject` zawsze po zwolnieniu mutexu.
- **Przypięcie generacji.** Wywołanie UI biegnie na kodzie, pod którym je przyjęto, albo kończy
  się `AddonUnloaded` (wykonawca puli i zimny start).

## Odstępstwa i uwagi

- Pliki poza listą W2: `addon/host_functions/sql.rs` (wydzielenie `storage_authority` dla
  bramki `Open`), `services/metrics_export/mod.rs` i `assets/zabbix-template.xml` (metryki
  wymagane przez spec), `addon/host_functions/ui.rs` (zatwierdzenie powłoki i właściciel slotu;
  lista W2 wymienia go jako potrzebny).
- `PanelOpen` przyjęty w stanie `Updating` nie ma przypięcia przy przyjęciu: przypinany jest po
  zakończeniu zamiany (inaczej każde takie otwarcie kończyłoby się `AddonUnloaded`).
- Udane wycofanie aktualizacji (przywrócony stary runtime) liczy się jako zarejestrowany runtime:
  panele dostają `PanelReset{addon_updated}`.
- Zamiana przy synchronizacji dotyczy tylko addonów WASM; aplikacja natywna nie ma paneli tego
  kanału i zachowuje dotychczasowe statusy `init_error` / `ready`.
- Status klienta w `PanelOwnership` (K9) należy do W4; W2 go nie dodaje.
- Przypięcie generacji niesie `LaneTicket`, nie nowe pole `UiCallStamp` (25 konstrukcji, także
  w plikach poza W2). Generacja kodu (`code_since`) zamiast numeru puli, żeby zatrzymanie addonu
  bez zmiany kodu nie unieważniało przypiętych wywołań.

## Poprawki po przeglądzie (B1-B11)

- **B1 wycofanie po COMMIT.** `update_instance` zapamiętuje `(package_version,
  installed_bundle_hash)` wiersza przed zamianą (`installed_ref`). Po błędzie stary runtime wraca
  tylko, gdy wiersz odczytany bez błędu nadal wskazuje starą wersję i treść; nowa wersja albo
  nieczytelny wiersz = `runtime_failed` i terminalny `PanelError{AddonUnloaded}`.
- **B2 przypięcie przed kodem innej generacji.** `acquire_instance` (jedno ciało, bez
  `acquire_any_instance`) sprawdza `pin_admits` (brak zamiany i zgodny kod) dla wykonawcy z puli,
  przed kompilacją modułu, ponownie po odczycie manifestu i uprawnień (przed `on_start`) oraz w
  pętli oczekiwania. `start_addon_pinned` używa tego samego sprawdzenia.
- **B3 serializacja.** `write_enabled` (wyłączenie / włączenie) bierze blokadę operacji addonu
  przed `enabled_gate`, `reconcile_synced_addon` bierze ją na początku; obie są więc
  szeregowane z `update_instance`. `finish_swap` czyta `is_enabled`: wyłączenie w trakcie
  aktualizacji kończy się `PanelError{AddonUnloaded}`, nie resetem.
- **B4 aktualizacja w toku.** Akcja w stanie `Updating` / `Failed` dostaje `AddonUnloaded` przed
  walidacją panelu (`runtime_gone`); `Open` collab w trakcie aktualizacji dostaje `Cancelled`
  (lustro sprawdzane przed `addon_closed`); `unregister_addon_runtime` w stanie `Updating` nie
  zamyka ponownie paneli otwartych po `begin_swap`; `run_panel_open` sprawdza żywotność panelu
  przed i po oczekiwaniu na zamianę.
- **B5 `runtime_failed`.** `finish_swap(true)` i udana `register_addon_runtime` zdejmują wpis
  `__node_status` (`native_apps::clear_node_status`) razem ze stanem w pamięci.
- **B6 `Busy` po zgodzie addonu.** Tanie odmowy (`Cancelled`, `RateLimited`, `HandleLimit`,
  `Unavailable` dla zamkniętego addonu) przed utworzeniem pokoju i zapisem identyfikatora klienta.
  Błąd pokoju (także `Quota` przy tworzeniu) = `Unavailable`; `Busy` daje wyłącznie
  `publish_browser` po dodatniej odpowiedzi addonu.
- **B7 jedna organizacja.** Bramka `Open` używa organizacji sesji (`session_org`, ustalanej raz przy
  rozwiązaniu kontekstu), odmawia przy braku, błędzie albo innej organizacji wykonawcy
  (`executor_org`), nigdy nie wraca do domyślnej. `storage_authority` zwraca
  `Local` / `Remote` / `Unknown`; bramka przepuszcza tylko `Local`.
- **B8 sprzątanie po wyjściu uchwytu.** `retire_handle` (po zarejestrowaniu ramek `Closed`) usuwa
  uchwyt z `greeted`, zbioru `rehello`, długu `Hello` (`CollabOutbox::forget`) i z
  `MirrorPanel.handles` (`unbind`) na każdej ścieżce: zamknięcie w pokoju, `Leave`, panel bez
  pokoju, `drop_connection`, `rehello` dla uchwytu, którego już nie ma.
- **B9 limit pokoju.** `counted_handles` (uczestnicy i oczekujący poza nieopublikowanymi
  uchwytami przeglądarki) w `add_handle` i `publish_browser`.
- **B10 kolejka UI.** Rozmiar = długość zakodowanej koperty `Envelope<UiPayload>` z najszerszym
  `msg_id` (jedyna różnica względem wysłanej ramki); wynik `ServerReply` ponad 64 KiB nie wchodzi do
  kolejki (`Error{MessageTooLarge}`); pojemność liczy tylko zwykłe wiadomości (`regular`), więc
  oczekujące potwierdzenia nie zabierają miejsca treści; `UI_RETAINED_MAX` sprawdzany przy każdym
  wstawieniu odpowiedzi panelu (4010); `PanelReset` zastępuje tylko oczekujący reset o niższej
  epoce, starszy spóźniony jest odrzucany. Test `overflow_without_open_panels_keeps_the_acks_the_page_waits_for`
  przywrócony do reguły z przeglądu: przy pojemności 3 i dwóch zwykłych wiadomościach trzecia
  zwykła się mieści.
- **B11 lustro po wstawieniu.** `deliver` sprawdza żywotność powłok (`shells_live`) przed
  wstawieniem, a lustro przechodzi do `ready` (`commit_shells`) dopiero po `Queued`; przy
  `Closed` punkt kontrolny jest przywracany, przy `Overflowed` zapisy powłok są porzucane
  (panele już zamknięte przez przepełnienie).
- **Drobne.** `note_skipped` dostaje tylko pozycje po tej, która przepełniła kolejkę; komentarz
  `materialize_reconciled` przetłumaczony; usunięte `Origin::panel` i `SessionState::opens`;
  `CollabOutbox::debts` używane w testach.

## Poprawki po drugim przeglądzie

Każda poprawka ma jeden test regresji. Sprawdzenie mutacyjne: poprawka cofnięta tymczasowo w
plikach (kopie w katalogu roboczym poza repozytorium, bez `git stash`), test uruchomiony i
obserwowany jako czerwony, pliki przywrócone, test zielony w przebiegu końcowym.

- **B7 decyzja ACL z wykonawcy innej organizacji.** `AddonExports::access` dostaje organizację
  pokoju (`handle.room.org_id`) w `confirm_handle` i `recheck_access`; `call_store_export` po
  pobraniu wykonawcy sprawdza jego organizację tym samym `ensure_worker_org`, co narzędzia, i
  zwraca wykonawcę do puli przy odmowie. Test
  `addon::collab_exports::tests::collab_access_is_answered_only_by_an_executor_of_the_documents_org`:
  prawdziwy moduł WASM z eksportem `on_collab_access`, wykonawca uruchomiony dla `org-b`,
  prawdziwe `ManagerExports::access`; `org-b` dostaje odpowiedź, `org-a` błąd. Mutacja
  (organizacja nieprzekazana do `ensure_worker_org`): test czerwony.
- **B3 wyłączenie kontra `PanelOpen`.** Wyłączenie jest przejściem stanu runtime:
  `write_enabled` ustawia `RuntimeState::Disabled` (włączenie je zdejmuje) przed zamknięciem
  paneli, pod blokadą operacji addonu; `pin_admits` (ścieżka startu) wymaga stanu `None`.
  `submit_panel_open` rozdzielony na `admit_panel_open` (sprawdzenia przed epoką) i
  `open_admitted_panel` (rejestracja epoki); po rejestracji epoki ponownie czytane są stan
  `Disabled` i `may_open_addon`, odmowa zamyka panel (`PanelError{UnknownPanel}`). Test
  `dispatch::ui_channel::tests::a_disable_racing_a_panel_open_leaves_no_live_panel`: przyjęcie,
  pełne `write_enabled(false)`, rejestracja epoki; brak żywego panelu i brak działającej
  instancji. Warstwy są dwie (ponowne sprawdzenie i stan `Disabled` w ścieżce startu); mutacja
  usuwająca obie: test czerwony (otwarcie dotarło do addonu, wyłączony addon został uruchomiony).
- **B5 aktualizacja wyłączonej instancji.** Stan rejestracji oddzielony od wysłania resetu:
  `finish_swap(true)` woła `mark_registered`, które ustawia `None` albo `Disabled` według
  wiersza i zawsze zdejmuje `runtime_failed`; reset dostają panele tylko instancji gotowej. Test
  `addon::tests::an_update_of_a_disabled_instance_is_not_a_failure`: aktualizacja wyłączonej
  instancji kończy się `Disabled` bez `runtime_failed`, włączenie daje `None`. Mutacja (logika z
  pierwszej rundy, `registered && enabled`): test czerwony (`Failed` zamiast `Disabled`).
- **B5 `runtime_failed` po restarcie.** `registered_outside_swap` (poza trwającą zamianą woła
  `mark_registered`) na końcu `register_addon_runtime` i w `register_installed_runtimes` dla każdej
  zarejestrowanej instancji. Test
  `addon::tests::a_restart_that_registers_the_runtime_clears_runtime_failed`: `runtime_failed`
  zapisany w `__node_status` przed utworzeniem menedżera znika po `register_installed_runtimes`.
  Mutacja (bez wywołania w `register_installed_runtimes`): test czerwony.
- **B4 prawdziwa zamiana.** `code_moved` (przypięta generacja różna od bieżącej) sprawdzane przed
  panelem: w `run_action` razem z `runtime_gone`, w `run_panel_open` przed pierwszym
  `still_open`; oba dają `AddonUnloaded`. Test
  `dispatch::ui_channel::tests::calls_queued_across_a_real_update_hear_addon_unloaded`: prawdziwe
  `update_instance` do wersji 2.0.0 (zamyka panele przez `begin_swap`), następnie akcja i
  `PanelOpen` przypięte przed aktualizacją; obie dostają `AddonUnloaded`. Mutacje osobno dla akcji
  (potwierdzenie bez `AddonUnloaded`) i dla `PanelOpen` (`StalePanelEpoch`): test czerwony w obu.
- **Rejestr collab: `Closed{NotFound}` uchwytu znanego przeglądarce.** `record` zapisuje dług
  `Closed` z dowolnym powodem dla uchwytu powitanego (`Opened` lub `Hello`) albo mającego slot;
  pomijany jest tylko numer, którego połączenie nigdy nie miało. Test
  `collab::tests::a_greeted_handle_closed_not_found_survives_an_overflow`. Mutacja (wykluczenie
  `NotFound`): test czerwony.
- **Rejestr collab: publikacja kontra przebudowa.** `rebuild` wysyła `Resync` tylko uchwytom z
  `greeted`; `greeted` jest ustawiane pod blokadą Q w chwili zapisu `Opened`, więc przebudowa jest
  atomowa względem niego i uchwyt opublikowany, którego `Opened` nie jest jeszcze w kolejce, nie
  dostaje `Resync` przed `Opened`. Kolejność S→O→R→G→Q bez zmian. Test
  `collab::tests::a_rebuild_never_resyncs_a_handle_ahead_of_its_opened`. Mutacja (bez warunku
  `greeted`): test czerwony (`Resync{5}` przed `Opened`).
- **Komentarz w `addon/mod.rs`** (mieszany polski i angielski) przetłumaczony.

Luki testowe:
- **B9 prawdziwy wyścig.** `browser_open_refusals_follow_the_spec`: 63 uczestników i jeden
  oczekujący uchwyt addonu (otwarty bez potwierdzenia), potem publikacja przeglądarki z `Write` =
  `Busy`. Mutacja (`counted_handles` liczy tylko uczestników): test czerwony (`Opened`).
- **§2.10.** `two_hundred_opens_in_twenty_seconds_are_admitted` (200 `Open` co 100 ms przyjęte,
  seria ponad kubełek ograniczona) i `closes_owed_to_a_stalled_receiver_end_in_4009` (65
  powitanych uchwytów, odbiorca nie czyta, Core zamyka je kolejno; 65. `Closed` zamyka połączenie
  kodem 4009).
- **B10 obciążenie.** `a_load_of_large_answers_stays_within_the_byte_budget`: co druga odpowiedź
  ma poprawny wynik 60 KiB; przepełnienie musi go odciąć (`Error{QueueOverflowed}` obecne), wynik
  ponad 64 KiB nadal `MessageTooLarge`.
- **Partia wycofana.** `a_refused_open_batch_rolls_its_shell_back` rezerwuje `Open` collab na
  panelu przed odmową partii i sprawdza `OpenRefused{7, Cancelled}` w kolejce collab.
- Te cztery pozycje uzupełniają testy bez zmiany kodu; mutacyjnie sprawdzono tylko B9.

## Poprawki po trzecim przeglądzie

Zasada sprawdzenia jak w drugiej rundzie: poprawka cofnięta tymczasowo (kopie plików w katalogu
roboczym poza repozytorium, bez `git stash`), test czerwony na oczekiwanej asercji, pliki
przywrócone, test zielony w przebiegu końcowym. Mutacje w trzech przebiegach (6, 3 i 2 mutacje
naraz, każda w innym teście albo w innej asercji); wszystkie 11 czerwone.

- **1+2 organizacja wymagana przy pobraniu wykonawcy (wspólna przyczyna).** `acquire_instance`
  przyjmuje `org_id: &str` (nie `Option`); bezczynny wykonawca jest brany tylko wtedy, gdy jego
  organizacja jest organizacją wywołania, a nowy jest budowany tylko dla organizacji startera
  generacji (`check_addon_organization`), inaczej odmowa. `ensure_worker_org` usunięte. Tę samą
  organizację muszą podać w czasie kompilacji: `call_tool_inner`, `call_store_export`,
  `call_panel_open`, `AddonExports::materialize` i `notify` (obok `access` z drugiej rundy).
  Materializacja przekazuje organizację dokumentu (`hand_over` dostaje klucz `(org, addon)`),
  powiadomienia `collab.created`/`collab.dictated` organizację pokoju. Wywołania UI niosą
  organizację sesji w `UiCallStamp.org_id` (akcja, `PanelOpen`, ukończenia strumieni i zadań);
  sesja bez organizacji dostaje odmowę (`PanelOpen`: `UnknownPanel`, akcja: `Rejected`).
  Wywołania bez roszczenia do organizacji (systemowe, harmonogram, narzędzie agenta, przebieg
  bez organizacji, `file_access` magazynu plików) jawnie używają organizacji, którą addon już
  obsługuje (`own_org`: organizacja startera, przed startem domyślna); wywołujący spoza W2
  (`tool_dispatch`, harmonogram, przepływy) zachowują swoje sygnatury. Dodatkowo `collab::open`
  odmawia (`NotUiCall`), gdy organizacja pokoju (wykonawcy) różni się od organizacji sesji
  połączenia (`SessionOrg` przekazany do `attach_browser` z `ws_binary.rs`).
  Testy i mutacje:
  - `collab::tests::a_materialization_goes_to_its_documents_org_and_a_refusal_keeps_the_mark`:
    dwa dokumenty tego samego addonu w `org-default` i `org-b` z prawdziwymi wierszami
    (`store::persist` stawia znacznik), eksporty obsługują tylko `org-b`; dokument `org-b`
    zapisany (znacznik zdjęty), dokument `org-default` odrzucony i jego znacznik zostaje.
    Mutacja (stała organizacja domyślna zamiast organizacji dokumentu): czerwony.
  - `addon::tests::a_worker_of_another_organization_is_never_handed_out` (zastępuje test
    `ensure_worker_org`): wykonawca uruchomiony dla `org-b`, wywołanie `org-a` dostaje błąd,
    wywołanie `org-b` dostaje wykonawcę `org-b`. Mutacje osobno: bez filtra organizacji w puli
    bezczynnych i bez sprawdzenia przy budowie: czerwony w obu.
  - `collab::tests::an_addon_open_needs_a_session_of_the_rooms_org`: połączenie sesji `org-b`,
    pokój `org-default`, `open` = `NotUiCall`, brak uchwytu. Mutacja (bez sprawdzenia): czerwony.
  - Istniejący `collab_access_is_answered_only_by_an_executor_of_the_documents_org` przechodzi
    teraz przez to samo `acquire_instance`.
- **3 `rehello` nie zdejmuje długu `Closed`.** Uchwyt nieobecny w rejestrze jest pomijany bez
  dotykania rejestru długów (`forget` usunięte z `rehello`); długi rozlicza tylko ścieżka
  zamknięcia lub `Leave`. Test `collab::tests::a_rehello_between_removal_and_closed_keeps_the_closed_owed`:
  prawdziwy uchwyt powitany, przepełnienie z `Hello`, usunięcie z rejestru, `rehello`, potem
  `Closed{Revoked}` i kolejne przepełnienie; `Closed` wraca po przebudowie. Mutacja (przywrócone
  `forget`): czerwony.
- **4 kolejność przy wyłączeniu i odinstalowaniu.** `write_enabled(false)` i
  `unregister_addon_runtime` najpierw zamykają panele (`unload_panels`, więc
  `close_panel_handles`: `Closed{Expired}`, `OpenRefused{Cancelled}`), dopiero potem
  `close_addon` dla reszty. Test
  `collab::tests::a_disable_closes_panel_documents_expired_and_pending_opens_cancelled`:
  prawdziwy `AddonManager`, globalny rejestr UI, uchwyt addonu powitany w panelu i oczekujący
  `Open` przeglądarki; po wyłączeniu `Closed{Expired}` i `OpenRefused{7, Cancelled}`, bez
  `Revoked` i `Unavailable`. Mutacja (odwrócona kolejność w `write_enabled`): czerwony
  (`Closed{Revoked}`, `OpenRefused{Unavailable}`). Ta sama zmiana w `unregister_addon_runtime`
  (odinstalowanie) nie ma osobnej mutacji.
- **5 `PanelOpen` w oknie aktualizacji.** `run_panel_open` przypiętego otwarcia sprawdza stan
  runtime (także `Updating`) przed panelem: `code_moved || (pinned && runtime_gone)` daje
  `AddonUnloaded`. Test
  `dispatch::ui_channel::tests::a_pinned_open_inside_an_update_window_hears_addon_unloaded`:
  test trzyma blokadę zapisu bazy, prawdziwe `update_instance` w osobnym wątku zatrzymuje się po
  `begin_swap` (stan `Updating`, panel zamknięty), otwarcie jest uruchamiane w tym oknie, a
  generacja kodu jest nadal przypięta (asercja); odpowiedź `AddonUnloaded`. Mutacja (bez
  `runtime_gone`): czerwony (`StalePanelEpoch`).
- **6 `runtime_failed` po restarcie i wspólny klucz statusu.** `register_installed_runtimes`
  najpierw odtwarza `Failed` z zapisanego `runtime_failed` dla każdej instancji, także
  wyłączonej (`restore_runtime_failures`); zdejmuje go dopiero udana rejestracja
  (`mark_registered`). Nieudane `finish_swap` zapisuje status przez `record_runtime_failed`,
  które nie nadpisuje `wire_rev_refused`; `clear_node_status` usuwa tylko własny status
  (`native_apps::node_status`). Test
  `addon::tests::a_restart_restores_runtime_failed_and_a_wire_rev_refusal_wins`: wyłączona
  instancja z `runtime_failed`, nowy menedżer: `Failed`, włączenie nie zdejmuje `Failed`;
  `wire_rev_refused` wygrywa z późniejszym `runtime_failed` i nie znika przy czyszczeniu
  `runtime_failed`. Mutacje osobno (bez odtworzenia, bez pierwszeństwa, czyszczenie bez
  sprawdzenia statusu): czerwony w każdej.
- **K13 wynik większy niż reszta budżetu zwykłego.** `UiOutbox::push`: odpowiedź hosta z
  wynikiem, który nie mieści się w pozostałym budżecie zwykłym, zwraca `Full`; `enqueue`
  resetuje wtedy panele i wysyła odpowiedź bez wyniku (`QueueOverflowed`), zamiast obcinać
  wynik przy otwartych panelach. Test
  `addon::ui_session::tests::a_result_past_the_regular_room_left_overflows_the_panels`: kolejka
  wypełniona treścią tak, że treść jeszcze się mieści, a wynik 60 KiB nie; jedyna odpowiedź daje
  `Overflowed` z panelem `p`, `PanelReset` i `ServerReply` bez wyniku z `QueueOverflowed`.
  Mutacja (bez tego warunku): czerwony (`Queued`).
- **Komentarze po polsku w `addon/mod.rs`** (`take_idle_instance`, `acquire_instance`,
  `unregister_addon_runtime`) przetłumaczone.

Luki testowe:
- **200 `Open` w 20 s.** `collab::tests::two_hundred_opens_in_twenty_seconds_are_answered`
  (zastępuje test samego kubełka): 200 prawdziwych ramek `Open` co 100 ms w czasie
  rzeczywistym, 200 odpowiedzi, żadna `RateLimited`; potem seria 60 ramek ograniczona. Seria ma
  mniej niż 64 odpowiedzi, bo więcej nieodebranych odpowiedzi zamyka połączenie kodem 4009
  (pierwsza wersja testu z serią 100 to wykazała).
- **Odbiorca, który nie czyta.** `collab::tests::closes_owed_to_a_stalled_receiver_end_in_4009`
  (zastępuje test samej kolejki): prawdziwy rejestr, cykle po 32 uchwyty addonu (`open` +
  potwierdzenie), naprzemiennie `restrict` i `close_panel_handles` z ponownym otwarciem panelu,
  nigdy ponad 32 uchwyty naraz; kończy się kodem 4009.
- **Zgubiony wynik do 64 KiB.** `a_load_of_large_answers_stays_within_the_byte_budget`
  sprawdza teraz, że każde wywołanie (1..=100 i 1000) ma dokładnie jedną odpowiedź, że
  `MessageTooLarge` mają dokładnie wyniki ponad 64 KiB, a poprawny wynik 60 KiB dostaje tylko
  `QueueOverflowed` (przypisane do korelacji).
- **Partia wycofana.** Ręczna rezerwacja z uchwytem `u64::MAX` usunięta.
  `a_refused_open_batch_rolls_its_shell_back` sprawdza tylko wycofanie powłoki: podczas partii
  `PanelOpen` panel nie jest gotowy, więc `Open` przeglądarki dostaje `Cancelled` już przy
  przyjęciu i nie może czekać. Nowy
  `addon::host_functions::ui::tests::a_refused_batch_cancels_a_pending_browser_open_of_its_panel`:
  gotowy panel, prawdziwa ramka `Open` zarejestrowana przez usługę collab (czeka na addon),
  odrzucona partia akcji z luką kolekcji; `PanelReset{collection_gap}` i
  `OpenRefused{7, Cancelled}`.
- Te cztery pozycje nie zmieniają kodu produkcyjnego; nie były sprawdzane mutacyjnie.

Pliki testów integracyjnych dostosowane do nowych sygnatur: `tests/notes_collab_write_paths.rs`
(organizacja w `materialize`, `access`, `notify`), `tests/addon_dotnet_e2e.rs` i
`tests/e2e_smoke_cbor_test.rs` (`UiCallStamp.org_id`); kompilują się w `check --tests`, nie były
uruchamiane.

## Poprawki po czwartym przeglądzie

Główne ustalenie przeglądu: organizacja startera to cecha działającego runtime, a nie dowód,
do kogo należą dane (identyfikatory addonów są globalne, instancja nie ma zapisanej
organizacji, a magazyn jest dzielony po `(org_id, addon_id)`). Dlatego zastępowanie organizacji
źródła przez `own_org()` jest błędem wszędzie tam, gdzie wywołujący zna organizację źródła.
Zapis w trzeciej rundzie, że wywołania systemowe, harmonogram, narzędzie agenta, przepływ i
`file_access` używają `own_org`, jest nieaktualny. Mutacje sprawdzono tak samo jak w rundzie
trzeciej (kopie plików w katalogu roboczym, bez `git stash`), w dwóch przebiegach (5 i 3
mutacje naraz). Wszystkie 8 były czerwone na oczekiwanej asercji.

- **B1 organizacja zadania harmonogramu.** Organizacja zadania (`job.org_id`, przy braku
  organizacja domyślna) trafia przez `call_tool_scheduled(.., org_id)` aż do
  `acquire_instance`, a fallback `own_org()` usunięto. Harmonogram startuje addon tylko wtedy,
  gdy żadna generacja nie działa (`executor_org(..).is_none()`, a nie
  `has_running_instance`), bo pula, której wszyscy wykonawcy są wypożyczeni, nadal działa.
  `start_addon_pinned` pod blokadą operacji sprawdza organizację wobec startera działającej
  generacji (`check_addon_organization`) i odmawia startu innej organizacji. Test
  `addon::tests::a_start_for_another_org_does_not_join_a_pool_lent_out`: jedyny wykonawca
  `org-a` jest wypożyczony; start dla `org-b` dostaje błąd, wywołanie harmonogramu `org-b` dostaje
  błąd, a `org-a` przechodzi. Mutacja (bez sprawdzenia przy starcie) daje czerwony wynik. Samo
  przekazanie organizacji zadania nie ma osobnej mutacji, bo sygnatura wymusza ją przy
  kompilacji.
- **B2 `file_access` w organizacji zasobu.** `AddonExports::file_access(addon, org, input)` (jak
  `access`): `collab_exports.rs` woła `call_store_export` z organizacją wierszy pliku,
  `files/serve.rs` przekazuje `request.org_id` do `AccessCheck` (`(instance, org, input)`), a
  `host_functions/files.rs::user_may_read` dostaje organizację, w której odczytano wiersz.
  Testy:
  - `addon::collab_exports::tests::access_is_answered_only_by_an_executor_of_the_resources_org`
    (moduł eksportuje też `on_file_access`): wykonawca `org-b` odpowiada dla `org-b`, a dla
    `org-a` jest błąd. Mutacja (`own_org` zamiast organizacji zasobu) daje czerwony wynik.
  - `addon::files::serve::tests::file_open_refused_without_addon_access`: atrapa dostępu
    przyznaje tylko w organizacji wiersza. Mutacja (obca organizacja w `serve.rs`) daje czerwony
    wynik.
  - `user_may_read` w `host_functions/files.rs` nie ma osobnej mutacji.
- **Zasada ogólna (`own_org`).** Każde wywołanie mające organizację źródła przekazuje ją jawnie:
  - `call_tool(.., org_id)`, `call_tool_in_run(.., org_id)`, `call_tool_system(.., org_id)`;
  - `tool_dispatch::dispatch_tool_call(_in_run)`;
  - `agents/service.rs` (`AgentPrincipal.org_id`, przy braku domyślna);
  - `flow_engine/node_adapters/tool_exec.rs` (`ctx.org_id`, przy braku domyślna);
  - `background::run_own_tool` (organizacja stanu instancji wołającej);
  - `tests/addon_integration.rs`.

  Usunięto martwy kod: łańcuch `call_tool_preauthorized` /
  `dispatch_tool_call_preauthorized` / `dispatch_addon_tool_preauthorized`,
  `ToolDispatcher::process_tool_calls` i `failed_result`. Brak organizacji w danych
  (`None`) oznacza organizację domyślną, jak w magazynie i w `worker_org`. `own_org` jest
  `pub(crate)` i zostaje tylko tam, gdzie nie ma organizacji źródła; każde miejsce ma komentarz
  z powodem:
  - `mesh/robot_control.rs::run_go2_call`: polecenie robota steruje sprzętem węzła i nie
    dotyczy danych żadnej organizacji;
  - `mesh/robot_dispatch.rs::read_robot_status`: odczyt stanu sprzętu węzła, z tego samego
    powodu.

  `executor_org` używa dodatkowo bramka `ws_binary.rs` (wyłącznie jako dodatkowe ograniczenie
  sesji) oraz harmonogram (pytanie, czy jakaś generacja działa).
- **B3 licznik puli per generacja.** `instance_total` trzyma `(generacja, liczba)`. Wykonawca
  ma pole `counted`, a jedyną drogą liczenia jest `reserve_worker(addon, generacja, limit)`:
  liczy tylko w bieżącej generacji i odmawia ponad limit.
  - Zwolnienie wykonawcy (`unreserve_worker`) zmniejsza licznik tylko wtedy, gdy wykonawca był
    policzony, i tylko w generacji, w której go policzono.
  - Wykonawca nadmiarowy (`counted == false`) przy zwrocie tylko znika.
  - Wycofanie rezerwacji starej generacji nie dotyka nowej.
  - `start_addon_pinned` i `replace_last_worker` przechodzą przez ten sam limit.
    `start_addon_pinned` odmawia ponad limit i zwalnia rezerwację przy błędzie budowy albo
    zapisu w bazie.
  - `stop_addon` ustawia licznik nowej generacji na liczbę zachowanych instancji serwisowych.

  Test `addon::tests::the_pool_cap_counts_only_counted_workers_of_their_generation` (limit 1):
  wykonawca nadmiarowy po zwrocie nie zwalnia miejsca, a kolejne pobranie ponad limit jest
  znowu nadmiarowe. W puli zostaje jeden wykonawca i licznik wynosi 1. Po zamianie kodu
  wycofanie rezerwacji starej generacji nie zmienia licznika nowej. Mutacje osobno
  (zmniejszanie licznika przy każdym nadmiarowym; `unreserve_worker` bez sprawdzenia generacji)
  dają czerwony wynik w obu.
- **B4 okno odinstalowania.** Nowy stan `RuntimeState::Removed` jest ustawiany przed
  zamknięciem paneli w `uninstall_addon`, `uninstall_instance` i w gałęzi usunięcia przez
  synchronizację. Przyjęcie `PanelOpen` odmawia go z `AddonUnloaded`. Ponowne sprawdzenie po
  rejestracji epoki daje `AddonUnloaded` dla `Failed`/`Removed`, a `UnknownPanel` dla
  `Disabled`. Stan zdejmuje dopiero udana rejestracja (`mark_registered`). Test
  `dispatch::ui_channel::tests::a_panel_open_racing_an_uninstall_hears_addon_unloaded` przebiega
  tak:
  - `PanelOpen` jest przyjęty;
  - prawdziwe `uninstall_instance` zatrzymuje się na blokadzie zapisu bazy, którą trzyma test,
    po zdjęciu runtime, a przed usunięciem wiersza;
  - potem rejestruje się epoka.

  Wynik: `PanelError{AddonUnloaded}`, brak żywego panelu, brak wykonawcy w puli. Mutacja (bez
  `Removed` w `uninstall_instance`) daje czerwony wynik.
- **B5 `wire_rev_refused` po restarcie.** `restore_runtime_failures` odtwarza `Failed` dla obu
  zapisanych statusów (`runtime_failed` i `wire_rev_refused`). Każda odmowa rejestracji przy
  starcie ustawia `Failed`: wersja przewodu, niepoprawny manifest i brak pakietu. Test
  `addon::tests::a_wire_rev_refusal_stays_failed_across_restarts` (moduł z rewizją 9999, trzy
  starty menedżera na tej samej bazie):
  - pierwszy start zapisuje `wire_rev_refused` i daje `Failed`;
  - restart daje `Failed`;
  - restart z wyłączoną instancją (pominiętą przez rejestrację) daje `Failed`.

  Mutacje osobno (bez `Failed` przy odmowie; odtwarzanie tylko `runtime_failed`) dają czerwony
  wynik w obu.

Uwagi nieblokujące:
- `collab::tests::two_hundred_opens_in_twenty_seconds_are_answered`: przeglądarka ma dostęp,
  addon potwierdza asynchronicznie (wielowątkowy runtime, `spawn_confirm`), a strona robi
  `Leave` po każdym `Opened`. Każde z 200 `Open` ma dokładnie jedną odpowiedź, żadne nie jest
  `RateLimited`, a najwyżej 10 odmów. Seria ograniczona idzie na osobnym
  połączeniu, które nie czyta.
- `collab::tests::owed_answers_past_the_ledger_close_the_connection` (§2.10):
  - strona otwiera 100 wpisów;
  - odbiorca nie czyta, więc 65. odpowiedź zamyka połączenie kodem 4009;
  - po ponownym połączeniu strona otwiera wszystkie 100 wpisów (najwyżej 8 naraz, `RateLimited`
    wraca do kolejki) i każdy dostaje `Opened`.
- `addon/ui_session.rs`: komentarz testu K13 opisuje teraz naprzemienne wyniki 512 KiB i
  60 KiB.
- Te trzy pozycje nie zmieniają kodu produkcyjnego. Nie były sprawdzane mutacyjnie.

## Poprawki po piątym przeglądzie

Główna zmiana strukturalna (blokery 1 i 2): pula addonu jest kluczowana organizacją w obrębie
generacji. Zapis czwartej rundy o odmowie `OtherOrganization` przy starcie, o `executor_org`,
`own_org` i o starcie przed wywołaniem w harmonogramie jest nieaktualny: te elementy usunięto.
Mutacje sprawdzono jak wcześniej (kopie plików w katalogu roboczym, bez `git stash`), w
czterech przebiegach dobranych tak, by żadne dwie mutacje nie trafiały w ten sam test:
`R5svc R5cancel R5b6 R5robot R5capref`, `R5evict R5genread R5removed`, `R5org R5genread` (po
wzmocnieniu testu B3) i `R5none`. Dziesięć z jedenastu mutacji było czerwonych na oczekiwanej
asercji; wyjątek (`R5svc`) opisano przy B3.

- **B1 + B2 pula per organizacja, leniwy start.**
  - `acquire_instance(addon, org)` wydaje wyłącznie bezczynnego wykonawcę tej organizacji
    (`take_idle_instance` filtruje po `worker_org`). Gdy takiego nie ma, buduje go dla tej
    organizacji: wcześniej `activate_for_org` (stan trwały, aliasy, rejestracja magazynu collab
    z backfillem tej organizacji), raz na parę (generacja, organizacja).
  - Wykonawca innej organizacji nigdy nie jest wydawany, więc odmowę `OtherOrganization` przy
    starcie i `check_addon_organization` w `start_addon_pinned` usunięto. Usunięto też
    założenie organizacji domyślnej na pustej generacji: wykonawca budowany bez startu tej
    organizacji dostaje organizację wywołania (`Some(org)`) bez tożsamości tła.
  - Przy pełnym limicie najpierw usuwany jest bezczynny, policzony wykonawca innej organizacji
    (`evict_idle_of_other_org`), potem zwykłe oczekiwanie do 2 s, potem wykonawca nadmiarowy.
    Odmowy przy limicie nie ma.
  - Usunięto wszystkie starty przed wywołaniem: harmonogram, `PanelOpen`
    (`ui_channel.rs::open_in_addon`), przepływy (`tool_exec.rs`) i bramka `ws_binary.rs`. Addon
    bez `on_panel_open` usuwa tylko bezczynnych wykonawców swojej organizacji
    (`retire_idle_workers`), a następne otwarcie buduje świeżego, który maluje z `on_start`.
  - „Usługa działa” jest śledzone osobno od „są wykonawcy”: rejestr `service_tasks`
    (`ServiceTask { addon_id, org_id, token }`), `service_running(addon)`. Wykonawcy zbudowani na
    żądanie nie blokują późniejszego startu ani włączenia: `apply_enabled` startuje usługę
    każdego addonu z `[service]`, `rebind` restartuje według `service_running`, a `start_addon`
    addonu z usługą zwraca istniejącą instancję usługi tylko wtedy, gdy jej pętla działa.
  - Organizacja usługi: pętla usługi działa w organizacji startu, który ją uruchomił. Każdy
    produkcyjny start (instalacja, restart po aktualizacji, `rebind`, start przy uruchomieniu
    węzła, `apply_enabled`) przekazuje `None`, czyli usługa działa w organizacji domyślnej. Powód:
    usługa to jedna pętla na węzeł (identyfikatory addonów są globalne), a jej dane bez
    organizacji źródła należą, jak w magazynie, do organizacji domyślnej. Wywołania innych
    organizacji idą do ich własnych wykonawców, więc organizacja usługi nie decyduje już o tym,
    kto może wywołać addon. `service_org_id` czyta ją z rejestru (reklama robota).
  - Procesy BPMN nadal nie startują addonu: `process_addon_access` używa `serves_org(addon,
    org)` (usługa tej organizacji, start lub wykonawca tej organizacji w bieżącej generacji) i
    `has_running_instance || service_running`. Test jednostkowy reguły nazywa się teraz
    `organization_rule_needs_an_addon_serving_the_same_organization`.
  - `addon_document_upload.rs` sprawdza wiersz instancji (włączony) zamiast organizacji
    instancji; magazyny są kluczowane organizacją sesji. `AddonExports::audit` dostaje
    `org_id`, a grantobiorcy TentaVision w `robots.rs` są filtrowani przez `serves_org`.
  - Testy:
    - `addon::tests::each_org_is_served_by_workers_of_its_own` (zastępuje
      `a_worker_of_another_organization_is_never_handed_out` i
      `a_start_for_another_org_does_not_join_a_pool_lent_out`): wykonawcy organizacji A nie
      dostaje wywołanie B, a przepływ organizacji `org-c` na pustym menedżerze
      (`call_tool_in_run`) działa na wykonawcy `org-c`. Mutacje: wydawanie wykonawcy dowolnej
      organizacji (`R5org`) i `None` zamiast organizacji na pustej generacji (`R5none`).
    - `scheduler::tests::a_job_of_another_org_runs_in_its_own_org`: addon działa dla `org-a`,
      zadanie `org-b` przez `run_now` kończy się `success`; w puli zostaje nietknięty wykonawca
      `org-a` i nowy wykonawca `org-b`.
    - `scheduler::tests::a_job_runs_after_an_on_demand_worker_went_idle`: limit 1, wykonawca na
      żądanie organizacji domyślnej jest bezczynny; zadanie `org-b` kończy się `success`, a w
      puli zostaje tylko wykonawca `org-b`. Mutacja bez usuwania obcego bezczynnego wykonawcy
      (`R5evict`).
    - `dispatch::ui_channel::tests::a_panel_open_at_the_cap_waits_for_the_busy_worker`: limit 1,
      jedyny wykonawca wypożyczony i oddany po 300 ms z innego wątku; drugi `PanelOpen` tej
      samej organizacji czeka i otwiera się bez `InternalError`. Mutacja: odmowa przy limicie
      dla wywołań UI (`R5capref`).
    - `addon::collab_exports::tests::access_is_answered_only_by_an_executor_of_the_resources_org`
      przepisany na model per organizacja: dostęp `org-a` przy działającym `org-b` buduje
      wykonawcę `org-a`, a po `retire_idle_workers` kolejny `file_access` znowu działa.
- **B3 odczyt generacji pod blokadą puli.** `take_idle_instance` czyta generację pod blokadą
  `instances` (jak `pool_return`), a filtr przestarzałych nigdy nie usuwa instancji usługi
  (`i.generation != generation && !svc.contains(id)`). Test
  `addon::tests::a_stop_between_the_generation_read_and_the_pool_lock_keeps_the_service`: haczyk
  testowy (`test_hooks::set_before_idle_lock`) wykonuje `stop_addon(worker)` między wejściem a
  blokadą, a następnie wypożycza i oddaje wykonawcę nowej generacji. Pobranie zwraca właśnie
  tego wykonawcę, w puli zostaje sama usługa, licznik wynosi 2. Mutacja odczytu przed haczykiem
  (`R5genread`) daje czerwony wynik (wykonawca nowej generacji usunięty jako przestarzały).
  Mutacja filtra bez wyjątku dla usługi (`R5svc`) zostaje zielona: przy odczycie pod blokadą
  żaden przeplot nie zostawia w mapie instancji usługi starszej generacji (`stop_addon`
  przenumerowuje zachowaną usługę, a zamiana kodu usuwa wszystkie instancje). Wyjątek w
  filtrze zostaje na wyraźne żądanie przeglądu jako druga warstwa. Pierwsza wersja testu (bez
  wykonawcy nowej generacji) była zielona przy samym `R5genread`, dlatego ją wzmocniono.
- **B4 osierocona pętla usługi.** Token anulowania trzyma rejestr `service_tasks` niezależny od
  mapy instancji. `stop_addon`, `stop_addon_instances` i `advance_generation`
  (`cancel_service_tasks`) anulują go, także gdy instancja jest właśnie poza mapą w `on_tick`.
  Pętla po błędzie ticku najpierw sprawdza anulowanie i kończy się bez `addon.tick_error`. Test
  `addon::tests::a_swap_during_a_tick_ends_the_service_loop` (moduł z `on_tick` trwającym
  300 ms, `tick_interval_ms = 20`): zamiana kodu w trakcie ticku, `service_running` jest
  fałszywe, po 600 ms zero `addon.tick_error` i pusta pula. Mutacja bez anulowania w
  `advance_generation` (`R5cancel`).
- **B5 organizacja robota.** `RobotExecutionPlan.org_id` (z `req.org_id`) trafia do
  `run_go2_call` i dalej do `call_tool` / `call_tool_system` / `invoke_block(Some(org))`.
  `execute_system_action` i `read_robot_status` dostają organizację, a reklama robota
  (`robot_dispatch.rs`) rozwiązuje ją raz (`robot_org_id`: organizacja usługi, inaczej
  domyślna) i używa tej samej do odczytu stanu i do ogłoszenia; reakcje na gesty też.
  `own_org` i `executor_org` nie mają już wywołujących i zostały usunięte. Test
  `mesh::robot_control::tests::a_robot_call_runs_in_the_org_that_authorized_it`: addon
  uruchomiony dla `org-a`, plan `org-b` odpowiada `ok`, w puli są wykonawcy `org-a` i `org-b`.
  Mutacja: organizacja domyślna w `run_go2_call` (`R5robot`).
- **B6 brak pliku WASM po restarcie.** `verify_wire_rev` zamienia błąd modułu (brak, nieczytelny,
  niekompilujący się) i błąd rozruchu inny niż rewizja przewodu na `AddonPackageUnusable`.
  `admit_for_registration` traktuje go jak odmowę: zapisuje `runtime_failed` i zwraca `false`,
  więc `register_installed_runtimes` ustawia `Failed`. Skutek uboczny: przejściowy błąd bazy
  przy kompilacji modułu też odmawia rejestracji (do następnego startu albo rejestracji). Test
  `addon::tests::a_restart_without_the_module_stays_failed`: zapisany `runtime_failed`, plik
  usunięty, restart daje `Failed` i `runtime_failed`. Mutacja bez gałęzi odmowy (`R5b6`).

Uwagi nieblokujące:
- `uninstall_addon` nie miał wywołujących i został usunięty (odwołania w dokumentacji
  `storage_sql.rs` i `flow_runtime/scheduler.rs` wskazują `uninstall_instance`).
- `write_enabled` zachowuje `Failed` i `Removed`. Test
  `addon::tests::an_enable_keeps_a_removed_runtime_removed`; mutacja (`R5removed`).
- Nieaktualne odwołanie do `call_tool_preauthorized` w dokumentacji `call_tool_system` wskazuje
  teraz `call_tool_in_run`.

Incydent: narzędzie mutacji tej rundy cofało mutację, kopiując z powrotem cały plik sprzed
przebiegu. W tym czasie W4 równolegle edytował `addon/mod.rs`, więc przywrócenie (ostatnio o
20:45) usunęło jego zmiany. Narzędzie cofa teraz tylko własną zamianę tekstu. Fragmenty W4
odtworzone w `addon/mod.rs` punktowymi edycjami:
- `get_or_compile_module`: `bundled::validate_executor(bundle, &wasm_bytes)?` zamiast
  `matches_server` + `validate_server`; generacja kodu czytana przed odczytem bajtów;
- `CompiledAddon.code_generation`;
- `AddonCallProvenance.code_generation` (0 w konstruktorach) i `for_code(code_generation)`;
- generacja kodu przechodzi na wykonawcę: `boot_instance` (`for_code(module.code_generation)`),
  `take_idle_instance` (nowy wołający, generacja wykonawcy zostaje) i `enter_background`.

## Poprawki po szóstym przeglądzie

Bloker 6 (stan i zdarzenia per organizacja) prowadzi Astra; jej sekcja jest niżej. Po stronie
W2 wpięto jej interfejsy w `addon/mod.rs`, a opis integracji jest w podsekcji
"Integracja w `addon/mod.rs` (W2)". `addon/mod.rs` edytowano punktowo. Dwie wcześniejsze
zamiany tej rundy (w `activate_for_org` i przy `reserve_or_evict`) zrobiono krótkim skryptem
czytaj-zamień-zapisz na bieżącej treści pliku. Było to sprzeczne z regułą koordynatora,
choć nie nadpisało cudzych zmian. Dalsze zmiany robiono wyłącznie narzędziem Edit.

- **B1 eksporty magazynu tracą tożsamość systemową.**
  - `call_store_export` nie przełącza już wykonawcy na tożsamość tła. Wykonawca zbudowany na
    żądanie ma tło `unknown()`, a wtedy `sql_query` w `on_collab_access`, materializacji i
    `on_file_access` dostawał odmowę.
  - Eksport działa przez cały czas jako wywołanie systemowe, z tożsamością nadaną przez
    `acquire_instance`. Tło przywraca `release_instance` przy zwrocie.
  - Test: `addon::collab_exports::tests::an_export_on_a_worker_built_on_demand_reads_its_sql_store`
    (prawdziwy odczyt SQL w `on_collab_access`, bez startu addonu). Mutacja `S1` czerwona.
- **B2 start serwisu przy limicie.**
  - Licznik puli to `WorkerCount { generation, count, cap }`.
  - Start serwisu najpierw zajmuje miejsce bezczynnego wykonawcy dowolnej organizacji
    (`reserve_or_evict(.., None, ..)`). Gdy każde miejsce jest wypożyczone, liczy instancję
    serwisu ponad limit (`count_worker(.., over_cap = true)`).
  - Policzony wykonawca, który wraca do `release_instance` przy `count > cap`, jest
    odrzucany, a nie zwracany do puli (`over_cap`). Limit wraca więc przy pierwszym zwrocie.
  - Start bez serwisu też najpierw zwalnia bezczynne miejsce innej organizacji.
  - Ten sam start wykonuje się po `finish_swap` przy aktualizacji, więc obejmuje też ten
    przypadek.
  - Ograniczenie: zwrot z dyspozycji zdarzeń idzie przez `pool_return` w regionie Astry, bez
    tej kontroli. Nadmiar schodzi wtedy przy następnym zwrocie przez `release_instance`.
  - Test: `addon::tests::a_service_starts_at_the_cap_after_an_on_demand_call` przy
    `max_concurrency = 1` sprawdza dwa przypadki: wykonawca wypożyczony i wykonawca bezczynny.
    Pętla serwisu naprawdę działa: każdy tick celowo zwraca błąd, a test czeka na
    `addon.tick_error`.
  - Mutacje: `S2a` (bez przekroczenia limitu), `S2b` (bez zwolnienia bezczynnego) i `S2c`
    (bez odrzucenia przy zwrocie). Wszystkie trzy czerwone.
- **B3 atomowa publikacja instancji serwisu.**
  - `ServiceTick::of(&manifest)` czyta parametry z manifestu już wczytanego przez start;
    ponowny odczyt manifestu usunięto.
  - W jednej sekcji blokady `instances` następują po sobie: kontrola generacji, wpis
    `ServiceTask`, rezerwacja w `service_instance_ids` i wstawienie instancji do mapy.
    Dopiero po zwolnieniu blokady `spawn_service_tick_loop` uruchamia samo zadanie pętli.
  - `stop_addon` zdejmuje rezerwację pod tą samą blokadą, pod którą wyjmuje instancję z mapy.
    Po przekroczeniu 5 s oczekiwania zdejmuje ją przed błędem. Kolejność blokad:
    `instances` przed `service_tasks` i przed `service_instance_ids`. Żadna ścieżka nie bierze
    `instances` pod `service_tasks`.
  - Przeplotu nie testowano osobno: okna już nie ma, bo nie istnieje stan, w którym instancja
    jest w mapie bez rezerwacji.
- **B4 zmiana generacji w trakcie oczekiwania.**
  - `acquire_instance` po oczekiwaniu i przed kodem gościa ponownie sprawdza generację i
    przypięcie. Robi to drugi raz przy wydawaniu świeżo zbudowanego wykonawcy.
  - Wywołanie przypięte (UI) dostaje `AddonUnloaded` i nie jest ponawiane na innej generacji.
    Wywołanie nieprzypięte powtarza pętlę.
  - Martwy wariant `start_addon_pinned` (tylko wywołania z `None`) włączono do `start_addon`.
- **B5 przygotowanie SQL organizacji.**
  - `lifecycle::prepare_org_sql_storage(manifest, dir, db, org)` zapisuje deklaracje
    `[[local_table]]`, `[[collab_store]]` i `[[file_store]]` organizacji, uruchamia migracje i
    sprawdza schematy magazynów. Instalacja i `activate_for_org` korzystają z tej samej
    funkcji, więc schemat jest gotowy przed jakimkolwiek kodem gościa.
  - Rejestr `addon_migrations_applied` ma `org_id` w kluczu głównym. Robi to migracja core
    222 `addon_migrations_applied_per_org`, która dawne wiersze przypisuje do `org-default`.
  - Test: `addon::tests::each_org_gets_its_sql_schema_before_guest_code_runs`. W org-a i org-b
    narzędzie robi prawdziwy zapis i odczyt, a w org-c blok flow. Na końcu test liczy wiersze w
    magazynie każdej organizacji.
  - Mutacje: `S5a` (bez przygotowania w aktywacji) i `S5b` (rejestr bez `org_id`), obie
    czerwone.
- **B7 nieudana aktualizacja przy brakującym module.**
  - `register_admitted` przed rejestracją przepuszcza runtime przez
    `admit_for_registration`, czyli tę samą kontrolę, którą robi rejestracja po restarcie.
    Dotyczy to wycofania i nowej wersji.
  - `finish_swap(.., true)` następuje tylko po tej kontroli.
  - Test: `addon::tests::a_failed_update_of_an_addon_without_its_module_stays_failed`. Moduł
    jest usunięty, restart daje `Failed`, a aktualizacja nieudana przed COMMIT zostawia
    `Failed` i `runtime_failed`. Mutacja `S7` czerwona.
- **B8 aktywacja raz na (organizacja, generacja).**
  - `activate_for_org` bierze blokadę aktywacji addonu (`activation_locks`) i tworzy wpis
    generacji przy pierwszym wywołaniu na żądanie (`entry().or_default()`).
  - Przy niezgodnym numerze generacji zwraca `GenerationMoved`. Po zakończeniu pracy
    sprawdza numer jeszcze raz pod blokadą `pool_generations`. Dopiero wtedy rejestruje
    magazyn collab, uruchamia backfill i zapisuje organizację jako aktywowaną, więc
    nieaktualna generacja nie publikuje skutków.
  - Start zamienia `GenerationMoved` na "updated while it started". Blok flow robi to samo.
  - Na prośbę Astry blok flow (`invoke_block`) wywołuje `activate_for_org` z generacją, z
    której kompiluje moduł, zanim uruchomi gościa. Mutacja `S8` czerwona (blok org-c bez
    schematu).

Uwagi nieblokujące:
- Sprzątanie porzuconych instancji przechodzi przez jedno miejsce, `abandon_instance`
  (`cleanup_instance_subscriptions`). Obejmuje ono każdą ścieżkę: wykonawcę nadmiarowego
  przy zwrocie, nieudany `on_start`, nieudany `boot_instance` (w tym WASI `_start`), sondę
  `verify_wire_rev` (zawsze, bo sonda nigdy nie obsługuje wywołań), nieudany zapis instancji
  i zmianę generacji podczas startu. Dalej: wyparcie, wycofanie, nieaktualne w
  `take_idle_instance` i `pool_return`, `discard_instance`, `advance_generation`, zatrzymaną
  instancję i opróżnione wykonawcy w `stop_addon`, nieaktualną instancję serwisu w
  `call_tick_static` oraz blok flow (strażnik `SubscriptionsOf`).
- Oczekiwanie 2 s w `acquire_instance` ponawia rezerwację z wyparciem w każdym obrocie.
- Diagnostyka rozróżnia awarię bazy od zepsutego pakietu. `verify_wire_rev` klasyfikuje
  jednakowo błędy kompilacji oraz odczytu manifestu i uprawnień. Błąd odczytu SQLite (inny
  niż brak wiersza) daje `AddonStoreUnavailable`: rejestracja jest odmówiona w tej próbie,
  bez `runtime_failed`. Wszystko inne daje `AddonPackageUnusable` i trwały `runtime_failed`.
  Poprzednia gałąź "boot check failed → rejestruj" zniknęła.
- Zdarzenia `addon.started`, `addon.tick_error` i `addon.stopped` mają `org_id` organizacji
  instancji. `activate_for_org` ładuje stan przez nowe `state_flusher::load_addon(.., org_id)`.

Przegląd przeciwników (ścieżki puli, generacji i organizacji):
- Punkty oczekiwania (`acquire_instance` w pętli 2 s, `stop_addon` czekające na tick): po
  każdym oczekiwaniu następuje odczyt generacji pod blokadą i ponowna kontrola przypięcia. Kod
  gościa nie startuje dla generacji odczytanej przed oczekiwaniem.
- Wyparcie wypożyczonych: `evict_idle_worker` widzi tylko instancje w mapie, więc wypożyczony
  wykonawca nie może zostać wyparty. Dlatego start serwisu przekracza wtedy limit, a nadmiar
  schodzi przy zwrocie.
- Wyścig zimnych startów: dwie pierwsze organizacje lub dwa wywołania jednej organizacji
  szeregują się na `activation_locks`. Druga aktywacja widzi wpis w `activated` i kończy bez
  pracy. Rezerwacje miejsc idą przez jeden muteks licznika.
- Nieaktualna generacja: aktywacja, start, wydanie zbudowanego wykonawcy, zwrot do puli
  (`pool_return`) i tick sprawdzają numer pod blokadą, którą trzyma też zmiana generacji.
  Przegrana strona porzuca instancję przez `abandon_instance` i nie publikuje subskrypcji,
  magazynu collab ani backfillu.
- Instancja serwisu: w mapie zawsze razem z rezerwacją, więc `take_idle_instance`,
  `evict_idle_worker` i `retire_idle_workers` jej nie biorą. Rezerwacja znika pod tą samą
  blokadą co instancja.
- Organizacje: wykonawca obsługuje tylko organizację, dla której go zbudowano. Blok flow
  aktywuje organizację wywołania i działa na jej magazynie.

Mutacje sprawdzono narzędziem, które cofa wyłącznie własną zamianę tekstu, w czterech
przebiegach pod blokadą kolejki: `S1 S2a S7`, `S2b S5b`, `S2c S5a` i `S8`. Przed nimi przebieg
bez mutacji dał 4 z 4. Wszystkie osiem mutacji było czerwonych na oczekiwanej asercji, a po
przebiegu drzewo nie zawierało śladów mutacji.

Do koordynatora: migracja core 222 (`addon_migrations_applied_per_org`) zajmuje numer przed
migracją 223 Astry.

## Poprawki po siódmym przeglądzie

Punkty 2 i 3 robiła Astra (sekcja "Runda 7: blokery 2 i 3"). Tu są punkty 1, 4, 5, 6, 7, 8
i drobne uwagi. Ta runda nie dodaje migracji.

1. Błąd migracji SQL nie odinstalowuje aktualizowanej instancji.
   - `apply_addon_sql_migrations` tylko zwraca błąd.
   - Instancję wycofuje wyłącznie `install_core`, czyli ścieżka tworzenia nowej instancji, po
     COMMIT wiersza `addons`.
   - Aktualizacja i uzgodnienie przekazują błąd dalej; wiersz zostaje na starej wersji.
   - Test: `a_failed_sql_migration_of_an_update_keeps_the_install`. Mutacja `T1` (przywrócone
     `uninstall`) czerwona.
2. Wykonawca zbudowany na żądanie, bez startu swojej organizacji, ma tożsamość tła
   `BackgroundPrincipal::org_system()`, czyli system addonu w tej organizacji.
   - Wcześniej miał tożsamość nieznaną, więc zapis SQL z `on_event` był odrzucany.
   - Organizacja wykonawcy ogranicza, do czego sięga. Wiadomości UI tła bez użytkownika nie
     trafiają do nikogo.
   - Fikstur SQL subskrybuje `probe.ping` w `on_start` i wykonuje prawdziwy `INSERT` w
     `on_event`.
   - Test: `an_event_of_a_worker_built_on_demand_writes_its_sql_store`. Mutacja `T4` czerwona
     (brak drugiego wiersza).
3. Przebudowa po zmianie parametru połączenia (`rebind_instance_connection`) rejestruje
   runtime przez `register_admitted`. Odmowa zostawia `Failed` i zwraca błąd.
   - Test: `a_rebind_of_an_addon_without_its_module_stays_failed`. Mutacja `T5` czerwona.
4. Bramka aktywacji (`activation_gate`, ta sama blokada co w `activate_for_org`) obejmuje
   teraz:
   - `stop_addon`. Addon ustala bez trzymania blokad, potem bierze bramkę przed `instances`.
     Bramki nie trzyma podczas czekania na powrót ticku, bo ten tick może sam aktywować;
     bierze ją w każdym obrocie pętli razem z `instances`.
   - `unregister_addon_runtime`, od zmiany generacji do wyłączenia aliasów.
   - `update_instance`: `lifecycle::update_instance` (deklaracje SQL nowego manifestu) razem
     ze zmianą generacji.

   Aktywacja kończy się przed nimi albo zaczyna po nich i widzi przesuniętą generację. Nie
   nadpisze więc deklaracji nowego manifestu ani nie włączy aliasów po zatrzymaniu.
   - Kolejność blokad: op lock, potem bramka, potem `instances`. Nic nie zagnieżdża bramki.
   - Po uwadze Astry wyszukanie właściciela w `stop_addon` jest rozbite na dwie instrukcje.
     Tymczasowy strażnik `service_tasks` żyje do końca instrukcji, więc jeden łańcuch blokował
     `instances` pod `service_tasks`.
   - Materializacja w `materialize_reconciled` bierze bramkę aktywacji
     (`materialize_derived_state`), tak samo jak materializacja wyłączonej instancji i ponowna
     rejestracja po awarii bazy. Wcześniej jej nie brała; poprawione w przeglądzie
     niezależnym (punkt 2), opis w sekcji "Przegląd niezależny (1-8)".
   - Brak testu: deterministyczny test wymagałby wstrzymania aktywacji w środku. Test oparty
     na czasie dawałby fałszywie zielony wynik.
5. Zwrot liczonego wykonawcy (nie serwisu) przechodzi przez jedno miejsce, `return_worker`.
   - Pod `instances` sprawdza generację, a pod `instance_total` decyduje o nadmiarze i od
     razu zmniejsza licznik: decyzja i dekrement są atomowe.
   - Korzystają z niego `release_instance`, `replace_last_worker` i zwrot w `handle_event`.
     Ten ostatni wcześniej pomijał kontrolę nadmiaru.
   - Nadmiar liczy się na addon, więc kilka serwisów ponad limitem (jedna pętla na
     organizację) schodzi po kolei przy kolejnych zwrotach.
   - `over_cap` usunięto. `pool_return` zostaje tylko dla pętli serwisowej.
   - Test: druga część `an_event_of_a_worker_built_on_demand_writes_its_sql_store` (limit 1,
     licznik 2, zdarzenie: wykonawca porzucony, pula pusta, licznik 1). Mutacja `T7` czerwona.
6. Błąd puli bazy zachowuje typ.
   - `repository::acquire` i `acquire_read` niosą `DbError` w łańcuchu (`context`).
   - `load_addon_manifest` i `addon_package_ref` nie robią `unwrap()`.
   - `is_store_unavailable` rozpoznaje `DbError`.
   - `admit_for_registration` zwraca przyczynę odmowy (`Result<()>`), `register_admitted` i
     `register_reconciled` ją przenoszą.
   - `finish_swap` dostaje wynik z przyczyną. Stan końcowy §2.8 to zawsze `Failed`, ale
     `runtime_failed` zapisuje tylko przy winie pakietu. Odmowa `AddonStoreUnavailable` albo
     `DbError` w łańcuchu nie obciąża pakietu.
   - Migracja odrzucona przez SQLite pozostaje winą pakietu, dlatego `finish_swap` nie używa
     szerokiego `is_store_unavailable`.
   - Test: `a_swap_refused_by_an_unreadable_database_blames_no_package`. Mutacja `T8`
     czerwona.

Drobne:
- `stop_addon` zapisuje status `stopped` bez `?`. Najpierw sprząta subskrypcje (porzucenie
  instancji), publikuje zdarzenie i poprawia licznik oraz generację, a błąd zapisu zwraca na
  obu wyjściach.
- `invoke_block` ustawia w pochodzeniu wywołania `for_code(module.code_generation)`.
- Usunięcie instancji przez synchronizację czyści stan addonu (`purge_addon_state`, wszystkie
  organizacje). Zamyka pule SQL wszystkich organizacji (`storage_sql::close_addon_dbs`) i
  usuwa katalogi danych addonu we wszystkich organizacjach
  (`fs_sandbox::addon_data_dirs_in_all_orgs`). Lokalne `lifecycle::uninstall_instance` robi to
  samo. `remove_data_after_remote_teardown` przyjmuje listę katalogów, a odmowa teardown
  zostawia je wszystkie.

Mutacje sprawdzono narzędziem, które cofa wyłącznie własną zamianę. Cały skrypt biegł pod
blokadą kolejki, więc mutacje istniały w drzewie tylko w czasie jej trzymania. Przebiegi:
- przebieg bez mutacji: 4 z 4;
- partie `T1 T5`, `T4` oraz `T7 T8`: wszystkie pięć mutacji czerwone na oczekiwanej asercji.

Po przebiegu drzewo nie zawierało śladów mutacji.

## Poprawki po ósmym przeglądzie

Astra potwierdziła punkty 1, 3, 4 i 5 siódmej rundy oraz rozbicie wyszukania właściciela w
`stop_addon`. Każdy główny bloker ma jeden deterministyczny test regresji bez zależności od
czasu. Ta runda nie dodaje migracji.

Główne:
1. Serwis wracający po przekroczeniu czasu zatrzymania.
   - Po 5 s (`SERVICE_STOP_ATTEMPTS`) `stop_addon` wycofuje tę konkretną instancję. Wpis do
     `PoolGeneration::retired` robi pod blokadą `instances`, którą bierze też zwrot ticka.
   - `retire_service` usuwa pętlę i rezerwację serwisu, startera organizacji i miejsce w
     liczniku. Serwis z zarejestrowaną pętlą należy do bieżącej generacji, bo każde
     zakończenie generacji najpierw anuluje pętle.
   - `pool_return` sprawdza wycofanie przed generacją. Wyłączenie kończy generację tuż po
     takim zatrzymaniu, a `on_stop` nadal jest wtedy należny.
   - Wycofana instancja nie wraca do puli. `drop_returned_service` zamyka jej połączenia,
     wywołuje `on_stop` i sprząta subskrypcje.
   - Test: `a_stop_that_gave_up_on_a_tick_keeps_the_instance_out_of_the_pool`. Instancja jest
     poza mapą przez całe zatrzymanie, jak w ticku. Mutacja `U1` czerwona.
2. Wyłączenie, gdy jedyny wykonawca jest wypożyczony albo aktywowany.
   - `apply_enabled(false)` po zatrzymaniu instancji zawsze wywołuje `end_disabled_generation`.
     Funkcja bierze bramkę aktywacji, kończy generację pod `instances`, zeruje licznik i
     wyłącza aliasy po zakończeniu aktywacji w toku.
   - Wypożyczony wykonawca wraca do nowszej generacji i zostaje porzucony razem z
     subskrypcjami.
   - Test: `a_disable_with_the_only_worker_lent_out_ends_the_generation`. Mutacja `U2`
     czerwona.
3. Równoczesne wyłączenie i włączenie.
   - `apply_enabled` działa pod własną blokadą na instancję (`apply_gates`, brana przed op
     lock i bramką aktywacji). Pod nią ponownie czyta flagę i działa tylko, gdy ta wciąż
     mówi to, co wywołujący zapisał.
   - Spóźnione wyłączenie po późniejszym włączeniu nie zatrzymuje serwisu. Spóźnione
     włączenie po późniejszym wyłączeniu niczego nie startuje.
   - Test: `a_disable_that_lost_to_a_later_enable_keeps_the_service`. Mutacja `U3` czerwona.

Brzegowe:
4. Rezerwacja miejsca serwisu jest jedną decyzją pod blokadą `instances`
   (`reserve_service`), tą samą, którą trzyma kontrola nadmiaru w `return_worker`.
   - Kolejność: wolne miejsce, potem miejsce bezczynnego wykonawcy (dowolnej organizacji),
     potem miejsce ponad limitem.
   - Wykonawca wracający w tym czasie jest albo bezczynny i oddaje miejsce, albo widzi licznik
     ponad limitem i zostaje porzucony.
   - `reserve_or_evict` i `evict_idle_worker` przyjmują teraz zawsze organizację do
     zachowania (gałąź `None` zniknęła).
   - Brak testu: po poprawce między decyzjami nie ma okna, w które dałoby się wstawić punkt
     synchronizacji.
5. Typ błędu bazy przy materializacji.
   - Odczyt i zapis rekordu migracji w bazie core zamienia błąd puli na `AbiError::Timeout`.
     `prepare_org_sql_storage` zamienia go na `AddonStoreUnavailable`.
   - `apply_addon_sql_migrations` dokłada kontekst zamiast spłaszczać błąd do tekstu.
   - `materialize_reconciled` zwraca `Result` z przyczyną, a nie `bool`.
   - `finish_swap` używa `is_store_outage`: `AddonStoreUnavailable` albo `DbError` w łańcuchu.
   - `upgrade_core` nie robi `db.read().unwrap()`, więc przekroczenie czasu puli nie wywraca
     wątku przed `finish_swap`.
   - Test na prawdziwej ścieżce: `a_migration_that_cannot_read_the_core_database_blames_no_package`.
     Baza z pulą odczytu, która nigdy nie wydaje połączenia (`Db::with_unavailable_reads`,
     tylko w testach). `prepare_org_sql_storage` musi dać błąd rozpoznany jako awaria.
     Mutacja `U5` czerwona.
6. Stan trwały odtwarzany po odinstalowaniu.
   - `AddonStateStore::drop_addon` oznacza addon jako usunięty, zanim zamknie shardy.
   - `set` sprawdza to w każdym obrocie pętli i odmawia (`StateStoreError::AddonRemoved`, ABI
     `NotFound`), więc wykonawca, który przeżył odinstalowanie, niczego nie odtworzy.
   - Oznaczenie zdejmuje `reopen_addon` w `activate_for_org`, przy aktywacji zainstalowanego
     addonu (także ponownej instalacji pod tym samym id).
   - Dwa dotychczasowe testy magazynu zakładały zapis po `drop_addon` i dostały `reopen_addon`
     przed zapisem.
   - Test: `a_write_after_drop_is_refused_until_reopened`. Mutacja `U6` czerwona.

Nieblokujące, wzięte:
- `background::run_own_tool` deduplikuje po (addon, organizacja, narzędzie).
- Odinstalowanie czyści muteksy magazynu dokumentów wszystkich organizacji
  (`forget_instance_locks`).
- Właściciel zadań w `jobs.rs` i `ui_session.rs` zostaje dla W5.

Mutacje sprawdzono tym samym narzędziem, pod blokadą kolejki, w dwóch partiach: `U1 U3 U5` i
`U2 U6`. Przed nimi przebieg bez mutacji dał 5 z 5. Wszystkie pięć mutacji było czerwonych na
oczekiwanej asercji, a po przebiegu drzewo nie zawierało śladów mutacji.

## Poprawki po dziewiątym przeglądzie

Każdy punkt ma jeden deterministyczny test regresji. Testy punktów 1 i 2 przechodzą przez
prawdziwy handler `addon_toggle`. Ta runda nie dodaje migracji.

Główne:
1. Przełączenie bez zmiany wartości nie uzgadniało środowiska.
   - Handler po udanym zapisie flagi zawsze wywołuje `apply_enabled`. Ponowny odczyt pod
     `apply_gates` sprawia, że powtórzona wartość tylko uzgadnia stan. `start_locked` zwraca
     działający serwis, zamiast budować drugi.
   - Hak `notify_enabled` aplikacji natywnych nadal działa tylko przy faktycznej zmianie.
   - Test: `a_disable_written_after_a_racing_enable_stops_the_service`. Hak testowy
     `toggle_hooks::set_after_prev_read` uruchamia całe włączenie między odczytem starej flagi
     a zapisem wyłączenia. Mutacja `V1` czerwona.
2. Nieudany ponowny odczyt zostawiał działający serwis.
   - Gdy odczyt nie powiedzie się przy wyłączeniu, `apply_enabled` loguje to i zatrzymuje
     serwis. Bezpieczny kierunek to wartość właśnie zapisana. Włączenie zwraca błąd, bo
     `start_locked` i tak sam czyta flagę.
   - `Db::with_one_reader` (tylko w testach) to baza z jednym połączeniem odczytu. Test
     zabiera to połączenie po odczycie starej flagi, więc ponowny odczyt kończy się
     przekroczeniem czasu.
   - Test: `a_disable_stops_the_service_when_the_flag_cannot_be_read_back`. Mutacja `V2`
     czerwona.
3. Wycofany tick działał obok nowej generacji.
   - Wybrano rozwiązanie ogólne, a nie przerwanie epoką. Przerwanie nie zatrzymuje
     blokującego wywołania hosta (LLM). Po jego powrocie gość może od razu wywołać SQL, bez
     punktu kontroli epoki.
   - `PoolGeneration::retired` zawiera mapę id → `RetiredService` z organizacją, czasem i
     flagą zgłoszenia. `call_tick_static` pomija tick organizacji, której wycofana instancja
     jest jeszcze poza pulą. Sprawdza to pod blokadą `instances`, którą bierze też zwrot
     wycofanej instancji. Nowa instancja startuje, ale nie tyka, dopóki stara nie wróci.
   - Czekanie się nie kończy. Po `RETIRED_TICK_REPORT_AFTER` (60 s) jest zgłaszane w logu
     raz na wycofaną instancję. Granica czasu nie łamie wyłączności.
   - Rekomendacja dla Notes: zadeklarować `tick_timeout_ms`. Dopiero to daje faktyczne
     przerwanie długiego ticka, a pominięcie chroni tylko przed równoległą pracą.
   - Test: `no_tick_of_an_organization_runs_beside_its_retired_service`. Mutacja `V3`
     czerwona.

Brzegowe:
4. Wyścig `set` z `drop_addon`. `set` sprawdza `removed` ponownie, już pod blokadą zapisu
   sharda. `drop_addon` oznacza addon przed wzięciem jakiejkolwiek blokady sharda. Shard
   utworzony po jego przejściu jest więc blokowany już przy ustawionym znaczniku. Pierwsze
   sprawdzenie zostaje tylko po to, żeby odmowa nie tworzyła sharda. Test:
   `a_write_that_raced_the_drop_does_not_land`, z hakiem `set_hooks::set_before_shard`.
   Mutacja `V5` czerwona.
5. `activate_for_org` odmawia pod bramką aktywacji, przed `reopen_addon`, gdy środowisko jest
   `RuntimeState::Removed`. Odinstalowanie ustawia ten stan, zanim jego demontaż weźmie
   bramkę. Brak wiersza zatrzymuje aktywację wcześniej, na `addon_package_ref`. Test:
   `an_activation_after_an_uninstall_keeps_its_state_closed`. Mutacja `V6` czerwona.
6. `return_worker` najpierw sprawdza `retired` (pod `instances`). Wycofana instancja dostaje
   `on_stop` (wspólne `stop_retired`), jest porzucana, a jej wpis znika. Rozliczenie zrobiło
   już zatrzymanie. Pokrywa to ten sam test co punkt 3, mutacja `V4` czerwona.
7. Przekroczenie czasu puli addonu zachowuje swój typ.
   - Wspólne `addon_store_error` w `lifecycle.rs` zamienia `AbiError::Timeout` na
     `AddonStoreUnavailable`. Dotyczy to deklaracji `[[local_table]]`, `[[collab_store]]` i
     `[[file_store]]`, migracji oraz weryfikacji schematów.
   - Migracja pobiera połączenie przed zastosowaniem. Brak połączenia zwraca `Timeout` i nie
     zapisuje migracji jako `failed`.
   - Test: `an_addon_store_that_hands_out_no_connection_blames_no_package` (wszystkie
     `POOL_MAX_SIZE` połączeń zajęte). Mutacje `V7` i `V8` czerwone.

Nieblokujące, wzięte:
- Wycofanie po przekroczeniu czasu zapisuje status `stopped` i publikuje `addon.stopped`.
- Wpis pętli w `service_tasks` zabiera to zatrzymanie, które poddało się pod blokadą
  `instances`. Tylko ono wycofuje instancję i zwalnia rezerwację, więc dwa równoczesne
  zatrzymania nie zwalniają jej dwa razy.
- Usunięcie przez synchronizację wywołuje `forget_instance_locks`.

Znane ograniczenie: jeśli wątek ticka wycofanej instancji spanikuje i instancja zniknie bez
zwrotu, wpis `retired` zostaje. Ticki tej organizacji czekają wtedy do restartu, ze
zgłoszeniem w logu po 60 s.

Mutacje sprawdzono pod blokadą kolejki, w dwóch partiach: `V1 V3 V5 V7` i `V2 V4 V6 V8`.
Przebieg bez mutacji dał 6 z 6. Wszystkie osiem mutacji było czerwonych na oczekiwanej
asercji. Po przebiegu drzewo nie zawierało śladów mutacji.

## Poprawki po dziesiątym przeglądzie

Astra nie znalazła blokera na głównej ścieżce: zwykłe wyłączenie i włączenie Notes działa.
Zostały cztery blokery brzegowe. Ta runda nie dodaje migracji.

1, 2 i 4. Zapis flagi i jego zastosowanie nie były szeregowane razem.
   - Przyczyna wspólna: dwa przełączenia mogły przeczytać tę samą starą flagę i działać na
     niej. Spóźnione wyłączenie (przy nieudanym odczycie) zatrzymywało serwis uruchomiony
     przez późniejsze włączenie, a hak natywny `notify_enabled` decydował o zmianie na
     podstawie nieaktualnego `prev`.
   - `AddonManager::toggle_gate` zwraca blokadę przełączenia addonu (`apply_gates`).
     `addon_toggle` trzyma ją od odczytu starej flagi przez zapis, `apply_enabled` i hak
     natywny, jako jedną całość. `apply_enabled` sam jej już nie bierze; ponowny odczyt
     flagi zostaje tylko jako zabezpieczenie dla flagi zapisanej poza przełączeniem.
   - Test: `a_toggle_runs_alone_from_its_read_to_its_hook`. Hak po odczycie starej flagi
     sprawdza `try_lock`, że blokada jest trzymana, i uruchamia włączenie w innym wątku.
     Włączenie kończy się po wyłączeniu: flaga 1 i działający serwis. Zastępuje test z
     rundy 9, który wywoływał włączenie wewnątrz wyłączenia (teraz byłoby to zakleszczenie).
     Mutacja `W1` czerwona.
   - Punkt 2 (martwa pętla organizacji B): `end_disabled_generation` anuluje pod
     `instances` wszystkie pętle serwisowe addonu i usuwa ich `service_instance_ids`, jak
     `advance_generation`. Wyłączenie było jedynym końcem generacji, który zostawiał pętle
     zarejestrowane. Pętla zarejestrowana później nie przejdzie, bo rejestracja sprawdza
     generację pod `instances`. Dlatego `start_locked` nie potrzebuje sprawdzania generacji
     wpisu w `service_tasks` (koordynator się zgodził): okno jest zamknięte u źródła, a
     region startu należy do Astry.
   - Test: `a_disable_ends_a_service_loop_its_stop_did_not_see`. Pętla organizacji B
     działa, zatrzymanie jej nie widzi, `end_disabled_generation` musi ją zakończyć.
     Mutacja `W2` czerwona.
3. Przekroczenie czasu przy budowie puli SQLite obwiniało pakiet.
   - W r2d2 0.8.10 `build` zawodzi tylko w `wait_for_initialization`, gdy żadne połączenie
     nie powstało w czasie. `open_addon_db` mapuje ten błąd na `AbiError::Timeout`, który
     `addon_store_error` zamienia na `AddonStoreUnavailable`.
   - Test na inicjalizacji nowej puli, nie istniejącej:
     `an_addon_store_whose_pool_cannot_start_blames_no_package`. Hak testowy
     (`storage_sql::open_hooks`) po przygotowaniu pliku zamienia ścieżkę bazy w katalog,
     więc żadne połączenie się nie otwiera. Mutacja `W3` czerwona.

Panika wątku ticka wycofanej instancji: profile produkcyjne mają `panic=abort`, więc
pominięta.

Mutacje `W1 W2 W3` sprawdzono razem, pod blokadą kolejki. Przebieg bez mutacji dał 4 z 4.
Wszystkie trzy mutacje były czerwone na oczekiwanej asercji. Po przebiegu drzewo nie
zawierało śladów mutacji.

## Poprawki po jedenastym przeglądzie

Astra potwierdziła kolejność blokad, haki testowe, sekwencyjne przełączanie Notes i
mapowanie błędu r2d2. Został jeden bloker brzegowy. Ta runda nie dodaje migracji.

Brzegowy: spóźnione wyłączenie anulowało serwis uruchomiony po synchronizacji.
- Przebieg: lokalne wyłączenie zapisuje false i czeka na tick. Mesh zapisuje true,
  `reconcile_synced_addon` (tylko op lock) kończy starą generację i rejestruje nową,
  otwarcie panelu Notes startuje serwis nowej generacji. Wyłączenie kończy się i
  `end_disabled_generation` anuluje wszystkie pętle, także nową. Flaga zostaje włączona,
  ale ticki nie działają.
- `reconcile_synced_addon` bierze `toggle_gate` przed op lock, więc przełączenie w toku
  kończy się, zanim synchronizacja podmieni środowisko.
- `ServiceTask` zapisuje generację instancji pętli (`generation`, jedno pole w rejestracji
  w `start_locked`). `apply_enabled(false)` odczytuje generację przed zatrzymaniem.
  `end_disabled_generation(addon, disabled)` anuluje tylko pętle tej generacji i starszych
  (`cancel_service_tasks(addon, Some(disabled))`; `advance_generation` przekazuje `None`).
  Gdy działa pętla nowszej generacji, flaga wróciła na włączoną: generacja nie jest kończona,
  a aliasy zostają.
- Test: `a_late_disable_leaves_the_service_a_sync_started`. Odtwarza przebieg: serwis,
  zapis false, zapis true, podmiana środowiska, start nowej generacji, potem koniec
  wyłączenia. Serwis działa i generacja się nie zmienia. Na końcu hak
  `test_hooks::set_in_reconcile` sprawdza, że rekoncyliacja trzyma blokadę przełączenia.
  Mutacje `X1` (bez blokady w rekoncyliacji), `X2` (bez sprawdzenia nowszej pętli) i `X3`
  (anulowanie wszystkich pętli) czerwone.
- Test z rundy 10 `a_disable_ends_a_service_loop_its_stop_did_not_see` przekazuje
  generację odczytaną przed wyłączeniem.

Nieblokujące, wzięte: włączenie aplikacji natywnej przy działającym menedżerze.
- `verify_wire_rev` najpierw czyta manifest i przepuszcza aplikację natywną: nie ma modułu
  WASM ani rewizji protokołu. Wcześniej próbowała kompilować pusty `wasm_file` i handler
  odmawiał włączenia. Test TentaBus używał `AppState::for_test()` bez menedżera, więc tego
  nie łapał.
- Test przez prawdziwy handler z menedżerem: `a_native_app_enables_with_a_running_manager`.
  Mutacja `X4` czerwona.

## Testy

Polecenie (każdy przebieg poprzedzony sprawdzeniem `ps aux | grep "[r]ustc --crate-name"`):

```
./scripts/build.sh check -p tentaflow-core --tests -j 4
./scripts/build.sh test -p tentaflow-core --lib -j 4 -- collab:: addon::ui_session dispatch::ui_channel dispatch::ui_lanes addon::host_functions::ui addon::tests::an_update addon::tests::a_restart addon::tests::a_worker addon::tests::a_call_without addon::tests::a_blocking addon::collab_exports addon::background::jobs addon::ui_stream
```

- `check --tests`: bez błędów, bez ostrzeżeń w plikach W2.
- Przebiegi przed przeglądem: 171/3 failed, potem 174 passed.
- Po poprawkach B1-B11, pierwszy przebieg: 186 passed, 1 failed (nowy test partii z luką
  kolekcji: delta bez resetu po `PanelOpen` jest pomijana, nie jest luką; test poprawiony tak, by
  luka powstała po resecie w tej samej partii).
- Przebieg końcowy pierwszej rundy: 187 passed, 0 failed, 1 ignored (2325 odfiltrowanych), 207 s.
- Druga runda: pierwszy przebieg z nowymi testami 196 passed; dwa przebiegi mutacyjne (7 i 2
  testy, wszystkie czerwone z oczekiwanych asercji); przebieg końcowy po przywróceniu plików:
  196 passed, 0 failed, 1 ignored (2325 odfiltrowanych), 192 s.
- Trzecia runda (szerszy filtr: także `addon::tests::a_worker`, `a_call_without`, `a_blocking`,
  `addon::background::jobs`, `addon::ui_stream`): pierwszy przebieg 256 passed, 1 failed (seria
  100 `Open` w teście 200 otwarć zamknęła połączenie kodem 4009 zamiast dać `RateLimited`; seria
  skrócona do 60); trzy przebiegi mutacyjne (6, 3 i 2 testy, wszystkie czerwone z oczekiwanych
  asercji); przebieg końcowy po przywróceniu plików: 257 passed, 0 failed, 1 ignored (2272
  odfiltrowanych), 187 s.
- Czwarta runda (filtr jak w trzeciej, plus `addon::tests::a_start_for`, `the_pool_cap`,
  `a_wire_rev`, `a_guest_past`, `a_cut_off`, `addon::background`, `addon::files`,
  `addon::tool_dispatch`, `scheduler`):
  - pierwszy przebieg nowych i zmienionych testów: 56 passed;
  - dwa przebiegi mutacyjne (5 i 3 testy, wszystkie czerwone z oczekiwanych asercji);
  - przebieg końcowy po przywróceniu plików: 284 passed, 0 failed, 1 ignored (2249
    odfiltrowanych), 250 s;
  - `check --tests` bez błędów i bez ostrzeżeń w zmienionych plikach.
- Piąta runda (filtr jak w czwartej, plus `addon::tests::` w całości, `addon::bundled`,
  `mesh::robot`, `processes::tool`, `dispatch::addon_document_upload`):
  - pierwszy przebieg: 319 passed, 3 failed (trzy nowe testy budowały menedżera poza
    runtime Tokio; poprawione w testach);
  - cztery przebiegi mutacyjne opisane w sekcji piątej rundy;
  - przebieg końcowy po przywróceniu plików: 335 passed, 0 failed, 1 ignored (2210
    odfiltrowanych), 275 s;
  - `check --tests` bez błędów i bez ostrzeżeń w zmienionych plikach.
- Szósta runda (filtr jak w piątej, plus `addon::migrations` i `addon::lifecycle`; wszystkie
  polecenia przez kolejkę `build-queue.py`, `-j 6`):
  - pierwszy przebieg: 404 passed, 1 failed. Odpowiedź `on_request` w nowym fiksturze SQL
    miała klucz liczbowy bez postaci JSON; poprawiono fikstur, sam SQL przechodził;
  - cztery przebiegi mutacyjne opisane w sekcji szóstej rundy;
  - przebieg końcowy: 405 passed, 0 failed, 1 ignored (2147 odfiltrowanych), 389 s;
  - `check --tests` bez błędów i bez ostrzeżeń w zmienionych plikach.
- Siódma runda (filtr jak w szóstej; kolejka `build-queue.py`, `-j 6`):
  - pierwszy przebieg nowych testów: 3 passed, 1 failed. Test przebudowy nie miał wiersza
    katalogu pakietu, więc przebudowa nic nie robiła; poprawiono fikstur testu;
  - trzy przebiegi mutacyjne opisane w sekcji siódmej rundy;
  - przebieg końcowy: 411 passed, 0 failed, 1 ignored (2148 odfiltrowanych), 396 s;
  - `check --tests` bez błędów i bez ostrzeżeń w zmienionych plikach.
- Ósma runda (filtr jak w siódmej, plus `addon::state_store`, `addon::state_flusher`,
  `addon::host_functions::state` i `addon::host_functions::document`):
  - pierwszy przebieg nowych testów: 5 passed;
  - dwa przebiegi mutacyjne opisane w sekcji ósmej rundy;
  - przebieg końcowy: 489 passed, 0 failed, 1 ignored (2074 odfiltrowanych), 441 s;
  - `check --tests` bez błędów i bez ostrzeżeń w zmienionych plikach.

Testy (po jednym reprezentatywnym przypadku; każdy pada bez swojej poprawki):
- `collab::tests::every_handshake_frame_an_overflow_drops_comes_back_with_the_rebuild` -
  przepełnienie przez `OpenRefused`, `Opened`, pierwsze `Hello` i `Closed` z `push_batch`
  osobno; zaległości znikają, ramka wraca (albo trafia do `rehello`).
- `collab::tests::a_debt_is_paid_only_by_its_own_version` - starsze `Hello` nie spłaca nowszego
  długu, podwójne przepełnienie, `rehello` zastąpione nowszym `Hello` (instalacja po `Reset`) nic
  nie wstawia.
- `collab::tests::a_skipped_delivery_and_push_to_rebuild_from_the_ledger` - reszta dostawy po
  przepełnieniu zapisana raz (wcześniej pozycja przepełniająca dwa razy), `push_to`.
- `collab::tests::a_renewed_client_is_greeted_again_after_an_overflow` - `rehello` po odnowieniu
  klienta w `Join` przy pełnej kolejce niesie nowy identyfikator klienta.
- `collab::tests::a_handle_that_left_owes_nothing` - `Leave`: brak długu `Hello`, brak
  `Closed`, uchwyt usunięty z lustra panelu.
- `collab::tests::browser_open_refusals_follow_the_spec` - brak dostępu, brak dokumentu, szkic
  właściciela, `Write` obniżone do `Read`, pełny pokój (`Unavailable` bez zgody, `Busy` po
  zgodzie), nieudane ładowanie; nic przed odpowiedzią addonu.
- `collab::tests::a_racing_open_is_answered_once_in_order` - wielowątkowo publikacja, zamknięcie
  panelu, instalacja pokoju i `restrict`: każdy wątek kończy się, jedna odpowiedź, nic o uchwycie
  przed `Opened`, nic po `OpenRefused`.
- `addon::host_functions::ui::tests::a_refused_open_batch_rolls_its_shell_back` - partia
  prawdziwego otwarcia z powłoką i luką kolekcji: odmowa w całości, panel nie jest `ready`,
  `PanelReset{collection_gap}`.
- `addon::host_functions::ui::tests::a_shell_the_closed_queue_refused_leaves_the_panel_not_ready`
  - B11.
- `addon::tests::an_update_ends_by_what_the_database_holds` - wycofanie przed COMMIT (stary
  runtime, `PanelReset{addon_updated}`), błąd po COMMIT (wyzwalacz na katalogu uprawnień:
  `runtime_failed` w pamięci i w `__node_status`, `PanelError{AddonUnloaded}`), rejestracja po
  aktualizacji zdejmuje `runtime_failed`.
- `dispatch::ui_channel::tests::an_action_admitted_before_a_code_swap_is_refused_addon_unloaded`
  - wzmocniony: nowy kod ma `on_start` kończące się pułapką; akcja dostaje `AddonUnloaded`, a w
  puli nie ma wykonawcy nowej generacji (zimny start bez `on_start` nowego kodu).
- `addon::ui_session::tests::an_older_reset_never_replaces_a_newer_one_of_its_panel`,
  `the_65th_retained_panel_answer_closes_the_connection` (70 paneli z kolejnymi przepełnieniami
  kolejki 1024 i zwykłe wstawianie), `a_load_of_large_answers_stays_within_the_byte_budget`
  (100 x 512 KiB treści, wyniki naprzemiennie 512 KiB i 60 KiB, ≤ 8 MiB w każdej chwili, `PanelReset` przeżywa, wynik ponad
  64 KiB odcięty, liczone bajty = wysłane koperty z dokładnością do szerokości `msg_id`).
- Wcześniejsze: `a_browser_open_is_answered_once_by_opened_or_open_refused`,
  `owed_answers_past_the_ledger_close_the_connection`, `an_addon_open_needs_its_panel_epoch`,
  `a_job_past_its_start_deadline_is_refused_while_the_lane_is_busy`,
  `host_answers_past_the_whole_budget_close_the_connection`,
  `a_shell_of_an_open_abandoned_by_its_intent_is_refused`.
- Dziewiąta runda (filtr jak w ósmej, plus `api::dashboard::handlers_addon_lifecycle`):
  - `check --tests` bez błędów i bez ostrzeżeń w zmienionych plikach;
  - dwa przebiegi mutacyjne opisane w sekcji dziewiątej rundy;
  - przebieg końcowy: 496 passed, 0 failed, 1 ignored (2073 odfiltrowanych), 467 s.
- Dziesiąta runda (filtr jak w dziewiątej):
  - `check --tests` bez błędów i bez ostrzeżeń w zmienionych plikach;
  - przebieg mutacyjny opisany w sekcji dziesiątej rundy;
  - przebieg końcowy: 498 passed, 0 failed, 1 ignored (2073 odfiltrowanych), 486 s.

## Bloker 6 (Astra): izolacja stanu i zdarzeń per organizacja

### Stan

- `StateScope` zawiera `addon_id` i `org_id` workera. Każda para ma własny zbiór wpisów,
  limity, wyparcia LRU, znacznik odtworzenia, kolejkę zapisów i usunięć. Cztery funkcje
  `state_*_v1` biorą zakres z hosta. Panel śledzi organizację razem z kluczem `Ephemeral`.
- Migracja 223 `addon_state_per_org` zmienia klucz główny SQLite na
  `(addon_id, org_id, state_key)`. Dawne dane nie mają informacji o właścicielu.
  Migracja przypisuje je jednorazowo do `org-default`, tak jak migracja 222 dla rejestru SQL.
  Nie da się odtworzyć pochodzenia wpisów, które przed migracją nadpisała inna organizacja.
  Nie ma odczytu ze starej tabeli ani kopiowania danych do kolejnych organizacji.
- Zapis, ponowienie po błędzie, usuwanie i odtwarzanie działają w obrębie jednej pary.
  `flush_addon` opróżnia wszystkie brudne zakresy addonu, każdy w osobnej transakcji.
  Odinstalowanie usuwa wszystkie jego zakresy w RAM i SQLite.

### Dane wspólne i zdarzenia

- Jedynymi globalnymi dla zainstalowanej instancji kluczami ABI stanu są
  `engine_flow_model` i `engine_flow_model:<id>`. Są tylko do odczytu. Host wylicza nazwy
  modeli z manifestu funkcją `engine_flow_published_name`. Migracja pomija ich stare wartości,
  więc wcześniejszy zapis gościa nie stanie się informacją wspólną.
- `Event.org_id` pochodzi z kontekstu publikującego. `EventSubscriber.org_id` pochodzi z workera.
  Magistrala filtruje dopasowania dokładne, prefiksowe i `*`. Przed wykonaniem `on_event`
  Core sprawdza jeszcze organizację samego workera. Pole `org_id` w treści nie steruje dyspozycją.
  §2.8 i §10 nie przewidują rozgłaszania między organizacjami. Zdarzenia systemowe też mają
  organizację, a brak jawnej organizacji oznacza `org-default`. Wspólne dla procesu są magistrala,
  jej liczniki i historia diagnostyczna Core, do której gość nie ma dostępu przez ABI.
- Subskrypcje żyją tyle, co worker. Usunięto ignorowany zapis do nieistniejącej tabeli
  `addon_event_subscriptions`. Aktualizacja mapy przez `ArcSwap::rcu` zapobiega przywróceniu
  usuniętej subskrypcji przez równoległy zapis.

### Integracja w `addon/mod.rs` (W2)

- `activate_for_org` przed startem wywołuje
  `state_flusher::load_addon(&self.db, state_store::AddonStateStore::global(), addon_id, org_id)`.
  Krótkotrwały blok flow też wywołuje `activate_for_org` przed uruchomieniem gościa.
- `addon.started`, `addon.tick_error` i `addon.stopped` otrzymują organizację uruchomionej instancji.
- `abandon_instance(instance_id)` wywołuje
  `host_functions::events::cleanup_instance_subscriptions(&self.event_bus, instance_id)`.
  Wywołanie jest wymagane po nieudanym starcie (w tym WASI i `on_start`), po próbie
  `verify_wire_rev`, przy odrzuceniu workera po budowie, wymianie generacji, wyparciu,
  wycofaniu z puli, przerwaniu wywołania, zwrocie workera tymczasowego, zatrzymaniu
  oraz po obu ścieżkach odrzucenia starej generacji w `handle_event`. W `call_tick_static`
  tę samą funkcję wywołuje się z przekazaną magistralą, a przy bloku flow przez
  `SubscriptionsOf::drop`. Zwrot żywego workera do puli zachowuje subskrypcje.

### Weryfikacja

`check -p tentaflow-core -j 6 --lib` zakończył się pomyślnie. W jednym przebiegu
`test -p tentaflow-core -j 6 --lib` przeszły 64 testy, bez błędów i pominięć w wybranym
zestawie. Filtry obejmowały `addon::state_store`, `addon::state_flusher`,
`addon::host_functions::state`, `addon::host_functions::events`, `addon::event_bus`,
`closing_a_panel_releases_its_ephemeral_keys_unless_shared` i
`each_org_is_served_by_workers_of_its_own`. Osobne sprawdzenie migracji w SQLite zwróciło
`integrity_check = ok`.

Trzy nowe regresje przeszły przed mutacją. Po trzech niezależnych podmianach w jednym
przebiegu każda zakończyła się błędem w oczekiwanym miejscu.

| Test | Mutacja | Zaobserwowany błąd |
|---|---|---|
| `workers_cannot_read_list_or_remove_another_organizations_keys` | Oba workery WASM używają organizacji domyślnej w funkcjach stanu | B odczytał klucz A, kod 0 zamiast `NotFound` (2) |
| `same_key_is_isolated_across_organizations_through_flush_and_restore` | Zapytanie odtwarzające pomija filtr organizacji | B zobaczył klucz przeniesiony z wersji 222 do `org-default` |
| `published_event_reaches_only_its_organizations_worker` | Publikacja A otrzymuje organizację B | `on_event` zmienił bajt w pamięci workera B z 0 na 1 |

Podmiany cofnięto przez odwrócenie każdej zamiany tekstu w aktualnym pliku. Zgodność treści
po cofnięciu sprawdzono przez SHA-256. Nie przywracano kopii plików. `git diff --check`
i `rustfmt --check` dla modułów stanu i zdarzeń przeszły po cofnięciu mutacji.

## Runda 7: blokery 2 i 3 (Astra)

### B2. Aktywne organizacje i cykl usługi

- Instalacja włączonego addonu z usługą uruchamia pętlę w `org-default`.
  Pierwsze wywołanie w kolejnej organizacji (w tym panel, eksport collab lub blok flow)
  uruchamia tam usługę przed wykonaniem kodu wywołania. Jawny start działa dla podanej
  organizacji. Start na żądanie używa tożsamości systemowej, bez przejmowania użytkownika
  pierwszego wywołania.
- Listę do odtworzenia stanowi organizacja domyślna i lokalna tabela
  `addon_service_orgs(addon_id, org_id)`. Core zapisuje parę w tej samej transakcji co
  uruchomioną instancję. Migracja 224 inicjuje tabelę z `addon_state` i udanych
  `addon_migrations_applied` dla nadal zainstalowanych addonów. Dawnych wywołań bez śladu
  w tych tabelach nie można odtworzyć. Ich organizacja zostanie zapisana przy kolejnym
  uruchomieniu usługi. Zatrzymanie pętli i wyłączenie addonu zachowują wpisy na następny
  start, odinstalowanie usuwa je przez `ON DELETE CASCADE`.
- Start węzła, ponowne włączenie i istniejące restarty po aktualizacji i rebindzie
  uruchamiają wszystkie zapisane organizacje. Błąd jednej nie pomija kolejnych.
  Zakres §2.8 pozostaje bez zmian, w tym odrębne ustalenia dla rollbacku i reconcile.
- `service_tasks` przechowuje identyfikator instancji i token pod parą (addon, organizacja).
  Powtórny start zwraca identyfikator tylko tej pary. Reklama pojedynczego robota zachowuje
  właściciela najwcześniej uruchomionej, nadal działającej pętli.
- Każda pętla najpierw próbuje zająć miejsce bezczynnego workera. Gdy brakuje miejsca,
  instancja usługi jest liczona ponad limit. Gdy wszystkie miejsca zajmują usługi, wywołanie
  od razu używa workera tymczasowego. Rejestracja zadania, rezerwacja i publikacja workera
  odbywają się pod blokadą puli. Stop jednej pętli anuluje jej token i zachowuje generację
  pozostałych, również podczas ich ticków. Zamiana kodu anuluje wszystkie pętle addonu.

### B3. Dostarczanie wiadomości UI z tła

`UiConnection` współdzieli z WebSocketem wynik ustalenia organizacji uwierzytelnionej
sesji. `connections_with_panel` wymaga zgodności tej organizacji z organizacją workera
przed wyborem paneli i zmianą kursorów. Brak rozstrzygnięcia lub członkostwa wyklucza
połączenie. Filtr obejmuje zarówno `render_to`, jak i wiadomość bez stempla kierowaną
do użytkownika tła. Sprawdzenie widoczności addonu dla adresatów `render_to` pozostaje
w mocy również po zawężeniu połączeń.

### Weryfikacja B2 i B3

`check -p tentaflow-core -j 6 --lib` przeszedł. Pierwsze uruchomienie testów wykazało
niejednoznaczne `org_id` w migracji 224, ponieważ pełny schemat ma tę kolumnę również
w `addons`. Po wskazaniu `active.org_id` przeszło 149 testów z wybranego zestawu
(usługi, pula, eksporty collab, UI, sesje i strumienie). Oddzielna próba SQLite
potwierdziła deduplikację par, pomijanie nieudanej migracji i usuniętej instancji,
kaskadę odinstalowania oraz `integrity_check = ok`.

| Test | Sprawdzany warunek | Wynik po mutacji |
|---|---|---|
| `service_ticks_in_each_organization_after_restart` | Przy limicie 1 kod `on_tick` zapisuje bajt w pamięci WASM obu organizacji. B aktywuje się na żądanie tylko przed pierwszym restartem. Nowy menedżer korzysta z tej samej bazy. | `LIMIT 0` w odczycie dodatkowych organizacji dało `boot 1: no tick in org-b`. |
| `background_deltas_only_advance_the_workers_organization` | Ten sam użytkownik ma ten sam panel w A i B. Po pustych deltach A przez obie ścieżki B przyjmuje swoją pierwszą deltę od zera. | Zastąpienie zgodności organizacji samym sprawdzeniem ich obecności dało `Ok(2)` zamiast `Ok(1)`. |

Obie mutacje wykonano razem i cofnięto przez odwrócenie własnych podmian tekstu
w aktualnych plikach. Ponowny odczyt potwierdził przywrócenie obu warunków.
Po cofnięciu obu mutacji ponownie przeszło 149 testów, bez błędów i pominięć
w wybranym zestawie. `git diff --check` dla zmienionych plików przeszedł.

## Przegląd niezależny (1-8)

Przegląd nie znalazł błędu na głównej ścieżce, tylko przypadki brzegowe. Każdy punkt (oprócz 6
i 8) ma jeden test regresji bez zależności od czasu. Ta runda nie dodaje migracji bazy core.
Ścieżki plików są względem `tentaflow-core/src/`.

1. Zapis Notes innej organizacji blokował całą replikację Notes z węzła.
   - Było: węzeł B dostawał zapis organizacji, której nikt na B nie używał. Baza tej
     organizacji była pusta, zapis dostawał `SchemaPending`, a kolejka autora
     `(addon, węzeł)` stawała. Nic na B nie migrowało tej organizacji, więc stała na zawsze,
     razem z zapisami `org-default` tego autora.
   - Zmiana: `sync/runtime.rs:3064` `apply_addon_sql_write`. Gdy zapis dostaje
     `SchemaPending`, synchronizacja prosi menedżera o przygotowanie magazynu SQL tej
     organizacji (nowa metoda `AddonSyncReconciler::prepare_org_storage`,
     `sync/runtime.rs:61`) i próbuje zapisu jeszcze raz. Menedżer robi to w
     `addon/mod.rs:2181` `prepare_org_for_sync`: pod bramką aktywacji, z manifestu, który
     wiersz instancji wskazuje teraz, przez `prepare_org_sql_storage`. Wywołanie przy
     drenażu: `sync/runtime.rs:3310`.
   - Dlaczego tak, a nie klucz `(autor, organizacja)`: zmiana klucza nie naprawia błędu,
     bo zapis tej organizacji i tak czekałby na schemat, którego nikt nie utworzy.
     Przygotowanie jest potrzebne w obu wariantach, a z nim reguła z CLAUDE.md (kolejność
     `node_seq` per autor, `schema_pending` wstrzymuje późniejsze zapisy autora) zostaje bez
     zmian. `SchemaPending` znaczy teraz tylko schemat nowszy niż pakiet na tym węźle.
     Przygotowanie biegnie dopiero po `SchemaPending`, więc zwykły zapis nie płaci za odczyt
     rejestru migracji.
   - Test: `sync::runtime::tests::a_write_of_an_organization_new_here_gets_its_schema`.
     Autor wysyła zapis `org-b`, potem `org-default`; oba mają się zastosować.
   - Dowód: mutacja `M1` (drenaż woła bezpośrednio `apply_replicated_write`) dała
     `left: 0`, `right: 2` zastosowanych.

2. Rekoncyliacja z mesh uruchamiała migracje bez bramki aktywacji.
   - Było: `register_reconciled` i `materialize_installed_instance` materializowały stan
     (z migracjami `org-default`) tylko pod blokadą przełączenia i blokadą operacji.
     Równoległa aktywacja tej samej organizacji (np. zapis pokoi collab przy zamknięciu
     panelu w trakcie zamiany) uruchamiała te same migracje. Drugi `ALTER` dawał
     `duplicate column name`, UPSERT nadpisywał `success` wartością `failed`, a każda
     kolejna aktywacja powtarzała `ALTER` i padała.
   - Zmiana, jeden mechanizm: obie ścieżki idą przez `materialize_derived_state`
     (`addon/mod.rs:2670`), który trzyma bramkę aktywacji tak jak `update_instance`.
     Dodatkowo `addon/migrations.rs:338`: UPSERT nie nadpisuje zapisanego `success`
     porażką, a `addon/migrations.rs:366`: przebieg, który przegrał wyścig z udaną migracją
     o tym samym hashu, kończy się jako pominięty (`SkippedIdempotent`), a nie błędem.
     Transakcja przegranego przebiegu i tak została wycofana.
   - Testy: `addon::tests::a_reconcile_runs_its_migrations_under_the_activation_gate`
     (hak `migrations::hooks::set_after_prior_read` sprawdza w trakcie migracji, że bramka
     jest zajęta, dla wiersza włączonego i wyłączonego) oraz
     `addon::migrations::tests::a_racing_duplicate_keeps_the_migration_success` (hak
     uruchamia pełną migrację między odczytem rekordu a `ALTER` drugiego przebiegu).
   - Dowód: mutacja `M2a` (bramka nie jest brana) dała „a migration ran outside the
     activation gate”. `M2b` (bez wczesnego zakończenia) i `M2c` (UPSERT bez warunku) dały
     „the duplicate is no failure: Operation”.

3. `Failed` po chwilowym błędzie bazy nie dało się zdjąć bez restartu.
   - Było: aktualizacja z udanym COMMIT, a potem przekroczenie czasu puli w
     `admit_for_registration`, zostawiała `Failed` tylko w pamięci. Ponowna aktualizacja tej
     samej wersji i treści odpowiadała „ok” i nic nie robiła. Wyłączenie i włączenie
     zachowywało `Failed`. Panele dostawały `AddonUnloaded` aż do restartu.
   - Zmiana: `addon/mod.rs:3246` skrót „ta sama wersja, ta sama treść” nie pomija instancji
     w `Failed`, więc ponowna aktualizacja robi pełną zamianę. `addon/mod.rs:1834`
     `retry_outage_failure`: włączenie rejestruje runtime ponownie, gdy `Failed` nie jest
     zapisane przeciw pakietowi (brak `runtime_failed` i `wire_rev_refused` w statusie węzła),
     czyli gdy przyczyną była awaria bazy. Dzieje się to w `write_enabled` pod blokadą
     operacji, ale poza bramką `enabled_gate`, którą rejestracja bierze sama. Błąd pakietu
     nadal zostaje `Failed` po włączeniu (test
     `a_restart_restores_runtime_failed_and_a_wire_rev_refusal_wins` przechodzi bez zmian).
     Rejestracja przy starcie (`:4449-4463` w przeglądzie) zostawia `Failed` bez zapisu przy
     awarii, więc obie ścieżki wyjścia obejmują też ten przypadek.
   - Test: `addon::tests::a_runtime_an_outage_left_failed_comes_back_on_enable_and_on_update`.
     `Failed` powstaje przez prawdziwe `finish_swap` z błędem `AddonStoreUnavailable`.
   - Dowód: `M3a` (bez ponownej rejestracji przy włączeniu) dała „an enable after the
     outage, left: Some(Failed)”. `M3b` (stary skrót) dała „a repeated update after the
     outage, left: Some(Failed)”.

4. Ukrycie addonu nie zamykało otwartych paneli i uchwytów collab.
   - Było: zapis widoczności nie miał żadnego skutku dla otwartych paneli. Akcje nie
     sprawdzają widoczności, więc użytkownik, który już nie widzi addonu, pracował dalej.
   - Zmiana: `addon/ui_session.rs:1983` `SessionRegistry::unload_hidden_panels`. Dla każdego
     połączenia z otwartym panelem addonu sprawdza `session_sees_addon` (poza blokadą
     sesji). Gdy sesja już nie widzi addonu, zamyka jej panele (`close_addon_panels`, z nimi
     uchwyty collab przez `panel_gone`) i wysyła `unload_closed_panel`. Wywołania: lokalny
     zapis w handlerze `api/dashboard/handlers_addon_permissions.rs:306` oraz zreplikowana
     zmiana macierzy przez `refresh_addon_permissions` (`addon/mod.rs:1627`). Wyścig z
     `PanelOpen` jest zamknięty: otwarcie sprawdza `may_open_addon` ponownie po rejestracji
     epoki, a przebieg zamykający idzie po zatwierdzeniu zapisu.
   - Test: `api::dashboard::handlers_addon_permissions::tests::hiding_an_addon_ends_the_panels_of_sessions_that_no_longer_see_it`
     (prawdziwy handler; sesja zwykła dostaje `PanelError{AddonUnloaded}` i traci panel,
     sesja administratora zachowuje swój).
   - Dowód: `M4` (handler bez wywołania) dała „the hidden session kept its panel”.

5. Powtórzone włączenie na jednym węźle resetowało panele na pozostałych.
   - Było: `set_addon_enabled` zapisywał i replikował flagę także bez zmiany. Każdy inny
     węzeł robił pełną zamianę runtime: `PanelReset`, zamknięcie uchwytów collab `Expired`,
     koniec pętli serwisowych.
   - Zmiana: `db/repository.rs:19085` niezmieniona flaga nie jest zapisywana ani
     przechwytywana (`write_enabled` nadal ustawia znacznik collab). `addon/mod.rs:1368`
     `ReconciledRow` (pakiet, wersja, tekst manifestu, `bundle_hash` z katalogu) zapamiętany
     po udanej rekoncyliacji (`:2588`). Rekoncyliacja włączonego addonu WASM pomija zamianę,
     gdy runtime jest gotowy, a wiersz jest ten sam (`:2578`). Wszystko inne, co zdejmuje
     runtime, usuwa wpis w `unregister_addon_runtime` (`:3119`), więc po aktualizacji,
     rebindzie, odinstalowaniu, `Failed` czy `Disabled` zamiana odbywa się jak dotąd.
   - Test: `addon::tests::a_repeated_enable_neither_replicates_nor_swaps` (brak nowego
     przechwycenia `core.addon_instance`, potem druga rekoncyliacja bez komunikatu do panelu,
     panel otwarty, ta sama generacja).
   - Dowód: `M5a` (zapis niezmienionej flagi) dała „an unchanged flag was replicated,
     left: 1”. `M5b` (bez pominięcia) dała „the panel heard of a swap”.

6. Bez zmian (przyjęte i opisane wcześniej: migracja 227 przypisuje stary wspólny stan do
   `org-default`).

7. Krótkie okno przy włączeniu odrzucało `PanelOpen`.
   - Było: `write_enabled` zapisywało flagę, a dopiero potem zdejmowało `Disabled`. `PanelOpen`
     w tym oknie przechodził sprawdzenie flagi i był odrzucany przez stary stan.
   - Zmiana: `addon/mod.rs:1789`. Włączenie zdejmuje `Disabled` przed zapisem flagi, a przy
     nieudanym zapisie przywraca je. `PanelOpen`, który przeczyta starą flagę, jest odrzucany
     przez nią, jak przed włączeniem. Wyłączenie zachowuje dotychczasową kolejność (zapis,
     potem `Disabled`, potem zamknięcie paneli), więc rundy 8-11 nie są naruszone:
     przełączenia nadal idą pod `toggle_gate`, blokadą operacji i `enabled_gate`, a start
     przypięty czyta flagę pod blokadą operacji. `Failed` i `Removed` zostają nietknięte.
   - Test: `addon::tests::an_enable_never_shows_the_new_flag_beside_disabled` (hak
     `test_hooks::set_after_enabled_write` tuż po zapisie flagi sprawdza, że flaga mówi
     „włączony”, a stan nie jest `Disabled`).
   - Dowód: `M7` (zdjęcie stanu po zapisie, jak przedtem) dała „the flag says enabled while
     the runtime is still Disabled, left: Some(Disabled)”.

8. Komentarze po polsku.
   - `addon/storage_sql.rs` doc i komentarz `AddonDbPool::get` przepisane po angielsku.
   - `addon/mod.rs` doc `apply_enabled` przepisany po angielsku i zgodnie z kodem: flagę
     zapisuje wywołujący, wyłączenie zatrzymuje instancje i kończy generację, włączenie
     startuje serwis w `org-default` i w organizacjach z `addon_service_orgs`.

### Weryfikacja

- Mutacje sprawdzono skryptem, który pod blokadą kolejki podmienia dokładny tekst, uruchamia
  testy, cofa każdą podmianę odwrotną zamianą i porównuje SHA-256 plików z wartością sprzed
  mutacji (przy niezgodności zatrzymuje się, trzymając blokadę). Dwie partie:
  `M1 M2a M2b M3a M4 M5a M7` (7 z 7 testów czerwonych na oczekiwanych asercjach) oraz
  `M2c M3b M5b` (3 z 3 czerwonych). Przed mutacjami przebieg czysty dał 7 z 7. Po obu
  partiach SHA zgodne, `git diff --stat` taki sam jak przed mutacjami, w drzewie nie ma
  śladów mutacji.
- W trakcie pracy inny agent na około 80 s schował całe drzewo (`git stash`) i je
  przywrócił. Wszystkie zmienione pliki tej rundy przejrzano potem przez `git diff`: każda
  zmiana jest obecna raz, nic nie zginęło ani się nie podwoiło. Testy uruchomiono ponownie
  po przywróceniu.
- Zestaw docelowy (`addon::`, `collab::`, `dispatch::ui_channel`, `dispatch::ui_lanes`,
  `api::dashboard::handlers_addon_lifecycle`, `api::dashboard::handlers_addon_permissions`,
  `sync::runtime`, `db::migrations`) przez kolejkę z `-j 4`: 867 testów przeszło, 0 błędów,
  1 pominięty (oznaczony `#[ignore]`). `check -p tentaflow --all-targets -j 4` przeszedł bez
  ostrzeżeń w plikach tej rundy. `git diff --check` czysty, w zmianach nie ma znaku U+2014.

## Przegląd weryfikacyjny (1-6)

1. Ukrycie przez `admin_only`, zmiana członkostwa i zdalny wiersz instancji nie zamykały
   otwartych paneli.
   - Jeden mechanizm: odświeżenie `PermissionChecker` kończy panele, których sesja już nie
     widzi. `refresh_addon` robi to dla jednego addona, `refresh_all` dla wszystkich.
     Każdy zapis, który może ukryć addon (widoczność, `admin_only`, konta, role,
     członkostwo w grupach, lokalnie i z synchronizacji), już musi odświeżyć checker
     (CLAUDE.md), więc dociera do paneli tą samą drogą. Okresowe odświeżenie co 5 minut
     domyka wszystko, co by ją ominęło.
   - Checker zna rejestr sesji przez `attach_ui_sessions`, ustawiane w `build_app_state` i
     w `AppState::for_test`. Panele zamyka po zwolnieniu własnej blokady i połączenia, bo
     sprawdzenie widoczności bierze własne połączenie do odczytu.
   - `addon_visibility_set` i `addon_admin_only_set` wołają `refresh_checker`. Wcześniejsze
     bezpośrednie wywołanie `unload_hidden_panels` z obsługi widoczności i z
     `refresh_addon_permissions` zniknęło.
   - Synchronizacja: operacja `core.addon_instance` po rekoncyliacji odświeża też checker
     tego addona, także gdy rekoncyliacja pominęła wymianę runtime.
   - Konta, role i grupy z IAM idą przez `RefreshOnDrop`, z SSO, z synchronizacji i z importu
     bazowego przez `refresh_global_identity`; wszystkie kończą się na `refresh_all`.
   - Poza zakresem: flaga administratora sesji UI jest ustalana przy połączeniu, jak w
     `PanelOpen`. Odebranie roli administratora działa od następnego logowania.
   - Testy: `api::dashboard::handlers_addon_permissions::tests::hiding_an_addon_ends_the_panels_of_sessions_that_no_longer_see_it`
     (widoczność i `admin_only`, sesja administratora zachowuje panele),
     `dispatch::handlers::iam_permission_refresh_tests::leaving_the_group_that_sees_an_addon_ends_its_panels`
     (`ReqSetUserGroups` bez grupy),
     `sync::runtime::tests::a_replicated_admin_only_ends_the_panels_it_hides` (rekoncyliacja,
     która nic nie zmienia, i wiersz z `admin_only = 1`).

2. Awaria bazy przy przygotowaniu organizacji parkowała zapis jako `schema_pending`.
   - `prepare_org_storage` zwraca `OrgStorageError`: `Outage`, gdy baza nie odpowiedziała
     (odczyt manifestu lub pakietu przez `is_store_unavailable`, przygotowanie przez
     `is_store_outage`), albo `Refused` (instancja usunięta, migracja odrzucona).
   - Przy `Outage` zapis zostaje niezastosowany: nie jest parkowany, nie zużywa budżetu
     odroczeń i nie staje się konfliktem. Kolejne zapisy tego autora czekają tylko do końca
     danego przebiegu, więc kolejność autora zostaje zachowana. Następny drenaż zaczyna od
     niego.
   - Flaga `store_outage_retry` sprawia, że drenaż konserwacyjny (co takt planera, na puli
     blokującej) ponawia zapis także wtedy, gdy nic nowego nie przychodzi.
   - `Refused` parkuje jak dotąd; reguła Sync bez zmian.
   - Wyłączono też ciche zamienianie błędów na zero w `is_addon_visible_to_user`. Błąd
     odczytu reguł widoczności dawał dotąd „widoczny dla wszystkich”, teraz trafia do
     wołającego. `PanelOpen` i wysyłki w tle pozostają zamknięte przy błędzie.
   - Testy: `sync::runtime::tests::a_store_outage_while_preparing_an_organization_parks_nothing`
     (dwa zapisy jednego autora, organizacja nowa i domyślna; podczas awarii żaden nie jest
     zastosowany, zaparkowany, odroczony ani skonfliktowany; po awarii drenaż konserwacyjny
     stosuje oba), `addon::tests::a_read_the_pool_refused_is_an_outage_of_the_org_preparation`
     (zajęte jedyne połączenie do odczytu daje `Outage`, brak instancji daje `Refused`).

3. `retry_outage_failure` rejestrował runtime bez stanu pochodnego wersji.
   - Przed `register_admitted` woła `materialize_derived_state` (pod bramką aktywacji), dla
     instancji WASM, jak `register_reconciled`. Aplikacje natywne nie mają tej ścieżki
     aktualizacji.
   - Test: `addon::tests::a_runtime_an_outage_left_failed_comes_back_on_enable_and_on_update`
     usuwa wiersz `addon_resource_limits` (część stanu pochodnego) przed włączeniem i
     sprawdza, że ponowna rejestracja go odtworzyła.

4. Przygotowanie organizacji w drenażu z pętli zdarzeń mesh zostaje bez zmian.
   - Drenaż wywołany przez `SyncPush` już teraz robi na tej pętli cięższą pracę tego samego
     rodzaju: rekoncyliację instancji z migracjami SQL i ładowaniem modułu WASM. Samo
     przeniesienie przygotowania organizacji nie zmieniłoby profilu pętli. Przeniesienie całego
     drenażu na pulę blokującą zmienia kolejność potwierdzeń (ACK) i jest osobną zmianą.
   - Ponowienia po awarii (punkt 2) idą już przez drenaż konserwacyjny na puli blokującej.

5. `unload_hidden_panels` traktował błąd odczytu jak „nie widzi”.
   - Sprawdzenie idzie przez `is_addon_visible_to_user` z wynikiem `Result`. Przy błędzie
     panel zostaje, błąd trafia do logu, a decyzję podejmuje następne odświeżenie albo
     następny `PanelOpen`. Sesje administratora są pomijane bez zapytania.
   - `session_sees_addon` dla `PanelOpen` i akcji bez zmian (błąd zamyka dostęp).
   - Test: `addon::ui_session::tests::a_failed_visibility_lookup_keeps_the_panel` (baza bez
     połączeń do odczytu, panel zostaje, nic nie wysłano).

6. Reguły.
   - Komunikat w `addon/migrations.rs` po angielsku.
   - Opis `materialize_reconciled` w sekcji "Poprawki po siódmym przeglądzie" poprawiony:
     bierze bramkę aktywacji.

### Weryfikacja

- Przebieg czysty nowych i zmienionych testów (10 testów, razem z testami rundy poprzedniej,
  które dotykają tych ścieżek): 10 z 10.
- Mutacje tym samym skryptem co poprzednio. Partia `R1a R1c R1d R2a R2c R3 R5`: 7 z 7 testów
  czerwonych na oczekiwanych asercjach („the hidden session kept its panel of
  admin-only-addon”, „the panel outlived the membership”, „the panel outlived admin_only”,
  zapis zaparkowany podczas awarii, brak `Outage` przy zajętym połączeniu, „the retry
  registered without the derived state”, „the outage ended the panel”). Partia `R1b R2b`:
  3 z 3 czerwonych (panel grupy, panel `admin_only` z synchronizacji, brak ponowienia po
  awarii).
- Przebieg pierwszej partii przerwał limit czasu zadania w tle w trakcie przywracania:
  `R5`, `R3` i `R2c` skrypt cofnął, `R2a`, `R1d`, `R1c` i `R1a` zostały w drzewie. Cofnięto
  je ręcznie dokładną odwrotną zamianą; każdy oryginalny fragment występuje teraz dokładnie
  raz, a w `git diff` nie ma śladu żadnej mutacji. Druga partia przeszła ze zgodnym SHA.
  Zestaw docelowy (niżej) przebiegł po przywróceniu.
- Zestaw docelowy (`addon::`, `collab::`, `dispatch::ui_channel`, `dispatch::ui_lanes`,
  `api::dashboard::handlers_addon_lifecycle`, `api::dashboard::handlers_addon_permissions`,
  `sync::runtime`, `db::migrations`, `dispatch::handlers::iam_permission_refresh_tests`)
  przez kolejkę z `-j 4`: 872 przeszły, 1 pominięty, 1 błąd:
  `addon::storage_sql::tests::test_concurrent_open_and_writes_never_report_locked`
  („open: Operation” w jednym z 8 wątków otwierających tę samą bazę addona). Ta runda nie
  zmienia `open_addon_db`, a w `storage_sql.rs` są tylko komentarze z poprzedniej rundy.
  Moduł `addon::storage_sql::` uruchomiony osobno trzy razy: 7 z 7 za każdym razem. To
  niestabilność pod obciążeniem całego przebiegu, do osobnego zbadania.
- `check -p tentaflow --all-targets -j 4` przeszedł bez ostrzeżeń w plikach tej rundy.
  `git diff --check` czysty, w zmianach nie ma znaku U+2014. Kopia `stash@{0}` nadal
  istnieje i nie była ruszana; nie używano `git stash`, `checkout` ani `reset`.

## Test równoległego otwarcia bazy

- Błąd `test_concurrent_open_and_writes_never_report_locked` („open: Operation”) to prawdziwy
  błąd produkcyjny, nie artefakt testu.
- Ścieżka: `open_addon_db` → `bootstrap_addon_db` → `.map_err(|_| AbiError::Operation)`.
  Kilka równoczesnych pierwszych otwarć tej samej bazy addona mijało rejestr (pula jeszcze
  nie istniała) i każde przełączało nowy plik na WAL. SQLite odpowiada wtedy od razu
  „database is locked” (`SQLITE_BUSY`), mimo `busy_timeout`.
- Dowód: tymczasowa sonda (16 wątków za barierą, `bootstrap_addon_db` na tym samym pliku):
  - świeże pliki: 150 rund, 2 błędy „database is locked”;
  - pliki już w trybie WAL: 150 rund, 0 błędów;
  - samo `PRAGMA journal_mode=WAL` na świeżym pliku przy `busy_timeout`: 33 błędy na
    150 rund.
  Wcześniejszy przebieg samego `bootstrap_addon_db`: 9 błędów w 300 rundach. Sondę usunięto.
- Przyczyną nie są zmienne środowiskowe ani zamrożenie magazynu. Wszystkie testy zmieniające
  `HOME`/`TENTAFLOW_HOME` biorą `test_home_lock`, a `set_addon_storage_frozen` woła tylko
  `services/storage_admin.rs`, spoza uruchamianego zestawu.
- Skutek w produkcji: pierwsze wywołanie addona w organizacji może zawieść, gdy równolegle
  otwiera ją inna ścieżka (host function innego użytkownika, zapis z synchronizacji,
  collab, pliki). Te ścieżki nie przechodzą przez bramkę aktywacji. Do tego każde
  równoległe otwarcie budowało własną pulę tego samego pliku. Rejestr zachowywał jedną z
  nich, a pozostałe miały osobne pamięci podręczne deklaracji (`local_tables`,
  `collab_tables`, `file_stores`).
- Poprawka: `open_addon_db` bierze blokadę danej pary (organizacja, addon) (`open_lock`) i
  pod nią jeszcze raz sprawdza rejestr. Przygotowanie pliku i budowa puli biegną raz, a
  pozostali wołający dostają tę samą pulę. Gotowa pula nadal wychodzi z rejestru bez
  blokady.
- Wąskie okno, które zostaje: podgląd statystyk SQL w panelu admina
  (`addon_sql_stats`) otwiera plik tylko do odczytu, ale tylko gdy plik już istnieje, i
  sprawdza WAL przed skanem. Nieudane pierwsze otwarcie niczego nie rejestruje, więc
  następne wywołanie próbuje od nowa.
- Test: `addon::storage_sql::tests::concurrent_first_opens_share_one_pool`. 64 rundy po 16
  wątków za barierą otwierają nową bazę: każde otwarcie musi się udać i wszystkie dostają
  tę samą pulę.
- Dowód mutacji `S1` (blokada otwarcia zdjęta), trzy osobne przebiegi: za każdym razem test
  czerwony („one database got several pools”), plik przywrócony ze zgodnym SHA. Brak
  blokady wykrywa wspólna pula. Sam błąd „database is locked” jest rzadszy i pokazała go
  sonda.
- Istniejący `test_concurrent_open_and_writes_never_report_locked` zostaje bez zmian: z
  poprawką nie może już zawieść na otwarciu.
- Po poprawce `addon::` i `collab::` przez kolejkę z `-j 4`: 706 przeszło, 0 błędów,
  1 pominięty, bez ostrzeżeń w `storage_sql.rs`.

## Przegląd końcowy Astry

Każde z dziewięciu ustaleń sprawdziłem najpierw w kodzie. Wszystkie okazały się prawdziwe i
żadnego nie odrzucam. Przy pisaniu testu do punktu 4 wyszedł jeszcze jeden błąd tej samej
klasy, opisany niżej jako 4a.

1. **Kolejność autora psuta przez migrację w trakcie drenażu** (`sync/runtime.rs`). Zapis
   nowej organizacji uruchamiał migrację w środku przebiegu, a `addon_schema_changed`
   od razu otwierał oczekujące zapisy addona. Wcześniejszy zapis innego autora nie był na
   liście tego przebiegu, więc jego późniejszy zapis, już wylistowany, przechodził pierwszy.
   Poprawka: gdy drenaż trzyma `drain_lock`, ponowne otwarcie trafia do `deferred_reopen` i
   wykonuje się dopiero na początku następnej rundy, pod tą samą blokadą
   (`reopen_schema_writes`, `reopen_deferred_schema_writes`). Bez trwającego drenażu
   działa jak dotąd, od razu. Test:
   `a_migration_inside_a_drain_keeps_the_order_of_another_author`. Dwóch autorów i dwie
   organizacje, a lista przebiegu jest sprawdzana w teście. Globalny runtime nie jest
   runtime'em testu, więc zgłoszenie zmiany schematu, które w produkcji robi
   `lifecycle::prepare_org_sql_storage`, w teście przekazuje mały adapter. Wszystko inne
   robi prawdziwy `AddonManager`.
2. **Restart blokował zapisy nowej organizacji na zawsze**. Drenaż startowy biegnie przed
   podpięciem reconcilera (`bootstrap.rs`: drenaż w linii 286, reconciler w 534). Teraz
   `set_addon_reconciler` otwiera ponownie wszystkie zapisy czekające na schemat i budzi
   scheduler. Test: rozszerzony `a_write_of_an_organization_new_here_gets_its_schema`:
   drenaż bez reconcilera, potem podpięcie i `apply_owed_writes` daje 2.
3. **Nieudana ponowna aktualizacja czyściła `Failed`** (`addon/mod.rs::update_instance`).
   Stan sprzed `begin_swap` jest zapamiętany (`was_failed`). Runtime, który był `Failed`,
   nie ma stanu do przywrócenia, więc wiersz na starej wersji nie liczy się już jako
   rollback. Test: `a_failed_retry_of_an_update_keeps_the_runtime_failed`.
4. **Przejściowe `SQLITE_BUSY` przy przygotowaniu parkowało zapis**. Nowy helper
   `storage_sql::sqlite_abi_error` zamienia BUSY/LOCKED na `AbiError::Timeout`, czyli
   awarię magazynu. Używają go zapisy deklaracji (`set_local_tables`,
   `set_collab_tables`, `set_file_stores`) i `bootstrap_addon_db`. Migracja
   (`run_migration_sql`) zaznacza krok, który czekał na blokadę. Taka migracja nie jest
   zapisywana jako `failed` i zwraca `Timeout`. Testy:
   `a_migration_the_database_kept_busy_is_not_a_failure` (migracje) oraz faza 2 testu
   `a_store_outage_while_preparing_an_organization_parks_nothing` (prawdziwy manager,
   blokada złapana w trakcie przygotowania organizacji).
   - **4a, znalezione przy teście:** ta sama blokada trafiona przez sam zapis
     (`apply_replicated_write`) dawała `Internal("database is locked")`. Drenaż zapisywał
     wtedy konflikt terminalny, a gdy konfliktu nie dało się zapisać (ta sama baza), kończył
     się błędem dla wszystkich autorów. Teraz `map_sqlite_error` zamienia BUSY/LOCKED na
     `StorageSqlError::Timeout` (ABI bez zmian, `Timeout`). `apply_addon_sql_write` traktuje
     `Timeout` jak awarię magazynu: nic nie jest zapisywane, autor czeka do końca
     przebiegu, a drenaż konserwacyjny ponawia. Test: faza 1 tego samego testu.
5. **Spóźniony wynik widoczności zamykał nowo otwarty panel** (`ui_session.rs`).
   `unload_hidden_panels` robi zrzut (addon, panel, epoka) przed odczytem, a zamyka przez
   `close_panel_epoch` tylko pasujące epoki. Zamknięcie i `PanelError{AddonUnloaded}`
   idą pod jedną blokadą połączenia, więc po ponownym otwarciu nie dochodzi już żaden
   komunikat końcowy. Test: `a_panel_reopened_after_the_visibility_lookup_stays_open`, z
   haczykiem testowym między odczytem a zamknięciem.
6. **Drenaż powtarzany bez końca na wątku mesh**. `apply_owed_writes` sam próbuje wziąć
   `drain_lock`. Gdy drenaż trwa, wraca z 0 bez `drain_again` i zostawia żądanie ponowienia
   na następny tick. Trwający drenaż obsłuży ponownie otwarte zapisy, a awaria spotkana
   jeszcze raz znów ustawi flagę. Test: rozszerzony
   `a_drain_running_absorbs_a_concurrent_request`.
   - **Znane ograniczenie:** drenaż nadal biegnie na `spawn_blocking` konserwacji mesh, a
     obsługa `SyncPush` czeka na niego synchronicznie razem z ACK. Przeniesienie go do
     osobnej puli z zachowaniem kolejności ACK nie jest małą ani bezpieczną zmianą, więc
     zostaje poza W2.
7. **Mapa blokad otwarcia rosła przez cały proces** (`storage_sql.rs`). Zamiast mapy jest
   stała tablica 64 pasów, wybieranych hashem klucza. Identyfikatory są walidowane
   (`addon_db_path`) przed wzięciem blokady. Osobnego testu nie ma: serializację nadal
   sprawdza `concurrent_first_opens_share_one_pool`, a mutacja `S1` (blokada pasa nie
   wzięta) daje czerwony test.
8. **Otwarcie czekające na blokadę mogło odtworzyć pulę w trakcie przenoszenia**.
   `open_addon_db` sprawdza zamrożenie jeszcze raz pod blokadą pasa. Całe otwarcie, od tego
   sprawdzenia do publikacji puli, biegnie pod tą blokadą. `set_addon_storage_frozen`
   bierze wszystkie pasy na czas ustawienia flagi i czyszczenia rejestru. Okno między
   przygotowaniem pliku a publikacją puli też jest więc zamknięte. Testu brak: zamrożenie
   jest globalne dla procesu, a test zamrażający magazyn psułby równolegle biegnące testy
   addonów.
9. **Test ze `StubReconciler`** usunięty razem ze stubem. Oba testy działają teraz na
   prawdziwym `AddonManager`:
   - test awarii, opisany w punkcie 4;
   - `a_replicated_admin_only_ends_the_panels_it_hides`: zainstalowany pakiet, jeden
     reconcile przed operacją, globalny rejestr sesji (to w nim zamyka panele swap) i pola
     operacji skopiowane z wiersza odbiorcy plus `admin_only`. Test wymaga
     `PanelError{AddonUnloaded}` i odrzuca `PanelReset`, więc dowodzi pominięcia swapu.
     Mutacja `M5b` (pominięcie wyłączone) daje czerwony test.

### Weryfikacja

- Dowód mutacji, dwie partie z blokadą i przywróceniem z kontrolą SHA:
  - partia 1 (`A1`, `A2`, `A3`, `A5`, `A6`, `M5b`, `S1`, `A4b`): każdy z 7 testów, którego
    dotyczyła mutacja, był czerwony na oczekiwanej asercji. Test `admin_only` przeszedł
    przy `M5b`, bo bez pakietu w katalogu reconcile kończył się przed decyzją o swapie.
    Poprawiłem test (pakiet w katalogu) i powtórzyłem.
  - partia 2 (`M5b`, `A4`, `A7`): 3 z 3 czerwone. `A4`: `Err(Operation)` zamiast
    `Timeout`. `M5b`: „the reconcile swapped a current runtime”. `A7`: faza 1 kończy
    drenaż błędem.
  - po obu partiach w drzewie nie ma śladów mutacji.
- Nowe i zmienione testy przy czystym kodzie: 9 przeszło. Do tego `storage_sql_exec::` i
  powiązane: 28 przeszło.
- Obszary docelowe przez kolejkę z `-j 4` (`addon::`, `collab::`, `dispatch::ui_channel`,
  `dispatch::ui_lanes`, `api::dashboard::handlers_addon_lifecycle`,
  `api::dashboard::handlers_addon_permissions`, cały `sync::`, `db::migrations`,
  `dispatch::handlers::iam_permission_refresh_tests`): 1198 przeszło, 0 błędów,
  1 pominięty. Zestaw jest szerszy niż w poprzedniej rundzie, bo obejmuje cały `sync::`.
- `./scripts/build.sh check -p tentaflow --all-targets -j 4`: przeszło, bez ostrzeżeń w
  zmienionych plikach. `git diff --check` czysty, brak długiej pauzy.

### Uzupełnienie po weryfikacji Astry (A-E)

Astra potwierdziła poprawki 2, 3, 5, 7 i 9. Punkty 1, 4, 4a, 6 i 8 uznała za częściowe.
Sprawdziłem wszystkie pięć uwag w kodzie: każda jest prawdziwa i każdą poprawiłem.

- **A. Zgubione żądanie drenażu** (`sync/runtime.rs`). Pusty przebieg konserwacji trzymał
  `drain_lock`, a równoległy `SyncPush` ustawiał `drain_again`, przegrywał `try_lock` i
  wracał. Konserwacja kończyła się przez `return Ok(0)`, a późniejsze ticki ignorowały
  samo `drain_again`. Teraz `apply_owed_writes` liczy `drain_again` jako zaległość i po
  zwolnieniu blokady zawsze sprawdza żądanie, które przyszło w międzyczasie.
  `reopen_schema_writes` po zwolnieniu blokady budzi scheduler, gdy takie żądanie czeka.
  Ta ścieżka sama drenażu nie uruchamia, bo woła ją migracja albo start. Test: rozszerzony
  `a_drain_running_absorbs_a_concurrent_request`, w którym samo pozostawione żądanie daje
  1 zastosowany zapis.
- **B. Kolejność autora między partiami** (`sync/ledger/fjall_store.rs`). Ponownie
  otwarty zapis trafiał na koniec kolejki FIFO, więc partia z limitem brała późniejsze
  zapisy jego autora bez niego. Teraz indeks pamięta pozycję zaparkowanego wpisu
  (`parked_at`) i wpis wraca dokładnie na nią (`FifoSet::insert_at`). Po restarcie
  `PendingIndex::scan` układa nierozliczone wpisy, w tym zaparkowane, w kolejności zapisu
  autorów (HLC, autor, `node_seq`), a nie w kolejności kluczy (hash). Test:
  `a_reopened_write_keeps_its_place_before_its_authors_later_writes`. Partia ma limit 2,
  test sprawdza kolejność w tym samym procesie i po ponownym otwarciu ledgera. Ma osiem
  zapisów, żeby kolejność kluczy prawie nigdy nie dała przypadkiem właściwej pary.
- **C. Bez końca ponawiany wolny SQL** (`addon/storage_sql_exec.rs`). Nowy wariant
  `StorageSqlError::Unavailable` obejmuje BUSY/LOCKED i pulę, która nie wydała połączenia.
  Addon widzi ten sam kod ABI (`Timeout`, `kind` = "timeout"). Replikowany zapis traktuje
  jako awarię magazynu tylko `Unavailable`. Przekroczony budżet wykonania (`Timeout` od
  watchdoga) kończy się konfliktem jak każdy inny nieudany zapis. Uzasadnienie: zapis,
  który tu zawsze przekracza budżet, przekroczy go przy każdej próbie i zablokowałby
  autora na zawsze. Operator rozstrzyga go w tabeli konfliktów. Test:
  `a_write_past_its_execution_budget_is_a_conflict_not_an_outage`. Budżet testu to
  50 ms, ustawiany w `storage_sql_exec::query_budget`, a zapytanie jest nieskończonym
  rekurencyjnym CTE, więc wynik nie zależy od czasu.
- **D. Stara ścieżka po przeniesieniu magazynu** (`addon/storage_sql.rs`). Przed blokadą
  `open_addon_db` tylko waliduje identyfikatory (`addon_data_dir_path`, bez tworzenia
  katalogu). `addon_db_path`, które tworzy katalog, biegnie dopiero pod blokadą pasa, po
  ponownym sprawdzeniu zamrożenia. Testu brak z tego samego powodu co w punkcie 8:
  zamrożenie jest globalne dla procesu.
- **E. Niepełna klasyfikacja** (`addon/migrations.rs`, `addon/mod.rs`). Odczyt historii
  migracji używa `optional()` z mapowaniem błędu: rekord, którego nie dało się odczytać,
  nie jest już migracją nigdy niezastosowaną i migracja nie biegnie drugi raz.
  `is_store_outage` rozpoznaje też surowy `rusqlite::Error` z BUSY/LOCKED, czyli to, co
  zwraca weryfikacja schematu (`verify_collab_store_schema`, `verify_file_store_schema`).
  Testy: `an_unreadable_migration_record_runs_nothing` oraz jedna asercja w
  `a_read_the_pool_refused_is_an_outage_of_the_org_preparation`. BUSY w odczycie schematu
  w trybie WAL nie da się deterministycznie wywołać, dlatego sprawdzana jest klasyfikacja.

**Weryfikacja.**
- Nowe i zmienione testy oraz `sync::ledger::`: 58 przeszło.
- Mutacje (`MA`, `MB`, `MB2`, `MC`, `ME`, `ME2`, `A7`): każda daje czerwony test na
  właściwej asercji. Po drodze były dwie pomyłki:
  - pierwsza wersja `MA` nie odtwarzała starego zachowania (warunek nadal zawierał
    `drain_again`), więc test przeszedł. Poprawiona mutacja: czerwony;
  - `MB2` przy trzech zapisach przeszło przypadkiem kolejności kluczy. Test dostał osiem
    zapisów i `MB2` jest czerwone na asercji po restarcie.
- Incydent z narzędziem. Pierwsza wersja `MB2` miała pustą zamianę, której skrypt nie
  umiał cofnąć, więc zatrzymał się z założoną blokadą. W tym samym oknie zmieniłem plik
  testu i cofnąłem tę zmianę dokładnie przed przywróceniem. `MA` i `MB2` przywróciłem
  ręcznie. Każdy wzorzec z listy mutacji sprawdziłem w drzewie: oryginał występuje raz,
  mutant zero razy (poza mutacjami usuwającymi, których tekst jest częścią oryginału).
  Skrypt używa teraz odwracalnej zamiany.
- Obszary ze wspólną ścieżką (indeks ledgera, błędy magazynu SQL), czyli `sync::`,
  `collab::` i `addon::`, przez kolejkę z `-j 4`: 1139 przeszło, 0 błędów, 1 pominięty.
- `check -p tentaflow --all-targets -j 4`: pierwszy przebieg zatrzymał się na
  `addon/host_functions/web_research.rs` (`ReadSearchResults` bez pola `question`). To nie
  mój plik: w trakcie przebiegu koordynator zrobił fast-forward `origin/main` na prośbę
  właściciela (`5bb71a67e`), to nie był inny agent.
  Powtórka przeszła, bez ostrzeżeń w zmienionych plikach. `git diff --check` czysty, brak
  długiej pauzy.

### Runda 3 Astry (1-4)

Astra (statycznie) uznała A, D i E za naprawione, B i C za częściowe. Nie znalazła nowego
skanu historii na operację. Wszystkie cztery punkty sprawdziłem w kodzie, wszystkie są
prawdziwe i naprawione.

- **1. Kolejność po restarcie nadal według HLC** (`sync/ledger/fjall_store.rs`). Zapis SQL
  addonu ma HLC z zegara ściennego chwili przechwycenia i `logical = 0`. Po cofnięciu zegara
  późniejszy `node_seq` tego samego autora ma mniejszy HLC, więc sortowanie "najpierw HLC"
  po restarcie dawało go do wcześniejszej partii. Teraz `PendingIndex::scan` buduje kolejkę
  funkcją `author_chain_order`: każdy autor to osobny ciąg w kolejności `node_seq`, a ciągi
  są przeplatane według HLC (i autora) bieżącej głowy ciągu. HLC rozstrzyga tylko między
  autorami i nigdy nie przestawia zapisów jednego autora. Test: rozszerzony
  `unapplied_inbox_index_follows_every_state_change`. Cztery zapisy jednego autora mają HLC
  malejący o 1 s przy rosnącym `node_seq`. Po ponownym otwarciu ledgera kolejka ma dokładnie
  kolejność `node_seq`, a `list_unapplied_inbox(2)` zwraca dwa pierwsze. Asercje nie sortują
  wyniku.
- **2. Utracony postęp drenażu** (`sync/runtime.rs`). Przebieg, w którym wpisy zostały tylko
  zaparkowane albo zakończone konfliktem, kończył drenaż bez `progressed`, choć zwolnił
  miejsce w ograniczonej liście. Niezależny zapis za limitem czekał na następne zdarzenie.
  Teraz `classify_inbox_failure` zwraca, czy wpis opuścił aktywną kolejkę (konflikt: tak,
  odroczenie kolejności: nie), a `park_schema_pending` zawsze zwraca `true` (zaparkowany albo
  konflikt po przepełnieniu). Każde miejsce wywołania dopisuje to do `progressed`, również
  odmowa zapisu do tabeli lokalnej. Pętla nadal się kończy: wpis odroczony albo wstrzymany
  przez awarię magazynu zostaje w kolejce i nie liczy się jako postęp. Test:
  `a_pass_that_only_parks_lets_the_drain_reach_the_next_write`. Dwa zapisy jednego autora
  czekają na schemat, trzeci zapis innego addonu stoi za nimi, limit 2. Jeden
  `apply_unapplied_inbox(2)` musi zastosować trzeci zapis.
- **3. Bez końca ponawiana partia collab** (`collab/room.rs`, `collab/mod.rs`). Partia, której
  zapis przekroczył budżet wykonania (`StorageSqlError::Timeout`), wracała na początek kolejki
  przy każdej próbie i blokowała wszystkie późniejsze edycje pokoju. Teraz pokój liczy kolejne
  przekroczenia budżetu (`batch_timeouts`). Po `MAX_BATCH_TIMEOUT_RETRIES` = 3 ponowieniach
  (4 próby, co 1 s) partia jest traktowana jak odrzucona na stałe, czyli istniejącą ścieżką
  odmowy: log na poziomie `error`, partia i późniejsze zmiany jej autorów odrzucone, dokument
  zrzucony, generacja przebudowy podniesiona, każdy uczestnik dostaje `Reset` i pokój ładuje
  się ze stanu w magazynie. Zmiany innych autorów czekają na sprawdzenie na przebudowanym
  dokumencie, jak przy każdej odmowie. Licznik zeruje się, gdy partia opuszcza początek
  kolejki (zapis udany albo odrzucony), więc następna partia liczy od zera.
  `Unavailable` (BUSY, LOCKED, pula) dalej jest ponawiane bez limitu i nie zmienia licznika.
  Decyzję o ponowieniu podejmuje teraz tylko `finish_batch` (`Effects::retry`), a
  `persist_queue` z niej korzysta, więc nie ma dwóch rozbieżnych warunków. Test:
  `a_batch_past_the_execution_budget_is_not_retried_forever`. Sześć prób z `Unavailable` jest
  ponawianych, trzy z `Timeout` też, czwarta kończy się `Reset` i pustą kolejką.
  Uwaga poza zakresem rundy: `CollabError::Write(Internal)` i `Store` też są ponawiane bez
  limitu. Jeśli taki błąd jest powtarzalny (np. pełny dysk), blokuje pokój tak samo. Nie
  zmieniałem tego bez decyzji, bo `Internal` obejmuje też błędy przejściowe.
- **4. Indeks outboxu po restarcie w kolejności kluczy** (`sync/ledger/fjall_store.rs`).
  Błąd istniał wcześniej. Mieścił się w tym samym kodzie przebudowy, więc go naprawiłem. Dla
  niepotwierdzonych wpisów outboxu `scan` czyta operację z keyspace `operations` i układa wpisy
  tą samą funkcją `author_chain_order` (łańcuch węzła w kolejności `node_seq`). Wpisy, których
  operacji już nie ma, idą za nimi w kolejności kluczy. Potwierdzone wpisy nie wchodzą do
  kolejki, jak wcześniej. Test: zmieniony `pending_outbox_is_served_oldest_first_and_survives_reopen`.
  Klucz podpisu jest stały, więc identyfikatory operacji są te same w każdym przebiegu. Test
  sprawdza warunek wstępny (kolejność kluczy różni się od kolejności łańcucha) i po ponownym
  otwarciu porównuje listę bez sortowania z kolejnością łańcucha. Koszt: jeden odczyt operacji
  na niepotwierdzony wpis, tylko przy otwarciu i po zbiorczym resecie, nie na operację.

**Weryfikacja.**
- Testy zawężone (nowe, zmienione i sąsiednie ze ścieżek schematu i budżetu): 10 przeszło.
- Mutacje `R3A` (scan inboxu sortuje jednego autora po HLC), `R3B` (parkowanie nie liczy się
  jako postęp), `R3C` (Timeout ponawiany bez limitu), `R3D` (outbox w kolejności kluczy): każda
  daje czerwony test na właściwej asercji. Skrypt przywrócił pliki i sprawdził SHA, a każdy
  wzorzec występuje w drzewie raz, mutant zero razy. Nieaktualną mutację `MB2` (jej wzorzec
  zniknął razem z `inbox_write_order`) usunąłem ze skryptu. Po poprawce zerowania licznika
  w punkcie 3 `R3C` uruchomiłem ponownie: nadal czerwone.
- Obszary ze wspólną ścieżką (`sync::`, `collab::`, `addon::`) przez kolejkę z `-j 4`:
  1141 przeszło, 0 błędów, 1 pominięty.
- `check -p tentaflow --all-targets -j 4`: przeszło, bez ostrzeżeń w zmienionych plikach.
  `git diff --check` czysty, brak długiej pauzy. Nie używałem `git stash`, `checkout`,
  `reset` ani `restore`; `stash@{0}` jest na miejscu.

### Runda 4 Astry (1-4)

Astra (statycznie) uznała punkt 2 z rundy 3 za naprawiony i nie znalazła utraty
potwierdzonych edycji collab. Zostały cztery uwagi P2. Wszystkie są prawdziwe i naprawione.
Przy każdej sprawdziłem też najbliższych sąsiadów.

- **1. Jedna reguła kolejki w procesie i po restarcie** (`sync/ledger/fjall_store.rs`).
  W procesie kolejka inboxu była FIFO według przyjścia (z `parked_at` dla zaparkowanych), a po
  restarcie układał ją HLC głów autorów. A1, A2, B1 z wcześniejszym HLC B przy limicie 2 dawały
  różne partie. Teraz jest jedna struktura `ChainQueue`: przebiegi autorów w kolejności
  `node_seq`, przeplatane według HLC (i autora) bieżącej głowy. Kolejność zależy tylko od tego,
  co czeka, a nie od chwili wstawienia, więc proces i restart listują te same partie.
  Zaparkowany i ponownie otwarty zapis wraca na swoje miejsce w łańcuchu z samej definicji, więc
  `parked_at`, `FifoSet` i `author_chain_order` zniknęły. Skutek uboczny, świadomy: wpis
  ponownie otwarty po `ordering_exhausted` albo dostarczony ponownie po konflikcie wraca na
  miejsce w łańcuchu, a nie na koniec. Tak było już po każdym restarcie.
  Sąsiad: outbox miał ten sam rozjazd (FIFO w procesie, łańcuch po restarcie; ponownie
  zakolejkowana operacja szła na koniec). Też używa `ChainQueue`. Miejsce w łańcuchu jest
  czytane z operacji tylko przy wejściu wpisu do kolejki celu. Wiersz bez operacji
  (skompaktowanej) stoi przed wszystkimi łańcuchami, więc push od razu go listuje i usuwa.
  Testy: `unapplied_inbox_index_follows_every_state_change` (po ponownym otwarciu
  `ordering_exhausted` i po ponownym dostarczeniu: ta sama lista w procesie i po restarcie) oraz
  `pending_outbox_is_served_oldest_first_and_survives_reopen` (ponownie zakolejkowana operacja na
  miejscu w łańcuchu, ta sama lista przed i po restarcie, bez sortowania).
- **2. Granica ponawianej partii collab** (`collab/room.rs`). Ponowienie brało całą kolejkę, więc
  niezależna edycja innego autora dodana po trzecim przekroczeniu budżetu trafiała do partii i
  ginęła z nią po swojej pierwszej próbie. Teraz `finish_batch` przy ponowieniu zapisuje liczbę
  aktualizacji partii (`retrying`), a `take_batch` bierze następnym razem dokładnie je. Późniejsze
  aktualizacje mają własne próby. Gdy partia przekroczy limit, odrzucenie obejmuje ją i późniejsze
  zmiany jej autorów; zmiany innych autorów idą do ponownego sprawdzenia na przebudowanym
  dokumencie, jak przy każdej odmowie. Granica obowiązuje dla każdego ponowienia (także
  `Unavailable`), bo ponawiana partia jest ponawiana taka, jaka była. Test: rozszerzony
  `a_batch_past_the_execution_budget_is_not_retried_forever`. Edycja autora `b` po trzecim
  przekroczeniu nie wchodzi do czwartej próby i przeżywa odrzucenie partii `a`.
- **3. Deterministyczne błędy rusqlite jako `Internal`** (`addon/storage_sql_exec.rs`).
  `map_sqlite_error` mapuje teraz `InvalidParameterCount`, `InvalidParameterName`,
  `ToSqlConversionFailure` i `NulError` na `InvalidParams`, a `MultipleStatement` i
  `ExecuteReturnedResults` na `SqlSyntax`. Ten sam wywołany drugi raz błąd się powtórzy, więc collab
  go nie ponawia (`is_retryable` = false) i partia idzie ścieżką odmowy. Sąsiad: zapis
  replikowany używa tej samej funkcji przez `map_replicated_sqlite_error`. Wcześniej taki błąd też
  kończył się konfliktem (jako `Internal`), więc zachowanie się nie zmienia, zmienia się tylko
  rodzaj. Znane ograniczenie, zgodnie z uwagą: `CollabError::Store` (błędy odczytu przez
  `db_error`) nadal jest ponawiany; `persist` zwraca `Write`, więc zapis partii go nie dotyczy.
  Test: `a_parent_row_with_the_wrong_parameters_is_not_retried` (szkic z `create_row` o złej
  liczbie parametrów, błąd nie jest ponawialny).
- **4. Push sortował po partycji przed limitem bajtów** (`sync/runtime.rs`). Sortowanie po
  partycji usunięte. `pending` zachowuje kolejność łańcucha z outboxu, więc limit bajtów zawsze
  wysyła prefiks łańcucha autora. Sąsiedzi: to jedyne cięcie po bajtach; ogon snapshotu jest
  sortowany po (autor, `node_seq`) i ucinany liczbą, czyli też prefiksem łańcucha. Test:
  `a_push_cut_by_bytes_keeps_the_authors_chain`. Dwie operacje po 5 MiB jednego autora, flow
  (partycja `.../flows`) przed agentem (partycja `.../agents`, sortuje się wcześniej). Pierwszy
  push niesie tylko flow.

**Weryfikacja.** Wszystko przez kolejkę z `-j 4`.

- Wąski zestaw (`sync::ledger::`, test pushu ciętego bajtami, limit bajtów pushu, testy collab
  z tej rundy i poprzedniej, `orphan`): 62 przeszły, 0 nie przeszło.
- Mutacje odwracalne, uruchomione razem i każda czerwona na właściwej asercji: R4A (inbox i
  outbox w kolejności przybycia zamiast łańcucha autora), R4B (ponowienie bierze całą kolejkę),
  R4C (`InvalidParameterCount` znów jako `Internal`), R4D (sortowanie pushu po partycji przed
  limitem bajtów). Po przywróceniu każdy wzorzec występuje raz w wersji oryginalnej i zero razy
  w zmutowanej.
- Obszar `sync:: collab:: addon::`: 1143 przeszły, 0 nie przeszło, 1 pominięty.
- `check -p tentaflow --all-targets`: kompiluje się, żadne ostrzeżenie nie wskazuje na pliki
  zmienione w tej rundzie.
- `git diff --check` czysty, brak pauzy em w zmienionych liniach.
- Nie użyłem `git stash`, `checkout`, `reset` ani `restore`; stash@{0} jest na miejscu.

### Runda 5 Astry (1-7)

Wszystkie siedem punktów poprawione. Punkt 7 istniał przed W2 (pętla przyjmowania w
`store_incoming_operations` jest w commitach z grudnia), ale poprawka to jeden warunek, więc
nie zostawiam go jako znanego ograniczenia.

1. **`ChainQueue::oldest` przechodził po wszystkich autorach.** Kolejka trzyma teraz
   uporządkowany indeks głów `BTreeSet<(HLC, autor)>`, aktualizowany przy każdym `insert` i
   `remove`. `oldest` bierze głowy z tego indeksu w kolejności, a autora, którego głowę już
   wziął, porównuje przez mały kopiec z jego następnym wpisem. Wstawienie i usunięcie kosztują
   O(log n), wybór `limit` wpisów O(limit log n), niezależnie od liczby autorów. Kolejność
   jest ta sama co w rundzie 4: sprawdziłem to tymczasowym testem różnicowym (300 losowych
   serii wstawień i usunięć, pięciu autorów, powtarzające się HLC, porównanie ze starym
   algorytmem dla limitów 0, 1, 2, 5, 100), który po przejściu usunąłem zgodnie z zasadą 10.
2. **Kompakcja nie przestawiała osieroconych wpisów outboxa.** `compact()` bierze teraz
   blokadę `pending` przed zatwierdzeniem usunięcia i przestawia każdy oczekujący wpis
   usuniętej operacji na miejsce sieroty (pierwsze, jak po restarcie). Blokada obejmuje
   zatwierdzenie i przestawienie, więc równoległe `put_in_outbox` albo odczyta operację przed
   usunięciem (i zostanie przestawione), albo już jej nie znajdzie (i od razu trafi na miejsce
   sieroty). Sąsiedzi: `compact_operation` usuwa wpisy outboxa razem z operacją, a
   `reset_partitions_with_prefix` przebudowuje indeks, więc tam problemu nie ma. Test:
   `pending_outbox_is_served_oldest_first_and_survives_reopen` dostał operację autora w innej
   partycji, skompaktowaną z oczekującym wpisem. Z `limit 1` proces i restart zwracają tę
   samą sierotę.
3. **Sprzątanie nieaktualnych wpisów mogło usunąć wpis dodany ponownie.** `list_pending_outbox`
   i `list_unapplied_inbox` czytają każdy kandydujący wiersz jeszcze raz pod blokadą `pending`
   i usuwają go z indeksu tylko wtedy, gdy nadal jest nieaktualny. Każdy zapis trzyma tę
   blokadę przez cały cykl odczyt-zmiana-zapis, więc wiersz odczytany pod nią jest bieżący.
   Bez testu: to wyścig między dwoma wejściami w blokadę w jednej funkcji, bez punktu
   zaczepienia, który dałoby się sprawdzić bez zależności od czasu.
4. **Miejsce w łańcuchu liczone po zapisie wiersza outboxa.** Nowe `PendingIndex::outbox_place`
   liczy miejsce przed zapisem (pod tą samą blokadą). Błąd odczytu przerywa zapis, zamiast
   zostawić trwały wiersz poza indeksem. `track_outbox` nie robi już I/O i nie zwraca błędu.
   Dotyczy `put_in_outbox`, `modify_outbox_entry` i `scan`. Test:
   `an_outbox_row_whose_place_cannot_be_read_is_not_written` (uszkodzony wiersz operacji:
   zapis zwraca błąd i wiersza outboxa nie ma).
5. **Po udanym ponowieniu edycja z kolejki zostawała przy zamknięciu.** `persist_queue`
   zapisuje teraz w pętli: po udanej ponowionej partii (`Batch::left_queued`) od razu zapisuje
   to, co czekało za nią. Zwracane `stored` znowu znaczy „zapisano wszystko z kolejki”. Dotyczy
   to wszystkich wywołujących naraz: `retire` (zamknięcie i `stop_instance`),
   `finish_rebuild`, `write_locked`, `mark_version` i `restore_version`. Pętla robi najwyżej
   dwa obroty, bo druga partia bierze całą resztę kolejki. Test:
   `an_edit_queued_behind_a_retried_batch_is_stored_when_the_room_goes`. Pierwszy zapis się nie
   udaje, druga edycja czeka za nim, a `release` musi zapisać obie.
6. **Brakująca kolumna w lokalnym zapisie była błędem wewnętrznym.** `map_sqlite_error`
   klasyfikuje jako `SqlSyntax` także „has no column named”, „no such function”, „ambiguous
   column name”, „values were supplied”, „values for” i „wrong number of arguments”. To błędy
   instrukcji niepasującej do schematu, za każdym razem takie same. Ścieżka replikowana nadal
   najpierw daje `SchemaPending` dla brakującej tabeli lub kolumny. Test z rundy 4 (teraz
   `a_parent_row_statement_that_cannot_run_is_not_retried`) sprawdza oba przypadki: złą
   liczbę parametrów i brakującą kolumnę.
7. **Uzupełnienie pozycji zastąpionej znacznikiem cofało oczekiwaną pozycję partii.** W
   `store_incoming_operations` przyjęcie przesuwa `expected` i skrót tylko wtedy, gdy
   `node_seq >= expected`. Pełna treść dla pozycji poniżej granicy jest przyjęta bez ruszania
   granicy. Zapisana granica i tak nie cofała się (`frontier_to_persist`). Jedyna pętla
   przyjmowania obsługuje push, pull i odpowiedzi naprawcze. Test:
   `redacted_upgrade_does_not_regress_node_frontier` wysyła w jednym pushu uzupełnienie
   pozycji 1 i nową operację 3. Operacja 3 musi się zmaterializować, a granica przesunąć na
   3 ze skrótem tej operacji.

**Weryfikacja.**

- Wąski zestaw z testem różnicowym: 56 przeszło, a jeden test collab nie przeszedł z powodu
  błędu w samym teście. Zakładał dwie nieudane próby, a edycja w kolejce za ponawianą partią
  nie wywołuje własnego zapisu. Poprawiony test przechodzi.
- Mutacje odwracalne, uruchomione razem, każda czerwona na właściwej asercji:
  - R5B: kompakcja bez przestawienia, „the orphan kept its old place”;
  - R5D: błąd miejsca ignorowany, zapis się udaje;
  - R5E: jedna partia na wywołanie, „something stayed unwritten”;
  - R5F: brakująca kolumna znowu `internal`;
  - R5G: przesunięcie granicy bezwarunkowe, „the op after the upgrade was taken for a gap”.

  Po przywróceniu każdy wzorzec występuje raz w wersji oryginalnej i zero razy w zmutowanej.
- Obszar `sync:: collab:: addon::`: 1145 przeszło, 0 nie przeszło, 1 pominięty.
- `check -p tentaflow --all-targets`: kompiluje się. Żadne ostrzeżenie nie wskazuje na pliki
  zmienione w tej rundzie (jedyne ostrzeżenie w `runtime.rs`, zbędne `mut` w linii 14414, jest
  starsze niż W2).
- `git diff --check` czysty, brak pauzy em w zmienionych liniach, test różnicowy usunięty.
- Nie użyłem `git stash`, `checkout`, `reset` ani `restore`; stash@{0} jest na miejscu.

### Runda 6 Astry (a-c)

Oba blokujące punkty i punkt opcjonalny są poprawione.

- **(a) Zbędny zapis obok ponowienia.** Nowe `Effects::merge_write` łączy skutki kolejnego zapisu
  tej samej kolejki i kasuje prośby o zapis z wcześniejszego, bo tylko ostatni zapis wie, co w
  kolejce zostało. Używa go pętla w `persist_queue` oraz sąsiad z tym samym błędem:
  `write_locked`, które zapisuje kolejkę przy każdej próbie.
- **(b1) Klasyfikacja po kodzie SQLite, nie po treści.** `map_sqlite_error` rozpoznaje kod wyniku:
  - `SQLITE_ERROR` to błąd instrukcji (`SqlSyntax`), bez ponawiania; lista komunikatów z rundy 5
    i starsze dopasowania tekstu są usunięte;
  - przerwanie przez watchdog to `Timeout`, a `BUSY` i `LOCKED` to `Unavailable`;
  - pełny dysk, błąd wejścia-wyjścia, brak dostępu do pliku, baza tylko do odczytu i brak pamięci
    to teraz też `Unavailable`. Wcześniej były `Internal`, więc po wprowadzeniu limitu z (b2)
    chwilowo pełny dysk kasowałby edycje po czterech próbach. Skutek uboczny: replikowany zapis
    przy takiej awarii jest ponawiany, zamiast kończyć się konfliktem, a addon dostaje kod
    `timeout` zamiast `internal`.

  Na ścieżce replikowanej sprawdzenie brakującej tabeli lub kolumny nadal jest pierwsze i czyta
  samą treść błędu. Wcześniej czytało też tekst zapytania, który rusqlite dokleja do komunikatu.
- **(b2) Limit ponowień.** `Internal` i `Timeout` mają w pokoju wspólny licznik
  (`MAX_BATCH_FAILURE_RETRIES` = 3 ponowienia). Po przekroczeniu partia jest odrzucana, a karty
  dostają `Reset`. `Unavailable`, `Busy` i `Store` są nadal ponawiane bez limitu.
- **(c) `INSERT` bez listy kolumn na replice ze starszym schematem.** Więcej wartości niż kolumn
  daje `SchemaPending`. Mniej wartości niż kolumn (zapis ze starszego schematu) zostaje błędem
  końcowym: żadna migracja tego nie dopasuje, a czekanie zatrzymałoby na stałe zapisy autora.

**Weryfikacja.**

- Wąski zestaw `collab:: addon::storage_sql`: 93 przeszły, 0 nie przeszło.
- Pięć mutacji uruchomionych razem (R6A-R6E: flagi, reguła `SQLITE_ERROR`, limit dla `Internal`,
  kierunek porównania w (c), pełny dysk), pięć testów czerwonych, pliki przywrócone. Test instrukcji
  `create_row` zatrzymał się na przypadku brakującej kolumny, przed `ON CONFLICT`; oba przypadki
  przechodzą przez tę samą regułę.
- Obszar `sync:: collab:: addon:: storage_proxy`: 1147 przeszło, 0 nie przeszło, 1 pominięty.
- `check -p tentaflow --all-targets` kompiluje się, bez ostrzeżeń w plikach zmienionych w tej rundzie.
- `git diff --check` czysty. Nie użyłem `git stash`, `checkout`, `reset` ani `restore`; stash@{0}
  jest na miejscu.

### Runda 7 Astry

**1. Martwa baza addona wstrzymuje tylko siebie.** Najpierw test: baza tylko do odczytu z 9
oczekującymi zapisami, limit listy 4, za nimi operacja rdzenia, zapis innego addona i zapis innej
organizacji tego samego addona. Na kodzie z rundy 6 nie wszedł żaden z tych trzech (0 z 3).

- Kolejka oczekujących wpisów ma teraz osobne miejsce dla każdej niedziałającej bazy (para
  organizacja i addon). Pierwszy nieudany zapis przenosi tam wszystkie czekające zapisy tej bazy,
  a nowe dla niej trafiają od razu tam. Nie zajmują więc okna listy.
- Tylko takt konserwacji sprawdza takie bazy: jeden, najstarszy zapis na bazę. Gdy baza
  odpowie, cała jej kolejka wraca na swoje miejsca i jest nanoszona w kolejności autora.
- Zapisy nigdy nie są porzucane. Wstrzymanie żyje tylko w pamięci, po restarcie baza jest po
  prostu próbowana od nowa. Log pojawia się raz przy wstrzymaniu i raz przy powrocie.
- Wstrzymanie przegląda oczekujące wpisy raz, na początku awarii. Wybór kolejnych wpisów nie
  zagląda do wstrzymanych.

Sąsiedzi tego samego błędu, też poprawieni:

- Konflikt, którego baza nie przyjęła, kończył błędem całe nanoszenie, razem z rdzeniem. Teraz
  wstrzymuje tylko tę bazę. Dotyczy to też konfliktu po wyczerpaniu prób kolejności: jest
  zapisywany przed zamknięciem wpisu, a nie po nim.
- Baza, której nie dało się otworzyć (brak dostępu do pliku, pełny dysk, trwające przenoszenie danych),
  dawała ten sam skutek. Teraz to awaria bazy.
- Pełny dysk podczas przygotowania organizacji albo migracji był uznawany za winę paczki, a zapis
  czekał na zmianę schematu, która nie przyjdzie. Teraz to awaria bazy, jak zajęta blokada.
- Operacja, której nie da się odczytać jako zapisu, kończyła każde nanoszenie. Teraz jest
  konfliktem.

**2. Wycofany punkt (c) z rundy 6.** Reguła dla `INSERT` bez listy kolumn i jej test są usunięte.
Taki zapis na niezgodnym schemacie znowu kończy się konfliktem.

**3. Spójność.**

- Komunikat o brakującej tabeli lub kolumnie liczy się tylko przy kodzie `SQLITE_ERROR`. Tekst z
  `RAISE(ABORT, ...)` w wyzwalaczu addona jest naruszeniem ograniczenia.
- Awaria dysku ma własny błąd `StoreFailure` i daje addonowi kod 5 lokalnie i przez proxy.
  Blokada, czekanie na połączenie i przekroczony czas dają 4 na obu ścieżkach; proxy zwracało
  dla nich 5. Ponawianie w synchronizacji i we współedycji traktuje oba rodzaje awarii tak samo.
- `CLAUDE.md`: zmienione jedno zdanie o indeksie oczekujących wpisów.

**Znane ograniczenia.**

- Wyczerpany licznik `AUTOINCREMENT` zgłasza `SQLITE_FULL`, więc ta jedna baza zostaje wstrzymana
  i jest to w logu.
- Autorzy addonów muszą podawać nazwy kolumn w `INSERT`.
- Starsze niż W2: operacje rdzenia, KV i plików addona nie rozróżniają awarii bazy rdzenia ani
  dysku od złych danych. Zajęta baza rdzenia lub pełny dysk kończy taką operację konfliktem.
  Poprawka wymaga klasyfikacji błędów w całym materializatorze, więc jej tu nie ma.
- Starsze niż W2: przez proxy odmowa zapisu do tabeli współedycji, tabeli plików i mieszanego
  zapisu daje kod 5, a lokalnie 1.

**Weryfikacja.**

- Nowy test `a_dead_addon_store_holds_up_only_its_own_writes`: baza tylko do odczytu, baza nie do
  otwarcia, baza nieprzyjmująca konfliktów i nieczytelna operacja naraz, a za nimi trzy zapisy,
  które mają wejść. Po naprawie zapisy wstrzymanych baz wchodzą w kolejności.
- Osiem mutacji w czterech przebiegach, każda czerwona, pliki przywrócone (zgodne SHA): brak
  wstrzymania, konflikt kończący nanoszenie, sprawdzanie baz poza taktem, błąd nieczytelnej
  operacji, komunikat bez sprawdzenia kodu, kod 4 dla dysku, proxy bez `timeout`, pełny dysk jako
  wina paczki. Po mutacjach zmieniłem już tylko zapis jednego warunku i formatowanie.
- Bez własnego testu: wpis odroczony, którego baza przestała odpowiadać w tym samym przebiegu,
  i konflikt po wyczerpaniu prób kolejności, którego baza nie przyjęła.
- Obszar `sync:: collab:: addon:: storage_proxy`: 1148 przeszło, 0 nie przeszło, 1 pominięty.
- `check -p tentaflow --all-targets` kompiluje się; jedyne ostrzeżenie w zmienionych plikach to
  starsze zbędne `mut` w teście w `runtime.rs`.
- Nie użyłem `git stash`, `checkout`, `reset` ani `restore`; stash@{0} jest na miejscu.

### Runda 8 Astry

Wszystkie cztery P1 były prawdziwe.

**1. Wstrzymana baza, gdy nanoszenie trwa bez przerwy.** Takt konserwacji, który zastał trwające
nanoszenie, nie zostawiał po sobie nic, więc naprawiona baza mogła czekać bez końca.

- Takt zostawia teraz prośbę. Najbliższy przebieg listy (także w trwającym nanoszeniu) próbuje po
  jednym zapisie na wstrzymaną bazę. Prośba jest czytana przy każdym przebiegu, a nie tylko między
  rundami, bo przy stałym napływie jedna runda też może trwać długo.
- Sama prośba nie wydłuża nanoszenia. Ponowna nieudana próba wstrzymanej już bazy też przestała
  liczyć się jako postęp: baza zablokowana na 5 s i takt co 5 s trzymałyby nanoszenie w kółko.
- Jeśli nanoszenie skończy się przed odczytaniem prośby, zostaje ona dla następnego. Takt, który
  dostanie blokadę, próbuje wstrzymane bazy sam.

**2. Czekające wpisy zasłaniały resztę.** Wpis, który musi poczekać (brak wiersza, manifest pliku
bez fragmentów), jest na czas nanoszenia odkładany na bok, więc lista sięga dalej.

- Wraca do listy, gdy coś zostało naniesione w tej samej bazie addona (operacje rdzenia, KV i plików
  to osobna grupa), oraz zawsze na końcu nanoszenia, także po błędzie.
- Odłożone wpisy nie są przeglądane przy budowaniu listy. Operacje rdzenia i innych addonów nie
  powodują ponawiania odłożonych.
- Pętla się kończy: każdy kolejny przebieg albo usuwa wpis z kolejki, albo wstrzymuje bazę, albo
  odkłada wpis.
- Zasada o zapisie czekającym na schemat bez zmian: opiera się na indeksie księgi, nie na oknie.

**3. Migracja wykonana dwa razy.** Baza addona ma tabelę `__tentaflow_migrations` (nazwa i skrót),
zapisywaną w tej samej transakcji co SQL migracji.

- Ten sam skrót i brak wpisu w rdzeniu: wpis rdzenia jest naprawiany, SQL nie rusza. Taka migracja
  liczy się jako zastosowana, żeby zapisy czekające na schemat ruszyły. Inny skrót: błąd niezgodności.
- Transakcja bierze blokadę zapisu od razu, więc równoległy przebieg widzi znacznik. Osobna ścieżka
  odczytu cudzego sukcesu stała się zbędna i jest usunięta.
- Bazy sprzed tej zmiany nie mają znacznika i wpis rdzenia nadal wystarcza.
- Skopiowana lub przeniesiona baza niesie znaczniki ze sobą. Wycofana instalacja (wpisy rdzenia
  usunięte, plik bazy zostaje) daje się teraz powtórzyć. Zwykłe odinstalowanie kasuje katalog danych
  razem ze znacznikami.

**4. Migracja a tabele Core.** Migracja addona działała bez żadnych ograniczeń.

- SQL migracji ma teraz strażnika SQLite. Odmawia zapisu, tworzenia, zmiany i usuwania tabel
  `__tentaflow_*`, ich indeksów i wyzwalaczy (także tymczasowych), `BEGIN`/`COMMIT`/`ROLLBACK`,
  `ATTACH`/`DETACH` oraz `PRAGMA writable_schema` i `query_only`. Strażnik jest zdejmowany zaraz po
  SQL, przed zapisem znacznika, także po błędzie.
- Strażnik nie widzi nowej nazwy przy `RENAME` ani treści wyzwalacza, dlatego schemat jest dodatkowo
  porównywany przed i po: nowy obiekt wspominający tabelę Core cofa całą migrację.
- `DROP TRIGGER` jest dozwolony: Core nie ma własnych wyzwalaczy, a addon może tak usunąć stary.
- `record_sync_conflict` sprawdza, że wiersz naprawdę jest. Ten sam błąd miały dwa sąsiednie miejsca:
  znacznik naniesionej operacji (zapis uznany za już naniesiony) i przechwycenie lokalnego zapisu
  (zapis zostawał, ale nigdy się nie replikował). Wszystkie trzy zgłaszają awarię bazy.
- W zwykłym SQL addona `CREATE TRIGGER` nie przejdzie, bo: zapis musi zaczynać się od `INSERT`,
  `UPDATE`, `DELETE` albo `REPLACE`, odczyt musi być tylko do odczytu, a SQLite wykonuje wyłącznie
  pierwszą instrukcję tekstu. Jest na to test.

**Znane ograniczenia.**

- Po odłożeniu ostatniego zapisu wstrzymanej bazy na schemat baza zostaje wstrzymana z pustą kolejką.
  Następny zapis dla niej czeka więc do najbliższego taktu.
- Gdy baza nie przyjmuje konfliktu po wyczerpaniu prób kolejności, logi awarii i powrotu powtarzają
  się przy kolejnych próbach.
- Gdy w jednej bazie czeka bardzo dużo wpisów, a za nimi jest bardzo dużo zapisów do tej samej bazy,
  czekające są ponawiane po każdym przebiegu, który coś do niej naniósł. Odkładanie ich do końca
  byłoby tańsze, ale mogłoby nanieść nowszy zapis autora przed starszym.
- Plik bazy usunięty ręcznie lub przywrócony ze starszej kopii, przy zachowanych wpisach rdzenia:
  migracje nadal są pomijane. Bez znacznika nie da się tego odróżnić od bazy sprzed tej zmiany.
- Bazy, w których migracja wykonała się dwa razy przed tą zmianą, nie naprawią się same.
- Stary wyzwalacz gubiący konflikty nie gubi już danych, ale ta baza zostaje wstrzymana, dopóki nowa
  wersja addona go nie usunie.

**Weryfikacja.**

- Siedem nowych testów: takt podczas trwającego nanoszenia, czekające wpisy przy limicie 4 (braki
  wierszy i manifesty plików naraz), znacznik migracji, 16 zakazanych migracji, wszystkie migracje
  wbudowanych addonów, gubione wiersze Core i `CREATE TRIGGER` w zwykłym SQL.
- Jedenaście mutacji w czterech przebiegach, każda czerwona, pliki przywrócone (zgodne SHA).
- Bez własnego testu: że ponowna nieudana próba wstrzymanej bazy nie wydłuża nanoszenia, oraz koszt
  nanoszenia przy bardzo dużej kolejce. Oba wynikają tylko z czytania kodu.
- Obszar `sync:: collab:: addon:: storage_proxy`: 1155 przeszło, 0 nie przeszło, 1 pominięty.
- `check -p tentaflow --all-targets` kompiluje się.
- Nie użyłem `git stash`, `checkout`, `reset` ani `restore`; stash@{0} jest na miejscu.

### Runda 9 Astry

Oba P1 były prawdziwe. Pierwszy był skutkiem odkładania z rundy 8.

**1. Nowszy zapis autora nanoszony przed starszym.** Zapis A1 czekał na wiersz, wiersz przyszedł od B,
a następny zapis A do tego wiersza wszedł w tym samym przebiegu. A1 wracał dopiero potem i wygrywał.

- Nowa zasada: gdy w tym przebiegu coś już naniesiono w danej bazie, zapis autora czeka na następny
  przebieg, jeśli wcześniejszy zapis tego autora do tego samego wiersza jeszcze czeka. Obejmuje to
  zapisy odłożone, zatrzymane w tym samym przebiegu i pominięte przez tę zasadę. Dotyczy tak samo
  braku wiersza i braku rodzica (klucz obcy).
- Pominięcie jest możliwe tylko po postępie, więc nie zatrzyma nanoszenia i nie zużywa limitu prób.
- Klucz to baza, autor, tabela i wiersz. `resource_id` nie wskazuje wiersza w żadnym zapisie SQL:
  przy `INSERT` to `last_insert_rowid`, przy `UPDATE` i `DELETE` skrót treści i parametrów. Wiersz
  jest więc czytany z treści zapisu i klucza głównego, tym samym kodem co w retencji.
- Gdy treść nie wskazuje jednego wiersza, kluczem jest cała tabela. Tak jest przy braku pełnego
  klucza w warunku, kilku wierszach, `INSERT ... SELECT`, nieznanej tabeli, `UPDATE` zmieniającym
  klucz główny i upsercie po innym kluczu niż główny. Wpływ dwóch ostatnich na retencję poprawia
  runda 10.
- Wartości klucza są porównywane luźno (`7`, `7.0` i `'7'`, wielkość liter), bo SQLite może uznać je
  za ten sam wiersz. Pomyłka w tę stronę tylko opóźnia zapis.

Wiersze rdzenia (kodu nie zmieniałem):

- Rodzaje ze znacznikiem „ostatni zapis wygrywa” oraz KV są bezpieczne: starszy zapis, który wróci
  później, jest odrzucany.
- Ta sama odwrotność jest możliwa dla `GroupMember`, `OrgMembership`, `UserIdentityKey`
  i `NodeUserAssignment`. Przykład: dodanie do grupy czeka na użytkownika, usunięcie z grupy
  przechodzi bez skutku, a potem dodanie wchodzi i zostaje. To dotyczy uprawnień, więc warto
  zająć się tym osobno.

**2. Prośba o próbę wstrzymanych baz.** Prośba i blokada „jedna konserwacja naraz” są teraz w jednej
metodzie `begin_maintenance`: najpierw prośba, potem blokada. Takt, który zastał trwającą
konserwację, zostawia więc prośbę zawsze.

- Blokada zwalnia się sama także po panice. Wcześniej panika zatrzymałaby konserwację do restartu.
- Inne miejsca z wczesnym powrotem: uzupełnianie po zmianie uprawnień nic nie gubi, bo każdy takt
  porównuje epokę od nowa. Otwieranie zapisów po zmianie schematu i zwykłe nanoszenie zostawiają
  swoją prośbę już wcześniej.

**3. Drobne.**

- Znacznik naniesionej operacji jest sprawdzany zawsze, także gdy wstawienie się udało (stary
  wyzwalacz `AFTER INSERT` może go skasować). Dwa sąsiednie wstawienia już sprawdzały zawsze; test
  obejmuje teraz wszystkie trzy w obu wariantach wyzwalacza.
- Strażnika migracji zdejmuje obiekt przy wyjściu z bloku, także po panice.

**Znane ograniczenia.**

- Bez postępu w przebiegu nowszy zapis nadal idzie przed czekającym. `DELETE` lub ponowny `INSERT`
  tego samego autora do wiersza, którego tu jeszcze nie ma, wejdzie więc przed jego starszym
  `UPDATE`. Tak było przed rundą 8. Wstrzymanie takiego `INSERT` ukryłoby odtworzony wiersz na czas
  wszystkich prób.
- Wiersz utworzony w trakcie nanoszenia przez lokalny zapis na tym węźle nie liczy się jako postęp.
- Klucz nie obejmuje innych wierszy, które zapis zmienia przy okazji: przez wyzwalacz, kaskadę albo
  `REPLACE` usuwający wiersz o tym samym innym kluczu unikalnym.
- Starszy zapis, który wyczerpał próby i został ręcznie przyjęty jako konflikt, wchodzi po nowszych.
- Gdy kluczem jest cała tabela, każdy kolejny zapis tego autora do niej kosztuje jeden przebieg.
- Blokada uzupełniania po zmianie uprawnień nadal nie zwalnia się po panice (stan sprzed tych zmian).

**Weryfikacja.**

- Dwa nowe testy: kolejność zapisów do jednego wiersza (pięć przypadków, sprawdzana wartość końcowa:
  odłożony A1, jedno okno, zapis bez wskazanego wiersza jako wcześniejszy i jako późniejszy, dziecko
  czekające na rodzica) oraz upsert po innym kluczu. Trzy testy rozszerzone: takt podczas trwającej
  konserwacji, gubione wiersze Core, treści bez pewnego klucza.
- Dziesięć mutacji w pięciu przebiegach, każda czerwona, pliki przywrócone (zgodne SHA).
- Bez własnej mutacji: przypadek dziecka i rodzica (idzie tą samą bramką). Bez testu: zdjęcie
  strażnika i blokady konserwacji po panice, oraz samo wywołanie z `mesh/pipeline.rs`, bo wymaga
  globalnego środowiska synchronizacji.
- Obszar `sync:: collab:: addon:: storage_proxy mesh::pipeline`: 1158 przeszło, 0 nie przeszło,
  1 pominięty.
- `check -p tentaflow --all-targets` kompiluje się.
- Nie użyłem `git stash`, `checkout`, `reset` ani `restore`; stash@{0} jest na miejscu.

### Runda 10 Astry

Oba P1 były prawdziwe i oba były skutkiem rundy 9. P2 też był prawdziwy, ale starszy.

**1. Zapis do innego wiersza wyprzedzał pominięty.** A2 zmieniało slug wiersza X i czekało na następny
przebieg, a A3 wstawiało Y ze starym slugiem. `INSERT OR IGNORE` był ignorowany i uznany za naniesiony.

- Po pominięciu zapisu wszystkie późniejsze zapisy tego autora do tej samej bazy też czekają na
  następny przebieg.
- Pominięcie nadal wymaga postępu w tej bazie w tym przebiegu, więc nanoszenie się kończy.
- Próba wstrzymanej bazy: bez zmian. Pominięcie wymaga, żeby baza w tym przebiegu już odpowiedziała.
- Odkładanie na schemat: bez zmian. Pominięty zapis trafi do tej samej kontroli w następnym przebiegu.
- Licznik prób: bez zmian, pominięte zapisy nie są próbą.
- Wpisywanie pominiętych zapisów do `waiting_rows` było już zbędne i jest usunięte. W tym przebiegu
  zatrzymuje wszystko nowy zbiór, a w następnym pominięty zapis stoi na liście przed późniejszymi.

**2. Indeks retencji nie widział upsertu.** Spóźniony `DELETE` X kasował nowszy wiersz X.

- Indeks znów zapisuje wiersz, który zapis nazywa. Osobna cecha mówi, że zapis może zmienić też inny
  wiersz: upsert po innym kluczu albo `UPDATE` zmieniający klucz główny.
- Zapis z tą cechą niczego nie zastępuje i nic nie zastępuje jego. Liczy się też jako zapis
  do całej tabeli, więc kompaktowanie go nie przeskakuje.
- Spóźniony starszy zapis do nazwanego wiersza nie jest nanoszony, jeśli późniejszy zapis tego
  autora nazywa ten wiersz. Dotyczy to też zapisów z tą cechą.
- Wariant „cała tabela” został tylko w zasadzie kolejności nanoszenia.

**3. Kolumna o nazwie `rowid`.** Tabela bez klucza głównego, która deklaruje kolumnę `rowid`, `oid`
lub `_rowid_`, nie ma znanego klucza wiersza i liczy się jako cała tabela.

**Znane ograniczenia.**

- Spóźniony starszy zapis jest porównywany tylko z wierszem, który późniejszy zapis nazywa. Wiersz
  zmieniony upsertem po innym kluczu, ale nienazwany, nie jest chroniony. Tak samo było wcześniej.
- Operacje zgłoszone do kompaktowania przed tą zmianą zostają w kolejce. Dotyczy to `UPDATE`
  zmieniającego klucz główny.

**Weryfikacja.**

- Dokładna sekwencja ze slugiem i upsert jako późniejszy zapis: dwa nowe przypadki w teście kolejności.
- Dwa nowe testy: spóźniony `DELETE` po upsercie i po `UPDATE` z kluczem w `SET` oraz kompaktowanie
  wokół takich zapisów, razem z kolumną `rowid`.
- Siedem mutacji w czterech przebiegach, każda czerwona, pliki przywrócone (zgodne SHA). Jedna z nich
  to kod z rundy 9 i pada właśnie na przypadku ze slugiem.
- Przy jednej mutacji narzędzie nie umiało przywrócić pliku, więc przywróciłem go ręcznie. SHA się
  zgadza, a wszystkie końcowe przebiegi są późniejsze.
- Bez własnego testu: próba wstrzymanej bazy, odkładanie na schemat i licznik prób przy pominiętych
  zapisach. To wynika z czytania kodu, a dotychczasowe testy tych ścieżek przechodzą.
- Obszar `sync:: collab:: addon:: storage_proxy mesh::pipeline`: 1160 przeszło, 0 nie przeszło,
  1 pominięty.
- `check -p tentaflow --all-targets` kompiluje się.
- Nie użyłem `git stash`, `checkout`, `reset` ani `restore`; stash@{0} jest na miejscu.
