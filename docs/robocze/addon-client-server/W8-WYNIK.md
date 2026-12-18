# W8 - Przeglądarka: runtime klienta (wynik)

Zakres: SPEC rev 27, wiersz W8 tabeli §10 (§3.2 `Handler.Client`, §4.1-§4.4, §2.9, K9, K11, K14).
Bez zmian w `tentaflow-core/src/`, bez zmian kontraktu drutu z W1, bez commitów.

## Co powstało, według sekcji spec

### §4.1 Dostarczenie i instancje
- `www/js/sdk-runtime/client-module-loader.js` (nowy). Pobranie przez protokół binarny:
  `AddonClientModuleRequest {addon_id, sha256}`, strumień `AddonClientModuleChunk` (kolejne
  `offset`, ten sam `sha256` i `total`, ostatni fragment może przyjść jako ciało końca strumienia).
  Odmowa Core (błąd strumienia), utrata połączenia (`StreamBody.Closed`) i strumień niezgodny z
  kontraktem dają błąd etapu `fetch`. Rozmiar musi równać się `ClientModuleRef.size`, SHA-256
  (`crypto.subtle`) jest liczony PRZED kompilacją. Skompilowane moduły trzymane są tylko w pamięci
  strony, po SHA-256; nieudane pobranie nie zostaje w pamięci, więc następna powłoka próbuje od nowa.
- Sekcja `tentaflow.wire_rev`: dokładnie jedna, 4 bajty, u32 LE równe `ref.wireRev`, sprawdzana po
  kompilacji i przed utworzeniem instancji, przy każdym użyciu modułu z pamięci strony.
- `www/js/protocol/requests.js` + `codec.js`: `encodeAddonClientModuleRequest` /
  `addonClientModuleRequest` (bajty skrótu jako `bstr`, zgodnie z `serde_bytes` w `MessageBody`;
  sprawdzone na prawdziwym kodeku).
- Instancja na (kartę, panel, epokę, generację); najwyżej 8 na stronę, dziewiąta niszczy najstarszą
  niewidoczną (albo najstarszą w ogóle). Renderer nigdy nie czeka na moduł.

### §4.2 ABI klienta
- `www/js/sdk-runtime/client-imports.js` (nowy): wszystkie importy `tentaflow_client.*` z tabeli
  §4.2 (`state_read`, `state_write`, `collection_query`, `render`, `run_local`, `server_call`,
  `server_call_drop`, `timer`, `timer_drop`, `now_ms`, `random_bytes`, `watch`, `unwatch`, `i18n`,
  `log`, `fuel_exhausted`). Importy czytające oddają długość pod `out_len_ptr` i
  `OUTPUT_TOO_SMALL`, gdy bufor jest za mały (SDK ponawia raz). Importy wydające identyfikator
  zwracają kod ujemny przy odmowie.
- Nic, co robi import, nie trafia od razu na stronę: zapisy, rendery, `run_local`, wywołania
  serwera, timery i obserwacje są efektami odcinka, stosowanymi razem po jego końcu. Odcinek z
  pułapką nie zostawia śladu.
- Klucz idempotencji (8 B `Date.now()` big endian + 8 B losowe) wydaje wyłącznie host, tylko dla
  `mutates`; moduł go nie widzi. `retry_of` przyjmowany tylko dla tej samej funkcji, identycznych
  bajtów argumentów i wyniku `Disconnected` / `QueueOverflowed` / `QueueExpired`; klucze 64
  ostatnich zakończonych wywołań w pamięci instancji.
- Mapowanie `ServerReply` -> `ServerOutcome` jest jedną tabelą: `serverReplyOutcome` w
  `client-host.js` (kody własne: `AddonUnloaded`, `Superseded`, `QueueOverflowed`, `StaleKey`,
  `QueueExpired`; `CapabilityNotGranted` i `UnknownAction` przy `rejected` = `Unavailable`; `ok` bez
  `result` i `redirected` = `Protocol`).
- `www/js/sdk-runtime/client-limits.js` (nowy): wszystkie liczby §4.2 / §4.4 w jednym miejscu.

### §4.3 Lustro `declared_actions`, walidacja fragmentów, K11
- Nowa skrzynka `tentaflow-ui-validate-wasm/` (członek workspace, glue generowane przez
  `tentaflow-core/build.rs` do `www/js/sdk-runtime/ui_validate_glue*`, poza Git; wpisy w
  `.gitignore`, `scripts/check-cargo-workspace.py`, `CLAUDE.md`).
- `ClientPanel.absorb(envelope)`: każdy przyjęty komunikat bieżącej epoki, w kolejności `msg_id`,
  przed filtrem świeżości (`addon-app.js` `applyEnvelope`). Powłoka tej epoki liczy zbiór od nowa
  przez `walk_shell` (jak Core), serwerowy `SlotContent` (sam albo w `Batch`) rozszerza go przez
  `walk_component`. Fragmenty klienta nigdy go nie rozszerzają.
- `checkRender`: kanoniczny CBOR, potem dokładne dekodowanie typu; `SlotContent`/`SlotClear` tylko
  do slotów `owner = client`, bez `state_overlay`, fragment przez `validate_tree` + K11 (lokalne
  akcje w `local_caps`, handlery klienta eksportowane przez moduł, `*_action_id` w lustrze);
  `SlotShow`/`SlotHide` do slotów powłoki (stosowane jako lokalne dotknięcie); `Command` tylko
  `Toast` (akcja z lustra), `Focus`, `Scroll`, `Copy` (tylko z zatwierdzoną zdolnością).
