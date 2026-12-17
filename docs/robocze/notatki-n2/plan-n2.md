# N2 - rozpoznanie kodu i podział na pakiety (2026-12-08)

Dokument roboczy etapu N2 planu `docs/NOTATKI_PLAN.md`. Pakiety czytają go jako wspólny kontrakt.
Decyzje właściciela są na końcu (sekcja D). Ścieżki względem korzenia repo; numery linii orientacyjne -
szukaj po nazwach.

## A.0 Rozjazdy plan / kod i przyjęte poprawki planu

| # | Plan / [B] zakłada | Kod | Przyjęta zmiana |
|---|---|---|---|
| G1 | Przeglądarka stosuje `Command` | Przeglądarka nie obsługuje `Command` (brak tagu 0x0140 w `addon-app.js`, `initial_commands` ignorowane, `tentaflow-protocol-wasm` dekoduje Command do pustego obiektu) | Wykonawca akcji lokalnych obsługuje też odpowiadające warianty `Command` (ShowModal, HideModal, Focus, Scroll, Copy, Confirm, Toast, ResetForm); protocol-wasm rzutuje `Command` |
| G2 | Core sprawdza zdolności lokalne ([B] §8.2 reg. 11) | `LocalCapability { Clipboard, Download, NavigateExternal, FormReset }` to nazwy Commandów; PanelShell rejestruje `HashSet::new()`; `Handler::validate()` nigdy nie wołane w Core | Zamiana enuma w miejscu na 17 wariantów `LocalAction`; typowany obchód drzewa egzekwujący limity, zdolności i korzenie ścieżek |
| G3 | `initial_state` nie pisze w zastrzeżone korzenie | Gałąź PanelShell w `prepare` nie woła `check_writable` dla `initial_state` | Naprawa w N2 razem z `__ui` |
| G4 | `Both` na istniejącym mechanizmie optymistycznym | `setLocalEdit` obsługuje tylko `set` na istniejącym rodzicu; `eventDispatcher.emit` ignoruje `optimistic` i `on_failure` | `Both.optimistic` ograniczone w N2 do `set`, `delete`, `merge_map` (walidator odrzuca operacje tablicowe); oczekujące edycje uogólnione do "operacja + migawka serwerowa dotkniętej ścieżki" |
| G5 | SetState i pokrewne tylko w `__draft`/`__optimistic` | Brak `__ui` w spec, Core i przeglądarce | `__ui` dozwolony korzeń lokalny i zabroniony dla addonu ([B] §8.3, §10.3.1) |
| G6 | Segment ścieżki względny do elementu | `PathSegment` ma tylko `key`/`index` | Zastrzeżony pierwszy klucz `__item` zamiast nowego rodzaju segmentu |
| G7 | Rejestr szablonów w `PanelShell` | `List.item_template_id`, `TabItem.content_template_id`, `Table.expanded_row_template_id` istnieją, nikt nie definiuje szablonów | Jeden rejestr `PanelShell.templates` dla wszystkich trzech pól i `ColumnRender::CustomTemplate` |
| G8 | Lista 10 000 wierszy | `tf-list` bez wirtualizacji; limity [B] §9 ogłaszane, nieegzekwowane | Osobny komunikat kolekcji w porcjach do ok. 1 MB; tryb wirtualny w `tf-list` (reguła 7), bez nowego prymitywu |
| G9 | `since_seq` | Resync wyrzuca cały magazyn; `PanelOpenContext` bez kursora | Kolekcje we własnej partycji przeżywającej shell (jak `__ui`); `PanelOpenContext` dostaje `#[n(8)] collection_cursors` |
| G10 | Tablica składania diakrytyków w spec | Brak | Tablica w crate spec (no_std); przeglądarka czyta ją raz przez getter protocol-wasm `foldTable()`, bez drugiej kopii |
| G11 | `Split`, `Tabs`, `Tree` ze stanem w `__ui` | `Split` bez ścieżki rozmiaru | `Split.size_path: Option<StatePath>` |
| G12 | `workspace` przez mechanizm `tf-screen` | Mechanizm to reguła CSS `.main:has(tf-screen)`; `tf-screen` przewija ciało | Powłoka workspace owinięta w `tf-screen`, przewijają panele addonu; bez drugiej reguły `.main:has(...)` |
| G13 | Tryb skupienia zwija pasek i przywraca stan | `sidebar-shell.js setCollapsed` zawsze zapisuje preferencję | Nietrwałe nadpisanie `setOverride(bool|null)`; addon prosi o skupienie zastrzeżoną ścieżką `["__ui","__focus_mode"]` |
| G14 | i18n: `t(klucz)` w przeglądarce | Brak mechanizmu; paczka to manifest + migracje + dokumenty | `BindRef::I18n { key, args }`; tabele `i18n/<locale>.json` w paczce, liczone do `bundle_hash`; Core dołącza tabelę dla locale z `PanelOpen` do shella (`PanelShell.i18n`) |
| G15 | - | SDK Rust reeksportuje typy spec; 83 literały `Handler::Backend/Both {`; dekoder odrzuca nieznane klucze | Mechaniczna poprawka literałów w pakiecie spec; `include_state` kodowane tylko gdy niepuste (bajty bez zmian) |
| G16 | Twardy limit 2 s | `UI_HANDLER_BUDGET` tylko mierzy; `call_ui_action` bez epoch deadline (mechanizm istnieje: `set_call_epoch_deadline`); pułapka epoki nie działa w blokującym wywołaniu hosta; mobile (wasmi) bez pułapki czasowej; `run_own_tool` działa jako system | Decyzja D1 poniżej; tylko desktop |
| G17 | Pełna lista skrótów w N2 (§9.2) | Brak rejestru skrótów | `PanelShell.shortcuts` (akord + Handler) i biała lista akordów testowana w trzech przeglądarkach; dostawcy palety w N3 |
| G18 | Pięć addonów | Jest szósty, `hello-dotnet` (C#) | W zakresie kompilacji i regresji |

## A.1-A.9 Stan per punkt (skrót)

- **A.1 Wykonawca LocalAction i `Both`**: typy, limity i `validate()` w `tentaflow-sdk-spec/src/protocol/ui/handler.rs`; rzutowanie JS w `tentaflow-protocol-wasm/src/lib.rs` (`handler_to_js`, `local_action_to_js`). Brakuje: obsługi `local` w `addon-app.js eventDispatcher.emit` i `data-table-renderer.js`; pól `local_action` w `SidebarItem`/`BreadcrumbItem` (`layout-sidebar-tabs-renderer.js`); wykonawców Debounce, Confirm (`tf-modal`), Validate, Sequence, Conditional; FailurePolicy Toast/Custom. Akcja lokalna bierze numer intencji (`client.nextCorrelationId()` + `freshness.recordIntent`).
- **A.2 Bramka zdolności**: `declared_local_capabilities` w `PanelOwnership`; brakuje parsowania `local_capabilities` w manifeście (`addon/lifecycle.rs`), zatwierdzania przez administratora w istniejących zgodach, typowanego obchodu drzewa (dzisiejsze `extract_action_ids_from_value` to obchód wartości bez typów).
- **A.3 `__ui`, `persist`, `include_state`**: spec `PanelShell.ui` (wartości domyślne + lista ścieżek persist), `Handler.{Backend,Both}.include_state`; Core `__ui` w `RESERVED_STATE_ROOTS` i kontrola czterech dróg; przeglądarka osobna partycja `__ui` odporna na migawkę/reset/resync, persist w `localStorage` pod kluczem (serwer, użytkownik, addon, panel); scalanie `include_state` tylko w przeglądarce (`sendAction`).
- **A.4 Kolekcje i rozsyłanie**: `UiPayload::CollectionDelta { collection_id, base_seq, seq, upserts, removes, reset, final_chunk }` poza łańcuchem rewizji (tag 0x0124); `PanelShell.collections`; kursor w `PanelOpenContext`; deskryptor zapytania (warunki łączone "i", klucze sortowania z niejawnym ostatnim `id`, pola tekstowe) jako nowe pola `List` od 7 plus wysokość wiersza; tablica składania; rozsyłanie do listy odbiorców podanej przez addon, przeciętej z połączeniami z otwartym panelem i widocznością addonu. Dziennik zmian zamiast klonowania całego korzenia w `state-store.js`.
- **A.5 Uzgadnianie po `id`**: dziś pozycyjne (`slot-manager.js _reconcile`). Brakuje: dopasowania po `Component.id`, kontroli unikalności `id` rodzeństwa w spec i Core, rejestru `update(prev, next)` w `component-renderer.js`, przesuwania rodzeństwa wokół węzła z fokusem. Zakres: Flex, Stack, Split, Tabs, List, Tree, Sidebar, Input, Textarea, Text, Button.
- **A.6 Workspace i skupienie**: `AddonApplicationSection` (`addon/mod.rs`), parser `lifecycle.rs`, `AppEntryWire` (`tentaflow-protocol/src/message_body.rs`), budowany w `dispatch/handlers.rs`; `app.js` nawiguje z `{ addonId, panelId }`. Brakuje `layout` w manifeście, sekcji, `AppEntryWire` (`#[serde(default)]`) i parametrach routera; po przeładowaniu `addon-app.js` czyta layout z listy aplikacji.
- **A.7 i18n i pomiary**: rozwiązanie `I18n` w `bind-resolver.js`/`component-renderer.js`, liczba mnoga w składni `{count|...}`. K14: `action-perf.js` i panel wydajności dostają rodzaj `local` i znacznik pierwszej interakcji.
- **A.8 Limit twardy**: inwentarz `docs/robocze/notatki-n1/akcje-ponad-2s.md`; rag: `ask-question` (minuty), skany, usuwanie; tentavision: ok. 15 akcji, w tym osadzanie przy renderze `build_storage_status_card`.
- **A.9 Sprawy z N1**: wchłonięte - rezerwa miejsca w kolejce dla akcji zakończenia strumienia (dziś odrzucona przy pełnej kolejce), wyrównanie `COLUMN_RENDERS` ze spec (`checkbox`, `boolean`, `custom_template`). Odłożone - znacznik translatora (pole w Core), odświeżanie panelu powiązań Notatek i drugi klucz sortowania listy Notatek (N3).

## B. Pakiety

Potok schematu: struktury spec → `gen_schema.py` (`schema/data.rs`) → `gen_unions.py` (`schema/data_unions.rs`) → `scripts/gen-rust.sh` (`ui_v1/components_g.rs`) i `scripts/gen-csharp.sh` (`Components.g.cs`). Nowe klucze pól komponentów łamią `www/js/sdk-runtime/renderer-field-keys-parity.test.js`, więc P0 dodaje też jednolinijkowe zmiany zbiorów kluczy w rendererach.

| Pakiet | Agent | Pliki | Treść | Zależy od |
|---|---|---|---|---|
| P0 Spec i wire | programista-rust | spec `protocol/ui/*` (+ nowe `collection.rs`, `fold.rs`), `schema/*`, `scripts/gen_*.py`, `tentaflow-protocol-wasm/src/lib.rs`, `addon-sdk/sdk/src/ui_v1/*`, literały `Handler` w addonach, `docs/ADDON_BINARY_PROTOCOL_v1.md`, `docs/ADDON_UI_COMPONENT_CATALOG_v1.md`, zbiory kluczy w rendererach | `include_state`, `__ui`, ograniczenie `Both.optimistic`, `Handler::validate_paths`, typowany obchód komponentów; `PanelShell` od 7: `ui`, `templates`, `collections`, `i18n`, `shortcuts`; `PanelOpenContext.collection_cursors`; `CollectionDelta`; zapytanie, wysokość wiersza i id kolekcji w `List`; `Split.size_path`; `BindRef::I18n`; `__item`; tablica składania; kontrola `id` rodzeństwa; `ColumnRender`; `scripts/check-wasm-size.sh` | - |
| P1a Core walidacja i routing | programista-rust | `src/addon/host_functions/ui.rs`, `src/addon/ui_session.rs` | `LocalCapability` w miejscu; walidacja zdolności/ścieżek/limitów; `__ui` na czterech drogach + G3; `id` rodzeństwa; szablony per panel; ciągłość `seq` `CollectionDelta` per odbiorca; rozsyłanie do odbiorców; tabela i18n w shellu | P0 |
| P1b Core kolejki, manifest, paczka | programista-rust | `src/dispatch/ui_channel.rs`, `src/dispatch/ui_lanes.rs`, termin wywołania w `src/addon/mod.rs`, `lifecycle.rs`, `permissions.rs`, `tentaflow-protocol/src/message_body.rs` (`AppEntryWire.layout`), `dispatch/handlers.rs` (lista aplikacji), `tentaflow-core/build.rs`, `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md` | Limit twardy (D1); rezerwa dla zakończeń; manifest i zatwierdzanie; ładowanie i18n | P0 |
| P2a Stan w przeglądarce | programista-frontend | `www/js/modules/addon-app.js`, `sdk-runtime/{state-store,ui-freshness,action-perf}.js`, nowe `sdk-runtime/{local-actions,collection-store,collection-query}.js` | Wykonawca, Both/FailurePolicy, intencje akcji lokalnych, `__ui` i persist, `include_state`, dziennik zamiast klonu, partycja kolekcji, kursory, zapytanie i składanie, layout i skupienie, skróty, pomiary lokalne | P0 |
| P2b Renderery | programista-frontend | `sdk-runtime/{slot-manager,component-renderer,bind-resolver,data-list-renderer,data-table-renderer,layout-nav-renderers,layout-containers-renderers,layout-sidebar-tabs-renderer,data-tree-empty-renderer}.js`, `www/js/components/tf-list.js`, `www/css/controls.css` | Uzgadnianie po `id` i fokus; `update()`; `BindSpec.list`/`two_way`; szablony z `__item`; wirtualny `tf-list`; Tabs/Split/Tree lokalnie; `local_action` w polach; `I18n`; `COLUMN_RENDERS` | P0, interfejs `ctx.runLocal(handler, event)` z P2a |
| P2c Powłoka dashboardu | programista-frontend | `www/js/lib/sidebar-shell.js`, `www/js/app.js`, `www/css/style.css`, `www/css/addon-app.css`, nowe `www/js/lib/addon-workspace.js`, `www/i18n/*.json` | CSS workspace przez `tf-screen`, nietrwałe nadpisanie paska | P1b dla `layout` na wire |
| P3 SDK C# | programista-dotnet | `tentaflow-sdk-dotnet/...` | Nowe pola i komunikaty, złote bajty zgodne z Rust; budują się `translator` i `hello-dotnet` | P0 |
| P4a sdk-showcase | programista-rust | `addons/sdk-showcase/*`, `addons/notes/manifest.toml` (tylko `layout`) | Panel demonstracyjny: zakładki lokalne, Split, Tree, modal, persist, kolekcja 10 000 wierszy z zapytaniem, i18n, celowo wolna akcja; Notatki `layout = "workspace"` | P1a, P1b, P2a, P2b |
| P4b Długie akcje | programista-rust | `addons/rag/*`, `addons/tentavision/*` | Przeniesienie wg D1 | P1b |
| P5 E2E | tester-e2e | `tests/e2e/{addon-local-ui,addon-collections,addon-workspace,addon-hard-limit}.spec.js`, rozszerzenia `addon-ordering`/`addon-action-budget` | Sekcja C | P4a, P4b |

Interfejsy do ustalenia przed pracą równoległą: P1a ↔ P1b `addon_i18n(addon_id, locale)`, `approved_local_capabilities(addon_id)`; P2a ↔ P2b `runLocal`, subskrypcja magazynu kolekcji; P2a ↔ P2c `applyWorkspaceLayout(shell, layout)`, `sidebarShell.setOverride`.

## C. Kryteria etapu w Playwright

1. **Zakładki i panele bez ruchu sieciowego**: sdk-showcase, 20 cykli (zakładka, rozwinięcie drzewa, przeciągnięcie Split, modal, pasek, skupienie): 0 ramek akcji addonu i 0 żądań HTTP (ramki pulpitu niezwiązane z addonem, czyli heartbeat i 30-sekundowe odpytywanie liczników paska, nie liczą się); Event Timing p95 ≤ p95 kliknięcia bez skutku + 16 ms (Chromium z kompozycją GPU; korekta 2026-12-09: Event Timing liczy do prezentacji klatki, a w Chromium z GPU już samo kliknięcie bez skutku daje 40-56 ms, rozmycie tła jest drogie tylko w renderowaniu programowym); modal zamknięty lokalnie nie wraca po spóźnionym `SlotShow`; `__ui` z `persist` przeżywa przeładowanie.
2. **Lista 10 000 wierszy**: 5 s przewijania; p95 odstępu klatek ≤ 20 ms, < 1 % klatek > 33 ms, 0 `longtask` > 50 ms; ≤ 120 wierszy w DOM; filtr: wejście do wyniku < 30 ms p95; zmiana jednego wiersza przy przewiniętej liście mutuje jedno poddrzewo; porcje początkowe < 1 MB.
3. **Addon na pełnym ekranie**: Notatki i showcase w 1280×800, 1920×1080, 390×844: padding `.main` 0, prostokąt powłoki = prostokąt `.main`, brak przewijania strony, `padding-bottom` = `env(safe-area-inset-bottom)`, skupienie zwija pasek i przywraca preferencję.

Do tego `addon-ordering.spec.js` z akcjami lokalnymi i dwiema kartami z niezależnym `__ui`, oraz regresja wszystkich sześciu addonów.

## D. Decyzje właściciela (2026-12-08)

1. **Limit 2 s**: twardo poza strumieniem. Kolejki szeregowa i "najnowsza" przerywają akcję po 2 s (pułapka epoki, błąd w potwierdzeniu, odrzucona instancja), kolejka strumieniowa ma limit 120 s; komunikat dla użytkownika: powiadomienie + kod błędu. rag `ask-question` przechodzi na strumień z Core; partie, usuwanie i sondy tentavision na nowe zadania w tle w imieniu użytkownika. Tylko desktop (wasmi bez pułapki czasowej). Egzekwowanie włączone dopiero po P4b.
2. **Zdolności lokalne**: `Confirm` domyślnie, `Copy` za zgodą administratora; zgoda per addon, nie per panel.
3. **Notatki na kolekcjach**: w N3. W N2 wszystko sprawdzane na sdk-showcase; Notatki dostają tylko `layout = "workspace"`.
4. **i18n addonów**: komplet pięciu języków dla addonów wbudowanych (sprawdzany przy budowaniu), angielski jako zapas dla zewnętrznych. Zmiana tłumaczeń zmienia `bundle_hash`.

Przyjęte domyślnie (rekomendacja rozpoznania, bez osobnego pytania): odbiorców kolekcji wskazuje addon, Core przecina ich z otwartymi panelami i widocznością (bez ACL kolekcji w Core, bez rozgłaszania); w N2 `PanelShell.shortcuts` i biała lista akordów, dostawcy palety w N3; sprawy z N1 jak w A.9.

## E. Ryzyka

- 83 literały `Handler` muszą być poprawione w tym samym pakiecie co nowe pole, inaczej workspace się nie zbuduje.
- Stary Core odrzuci `include_state` (nieznany klucz): addon zewnętrzny zbudowany nowym SDK nie zadziała na starym węźle; nowe pola `PanelShell` stary dekoder pominie. Do [B] §12.
- Naprawa G3 i bramka zdolności mogą odrzucić panele, które dziś się renderują: przed scaleniem P1a test przepuszczający każdy panel każdego addonu przez walidator.
- Uzgadnianie po `id` i `update()` zmieniają tożsamość DOM dla wszystkich addonów: renderery bez `update` zostają podmieniane; testy migotania i kolejności muszą być zielone.
- Limit twardy: tentavision renderuje panel z wywołaniem embeddingu; rag `ask-question` i usuwanie padną przed P4b - egzekwowanie dopiero po P4b; pułapka w środku wywołania może zostawić pół-zapis SQL addonu - instancja do odrzucenia; pułapka nie działa w blokującym wywołaniu hosta.
- Dziennik zmian w `state-store.js` dotyka mechanizmu bez cofnięć z N1: `addon-ordering.spec.js` pięć razy.
- Kolekcje i rozsyłanie zwiększają nacisk na kolejki i skrzynkę (1024, przepełnienie = reset): porcje początkowe ograniczone.
- i18n w `bundle_hash` wymusza ponowne zatwierdzenie addonów wbudowanych po aktualizacji.
- Workspace zmienia właściciela przewijania: tylko Notatki i showcase przechodzą na `workspace`.
- Event Timing tylko w Chromium: budżet opóźnienia egzekwowany w Chromium, w WebKit i Firefox liczony.

## P0 - wynik (kontrakt dla kolejnych pakietów)

Wire (bajty bez nowych pól bez zmian; stary dekoder `PanelShell` pomija klucze 7-11):
- `Handler.include_state` (Backend, Both): klucz tekstowy `"include_state"`, tylko gdy niepuste, max 16, wyłącznie `__ui`, odrzucane na handlerze lokalnym.
- `BindRef::I18n { key, args }` (`kind: "i18n"`, `args: I18nArg{0 name, 1 value}`, max 8).
- `PanelShell`: n7 `ui` (`UiDecl{defaults, persist}`), n8 `templates` (`TemplateDecl{id, root}`), n9 `collections` (`CollectionDecl{id, max_items <= 10000}`), n10 `i18n` (`I18nTable{locale, texts}`), n11 `shortcuts` (`ShortcutDecl{chord, handler}`).
- `PanelOpenContext.collection_cursors` n8.
- `UiPayload::CollectionDelta` tag 0x0124 (także w Batch): n0-n2 `addon_id`, `panel_id`, `panel_epoch`, dalej `collection_id`, `base_seq`, `seq`, `upserts`, `removes`, `reset`, `final_chunk`. Core nie przenumerowuje `seq`/`base_seq` (to wersje danych addonu); pilnuje tylko ciągłości per połączenie i przy luce resetuje panel (`ADDON_BINARY_PROTOCOL_v1.md` §6.9). Porcja do `COLLECTION_CHUNK_TARGET_BYTES` (960 KiB) i 4096 elementów.
- `List` 7 `collection_id`, 8 `query`, 9 `row_height_px`; `Split` 10 `size_path` (`__ui`); `TableColumn` 10 `template_id`; `QueryOp` = `eq ne lt lte gt gte in contains prefix`; warunek z wartością null jest wyłączony.
- Zastrzeżone korzenie: `__ui` (pisze tylko klient), `__item` (tylko odczyt, tylko w szablonach).

API dla Core:
- `Handler::validate_paths()`, `LocalAction::validate_paths()` -> `HandlerPathError`; `LocalAction::kind()`; `bind::roots`, `LOCAL_WRITABLE_ROOTS`.
- `walk.rs`: `walk_component`, `walk_handler` z `TreeVisitor`; `validate_tree(root, TreeScope) -> TreeReport` (akcje backendu z torami, rodzaje LocalAction, klucze i18n, odwołania do szablonów i kolekcji; nieznane tagi/pola, duplikaty `id` rodzeństwa, limity, ścieżki, `__item`); `validate_shell(&PanelShell)`.
- `CollectionDelta::validate()`, `continues(cursor)`, `validate_chord()`.
- Składanie znaków: `tentaflow_sdk_spec::fold` (`FOLD_TABLE`, `fold_char`, `fold_into`, `fold`); w protocol-wasm `foldTable()` -> `[[litera, złożone], ...]`.

protocol-wasm: handlery niosą `include_state`; `BindRef` i18n jako `{kind:"i18n", key, args:[{name, value}]}`; `PanelShell` z `initialCommands`, `ui`, `templates`, `collections`, `i18n`, `shortcuts`; `CollectionDelta` z `baseSeq`/`seq` jako Number; `Command` jako `command: {kind, ...pola snake_case}` dla 17 wariantów; `encodeUiPanelOpen(..., cursorsJson)` z `[{collectionId, seq}]`.

`ColumnRender`: źródłem prawdy jest spec - przeglądarka usuwa `link` i `custom`, dodaje `checkbox`, `boolean`, `custom_template` (P2b). Kliknięcie wiersza w szablonie przekazuje identyfikator przez istniejące parametry `item_click` `{id, index}`, nie przez `include_state`.