- `checkRunLocal`: `Local` w granicach `local_caps`, `Backend` tylko akcji z lustra i bez
  `optimistic`; `Both` i `Client` odrzucone. `checkStateWrite`: tylko `__ui`, `__draft`,
  `__optimistic`.
- Odmowa = błąd odcinka: log i jeden toast `addon.client_error` na odcinek.

### §4.4 Paliwo, czas, pamięć, izolacja
- Przed każdym wejściem `__tf_fuel_set(20 000 000)`. Import pobiera 1000 + 1 za bajt wejścia i
  wyjścia; `collection_query` dodatkowo 500 za element przeszukiwanej kolekcji, z góry. Brak paliwa:
  import odmawia (`LIMIT`), licznik idzie na -1, więc następny blok modułu woła `fuel_exhausted`, a
  odcinek jest oznaczony jako pułapka w każdym przypadku.
- Pamięć ponad `max_memory_mb` (sprawdzana po odcinku), wyjątek z modułu albo trzy kolejne odcinki
  ponad 50 ms -> `trapped`, toast `addon.client_disabled`.
- `collection_query` widzi tylko kolekcje zadeklarowane w powłoce (rejestr tworzy pustą dla każdego
  innego id).

### §3.2 `Handler.Client`, K9
- `local-actions.js`: rodzaj `client` w `HANDLER_KINDS`; wartości `include_state` brane od razu w
  chwili zdarzenia (także przy wyzwoleniu `Debounce`, jak dla `Backend`), potem
  `host.dispatchClient(handler, detail, state)`; nie zużywa licznika intencji.
- `ClientInstance.dispatch`: w `fetching`/`compiling`/`initializing` zdarzenie czeka w kolejce
  (najwyżej 16, najstarsze odpada z toastem `addon.client_event_dropped`); `failed`/`trapped`/
  `destroyed` -> toast `addon.client_unavailable`.
- K9: powłoka z `client_unavailable` -> przy pierwszym użyciu handlera klienta jeden toast
  `addon.client_unavailable` na panel (nie przy otwarciu); statyczne komendy palety z
  `Handler::Client` są ukryte (`runnablePalette` w `addon-app.js`); panel bez kodu klienta nie
  pokazuje nic.

### K14
- Stany instancji `fetching` -> `compiling` -> `initializing` -> `ready`, `failed`, `trapped`,
  `destroyed`; token epoki sprawdzany po każdym `await`. Błąd pobrania / SHA-256 / kompilacji /
  `wire_rev` / `init` -> `failed`, jeden toast, kolejka zdarzeń porzucona. Nowa powłoka,
  `PanelReset`, resync, zatrzymanie renderowania, zakończenie panelu i teardown niszczą instancję.
- Zadania `ServerCall`: `queued` (efekt przed końcem odcinka, znika z pułapką/zniszczeniem, bez
  intencji), `sent` (odpowiedź -> wynik; błąd protokołu -> `Protocol`; status toru -> wynik tabeli;
  strażnik -> `Disconnected` i rozliczenie jako porzucone; `server_call_drop` -> `dropped`; błąd
  zapisu do transportu / utrata połączenia -> `Disconnected`), `dropped` (odpowiedź rozlicza
  intencję bez budzenia), `done`/`abandoned` ignorują spóźnione odpowiedzi.
- Strażnik 30 s, dla funkcji toru `stream` 150 s. Akcje backendu toru `stream` dostają ten sam
  termin ack 150 s (`addon-app.js` `STREAM_ACTION_ACK_TIMEOUT_MS`), reszta bez zmian 30 s.
- `addon-app.js`: `sendServerCall` (intencja = correlation id ramki, rejestrowana w bramce
  świeżości bez dotknięć), `takeServerCall`, `handleServerReply` dla tagu `0x0133` przed bramką
  powłoki (jak `ActionAck`); `dropPendingAcks` porzuca też wywołania; lokalne dotknięcia czekają
  również na wywołania serwera w locie (`inFlightIntents`).

### §2.9 Pomiar
- `action-perf.js`: histogramy `client` (wejście do eksportu -> zastosowane efekty odcinka) i
  `reply` (zastosowanie `ServerReply`: odcinek budzenia z efektami), pierścień `recentClient` w
  `snapshot()`.

### Pozostałe zmiany wspierające
- `state-store.js` `applyLocal`: przyjmuje każdy rodzaj `PatchOp` (wynik operacji zapisany jako
  `set`), bo `state_write` modułu niesie dowolne operacje; dotychczasowe `set`/`delete` bez zmian.
- `bind-resolver.js`: `formatI18nText` eksportowane (import `i18n` modułu).
- `tentaflow-protocol-wasm`: `encodeUiServerCall`, `decodeUiHandler`, `decodeUiPatchOps`,
  `decodeClientCollectionQuery`.
- i18n (`www/i18n/{pl,en,de,es,fr}.json`, sekcja `addon`): `client_unavailable`, `client_error`,
  `client_disabled`, `client_event_dropped`.

## Decyzje i odstępstwa

1. **Rozmiar walidatora.** Spec zakłada ≤ 200 KB gzip; wynik to 776 KB surowo / 239 KB gzip.
   Pomiary: sekcja kodu 514 KB (136 KB gzip), sekcja danych 282 KB (105 KB gzip, tabele schematu i
   nazw z `tentaflow-sdk-spec`). Sprawdzone i odrzucone: `opt-level = "z"` z pełnym LTO (-2 %),
   `wasm-opt -Oz` (gorszy gzip). Pomogło selektywne dekodowanie w `absorb`/`checkRender`: typowany
   dekoder tylko dla komunikatów, które zmieniają zbiór lub są dozwolone, zamiast całego
   `Envelope<UiPayload>` (kod 767 -> 631 KB). Ponowne kodowanie w `decode_exact` zostaje: wyprowadzone
   dekodery `minicbor` ignorują nieznane klucze, więc bez niego ścisłość K11 by zniknęła. Budżet w
   `scripts/check-wasm-size.sh`: 816 KB / 250 KB gzip, osobno od kodeka (1536 / 420, dziś
   1529 / 418). Walidator ładowany jest dynamicznie tylko dla paneli z modułem klienta, więc nie
   obciąża startu żadnej innej strony. Do decyzji właściciela: przyjąć budżet albo zlecić dalsze
   cięcie tabel schematu w `tentaflow-sdk-spec`.
2. **Bez bliźniaka wasm2js dla walidatora** (`js_twin: false`): panel z modułem klienta i tak
   wymaga WebAssembly.
3. **`include_state` dla klienta** idzie jako mapa ścieżek z kropką (`'__ui.a.b'`), tak samo jak
   dla `Backend` (`s.ui.valuesFor`), w `ClientEvent.state`.
4. **Kolejność ładowania:** walidator ładuje się równolegle (rusza z powłoką), ale instancja czeka
   najpierw na moduł, potem na walidator, więc błąd pobrania modułu zgłaszany jest jako pierwszy.
5. **Pułapka w `init`** daje stan `trapped` (toast `client_disabled`), zwykły kod błędu `init`
   daje `failed` (toast `client_unavailable`).
6. `user_gesture` = odcinek wywołany zdarzeniem użytkownika (`tf_cli__*`); `init` i budzenia
   wysyłają `false`. To deklaracja, nie dowód (§5.1).

## Zmiany wymagane w Core (po W5)

1. `tentaflow-core/src/addon/host_functions/ui.rs`, `inspect_member`, gałąź `PanelShell`:
   `validate_shell` wywołuje `check_client_declarations`, a pola `client` / `client_unavailable`
   wypełnia dopiero `prepare` (ok. linii 1304-1308, `match policy.client`), więc każda powłoka z
   `Handler::Client` jest dziś odrzucana jako `UnknownClientHandler` -> `unknown_action`
   (`tree_refusal`, ok. 1181). Inspekcja ma walidować drzewo bez sprawdzenia deklaracji klienta, a
   `check_client_declarations(shell, &report)` ma iść w `prepare` PO wypełnieniu pól dla odbiorcy:
   handlery klienta muszą należeć do `client_fns` przyjętego modułu, przy `client_unavailable` są
   dozwolone (K9), bez żadnego z pól - odmowa.
2. Tamże, gałąź `SlotContent` (ok. 1066): `if !report.client_handlers.is_empty() { return
   Err("unknown_action") }` zamienić na sprawdzenie per odbiorca: panel, do którego idzie fragment,
   ma w bieżącej powłoce `client` eksportujący te handlery albo `client_unavailable`; inaczej
   `unknown_action`. Dotyczy też członków `Batch`.
3. Test `client_handlers_are_unknown_actions` (ok. 2873) zastąpić testem nowej reguły (przyjęte z
   modułem eksportującym handler i przy `client_unavailable`, odrzucone bez modułu i dla handlera
   spoza `client_fns`).
4. `tentaflow-core/src/dispatch/ui_channel.rs:121`: `UiPayload::ServerCall` jest dziś odrzucane
   (`declares no server functions`) - wykonanie i `ServerReply` to zakres W5. Przeglądarka oczekuje
   `ServerReply` na correlation id ramki `ServerCall`, statusy jak w `ActionAck`
   (`errorCode`, `retryAfterMs`), `result` tylko przy `ok`.
5. Odmowa wywołania funkcji, której moduł nie może użyć (K9), powinna mieć kod
   `CapabilityNotGranted` (0x1402) albo `UnknownAction` (0x1305) przy statusie `rejected` -
   przeglądarka mapuje je na `ServerOutcome::Unavailable`.
6. `dispatch/addon_client.rs` (już istnieje) zostaje bez zmian: przeglądarka przyjmuje ostatni
   fragment również jako ciało końca strumienia, a odmowę jako błąd strumienia.

## Czego nie dało się sprawdzić

- Przebieg end-to-end z prawdziwym modułem klienta wymaga W5 (wykonanie `ServerCall` w Core),
  zmian 1-3 powyżej (dziś Core odrzuca każdą powłokę i fragment z `Handler::Client`) oraz addonu
  dołączonego z sekcją `[client]` (żadnego jeszcze nie ma). Zablokowane: pobranie modułu z
  prawdziwego węzła, `ServerReply` z prawdziwego toru, pomiar §2.9 na żywym panelu, test
  Playwright. Reszta jest sprawdzona na kontrakcie drutu: prawdziwe artefakty walidatora i kodeka,
  wektory złote z `vectors.txt` oraz moduły klienta budowane w teście bajt po bajcie z tym samym ABI
  co eksport SDK (handler z wywołaniem serwera, pętla instrumentacji paliwa, `memory.grow`,
  `unreachable`).

## Testy

- `www/js/sdk-runtime/client-host.test.js` (nowy, 14 testów): tabela `ServerReply` ->
  `ServerOutcome`; granica zapisu stanu K11; render / `run_local` wobec slotów klienta, epoki i
  lustra `declared_actions` (akcja dostępna dopiero po fragmencie serwera, nigdy z fragmentu
  klienta); SHA-256 i `wire_rev` (brak, podwójna, inna); paliwo (efekty odcinka nie stosowane);
  pamięć; 3 x 50 ms; K14: błąd `init` z kolejką zdarzeń, resync w trakcie kompilacji, odpowiedź po
  porzuceniu przez strażnika, funkcja `stream` > 30 s bez przedwczesnego porzucenia,
  `server_call_drop` przed odpowiedzią, pułapka z zadaniem w locie, utrata połączenia. Zegary
  mockowane (`setTimeout`, `performance.now`).
- `www/js/modules/addon-app.test.js` (+3): `ServerReply` rozlicza wywołanie po correlation id, a
  odpowiedź porzuconego nie trafia nigdzie; reset kolekcji 10 000 elementów w trakcie ładowania
  modułu zastosowany bez resyncu; termin ack akcji toru `stream` 150 s, innych 30 s.
- `tentaflow-ui-validate-wasm` (Rust, 2): każde pole ścieżki stanu schematu sklasyfikowane w K11,
  każde pole `*_action_id` raportowane przez walk.
- Wyniki: `client-host.test.js` 14/14, wybrane pliki (addon-app, local-actions, state-store,
  action-perf, client-host, ui-golden-vectors) 212/212, pełne `npm test` 995/996 - jedyny błąd to
  znany wcześniejszy `js/modules/tentanas/format.test.js`. `cargo test -p tentaflow-ui-validate-wasm
  --lib` 2/2, `cargo check` obu skrzynek wasm czysty, `cargo clippy` bez ostrzeżeń w nowej skrzynce,
  `scripts/check-wasm-size.sh` w budżecie, `scripts/check-cargo-workspace.py` poprawny.

## Przegląd Astry

Wszystkie dziesięć uwag sprawdzone na kodzie; wszystkie potwierdzone i poprawione, żadna nie
odrzucona. Każdy realny błąd ma jeden test regresji.

1. **`collection_query` ignorował `CollectionField`** - poprawione. Warunki rozwiązywane są przez
   `resolveBindRef` na `renderStore()` hosta (magazyn renderera z kontekstem kolekcji panelu), tak
   jak w `List`. Test: `collection_query resolves a CollectionField condition like a List does`
   (prawdziwy rejestr kolekcji, `createStoreScope`, kodek; wynik ma jeden element).
2. **Walidator przyjmował niezadeklarowany szablon i kolekcję** - poprawione w
   `tentaflow-ui-validate-wasm`: `ClientPanel` trzyma `templates[].id` i `collections[].id` własnej
   powłoki i odrzuca fragment, którego `template_refs` / `collection_refs` wychodzą poza nie (jak
   `template_not_declared` / `collection_not_declared` w Core). Test: rozszerzony test renderu
   (wektor `list_horizontal` z szablonem `tab`, `Text` z `bind_ref_collection_count` dla `notes`).
3. **`Confirm -> Client` brał `include_state` po potwierdzeniu** - poprawione w
   `local-actions.js`: wartości handlerów `Client` pod `Confirm.then` są brane przy kliknięciu, a
   `run()` zapamiętuje `clientToken()`. `ClientCode` podbija token przy każdej nowej powłoce i
   końcu epoki, a `dispatch` z innym tokenem odrzuca zdarzenie (log `info`, bez toastu). Test:
   `Confirm -> Client sends the values of the click, and never to the module of a later shell`
   (`local-actions.test.js`). Handlery `Backend`/`Both` pod `Confirm` zostały bez zmian - to
   zachowanie sprzed W8, poza zakresem.
4. **Utrata połączenia zostawiała instancję** - poprawione: zdarzenie cyklu życia
   `disconnected` kończy epokę modułu (`epochEnded`: instancja, zegary, obserwacje, wywołania w
   locie), a ponowne otwarcie po `open` startuje go od nowa z nową powłoką. Test: `a lost
   connection ends the client instance before the panel reopens`.
5. **Błąd zapisu ramki `ServerCall`** - poprawione: `BinaryWsClient.sendOnce` wysyła tylko przez
   otwarty transport i zwraca odrzucenie, nigdy nie trafia do `outbox`; `sendRequestFrame(...,
   { once: true })` używane przez `sendServerCall` kończy wywołanie od razu jako `Disconnected`.
   Wspólny test z p. 8.
6. **Niedokończone pobranie zostawało we współdzielonej mapie** - poprawione: pobranie ma termin
   `CLIENT_MODULE_DOWNLOAD_MS` (60 s) i kończy się błędem `fetch` także przy zmianie sesji
   (`ApiBinary.onSessionChange`); odrzucony wpis znika z mapy po SHA-256, więc następne ładowanie
   pobiera od nowa. Test: `a stalled download fails at its deadline, a session change ends one, and
   neither stays shared`.
7. **`server_call` w `init` zostawał `queued`** - wybrane: efekty `init` (wywołania, zegary,
   obserwacje) stosowane są dopiero po udanym `init`, po przejściu w `ready`, więc wywołanie
   wychodzi; nieudany `init` nie zostawia nic. Test: `a server call made by init is sent once init
   succeeded`.
8. **Nieczytelna odpowiedź kończyła się `Disconnected`** - poprawione: `handleEnvelope` dostaje
   correlation id ramki i przy błędzie dekodowania kończy odpowiadające wywołanie jako `Protocol`.
   Test: `a server call ends at once as Disconnected when the frame cannot leave, and as Protocol
   when its reply cannot be read`.
9. **Termin ack z bieżącego handlera** - poprawione: kodek (`tentaflow-protocol-wasm`) dokłada do
   `PanelShell` i `SlotContent` mapę `actionLanes` (akcja -> tor, ostatnia deklaracja wygrywa, jak
   `ActionCollector` w Core); `addon-app.js` zastępuje ją przy powłoce, rozszerza przy każdym
   fragmencie bieżącej epoki (także nieprzyjętym do slotu) i bierze z niej termin ack, a tor
   handlera tylko gdy akcji brak w mapie. Test: rozszerzony test terminu ack (powłoka deklaruje
   `stream`, handler mówi `serial`, ack czeka 150 s).
10. **Obserwacja nadpisująca własną ścieżkę** - poprawione: po `MAX_CHAINED_WATCH_WAKES` (16)
    budzeniach z rzędu w mikrozadaniach następne czeka na pętlę zdarzeń (`setTimeout 0`), a
    licznik się zeruje. Test: `a watch rewriting its own path yields to the event loop`.

Poza uwagami:
- Harness `client-host.test.js` czekał na start instancji stałą liczbą obrotów pętli; przy
  obciążeniu kompilacja trwała dłużej i test `server_call_drop` bywał niestabilny. Teraz czeka na
  wyjście ze stanów ładowania (`world.loaded()`).
- Obserwacja, nie poprawka (nie mój plik i nie W8): bliźniak wasm2js kodeka (`wasm-fallback.js`)
  przekształca i64 tylko w eksportach, nie w importach, więc rzutowanie `U64 -> Externref`
  rzuca `Cannot convert 1 to a BigInt` przy każdej liczbie całkowitej dekodowanej na bliźniaku
  (tryb Lockdown w iOS). W Node testy też jadą na bliźniaku, bo `codec.js` inicjuje się przez
  `fetch`, który tam nie działa.

Wyniki po poprawkach: `client-host.test.js` 18/18, `local-actions.test.js` 19/19,
`addon-app.test.js` 141/141, `binary-ws-client.reconnect.test.js` 6/6; razem z `state-store`,
`action-perf`, `ui-golden-vectors`, `ui-envelope-wire`, `ui-limits` 195/195. Pełne `npm test`
1002/1003 - jedyny błąd to znany `js/modules/tentanas/format.test.js`. `cargo test -p
tentaflow-ui-validate-wasm --lib` 2/2, `cargo clippy` obu skrzynek wasm bez nowych ostrzeżeń,
`scripts/check-wasm-size.sh`: kodek 1530 KB / 418 KB gzip (budżet 1536 / 420; mapa `actionLanes`
liczona tym samym przejściem co sprawdzenie pól wymaganych, żeby walker nie był
monomorfizowany drugi raz - osobny wizytor dawał 1537 KB), walidator 778 KB / 239 KB gzip.

Zmienione w tej rundzie: `tentaflow-ui-validate-wasm/src/lib.rs` (oraz `cargo fmt` całej
skrzynki), `tentaflow-protocol-wasm/src/lib.rs` (`TreeScan` zamiast `RequiredFields`),
`tentaflow-core/www/js/protocol/binary-ws-client.js` (`sendOnce`),
`tentaflow-core/www/js/sdk-runtime/{client-host.js,client-imports.js,client-limits.js,client-module-loader.js,local-actions.js}`,
`tentaflow-core/www/js/modules/addon-app.js`, testy `client-host.test.js`,
`local-actions.test.js`, `addon-app.test.js`, wygenerowane glue obu wasm.

### Weryfikacja poprawek (druga runda Astry)

Wszystkie siedem punktów potwierdzone i poprawione, żadna zmiana w Core nie jest potrzebna.

- **A (p. 8 nie działał).** Kolejka wyjściowa Core wysyła `UiChannelEnvelope` z zewnętrznym
  `correlation_id = 0`, więc mój test szedł inną drogą. `addon-app.js` czyta teraz `correlation_id`
  (klucz 3) z nagłówka CBOR wewnętrznej koperty, bez dekodowania ładunku (`envelopeCorrelation`),
  i kończy wywołanie jako `Protocol`. Test idzie przez nasłuch niezamówionych ramek z
  `correlationId: 0`.
- **B.** Debounce odpalony podczas uzgadniania nowego połączenia (`client.connected` już `true`,
  nowej powłoki jeszcze nie ma) wysyłał zapis pod starą epoką. `disconnected` ustawia
  `s.connectionLost`, który zdejmuje dopiero przyjęta powłoka. Do tego czasu akcje nie wychodzą,
  debounce jest wstrzymywany w `heldActions` i wysyłany raz pod nową epoką. Panel nie staje się
  bezczynny, więc edycja offline działa jak dotąd. Test: istniejący test wstrzymanej edycji
  rozszerzony o naciśnięcie klawisza w trakcie uzgadniania.
- **C.** Utrata połączenia odrzuca wszystkie żądania przed zdarzeniem `disconnected`. Odrzucenie
  `ServerCall` przy `client.connected === false` traktowane jest jako utrata połączenia: moduł
  kończy się najpierw i porzuca swoje wywołania, więc żadne go nie budzi. Pojedynczy nieudany zapis
  przy żywym połączeniu nadal daje `Disconnected`. Test: `onFailure` widzi instancję już
  `destroyed`.
- **D.** `Debounce` bierze wartości `include_state` przez `withCapturedState`, więc zostają te
  zebrane przez zewnętrzny `Confirm` przy kliknięciu. Test: wariant `Confirm -> Debounce ->
  Client` w teście `Confirm -> Client`.
- **E.** Wynik akcji (`on_failure.custom`) uruchamiany jest z tokenem przebiegu, który ją wysłał
  (`run(..., { clientToken })`). Test: `a failure handler of an action runs under the token of
  the run that sent it`.
- **F.** Stały limit 60 s zastąpiony limitem bezczynności `CLIENT_MODULE_IDLE_MS` (60 s),
  odnawianym po każdym fragmencie, który dokłada bajty. Spec nie przewiduje limitu całkowitego,
  więc go nie ma. Test: pięć fragmentów co 40 s (razem 200 s) kończy się sukcesem, 60 s ciszy -
  błędem `fetch`.
- **G.** Kodek zwraca `actionLanes` jako `Map` (wcześniej zwykły obiekt, w którym `__proto__`
  ustawiał prototyp). Test w `ui-envelope-wire.test.js` na prawdziwym kodeku, z akcją
  `__proto__`.

Każdy test regresji dla A, B i C sprawdzony przez cofnięcie poprawki (trzy testy padają, po
przywróceniu wszystkie przechodzą). Wyniki: `client-host.test.js` 18/18, `local-actions.test.js`
20/20, `addon-app.test.js` 141/141, `ui-envelope-wire.test.js` 6/6,
`binary-ws-client.reconnect.test.js` 6/6, `ui-limits.test.js` 2/2; pełne `npm test` 1004/1005 - jedyny błąd to znany `js/modules/tentanas/format.test.js`.
Rozmiary: kodek 1530 KB / 418 KB gzip (budżet 1536 / 420), walidator 778 KB / 239 KB gzip.
Zmienione: `tentaflow-protocol-wasm/src/lib.rs`, `www/js/modules/addon-app.js`,
`www/js/sdk-runtime/{local-actions.js,client-module-loader.js,client-limits.js}`, testy
`addon-app.test.js`, `local-actions.test.js`, `client-host.test.js`,
`www/js/protocol/ui-envelope-wire.test.js`, wygenerowane glue kodeka.

### Trzecia runda Astry

Cztery zgłoszone błędy potwierdzone i poprawione, bez zmian w Core i w wasm (rozmiary bez zmian:
kodek 1530 KB / 418 KB gzip, walidator 778 KB / 239 KB gzip).

1. **Wstrzymana i czekająca edycja tego samego handlera wychodziły obie.** `sendHeldActions`
   najpierw odpala do wstrzymania czekające Debounce, których `then` sięga wstrzymanego handlera
   (`LocalActionExecutor.flush(handlers)`), więc nowsza edycja zastępuje starszą (z
   `include_state` swojego wyzwalacza), a handler wychodzi raz. Inne czekające Debounce zostają
   przy swoich timerach. Test: rozszerzony test wstrzymanej edycji (edycja czekająca w chwili
   powłoki, potem jej timer nie wysyła nic).
2. **`Sequence[Confirm(Noop), Client]` brał wartości po dialogu.** `run()` pobiera
   `include_state` wszystkich handlerów `Client` osiągalnych w przebiegu przed pierwszym
   czekaniem (Sequence, Conditional, Confirm, Debounce, `on_failure`), a wynik akcji dostaje
   wartości i token przebiegu, który ją wysłał. Osobne pobranie w `Confirm` usunięte, bo stało się
   zbędne. Debounce dalej pobiera przy wyzwoleniu tylko to, czego przebieg jeszcze nie ma
   (handlery `Backend`/`Both`). Testy: wariant Sequence w teście `Client`, wartości w teście
   `on_failure`.
3. **Nieczytelna koperta.** `envelopeHeader` czyta z nagłówka `msg_id`, `correlation_id`, tag
   ładunku i początkowe pola ciała (`addon_id`, `panel_id`, `panel_epoch`), bez reszty ciała.
   Rozpoznawany jest tylko `ServerReply`: liczy się w kolejności strumienia (brak luki i
   resyncu), a wywołanie kończy się jako `Protocol` tylko przy zgodnym addonie, panelu i epoce,
   jeśli da się je odczytać. Każdy inny nieczytelny komunikat (np. `SlotContent` z tą samą
   korelacją) nie kończy wywołania i zostawia lukę, bo panel stracił treść i następny komunikat
   ma go odbudować. Nagłówek sprawdzony na prawdziwej kopercie z `ui-envelope-wire.test.js`
   (msg_id 7, korelacja 41, tag 0x0131, `a`/`p`, epoka 3).
4. **Klik po utracie połączenia.** `ClientCode` pamięta, że powłoka na ekranie deklaruje moduł
   (`declared`); bez instancji zdarzenie `Client` daje `addon.client_unavailable` (raz na panel,
   jak przy K9) aż do nowej powłoki. Test w `client-host.test.js`.

Sąsiednie ścieżki sprawdzone przy tej rundzie:
- Scalanie (1): flush na opuszczenie panelu i `flush_debounce` w trakcie wstrzymania wpadają do
  `heldActions` (najnowsza wygrywa), `then` jako Sequence z handlerem wewnątrz jest wykrywany.
- Pobranie wartości (2): skróty, paleta i `ctx.run` idą przez `run()`; `Debounce` i flush dostają
  kontekst przebiegu; wynik akcji (`on_failure.custom`, także przy twardym limicie) ma token i
  wartości źródła.
- Nagłówek (3): nieczytelny `ActionAck` lub `Batch` nie jest rozpoznawany, więc zostawia lukę i
  następny komunikat robi resync, który zamyka oczekujące acki i wywołania (jak dotąd).
  Poprawny `ServerReply` starszej epoki nie trafia w żadne wywołanie, bo koniec epoki je porzuca.
- Powiadomienie (4): resync i `PanelReset` czynią panel bezczynnym, więc tam kliknięcie nie
  dochodzi; instancja `failed`/`trapped` ma już własne powiadomienia; powłoka bez modułu po
  powłoce z modułem kasuje `declared`.

Każdy z czterech testów regresji sprawdzony przez cofnięcie poprawki (pada), po przywróceniu
przechodzi. Wyniki: `client-host.test.js` 19/19, `local-actions.test.js` 20/20,
`addon-app.test.js` 141/141, `ui-envelope-wire.test.js` 6/6, `ui-limits.test.js` 2/2; pełne
`npm test` 1005/1006 - jedyny błąd to znany `js/modules/tentanas/format.test.js`. Zmienione:
`www/js/modules/addon-app.js`, `www/js/sdk-runtime/{local-actions.js,client-host.js}`, testy
`addon-app.test.js`, `local-actions.test.js`, `client-host.test.js`.

### Czwarta runda Astry

1. **Zagnieżdżony Debounce.** `_flushDebounces` działa w rundach: Debounce uruchomiony przez
   `then` spłukiwanego (także głębiej) jest spłukiwany w tym samym wywołaniu, aż nic pasującego
   nie czeka, bez założenia o głębokości. Każdy węzeł spłukiwany jest raz na wywołanie (gwarancja
   końca). Dotyczy też flusha przy opuszczeniu panelu i `flush_debounce`. Test:
   `Debounce(Debounce(Backend))` wychodzi raz, od razu.
2. **Regres `on_failure`.** Do przebiegu wyniku trafiają tylko wartości handlerów `Client` i
   token; handlery `Backend`/`Both` czytają stan bieżący jak w zwykłym przebiegu. Test: Debounce
   z `on_failure` -> `Sequence[SetState x=new, Backend include x]` nie niesie wartości `old`.
3. **Przycięty `ServerReply`.** Odpowiedź jest rozpoznana tylko z kompletną tożsamością
   (`addon_id`, `panel_id`, `panel_epoch`) i tylko przy zgodności z panelem i jego epoką kończy
   wywołanie; inaczej zostaje luką jak każdy nierozpoznany komunikat. Test: koperty ucięte tuż po
   tagu i przed epoką nie kończą wywołania.

Każdy test sprawdzony przez cofnięcie poprawki (pada). Wyniki: `local-actions.test.js` 22/22,
`addon-app.test.js` 141/141, `client-host.test.js` 19/19; pełne `npm test`: 1007/1008, jedyny błąd to znany `js/modules/tentanas/format.test.js`.
Zmienione: `www/js/sdk-runtime/local-actions.js`, `www/js/modules/addon-app.js`, testy
`local-actions.test.js`, `addon-app.test.js`. Wasm bez zmian.

### Piąta runda Astry

1. **Zagnieżdżony Debounce z dwiema edycjami.** Gdy wewnętrzny Debounce czekał z edycją B, a
   zewnętrzny z nowszą C, flush wysyłał B, a C zostawało na timerze (przy opuszczeniu panelu
   ginęło). `_flushDebounces` bierze teraz zawsze najbardziej zewnętrzny czekający Debounce
   (taki, do którego nie prowadzi `then` innego czekającego): jego `then` przezbraja wewnętrzny
   nowszą edycją (zastępując starszą), a ten wychodzi raz, z C. Cykl: pierwszy z listy; węzeł
   nadal wykonuje się raz na wywołanie, więc samoprzezbrojenie nie zapętla. Opuszczenie panelu
   zachowuje się jak dla pojedynczego Debounce: wysyła, a bez połączenia nie trzyma i pokazuje
   `addon.edit_not_saved`. Test (`addon-app.test.js`): A wstrzymane offline, B w wewnętrznym,
   C w zewnętrznym; po ponownym połączeniu jedna wysyłka z C i nic później z timera; potem B/C
   jeszcze raz i opuszczenie panelu: jedna wysyłka z C, bez komunikatu o niezapisaniu.
2. **Luka po obcym `ServerReply`.** Porównanie `addon_id`/`panel_id`/`panel_epoch` odbywa się
   przed `checkSequence`, więc nierozpoznana odpowiedź (inny panel lub epoka) nie zabiera
   `msg_id`, a następny komunikat jest luką i wywołuje resync. Test rozszerzony: pełna odpowiedź
   z epoką 8 na oczekiwanym `msg_id` nie kończy wywołania, a kolejny komunikat otwiera panel
   ponownie.

Oba testy sprawdzone przez cofnięcie poprawki (padają). Wyniki: `addon-app.test.js` 142/142,
`local-actions.test.js` 22/22, `client-host.test.js` 19/19; pełne `npm test`: 1008/1009,
jedyny błąd to znany `js/modules/tentanas/format.test.js` (w jednym z przebiegów dodatkowo
`collection-store.test.js` "performance: 10 000 items in 30 ms" - pomiar zegarowy pod
obciążeniem, 57 ms; osobno 3/3, ponowny pełny przebieg czysty). Zmienione:
`www/js/sdk-runtime/local-actions.js`, `www/js/modules/addon-app.js`, `addon-app.test.js`.
Wasm bez zmian.

### Szósta runda Astry

Dwa niezależne zewnętrzne Debounce (A, B) prowadzące do jednego wewnętrznego: po A(1) -> B(2) ->
A(3) wychodziło 2, bo `Map.set` zachowuje pierwotną pozycję klucza. `_debounce` usuwa
przezbrajany węzeł przed ponownym `set`, więc kolejność mapy to kolejność uzbrojenia i flush
uruchamia ostatnio uzbrojony zewnętrzny Debounce na końcu; po ponownym połączeniu i przy
opuszczeniu panelu wychodzi raz 3. Test zagnieżdżonego Debounce rozszerzony o tę sekwencję w obu
ścieżkach (bez poprawki pada z `['2']`).

### Poprawka zapasowego kodeka JS

Bliźniak wasm2js (`wasm_glue_asm.js`, używany bez WebAssembly, np. iOS Lockdown Mode, i w testach
Node) obniża każdy i64 do pary i32 po obu stronach granicy modułu, a `js/wasm-fallback.js`
odwracał to tylko dla eksportów. Importy glue z parametrem i64 (rzutowania `I64 -> Externref`,
`U64 -> Externref`) dostawały dwie liczby zamiast BigInt: u64 rzucał
`Cannot convert 1 to a BigInt`, a i64 po cichu tracił górne słowo (-2^60 dawało 0). Poprawka:
`tentaflow-core/build.rs` (generator bliźniaka; wynik jest ignorowany przez Git) zapisuje obok
`i64Results` także `i64Imports` (moduł, nazwa, typy parametrów i wyniku z `wasm-dis`), a
`wasm-fallback.js` opakowuje te importy: składa pary (low, high) w BigInt ze znakiem jak silnik
dla prawdziwego modułu, a wynik i64 importu obniża i oddaje górne słowo przez `env.getTempRet0`.
Test `wasm-fallback.test.js` (rozszerzony) porównuje bliźniaka z natywnym wasm na tych samych
bajtach: 1, -5, 2^53+1, -2^60, 2^64-1 przez `decodeUiPatchOps` oraz u64 w kopercie w obu
kierunkach; bez poprawki pada z `Cannot convert 1 to a BigInt`. Pełne `npm test`: 1011/1012,
jedyny błąd to znany `tentanas/format.test.js`; żaden test działający dotąd na bliźniaku nie
zmienił wyniku. Uwaga: natywny `decodeUiPatchOps` (i `value_to_js` dla wartości stanu UI)
zwraca BigInt dla każdej liczby całkowitej, także 1, a nie Number do 2^53-1; bliźniak robi
teraz dokładnie to samo, a zmiana tej reguły należy do crate'u wasm, poza tym zakresem.

Po przeglądzie Astry: sygnatury i64 czyta teraz `wasmparser` z sekcji typów, importów, funkcji i
eksportów modułu (zamiast tekstu `wasm-dis`, którego brak dawał puste metadane i zepsutego
bliźniaka); nieczytelny moduł lub wielowartościowy wynik z i64 usuwa bliźniaka z ostrzeżeniem
cargo zamiast zapisać błędny. Regeneracja dała bajtowo te same metadane. `wasm-fallback.js` dokleja
`setTempRet0`/`getTempRet0` do własnych importów `env` modułu zamiast je zastępować; nowy test z
syntetycznym `env.calc` bez poprawki pada z `calc is not a function`. Pełne `npm test`:
1012/1013, jedyny błąd to znany `tentanas/format.test.js`.

## Pliki

Nowe: `tentaflow-ui-validate-wasm/{Cargo.toml,src/lib.rs,src/k11.rs,src/js_value.rs}`,
`tentaflow-core/www/js/sdk-runtime/{client-host.js,client-imports.js,client-limits.js,client-module-loader.js,client-host.test.js}`.
Zmienione: `Cargo.toml`, `.gitignore`, `CLAUDE.md`, `scripts/check-wasm-size.sh`,
`scripts/check-cargo-workspace.py`, `tentaflow-core/build.rs`,
`tentaflow-protocol-wasm/src/{lib.rs,ui_plan.rs}`,
`tentaflow-core/www/js/protocol/{codec.js,requests.js,binary-ws-client.js}`,
`tentaflow-core/www/js/sdk-runtime/{local-actions.js,local-actions.test.js,action-perf.js,state-store.js,bind-resolver.js}`,
`tentaflow-core/www/js/modules/{addon-app.js,addon-app.test.js}`, `tentaflow-core/www/i18n/*.json`.
