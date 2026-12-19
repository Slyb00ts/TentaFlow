# W7 - Przeglądarka: collab i edytor (wynik)

Zakres: SPEC rev 27, wiersz W7 tabeli §10. Bez zmian w plikach Rust, bez commitów.
Wszystkie zmiany w `tentaflow-core/www/`.

## Zmiany per plik

### `js/lib/collab/collab-client.js`
- `open({addonId, panelId, panelEpoch, docId, want}, answer)`: `request_id` ściśle rosnący od 1 na
  połączenie, poniżej 2^31 (powyżej: `transport.renew()` i nowe połączenie), timer 20 s na żądanie
  (`OPEN_TIMEOUT_MS`, §2.6 reguła 6) uzbrajany przy wysłaniu, odpowiedź `{kind:'timeout'}`.
- `opened` / `open_refused` przechwytywane w `route`; `opened`, którego nikt już nie chce (callback
  zwraca false albo żądanie wygasło), dostaje `Leave` + `discard`.
- `leave(handle)`, `discard(handle)` (§2.4 "Zainteresowanie"): ramki porzuconego uchwytu, w tym
  buforowane `Hello` z treścią, są usuwane i odrzucane; `claim` zdejmuje znacznik.
- `connectionChanged`: oczekujące `Open` dostają `{kind:'lost'}`, licznik `request_id` od 1,
  zbiór porzuconych czyszczony. Transport przeglądarki: `renew` = `ApiBinary.reconnectNow()`.

### `js/lib/collab/doc-store.js`
- Trzy wymiary wpisu (§2.5): `shown` (pokazany), `pending` (`holdsPending()`), transport
  (`live` / `opening` / `none`); wersje odłożone (`hasShelved()`, `shelvePending(reason)`).
- Wsteczne ciśnienie: `PENDING_EDIT_MAX_BYTES` 16 MiB, `PENDING_HIDDEN_MAX` 16, wznowienie poniżej
  12 MiB i 12 ukrytych (`PENDING_RESUME_*`), histereza w `entryChanged`; licznik `pendingBytes`
  liczony w `account()` i zgodny po `saved`, `compact`, `refuseSync`, `discardRefused`, `destroy`.
  Wstrzymanie: `editable === false` dla wpisów trybu `doc_id`.
- Tryb `doc_id`: `resolve`, `entryFor`, `watch`/`announce` (edytor i historia czytają ten sam wpis),
  `show`, `hide` (ten sam takt: czyszczenie kursora; czysty wpis = `Leave` + zniszczenie; `pending` =
  `Flush`, `leaveWhenSaved`, zapis szkicu źródła; tylko wersja odłożona = odpięcie uchwytu),
  `panelClosed` (wpisy `pending` przeżywają panel bez uchwytu, przejmuje je następna powłoka
  tego addonu - `unowned`), `unsavedEntries`, `waitSaved(ms)` (czeka na `Saved` aktualizacji Yjs
  ORAZ `Written` szkicu źródła), `endSession` (bezwarunkowe wymazanie).
- Szkic źródła zapisywany przez magazyn (`trySaveDraft`), dopiero gdy nie ma niezapisanych
  aktualizacji Yjs i uchwyt pisze; `unsent` w trybie `doc_id` wraca do edycji (ponowienie po rejoin).
- `closed`: `expired` (i `revoked` w trybie `doc_id`) nie jest martwym końcem; `revoked` odkłada
  niezapisane zmiany; kontroler panelu dostaje `handleClosed`. `docStoreIfStarted()` dla dialogu
  wylogowania. Wpisy `acquire`/`release` (tryb `doc_path`) zachowują dotychczasowe zachowanie
  (odmówiony szkic trzyma uchwyt addonu).

### `js/lib/collab/doc-panel.js` (nowy)
`PanelDocs` - kontroler dokumentów jednego panelu (§2.4-§2.6): zbiór zainteresowania
(pokazany + `pending` tego panelu), `Open` dla dokumentów kolekcji (`writable` != null, `want`
z `writable`), `reissue` (`{doc_ids, nonce}`, nonce 32 hex) dla pozostałych, odczyt mapy
`HandleEntry` (`{handle}`, `{gone}`, `{retry}`) wiązanej z próbą po `nonce` i epoce, stan
`creating` (pierwsze `onActionSent` akcji tworzącej w bieżącej epoce, potem tylko wynik tego
`intent`, limit 30 s, nowa epoka czyści), odzyskanie po reconnect / nowej powłoce (najpierw
pokazany, potem `pending` od najstarszej zmiany, najwyżej 8 `Open` i jedna paczka `reissue`
do 16 id), polityka odmów (`RateLimited` 250/500/1000/2000 ms, `HandleLimit` czeka do 10 s na
zwolnienie uchwytu przez ukryty wpis, `Busy`, `Cancelled` = czekanie na powłokę, `Unavailable` =
niedostępna + odłożenie zmian), `reissue`: `rate_limited` po `retry_after_ms` (do 4 razy),
`error`/`ok` bez wpisu - jedno automatyczne ponowienie po 1 s, potem ręczne; `Closed` przed
`Hello` - jedno ponowienie; brak `Hello` w 20 s - porzucenie; blokada podniesienia (reguła 7);
`access_path`; fazy widoku `empty|loading|live|updating|unavailable|busy|retry`.

### `js/lib/collab/logout-guard.js` (nowy)
`confirmLogout()`: przy niezapisanych zmianach albo wersjach odłożonych `tf-window` w stylu
`confirmDialog` z listą notatek i wyborem "Poczekaj na zapis" (`waitSaved`, do 10 s, aktywne
tylko gdy jest co zapisać przez żywy uchwyt), "Skopiuj treść" (tytuł, treść, wersja odłożona,
szkic źródła), "Porzuć i wyloguj". Zamknięcie okna = brak wylogowania.

### `js/modules/addon-app.js`
- `PANEL_OPEN_TIMEOUT_MS` = 30 s. `abandonOpen`: przy terminie, `teardown` i zastąpieniu
  oczekującego otwarcia (resync, ponowienie) wysyłane jest `PanelClose{panel_epoch: 0,
  open_intent}`, intencja zapominana, a każda spóźniona odpowiedź z tą korelacją (powłoka,
  `PanelError`, komunikaty, `Batch`) ignorowana (`abandonedIntents`).
- Atomowy `Batch` z powłoką (`checkShellBatch`): więcej niż jedna powłoka = odrzucenie; przy
  `awaitingShell` korelacja musi być oczekującą intencją (inaczej pominięcie całości); epoka
  powłoki ponad granicą połączenia (`UiFreshness.admitsShellEpoch`, granica zerowana w
  `beginConnection()`); tymczasowy `StateStore` zasiany `initial_state` jako rewizja 0 (bez
  utrwalonego `__ui`), osobny `UiFreshness`, symulacja kolekcji po deklaracjach nowej powłoki z
  zachowaniem kursorów (`CollectionRegistry.canApplyAll(deltas, decls)`); zatwierdzenie całości
  jako jedna transakcja (`commitPanel`): najpierw powłoka, potem reszta, prawdziwym rendererem i
  prawdziwymi kolekcjami; błąd = przywrócenie poprzedniego panelu i resync (trzecia runda, niżej).
- `PanelError`: skorelowany z inną intencją ignorowany; bez korelacji z kodem `AddonUnloaded`
  (0x1F04) kończy sesję panelu (`ended`: `showError`, bez resync przy reconnect, `PanelDocs.close`
  zamyka czyste wpisy DocStore).
- `ctx.onActionSent(actionId, cb)` (po `s.acks.set`, przed `sendRequestFrame`, z `{intent,
  panelEpoch}`) i `ctx.onActionOutcome(intent, cb)` (ack, `no_ack`, błąd transportu); subskrypcje
  usuwane przy zmianie epoki (`dropPendingAcks`, nowa powłoka). Wynik akcji niesie `retryAfterMs`.
- `PanelDocs` na sesję panelu: `epochEnded` przy resync / nowej powłoce, `shellApplied` po
  powłoce, `close` przy `teardown`; renderer dostaje `ctx.docs`. Opcja `quiet` dla `sendAction`
  wołanego przez `reissue` (bez toastu "nie wysłano").
- `attachPersistence(..., decoded.ui.persistShapes)`.

### `js/sdk-runtime/`
- `state-store.js`: reguła utrwalania §4.6 - `matchesPersistShape` (bool, int z zakresem, enum,
  id wg gramatyki, list bez powtórzeń, records, record, one_of), `attachPersistence(key, paths,
  shapes)` (bez kompletu kształtów nic nie jest utrwalane), odczyt i zapis tylko wartości zgodnych z
  kształtem, niezgodne wartości z magazynu usuwane z przepisaniem, limit 16 KiB na panel (bajty
  UTF-8 serializowanego JSON, klucz razem z ucieczkami), logi bez treści.
- `local-actions.js`: `evaluateCondition` z `equals_path` / `not_equals_path`.
- `ui-freshness.js`: `admitsShellEpoch(epoch)` (ściśle większa epoka) i `noteEpoch`, granica w `beginConnection()`.
- `collection-store.js`: `canApplyAll(deltas, decls)` i wspólny `declarePlan` z `declare`.
- `component-renderer.js`: opcje `docs`, `onActionSent`, `onActionOutcome` w kontekście renderera;
  reguła responsywna dodana w trakcie transakcji jest z niej wycofywana (`onRollback`).
- `apply-transaction.js` (nowy): `runCommit`, `journal`, `onRollback`, `rethrowInCommit`.
- `slot-manager.js`: `unobserve()` (poprzedni panel odstawiony na czas transakcji).
- `specialized-rich-editor-renderer.js`: pola 16-24 (`doc_id`, `writable`, `handles_path`,
  `version_map_path`, `pending_title`, `access_path`, `reissue_action_id`, `creating_path`,
  `create_action_id`), walidacja macierzy §2.1; `writable` jako `collection_field` daje wartość dla
  dowolnego `d` i token uprawnień = obiekt elementu kolekcji; `writable == false` = tylko do odczytu.
- `specialized-doc-history-renderer.js`: pola 2-4, w trybie `doc_id` śledzi wpis edytora przez
  `store.watch` (nigdy nie otwiera własnego), wybrana wersja pod `<version_map_path>.<d>`.

### `js/components/tf-rich-editor.js`, `css/controls.css`
`showView(view)` dla trybu `doc_id`: odpięcie poprzedniego wpisu w tym samym takcie, `pending_title`
w miejscu tytułu do `entry.ready`, komunikaty faz (`loading`, `updating` - tylko do odczytu,
`unavailable`/`busy`/`retry` z przyciskiem "Spróbuj ponownie", wstrzymanie edycji przy
przepełnieniu). Jedna reguła CSS `.tf-rich-editor__title-pending`.

### `js/protocol/api-binary-shim.js`, `js/app.js`
`onAuthRejected`: `notifySessionChanged()` przed usunięciem JWT (koniec sesji DocStore i zapis
`__ui` pod kluczem bieżącego użytkownika). `ApiBinary.jwtSubject()`. `logout()` w `app.js` najpierw
`confirmLogout()`; `clearSession` dopiero po decyzji.

### `i18n/*.json` (5 lokali)
`sdk_runtime.rich_editor_{loading,updating,busy,open_failed,paused,retry}`,
`nav.logout_unsaved_{title,lead,left,saving,untitled,copy,wait,discard,copied,copy_failed}`
(liczba mnoga przez `{count|...}`).

## Testy §2.10 przypisane do W7

| punkt §2.10 | test |
|---|---|
| atomowy `Batch` `PanelShell` + `StateSnapshot`/łata przy `awaitingShell` → bez resync; `initial_state {items: []}` + `StatePatch` 0→1 `append_array`; epoka 1 po restarcie Core przy zapamiętanej 120 | `addon-app.test.js`: "an atomic Batch with the shell opens the panel: initial_state is revision 0, an epoch below the last connection counts" |
| ten sam `Batch` z błędnym drugim elementem albo z obcą intencją → nic nie zatwierdzone | "a shell Batch with a bad member or a foreign intent commits nothing" |
| termin otwarcia 30 s z `PanelClose{open_intent}`, spóźniona powłoka ignorowana | "an open without a shell in 30 s is closed by its intent and its late shell is ignored"; zastąpienie oczekującego otwarcia: zaktualizowany "a PanelReset while awaiting the shell reopens the panel..." |
| `PanelError` skorelowany / `AddonUnloaded` | "a correlated PanelError of another open is ignored; an uncorrelated AddonUnloaded ends the session for good" |
| `onActionSent` / `onActionOutcome` | "ctx.onActionSent fires before the frame leaves; ctx.onActionOutcome hears that call only, with retryAfterMs" |
| regresja reconnect (prawdziwe `UiState`, `StateStore`, `LocalActionExecutor`) | "regression: across a reconnect the spent id gates "new note" through equals_path on the real store and executor" |
| DocStore: zmiana karty zwalnia (`Leave`), powrót otwiera od nowa, `hidden` + `pending` do `Saved` | `lib/collab/doc-panel.test.js`: "a tab switch leaves the clean document..." |
| edycja A, B, utrata połączenia przed `Saved(A)` → A odzyskane i zapisane; brak IndexedDB, Cache API, `localStorage` | "edit A, switch to B, lose the connection before Saved(A)..." |
| reconnect z wieloma `pending`: ≤ 8 `Open`, paczki `reissue` po 16 | "reconnect with many unsaved documents..." |
| `Opened` dla porzuconego `d` → `Leave`, buforowane `Hello` usunięte; powrót przed odpowiedzią → przyjęty | "a handle that answers a request nobody wants any more is left..." |
| powyżej `PENDING_EDIT_MAX_BYTES` edycja wstrzymana, licznik zgodny po `saved` | "too much unsaved: editing pauses past the byte limit..." |
| `reissue`: mapa przed `Hello` i odwrotnie → `live`; spóźniony wpis poprzedniego `nonce` nie zastępuje | "reissue: map before Hello and Hello before map end live..." |
| `reissue`: `rate_limited` po `retry_after_ms`, `error` jedno ponowienie, `ok` bez wpisu → `retry`, `Closed` przed `Hello` jedno ponowienie | "reissue outcomes: ..." |
| nakładające się kliknięcia "Nowa notatka" | "overlapping "new note" clicks: creating takes only the outcome of its own intent" |
| koniec sesji → DocStore pusty, także wersje odłożone | "end of session empties the store, versions set aside included" |
| `auth-rejected` → pusty DocStore (i kolejność: koniec sesji przed usunięciem tokenu) | "auth-rejected on a reconnect ends the session while the token still names the user..." |
| reguła utrwalania i kształty §4.6 | `state-store-partitions.test.js`: "persisted __ui holds only values of their declared shape..." (istniejące testy utrwalania przepisane na kształty) |

Nie pokryte testem jednostkowym (wymagają W2 lub e2e): przepełnienia ramek uzgadniania, `HandleLimit`
przy samych wersjach odłożonych, obniżenie `Write` → `Read` z niezapisanymi zmianami, obie
kolejności delta / `Closed{Revoked}`, "po zamknięciu wszystkich kart DocStore pusty", dialog
wylogowania jako przepływ (sprawdzony wizualnie, niżej), e2e Notatek.

## Polecenia i wyniki

```
cd tentaflow-core/www
node --test --import ./js/_test-register.js js/lib/collab/*.test.js js/sdk-runtime/state-store*.test.js \
  js/sdk-runtime/local-actions.test.js js/sdk-runtime/ui-freshness.test.js js/modules/addon-app*.test.js \
  js/components/tf-rich-editor.test.js
```
165/165 pass (po trzeciej rundzie poprawek).

`cargo test -p tentaflow-protocol-wasm --lib`: 8/8 pass.

Pełny zestaw z `package.json` (`npm test`): 770 testów, 769 pass, 1 fail -
`every refusal code the node sends is worded in every locale` (kody odmów TentaNas bez tłumaczeń;
nie dotyczy plików W7, pochodzi z niezacommitowanej pracy innego pakietu).

Każdy test regresji z poprawek B1-B14 i z drugiej rundy (1-11) sprawdzono mutacją: po cofnięciu
danej poprawki jego test pada.

Sprawdzenie wizualne (Playwright, Chromium, en i pl): dialog wylogowania (`tf-window`, klasy
`confirm-dlg__*`, `tf-button`) zgodny ze stylem `confirmDialog`; komunikaty `updating` i `retry`
edytora w tym samym pasku co dotychczasowe komunikaty `tf-rich-editor`; lista wersji odłożonych
innych notatek pod paskiem komunikatu (ramka jak pasek, `tf-button` ghost sm, liczba mnoga
poprawna w pl). Strona podglądu i zrzuty tylko w katalogu tymczasowym.

## Poprawki po przeglądzie (B1-B14)

- **B1** `state-store.js`: `isPlainRecord` przyjmuje obiekty z prototypem null (mapy stanu);
  rekord po wczytaniu przechodzi przez `keptValues` i `flush`.
- **B2** `doc-store.js`: spóźniony wynik `applySource` nie zmienia szkicu, który w międzyczasie
  odłożono (`refused`); tylko `written` go usuwa. Brak automatycznego ponowienia.
- **B3** `doc-store.js`: zamiar `Leave` wpisu doc-mode wynika z widoczności (`!shown`), nie z flagi
  kasowanej przy zamknięciu panelu; wpis przejęty przez nowy panel odchodzi po `Saved`.
- **B4** `doc-store.js`: ukryty wpis, który po `Hello` nie ma nic do zapisu (odzyskany jako `Read`,
  zmiany odłożone), od razu zwalnia uchwyt.
- **B5** `doc-panel.js`: `Open` i uchwyt pamiętają epokę; spóźnione `Closed{Expired}` /
  `OpenRefused{Cancelled}` / utrata połączenia z wcześniejszej epoki po nowej powłoce prowadzą do
  ponownego żądania zamiast czekania; `busy` jest czyszczone przy nowej powłoce.
- **B6** `doc-store.js` / `doc-panel.js`: odejście od uchwytu idzie przez `client.leave`
  (odrzuca buforowany `Hello`); spóźniony wpis mapy bez nonce po zakończonym tworzeniu (ta sama
  epoka) jest rozpoznawany jako tego panelu i opuszczany, gdy nikt go nie chce.
- **B7** `doc-store.js`, `tf-rich-editor.js`: tekst szkicu liczony w bajtach UTF-8; edytor źródła
  przy wstrzymanej edycji nie przyjmuje wpisywania, ale nadal zapisuje to, co już wpisano.
- **B8** `doc-panel.js`, `doc-store.js`: podniesienie do `Write` liczy się do limitu 8 `Open`;
  uchwyt `Write` jest przejmowany obok żywego `Read` (`attachUpgrade`), a `Read` jest opuszczany
  dopiero przy `Hello` nowego uchwytu (treść widoczna cały czas). Zamknięcie lub brak `Hello` w
  20 s kończy podniesienie bez ponawiania tym samym tokenem.
- **B9** `doc-panel.js`: powrót do notatki z żywym uchwytem przywraca `access_path`.
- **B10** `addon-app.js`, `component-renderer.js`: nowe `validateTree` (kształt, znany tag, unikalne
  id rodzeństwa w polu, głębokość 64, 1000 komponentów); preflight `Batch` z powłoką waliduje
  layout, szablony, statyczne fragmenty slotów i fragmenty `SlotContent`, a odmowa
  `applySnapshot` dla `initial_state` odrzuca cały `Batch`. Zwykły atomowy `Batch` też waliduje
  fragmenty.
- **B11** `ui-freshness.js`, `addon-app.js`: powłoka wymaga epoki ściśle większej (bez `orEqual`);
  powtórzony `Batch` powłoki jest porzucany; po `AddonUnloaded` każda koperta jest ignorowana.
- **B12** `logout-guard.js`: dialog subskrybuje koniec sesji i znika (wraz z tłem) bez własnego
  wylogowania.
- **B13** `doc-store.js`: `Closed{Revoked}` wpisu doc-mode zastępuje dokument pustym (oraz zeruje
  epokę i wersje), więc odmowa ponownego otwarcia nie zostawia starej treści ani tytułu.
- **B14** `state-store.js`: limit 16 KiB (i limit `ui_state`) liczony w bajtach UTF-8.
- **Lista wersji odłożonych w panelu** (odrzucone odstępstwo 4): `PanelDocs.shelf` podaje edytorowi
  wpisy panelu z wersją odłożoną poza pokazaną notatką; `tf-rich-editor` pokazuje je pod paskiem
  komunikatu z "Kopiuj" i "Odrzuć" (także przy wstrzymanej edycji). Klucz
  `sdk_runtime.rich_editor_shelf_title` w 5 lokalach, z liczbą mnogą.
- Testy: test 12 c + 20 d prowadzi wszystkie wpisy do zapisu i zwolnienia z kontrolą limitów w
  każdej rundzie; regresja bramki "nowa notatka" zgodna z prawdziwą bramką (`is_falsy(SP_NEW_ID)`,
  potem `equals_path`), z przypadkiem bez `SP_NEW_ID`; nowe testy przejść: tryb źródła + cofnięcie
  dostępu, ponowne otwarcie panelu, odzyskanie jako `Read`, spóźnione odpowiedzi po resync,
  porzucony uchwyt, podniesienie dostępu, powrót do notatki, cofnięcie + `Unavailable`, dialog
  przy końcu sesji, `Batch` z błędnym drzewem / `initial_state`, powtórzona epoka i
  `AddonUnloaded`. Usunięto martwe `unsubSettle`.

## Druga runda przeglądu (1-11)

Każdy punkt ma jeden test regresji (`doc-panel.test.js`, poza 9 w `addon-app.test.js` i 11 w
`state-store-partitions.test.js`), sprawdzony mutacją.

1. **Ostatnie znaki trybu źródła.** Edytor rejestruje źródło szkicu (`addDraftSource`); `hide`,
   `closed`, `shelvePending`, `hello`, `panelClosed` i `trySaveDraft` najpierw pobierają tekst
   edytora (`pullDrafts`). Tekst, który przyjdzie po odmowie, z tej samej podstawy trafia do wersji
   odłożonej (`refused`), nigdy do `editing`; tekst z innej podstawy (nowa sesja trybu źródła) jej
   nie zmienia.
2. **Ukryty szkic źródła.** Szkic ukrytego dokumentu doc-mode zapisuje się zawsze, gdy wraca uchwyt
   `Write` (także po zmianie karty offline i po ponownym otwarciu panelu); uchwyt nie stoi bezczynnie
   z niezapisanym szkicem.
3. **Spóźnione `Opened` / `OpenRefused{Busy}`.** Uchwyt dostaje epokę żądania, z którego pochodzi
   (`claim(..., request.epoch)`); każda odpowiedź żądania z wcześniejszej epoki prowadzi do ponownego
   żądania w bieżącej.
4. **Podniesienie do `Write`.** Każde niepowodzenie (odmowa, `Cancelled`, brak odpowiedzi w 20 s,
   utrata połączenia) blokuje ponowne podniesienie dla tego samego tokenu; nowe uprawnienie pyta
   znowu.
5. **Limit 8 `Open` na połączenie.** Liczy `CollabClient.pendingOpens()`; panel słucha
   `onOpenSettled` i wysyła kolejne, gdy zwolni się miejsce.
6. **Buforowany `Hello` przy reissue.** `client.leave` zawsze zwalnia uchwyt; `claim` przerywa
   dostarczanie buforowanych ramek, gdy wpis oddał uchwyt; `attach` przypisuje zwolnienie tylko
   przy nadal trzymanym uchwycie.
7. **Ukryty dokument z wersją odłożoną.** Po odłożeniu zostaje tylko ta wersja (`dropCurrent`:
   uchwyt, `ready`, Y.Doc, epoka, wersje).
8. **Tytuł kopii.** `shelvedTitle()` (tytuł `syncRefused` albo zapamiętany przy odłożeniu szkicu)
   używany przez listę wersji odłożonych i "Kopiuj".
9. **Atomowy `Batch`** (zastąpione w trzeciej rundzie transakcją, punkt 5). Zamiast strukturalnego `validateTree` (zgadywanie komponentów po kształcie)
   preflight renderuje każde drzewo, które zatwierdzenie wyrenderuje (layout, statyczne fragmenty
   slotów, fragmenty `SlotContent`), w odłączonym DOM względem stanu, który zastanie: brakujące
   pola wymagane, dziecko bez `tag`, nieznany tag odrzucają cały `Batch`. Renderery są schematem,
   więc dane (np. `BindRef.literal` o kształcie komponentu) nie są brane za komponenty. Jeden
   licznik 1000 komponentów na powłokę (layout, sloty i szablony, które tworzą instancje, każdy
   obiekt raz), głębokość 64 liczona od korzenia drzewa i od korzenia szablonu. Renderer
   preflightu nie wysyła akcji, nie otwiera dokumentów i nie czyta kolekcji.
10. **`HandleLimit` a koniec sesji.** Słuchacz czekania jest zdejmowany przy każdym końcu czekania
    (zwolnienie, timer, wyczyszczony timer przy zamknięciu panelu lub nowej epoce, koniec sesji).
11. **Limit 16 KiB.** Każdy wpis liczony jako bajty UTF-8 `"klucz":wartość,` w postaci, którą
    zapisuje JSON (klucz z ucieczkami), w zapisie do magazynu i w `keptValues`.

Bez blokady: `confirmLogout` sprawdza `ApiBinary.sessionGeneration()` po załadowaniu edytora (sesja
zmieniona w trakcie = bez dialogu, `false`); test bramki "nowa notatka" zapisuje znacznik wewnątrz
sekwencji tworzenia (`set_from` przed `new_note`), jak w Notatkach.

## Trzecia runda przeglądu (B1-B8)

1. **B1 Wylogowanie i ostatnie znaki.** `DocStore.hasUnsaved` (strażnik `beforeunload`),
   `unsavedEntries` (dialog) i `waitSaved` najpierw pobierają tekst edytorów (`pullDrafts`).
   `editSourceDraft` aktualizuje istniejący szkic w miejscu (zostaje `wantSave`), więc "Poczekaj na
   zapis" wysyła `ApplyMarkdown`.
2. **B2 Jedna wersja odłożona.** `refuseSync` (Reset, `note_full`, `Read`, reconnecty) odkłada razem
   z częścią Yjs szkic źródła w stanie `editing` / `saving`. `discardShelved` porzuca obie części,
   `shelvedText` kopiuje obie (lista wersji odłożonych, komunikaty edytora).
3. **B3 Jedna funkcja odmowy.** `setAside(reason)` odkłada zmiany i porzuca bieżący dokument
   (`dropCurrent`); wołana przy `Closed{Revoked}`, `gone`, `unavailable` i `no_panel`. Ścieżki
   `stale` i odzyskania przez `Read` kończą się tym samym przez `leaveIfSaved`.
4. **B4 Zamknięty panel.** `openAnswered` zamkniętego kontrolera ignoruje odpowiedź (klient i tak
   zwalnia numer żądania, uchwyt jest opuszczany). Testy mają osobny obiekt sesji (epoka, akcje) na
   każdy panel, jak w produkcji.
5. **B5-B7 Transakcja `Batch`.** Każda powłoka (sama i w `Batch`) i każdy atomowy `Batch` są
   stosowane jako jedna transakcja na prawdziwym `StateStore`, `UiState`, kolekcjach i rendererze.
   Właściciele stanu zapisują go raz przed pierwszą zmianą (`journal`); wyjątek renderera,
   `registerSlot` albo subskrybenta (`rethrowInCommit` zamiast logowania) wycofuje wszystko,
   odrzuca nowy DOM i reguły CSS, przywraca poprzedni panel i wysyła resync. `preflightRender`,
   `PreflightRenderer` i ścieżka "Layout render error" usunięte. Odmowa z codec (`batch.refused`)
   odrzuca `Batch` przed zastosowaniem.
6. **B8 Kopia w dialogu wylogowania** używa `shelvedText()` (tytuł i treść wersji odłożonej), tej
   samej funkcji co półka edytora.

Bez blokady: licznik `Hello` jest uzbrajany dopiero po `claim` i tylko gdy uchwyt nadal czeka na
`Hello` (buforowany `Hello` usłyszany w `claim` nie zostawia licznika).

Każdy test regresji trzeciej rundy sprawdzono mutacją (po cofnięciu poprawki pada): B1 (bez pull,
nowy obiekt szkicu), B2 (szkic poza `refuseSync`, porzucenie tylko Yjs), B3 (bez `dropCurrent`), B4,
B5-B7 (bez odrzucenia DOM, bez wycofania, połykanie błędu subskrybenta i powłoki, reguła CSS bez
wycofania, ignorowanie `refused`), B8, licznik `Hello`, oraz test Rust `atomic_batch_check` (bez
sprawdzenia pól wymaganych). Wydajność 1000 komponentów po zmianie nie była mierzona (jeden render
zamiast dwóch, plus kopia stanu raz na transakcję).

## Czwarta runda przeglądu (1-5)

Zasada: faza renderu jest czysta, efekty idą dopiero po zatwierdzeniu całego `Batch`.
`apply-transaction.js` ma kolejkę efektów (`defer`: w transakcji kolejkuje, przy wycofaniu
odrzuca, poza transakcją wykonuje od razu), cofnięcia zbudowanego DOM (`onRollback`) i dziennik
stanu (`journal`). `commitPanel` wycofuje zawsze (`try/finally`), a transakcję, która przychodzi w
trakcie innej, kolejkuje zamiast rzucać.

1. **Wycofany fragment slotu nie wysyła akcji.** Powłoka (sama i w `Batch`) jest budowana w
   odłączonym drzewie (`stage`), nowy sklep, renderer i sloty działają obok żywego panelu, a zamiana
   drzewa jest efektem. `SlotContent` w transakcji renderuje odłączony fragment
   (`_stageSlotContent`) i podmienia go dopiero po zatwierdzeniu; wycofanie niszczy zbudowany
   element (słuchacze i subskrypcje). Panel jest bezwładny (`panelInert`: transakcja albo
   `awaitingShell`): zdarzenia DOM nie uruchamiają ani akcji, ani akcji lokalnych, także
   opóźnionych (debounce) rozpoczętych w tym czasie. Zastępuje odrzucone odstępstwo 5.
2. **Kolejność stanu.** Nakładka `state_overlay` jest zapisywana w chwili nadejścia `SlotContent`, w
   kolejności członków `Batch` (bufor slotu bez kontenera trzyma tylko fragment, odtworzenie nie
   zapisuje stanu drugi raz). Sprawdzenie wstępne liczy nakładkę jako krok w tej samej kolejności.
   `applyPatch()`/`applySnapshot()` zwracające `false` w transakcji przerywają ją; resync wołany w
   transakcji oznacza ją jako nieudaną.
3. **Collab tylko po zatwierdzeniu.** `committedDocs` odkłada `bindEditor` do zatwierdzenia, a
   `update()`/`retry()` powiązania edytora idą przez `defer`, więc zmiana `doc_id` A->B w
   wycofanym `Batch` niczego nie wysyła (`Open`/`Leave`/`ApplyMarkdown`), nie ukrywa A (szkic
   zostaje `editing`), a przywrócony edytor po nieudanej powłoce pozostaje związany
   (`docs.editor`, `docs.shown`). `epochEnded` poprzedniej powłoki jest częścią zamiany.
4. **Komendy, `SlotShow`/`SlotHide`/`SlotClear` i reguły CSS** (`injectResponsiveCss`) są efektami:
   wycofany `Batch` nie pokazuje toastu, nie kopiuje i nie otwiera potwierdzenia.
5. **Deklaracje slotów.** `validateSlotDecls` sprawdza każdą deklarację, także nakładki (`modal`,
   `drawer`, ukryte): niepuste id, brak powtórzeń, `parseSlotDecl`. W Rust `walk_shell`
   (`tentaflow-sdk-spec/src/protocol/ui/walk.rs`) odrzuca puste i powtórzone id slotu
   (`WalkError::Shape { field: "PanelShell.slots" }`), więc Core (`validate_shell`) i codec wasm
   (`atomic_batch_check`) odrzucają taką powłokę; test `shell_slot_ids_are_unique_and_present`.

Bez blokady: `reconcileChildren` niszczy dzieci wyrenderowane przed tym, które rzuciło;
`attachUpgrade` uzbraja licznik `Hello` tylko gdy uchwyt nadal czeka.

Każdy test regresji tej rundy pada po cofnięciu poprawki (11 mutacji: bezwładność, niszczenie
fragmentu, render na żywo, nakładka poza sprawdzeniem wstępnym, ponowna nakładka przy odtworzeniu,
`update` i `bindEditor` bez `defer`, komenda bez `defer`, brak sprawdzenia powtórzeń, pomijanie
nakładek, ignorowanie odmowy łatki) oraz test Rust (bez sprawdzenia powtórzeń).

Szablony listy (`tf-list`) renderują wiersze dopiero po podłączeniu, czyli po zatwierdzeniu, więc
błędny szablon nie jest wykrywany przez render w transakcji; chroni go przejście w codec wasm
(`atomic_batch_check` przechodzi wszystkie zadeklarowane szablony, test Rust
`atomic_batch_check_walks_every_declared_template`).

Do decyzji koordynatora: punkt (d) koliduje z CLAUDE.md ("debounced action that was never sent is
held across a resync ... and sent once under the new epoch"). Przyjęta interpretacja: zdarzenie DOM
w czasie transakcji albo `awaitingShell` jest pomijane w całości (także debounce, który by się w
tym czasie zaczął), a debounce rozpoczęty wcześniej zachowuje udokumentowane wstrzymanie i jest
wysyłany raz w nowej epoce (test "a debounced save firing during a resync waits for the new shell").

Wydajność (happy-dom, Node, 40 pomiarów po 5 rozgrzewkowych): atomowy `Batch` z powłoką Flex z
dziećmi Text plus łatka stanu, od dostarczenia do zatwierdzenia i zamiany:

| Komponenty | p50 | p95 | sam render tego drzewa (p50 / p95) |
|---|---|---|---|
| 500 | 9,0 ms | 13,3-16,6 ms | 7,3 / 8,3-10,2 ms |
| 1000 | 14,1 ms | 20,1-26,2 ms | 11,3 / 16,6 ms |

Jeden render na drzewo; narzut transakcji to około 2-3 ms mediany ponad sam render. Dziennik stanu
kopiuje stan raz na właściciela na transakcję; nowa powłoka ma nowy sklep, więc dla niej kopia jest
pusta. Dziennik cofnięć zamiast kopii nie był potrzebny przy tych liczbach.

Codec wasm po zmianie `walk_shell`: 1474 KB / 405 KB gzip (budżet 1536 / 420).

## Piąta runda przeglądu (B1-B6)

Interpretacja (d) przyjęta: debounce zarejestrowane przed wstrzymaniem panelu są przechowywane
przez resync. Każdy bloker ma jeden test regresji w `js/modules/addon-app.test.js`, każdy
potwierdzony mutacją (cofnięcie poprawki = test czerwony).

- **B1. Udana aktualizacja niszczyła aktywny edytor.** Atomowy commit uzgadnia drzewo z żywym
  (`slot-manager.js`: `_stageSlotContent`, `_planNode`, `_fresh`): niezmienione węzły zostają, przez
  przezroczyste kontenery o tej samej powłoce schodzi po kluczach rodzeństwa, nowe i zmienione
  węzły renderuje odłączone, a przesunięcia DOM to zarezerwowany efekt w kolejności członka.
  Kilka członków na jednym slocie buduje na drzewie z etapu (`commitScope`). Test: prawdziwy
  `tf-rich-editor` w Flex obok Text; ponowne wysłanie tego samego fragmentu i zmiana samego Text
  zostawiają ten sam element, fokus, `scrollTop`, brak ramek open/leave/apply_markdown, szkic
  `editing`. Mutacja: `_planNode` zawsze renderuje od nowa.
- **B2. Render uruchamiał efekty przed zatwierdzeniem.** `ctx.effect(fn)` w `ComponentRenderer`
  (odroczone do zatwierdzenia, anulowane po zniszczeniu elementu, zwrócona funkcja = sprzątanie;
  poza transakcją natychmiast) i `renderEffect(fn)` dla pomocników bez `ctx`. Powiadomienia
  subskrybentów `StateStore` i `CollectionStore` w transakcji idą do kolejki efektów w pozycji
  członka i są porzucane przy wycofaniu. Test: wycofany Batch [patch aktywujący VAD, nowy
  AudioCapture, Image, zły Flex] nie wywołuje `getUserMedia` i nie ustawia `src`. Mutacje:
  natychmiastowe `applyActive`, natychmiastowe `img.src`, natychmiastowe powiadomienie sklepu.
- **B3. Skróty klawiszowe omijały `panelInert`.** Jedna bramka w `LocalActionExecutor.run`
  (`host.inert()`), przez którą przechodzą zdarzenia, akcje lokalne i skróty; `then` debounce
  idzie przez `_runHandler`, więc wcześniejsze debounce są przechowywane (interpretacja d). Test:
  Mod+S (debounce) i Escape (set_state) w oczekiwaniu na powłokę nic nie zapisują, nic nie
  przechowują i nic nie wysyłają po nowej powłoce. Mutacja: usunięta bramka.
- **B4. Zagnieżdżone sloty traciły treść w atomowym Batch.** Rejestr slotów śledzi budowane i
  usuwane drzewa synchronicznie (`_followTree`), zapisany w dzienniku transakcji
  (`_journalRegistry`), przywracany przy wycofaniu. `SlotShow`/`SlotHide` rozstrzygają slot w
  chwili członka, a zmiana atrybutu jest efektem; `SlotClear` planuje domyślną zawartość
  wyrenderowaną z góry. Test z prawdziwym `tf-modal`: podmiana rodzica + treść, utworzenie +
  treść + czyszczenie, utworzenie + treść + ukrycie. Mutacja: commit bez `_followTree`.
- **B5. Zły szablon dawał częściowy commit.** (i) Rust `walk.rs`: prymitywy muszą mieć swój typ
  CBOR i zakres szerokości (u8-u64, i32/i64, f64 skończone, bool, tstr), a tabela `LIMITS` /
  `ORDERS` odrzuca wartości, których renderer nie przyjmie (lista niżej), jako `WalkError::Shape`
  (bez nowych wariantów, `tree_refusal` w Core bez zmian). To samo przejście sprawdza atomowy Batch
  w codec wasm. Testy sdk-spec: `values_a_renderer_refuses_are_refused` (`Equal{count:0}`,
  pusty `Explicit`, u8 = 256) i `every_limit_names_a_real_field` (każdy wpis tabeli wskazuje
  istniejące pole liczbowe). Mutacja: unie bez `check_limits`. (ii) JS: `flush()` zwraca pierwszy
  wyjątek efektu, `commitPanel` wtedy robi resync; szablon, który zawiedzie poza transakcją
  (np. wiersz listy renderowany po podłączeniu), wywołuje `resyncPanel()` i rzuca dalej. Test:
  rzucający subskrybent po zatwierdzeniu, wiersz listy z `Equal{count:0}` po delcie, szablon poza
  commitem. Mutacje: zignorowany błąd `flush`, brak resync w `renderTemplate`.
- **B6. Kolejność efektów zmieniała wynik.** Jedna kolejka efektów w kolejności członków:
  `finishPanelShell` (initialCommands, widoczność) jest odroczone w pozycji powłoki, `Command` w
  swojej, warunkowa widoczność slotu (subskrybent sklepu) w pozycji patcha. Test: powłoka z
  `hide_modal` + `Command(show_modal)` = otwarty; `SlotHide(main)` + patch spełniający warunek =
  widoczny. Mutacje: finish po efektach, natychmiastowe powiadomienie sklepu.
- **Reentrancja (nieblokujące).** Koperta dostarczona synchronicznie w trakcie commitu trafia do
  `s.waiting` i jest sprawdzana oraz stosowana po nim. Test: Batch z subskrybenta - wynik
  `Newer`, rewizja 2, efekty zewnętrznego commitu przed wewnętrznym. Mutacja: bez kolejki.

### Limity w `walk.rs`

- `> 0`: wysokości/szerokości/rozmiary wykresów (AreaChart, BarChart, StackedBar, LineChart,
  PieChart, Sparkline, Heatmap.cell_size_px, Gauge.size_px), `max_height_px` (JsonViewer,
  Markdown, RichText, MonoBlock, CodeBlock), `max_lines` (Text, Paragraph), List.max_visible /
  row_height_px, AvatarGroup.max_visible, PieChart.max_segments, `max` (ProgressBar,
  RatingDisplay, Badge), Autocomplete.debounce_ms, DateRangePicker.max_range_days,
  `step_minutes` (TimePicker, DateTimePicker), FileInput.max_files, MultiSelect.max_selections,
  TagInput.max_tags, RadioCardGroup.columns, Textarea.rows, `step` (Slider, RangeSlider,
  NumericInput, CurrencyInput), TablePagination.page_size, GridTrack::Equal.count,
  GridCol::Fr.value, AspectRatio::Custom.ratio, HeatmapScale::Logarithmic min/max.
- Zakresy: Heading.level 1..=6, AreaChart.opacity 0..=1, SplitSize::Percent 0..=100,
  RangeSlider.min_separation >= 0 i <= max - min, HeatmapScale::Logarithmic.base > 1,
  GridTrack::Explicit.cols niepuste.
- Porządek (gdy oba obecne): min < max dla Slider, RangeSlider, Gauge, ChartAxis, HeatmapScale
  Linear/Logarithmic; min <= max dla NumericInput, CurrencyInput; Split.min_primary <=
  max_primary; Textarea.rows <= max_rows.
- Daty (min <= max w DatePicker itp.) nie są odwzorowane: to tekst, porównanie należy do
  renderera.

### Audyt rendererów (B2)

Przeniesione do `ctx.effect` / `renderEffect` w `js/sdk-runtime/`:
`data-avatar-lists-renderer.js` (src awatara), `data-stat-labels-renderer.js` (src),
`icon-renderer.js` (src ikony), `data-markdown-renderer.js` (obrazy), `data-specialised-renderer.js`
(Image src, LiveRegion timer, obraz strefy), `specialized-content-renderer.js` (galeria i karuzela
src, autoplay karuzeli, PdfViewer src, licznik czasu), `specialized-media-renderer.js` (dynamiczny
import nakładki detekcji, Video, LiveCamera src, timery procesu/fps/zegara z anulowaniem rVFC,
Audio, IFrame src), `layout-containers-renderers.js` (nasłuchy dokumentu Split, ResizeObserver i
MutationObserver zwijania), `feedback-overlay-renderer.js` (Escape Popover na dokumencie),
`specialized-audio-capture-renderer.js` (`applyActive` przy montażu), `injectResponsiveCss`
(runda 4).

Bez zmian, bo działają tylko z interakcji lub już po zatwierdzeniu: schowek i setTimeout w
`data-text` (kliknięcie), timery combobox (wpisywanie), `matchMedia` w relation-graph (odczyt),
fokus doc-history (subskrypcja, odroczona), rAF data-list (słuchacz kolekcji, odroczony),
przypisania `scrollTop`.

`js/components/` sprawdzone: tf-avatar, tf-video-stream, tf-live-camera-tile, tf-fps-counter,
tf-alarm-feed, tf-mime-output (adresy data:), tf-canvas, tf-face, tf-agent-activity,
tf-relation-graph, tf-robot-view, tf-terminal, tf-code-editor, tf-run-timeline, tf-org-tree
wykonują I/O tylko w `connectedCallback` lub za strażnikiem podłączenia, czyli po zatwierdzeniu.

### Decyzje

- W trybie commit zmieniony węzeł nieprzezroczysty jest zastępowany odłączonym renderem (bez
  aktualizacji w miejscu); niezmienione poddrzewa zachowują tożsamość.
- Kolejka kopert: `s.applying` obejmuje zastosowanie i `flush`; koperty z tego czasu czekają.

### Wyniki

- Zestaw W7 (`node --test` collab, sdk-runtime, addon-app, components): 363/363.
- `npm test`: 782/783; jedyny błąd to niezwiązany test TentaNas
  (`js/modules/tentanas/format.test.js`, kody odmowy), jak w poprzednich rundach.
- `./scripts/build.sh test -p tentaflow-sdk-spec --lib -j 4`: 720/720.
- Codec wasm: 1485 KB / 409 KB gzip (budżet 1536 / 420).

Wydajność (happy-dom, 40 pomiarów po 5 rozgrzewkowych, atomowy Batch [powłoka Flex z n-1 Text,
patch]):

| n | p50 | p95 |
|---|---|---|
| 500 | 8,7-9,0 ms | 16,4-16,8 ms |
| 1000 | 17,6-18,0 ms | 27,4-28,0 ms |

Ponowne wysłanie identycznego fragmentu atomowo do slotu (n = 500 / 1000): p50 0,1 ms, p95
0,1-0,2 ms (porównanie drzew, bez renderu). Profil CPU przy 1000 to praca DOM happy-dom i GC; żadna
funkcja transakcji ani `slot-manager` nie jest wśród gorących punktów. Pomiar przy obciążonej
maszynie (równoległe kompilacje W1/W2, load average 3,7-6,9); runda 4 mierzyła 14,1 / 20-26 ms
przy 1000.

## Szósta runda przeglądu (B1-B6)

Zasada rundy: jedno źródło prawdy dla każdej sprawy, a nie poprawki przypadek po przypadku.

- **B1 (edytor w `Box` niszczony atomowo).** Statyczna mapa przezroczystych kontenerów usunięta.
  Kontenerem jest każdy tag, którego updater powstał z `containerUpdater(childKey)`
  (`component-renderer.js`, `transparentContainerChildKey` czyta `TAG_UPDATERS`), więc ścieżka
  atomowa (`SlotManager._planNode`) i nieatomowa (`_reconcile` / `ComponentRenderer.update`)
  korzystają z tego samego rejestru. Zmieniona powłoka kontenera jest aktualizowana w miejscu przez
  ten sam `update` z hakiem `reconcileChildren`; `ComponentRenderer.updatable` zawiera warunki
  wstępne `update`. `Card` dostał `containerUpdater(8)`. Test: `B1: ... in a Box` (prawdziwy
  `tf-rich-editor`, zmiana tylko sąsiedniego `Text`: ten sam element, fokus, przewinięcie, zero
  ramek). Usunięcie `update.childKey` lub rejestracji updatera `Box` wywraca test.
- **B2 (walidator odrzucał `Badge` z Notatek).** Limity mają warunki (`When::Present`,
  `When::Equals` dla bool i enumów); `Badge.max > 0` obowiązuje tylko z `count`. Test
  `values_a_renderer_refuses_are_refused` (`Badge(None, 0)` przechodzi); bezwarunkowa reguła go
  wywraca. W Notatkach `meta_row_parts_pass_the_fragment_check` obejmuje `scope_badge`, nowy
  `method_badges_pass_the_fragment_check` obejmuje `method_badge`; istniejące testy powłok
  (`validate_shell`) Notatek, RAG i sdk-showcase łapią limit, który psuje dodatek.
- **B3 (częściowy commit złego szablonu).** Jedna tabela limitów w Rust:
  `tentaflow-sdk-spec/src/protocol/ui/limits.rs` (`FIELD_LIMITS`, `FIELD_ORDERS`, `FIELD_SPANS`,
  `BIND_CONSTANTS`). `walk.rs` sprawdza ją dla komponentów, struktur inline i wariantów unii.
  `tentaflow-core/build.rs` zapisuje `limits_js()` do `tentaflow-core/www/js/generated/ui-limits.js`
  (gitignorowany, deterministyczne bajty, zapis tylko przy zmianie). Renderery biorą limity przez
  `sdk-runtime/ui-limits.js` (`checkLimits(owner, values)`), bez własnych literałów (m.in.
  `GridCol.Px <= 100000`, `GridTrack.Explicit` 1-256, `Equal` 1-256). Test
  `every_rule_names_a_real_field` sprawdza nazwy pól, rodzaje i warunki względem schematu;
  `ui-limits.test.js` sprawdza, że każdy właściciel z tabeli ma wywołanie `checkLimits` w
  rendererze. Usunięcie wywołania `GridCol.Px` z renderera wywraca oba testy JS.
  Warunki rendererów spoza tabeli (nie są limitem jednej wartości): stos w wykresie
  niezgodny z osią log, kolejność kubełków heatmapy, powtórzone id segmentów `StackedBar`,
  wyłączność `collection_id` / `items_path` i para `sort_presets` w `List`, `min_date <= max_date`
  (daty tekstowe), `test_id` 1-64, wzorzec `Form.scope_id`, niepusty `IconButton.aria_label`,
  głębokość `Tree` 32, wzorzec nazw pól `RECORD`; szerokości u8/u16/u32 sprawdza `primitive()`.
- **B4 (pętla resynchronizacji).** Nowa ścieżka `renderFailed` (commit, który się nie udał,
  efekt, który rzucił po commicie, szablon spoza commitu przez opcję `renderFailed` renderera):
  najwyżej jedna resynchronizacja na nieudaną epokę, kolejne po 0, 500, 1000 ms, a po trzech z
  rzędu bez udanego commitu panel się zatrzymuje: epoka zamknięta, istniejący widok błędu panelu
  (`<p class="error">`) z tekstem `addon.render_failed` (nowy klucz w 5 lokalach) i `tf-button`
  `connection.btn_reload`, który zeruje licznik i otwiera panel. Ponowne połączenie nie wznawia
  zatrzymanego panelu. Licznik zeruje udany commit, który nie jest odpowiedzią na otwarcie danej
  epoki (inaczej dodatek wysyłający powłokę osobno od złej treści zerowałby licznik co cykl).
  Test `B4: a render failure that repeats ...`; usunięcie deduplikacji, limitu, przerwy lub
  zerowania go wywraca. Zrzut ekranu (pl/en) zgodny ze stylem istniejącego błędu panelu.
- **B5 (rejestr slotów).** (a) `tf-rich-editor.setSlots` buduje edytor od razu, więc kontenery
  `aside_slot` / `meta_slot` istnieją od renderu i późniejsze `SlotClear` / `SlotHide` tego samego
  Batcha je znajdują. (b) `_followTree` sprawdza drzewo logiczne: usuwany węzeł to element albo
  zaplanowany węzeł `{ el, kids }`, a `holds()` schodzi po zaplanowanych dzieciach, nie tylko po
  `contains()` elementu. Test `B5: slots a component owns ...` porównuje wynik atomowy z
  zastosowaniem tych samych członków osobno (trzy sekwencje); cofnięcie (a) lub (b) go wywraca.
- **B6 (kolejność efektów).** Polecenie widoczności (`show_modal` / `hide_modal`, także
  `initial_commands` i przywracana widoczność lokalna) wiąże kontener slotu w chwili kolejkowania
  (`commandTarget`, rejestr w tej pozycji Batcha) i działa na nim (`runCommand(command, target)`).
  Test `B6: a queued command ...`: `[hide_modal, SlotContent(nowy dialog)]` przy otwartym dialogu
  daje otwarty dialog jak osobno, oraz 24 generowane sekwencje (treść, czyszczenie, pokaż/ukryj,
  polecenia) porównywane atomowo i po kolei (drzewo DOM, otwarcie dialogów, rejestr slotów).
  Wyłączenie wiązania wywraca test.
- **Pozostałe.** `video.poster` ustawiany w `ctx.effect` (test B2 sprawdza brak plakatu po
  wycofaniu). Pozostałe settery `src` są w efektach; `href` dotyczą kotwic i lokalnych ikon SVG.

### Decyzja: limit resynchronizacji

§5.3 nie podaje liczby. Przyjęto: jedna resynchronizacja na nieudaną epokę, przerwy 0 / 500 /
1000 ms, zatrzymanie po trzech kolejnych bez udanego commitu, ręczne przeładowanie panelu.

### Wyniki

- JS (W7: `lib/collab`, `lib/editor`, `sdk-runtime`, `components`, `addon-app`): 387/387.
- `npm test`: 789/790; jedyny błąd to niezwiązany test TentaNas
  (`js/modules/tentanas/format.test.js`, kody odmów).
- `tentaflow-sdk-spec`: 720/720; Notatki: 171/171; `cargo check -p tentaflow-core` czysty
  (generuje `ui-limits.js`).
- wasm: 1492 KB / 410 KB gzip (budżet 1536 / 420). Warunek enum w tabeli niesie numer wire obok
  nazwy (`Literal::Enum("log", ChartAxisScale::Log as u64)`, zgodność sprawdza test): wyszukiwanie
  numeru po nazwie w `ALL_WIRE_ENUMS` kosztowało codec 41 KB (1531 / 428).
- Wydajność (ten sam scenariusz, maszyna obciążona równoległą kompilacją innego pakietu):
  500 węzłów p50 9,8 / p95 13,8-14,4 ms; 1000 węzłów p50 20,6-21,4 / p95 28,2-33,2 ms; ponowne
  wysłanie tego samego fragmentu p50 0,1 / p95 0,1-0,2 ms. Bez zmian w ścieżce reconcile.

## Siódma runda przeglądu (B1, B3-B6, test własności)

Zasada rundy: testy mają znajdować całe klasy błędów. Każda poprawka ma test regresji sprawdzony
mutacją (cofnięcie poprawki wywraca test).

- **B1 (atomowy Batch usuwał treść `Split` i `Tabs`).** Planer (`SlotManager._planNode`) pyta
  KAŻDY zarejestrowany updater, także tych komponentów, które są właścicielami slotów: aktualizacja
  próbna na kopii (`_accepts`) decyduje dla kontenerów i pozostałych tagów tak samo. `Grid` dostał
  updater (`containerUpdater(4, { component, place })`). Testy `B1: a Split whose primary_size
  changes ...`, `... Tabs whose tab label changes ...`, `... Grid whose gap changes ...`: ten sam
  element edytora w slocie, fokus i obraz atomowy równy obrazowi po kolei. Mutacje: pominięcie
  `_accepts` dla `Split`/`Tabs` oraz usunięcie rejestracji updatera `Grid` wywracają testy.
- **B3 (brak `TabItem.id` w tabeli).** Każdy warunek wartości w rendererach przeszedł do
  `checkLimits`, sterowanego tabelą `limits.rs`. Nowe w tabeli: `Measure::Trimmed`, gramatyka id
  (`id_text`, `[a-z0-9_-]+`), `FIELD_UNIQUE` (unikalne klucze elementów list, także zagnieżdżonych:
  `Tabs`, `NavTabs`, `Sidebar` z `children`, `FilterChips`, `MenuButton`, `Menu`, `Tree.row_menu`,
  `Timeline`, `StackedBar`, `Heatmap` wiersze i kolumny, serie wykresów, kolumny `Table`, opcje
  `RadioGroup` / `RadioCardGroup` po wartości), limity id `TabItem`, `SidebarItem`, slotów
  (`Split`, `Tabs`, `Sidebar`, `RichEditor`), `TimelineItem.ts_ms`, `IconButton.aria_label` po
  przycięciu, `CodeBlock.language`, `Form.scope_id`, walidatory `Form`, warianty `IconRef` i
  `AvatarRef`, kolejność dat `DatePicker` / `DateRangePicker` / `DateTimePicker`. `walk.rs` i
  `ui-limits.js` stosują te same reguły (przycinanie białych znaków jak Rust). `data/tables.rs`
  (`List.row_height_px`) i `inline.rs` (`SplitSize.Percent`) czytają tabelę przez
  `limits::admits`. Test `no renderer refuses a value by a rule outside the limits table` skanuje
  źródła rendererów `sdk-runtime/` i zawodzi na każdym `throw` warunku wartości poza
  `checkLimits`; lista wyjątków jest opisana w teście (szerokość wire, klucz mapy, wartość ze
  stanu, ścieżki, głębokość zagnieżdżenia, reguły obecności pól) i test zawodzi też na
  nieaktualnym wpisie. Mutacje: dopisanie `throw` na pustym id w `Tabs` wywraca skan; usunięcie
  reguły unikalności lub gramatyki w `ui-limits.js` wywraca `ui-limits.test.js`; usunięcie
  `unique("Tabs", ...)` lub limitu `TabItem.id` w Rust wywraca `values_a_renderer_refuses_are_refused`.
  Przy okazji: Core nie sprawdza gramatyki odwołań do szablonów, więc przeglądarka też już jej nie
  sprawdza (zostaje sprawdzenie, czy szablon istnieje).
- **B4 (nieskończona resynchronizacja po odmowie WASM).** Polityka zatrzymania obejmuje każdą
  przyczynę: odrzucenie przez codec przechodzi przez `applyFailed(s)` jak nieudany commit. Licznik
  zeruje każde udane zastosowanie treści w tym panelu, także samodzielny `SlotContent` spoza
  Batcha, ale nie odpowiedź na własne otwarcie. Test `B4: a refused answer on every reopen stops
  after three resyncs ...`; mutacje (odmowa wprost do `resync`, brak zerowania przez zwykły
  `SlotContent`, brak zdjęcia `pending` po odpowiedzi) go wywracają.
- **B5 (drzewo logiczne bez granic slotów).** `_slotsIn` schodzi przez granice slotów: slot w
  usuwanym drzewie trzyma swoją treść w stanie, jaki zostawił ten commit (`_stagedRoot`), łącznie z
  wyświetlanym statycznym domyślnym fragmentem (`_staticDefault`). Test `B5: a slot inside the
  content of another slot, or inside a static default, ...` (trzy przypadki); mutacje (brak
  zejścia, brak domyślnego) go wywracają.
- **B6 („związane, bez celu”).** `commandTarget` zwraca `{ el }`, gdzie `el` może być `null`;
  takie polecenie nie robi nic i nie szuka slotu ponownie przy wykonaniu. Test `B6: a command with
  no slot to act on when it is queued acts on nothing ...` (dwa przypadki); mutacja
  `(target && target.el) || slotElement(...)` go wywraca.
- **Nowy błąd znaleziony przez test własności.** `MutationObserver` rejestrował sloty w węzłach
  dodanych i usuniętych w tym samym Batchu (`[SlotContent(main, dialog), SlotContent(main, tekst)]`
  zostawiał zarejestrowany `dialog-body` bez elementu na stronie). Obserwator rejestruje teraz
  tylko węzły, które są nadal w obserwowanym drzewie.

### Test własności

`property: 600 generated atomic Batches end as their members applied one by one, and as the slot
model says` (`addon-app.test.js`). Generator `mulberry32` (32 bity, `Math.imul`), stałe ziarno,
600 sekwencji (ok. 9 s). Każda sekwencja: przygotowanie (treść `main` i 0-2 jej slotów), potem
2-8 członków stosowanych raz jako jeden atomowy Batch i raz każdy osobno. Porównywane: drzewo DOM
(sloty, `hidden`, otwarcie `tf-modal`), rejestr slotów, korzeń treści każdego slotu, bufor treści
slotów jeszcze niezadeklarowanych, tożsamość i fokus edytora, stan `on`, kursory kolekcji, brak
resynchronizacji. Niezależnie od ścieżki atomowej wynik po kolei jest porównywany z modelem slotów
napisanym z protokołu (rejestracja, bufor z odtworzeniem, statyczny domyślny fragment, zachowanie
treści slotu, którego komponent aktualizacja zostawia w miejscu), więc błąd wspólny dla obu
ścieżek też wychodzi. Generator jest kierowany w łańcuchy, w których plan i ścieżka na żywo się
rozchodzą (slot zadeklarowany w Batchu dostaje treść, kontener wokół niego jest zastępowany,
potem członek celuje w slot istniejący tylko w planie). Każda operacja co najmniej 25 razy
(asercja w teście):

| Operacja | Liczba | Operacja | Liczba |
|---|---|---|---|
| Box | 496 | SlotContent | 3044 |
| Card | 541 | SlotClear | 202 |
| Stack | 495 | SlotShow | 166 |
| Flex | 458 | SlotHide | 170 |
| Grid | 467 | show_modal | 148 |
| Split | 255 | hide_modal | 126 |
| Tabs | 133 | łata stanu (`on`) | 221 |
| Modal | 402 | delta kolekcji | 178 |
| Modal w domyślnym slocie | 361 | edycja istniejącej treści | 477 |
| RichEditor z `meta_slot` | 455 | treść do slotu obecnego / buforowana | 2855 / 189 |
| tekst | 2211 | zachowana treść slotu | 196 |
| widoczność warunkowa | 662 | polecenie bez celu | 132 |
| do `main` / `aside` | 1187 / 755 | slot zadeklarowany ponownie | 153 |
| do `left` / `right` | 90 / 87 | slot tylko z planu | 28 |
| do `tab-body` / `dialog-body` | 71 / 228 | do `aside-body` / `meta` | 485 / 141 |

Mutacje sprawdzone na samym teście własności (wszystkie wywraca): pominięcie `_accepts` dla
`Split`/`Tabs`, brak updatera `Grid`, brak zejścia `_slotsIn` (B5), brak `_staticDefault` w
`_stagedRoot`, ponowne wyszukanie slotu przez polecenie bez celu (B6), rejestracja odłączonych
węzłów przez obserwator.

### Wyniki

- JS (W7: `lib/collab`, `lib/editor`, `sdk-runtime`, `components`, `addon-app`): 395/395.
- `npm test`: 797/798; jedyny błąd to niezwiązany test TentaNas
  (`js/modules/tentanas/format.test.js`, kody odmów).
- `tentaflow-sdk-spec`: 720/720 (lib) i 7/7 (testy integracyjne); Notatki: 171/171; `tentaflow-addon-sdk` zielony;
  `cargo check -p tentaflow-core` czysty.
- wasm: 1511 KB / 416 KB gzip (budżet 1536 / 420).

### Klasy, których tabela nadal nie obejmuje (Core ich też nie sprawdza)

Formaty tekstu (data i czas ISO, strefa czasowa, kolor hex, kod waluty, bezpieczeństwo URL w
`AvatarRef` / `IconRef`, miesiąc), reguły obecności pól („wymaga”, „co najmniej jedno z”,
„wykluczają się”, wymagana etykieta a11y) oraz `FormValidator.Match` z `field_a == field_b`.
Skan wykrywa warunki po słowach kluczowych; `throw` z dowolnym innym tekstem by go ominął.

## Ósma runda przeglądu (zasada degradacji, B2-B5, wyrocznia)

Każda poprawka ma test regresji sprawdzony mutacją (cofnięcie poprawki wywraca test).

- **Zasada: render po zatwierdzeniu nie psuje panelu.** Jedna granica błędów w
  `ComponentRenderer.render` (`_render` w środku, `_degrades`): poza transakcją każdy błąd
  komponentu daje w jego miejscu `tf-empty-state` (ikona `alert`, `badge`, tekst
  `addon.component_failed` w pięciu językach, atrybut `data-tf-degraded`); log jeden raz na
  (tag, id), tylko tag, id, nazwa błędu i długość komunikatu. Nieznany szablon w
  `renderTemplate` tak samo. Ścieżka `renderFailed` (render po zatwierdzeniu, potem resync) usunięta;
  polityka zatrzymania zostaje dla odmowy codeca, błędu członka i błędu efektu przy opróżnianiu.
  Zrzut Playwright: placeholder wygląda jak pozostałe stany puste panelu.
  **Interpretacja do potwierdzenia:** wewnątrz transakcji błąd struktury nadal wycofuje Batch, ale
  `DisplayError` (wartość dozwolona przez katalog, której ten renderer nie umie pokazać) też
  degraduje. Core już tych wartości nie odrzuca, więc wycofanie wracałoby z każdym resynchem.
  Test: `a throwing effect resyncs; a component that cannot be displayed shows a placeholder, after
  a commit and inside one, ...` (wiersz listy po delcie: 0 resynców, kursor zatwierdzony; szablon
  na żądanie; powłoka z siatką `count: 0` zatwierdza się z placeholderem). Mutacje: zawsze `throw`,
  ignorowanie transakcji, brak wyjątku dla `DisplayError` w transakcji - wywracają.
- **Bloker 1 (rundy 8) przez degradację.** `DisplayError` rzucają: `MenuButton` bez etykiety i jej
  pusta etykieta dostępności, każda etykieta `a11y` rozwiązywana ze stanu (Toggle, Checkbox, Select,
  pola dat, suwaki itd.), data / data-czas / strefa czasowa w złym formacie, `Match(x, x)`, odnośnik
  awatara spoza `https`/`data:image`, pusty odnośnik ikony (`checkLimits`), kod waluty (wyjątek
  `Intl` zamieniany na `DisplayError`), znacznik czasu poza TimeClip, węzły drzewa ze stanu,
  `SegmentedControl` bez etykiety i ikony, zagnieżdżony element `Sidebar` z dziećmi (katalog
  dopuszcza jeden poziom, Core tego nie sprawdza).
- **Bloker 5: walidacja Core = tylko kontrakt katalogu.** `limits.rs` ma sześć reguł, każda z
  `catalog_line`, a test `every_rule_names_a_real_field_and_its_catalog_line` czyta katalog i
  sprawdza, że wskazany wiersz wymienia to pole:
  `Heading.level` 1-6 (1547), `AreaChart.opacity` 0-1 (1965), `List.row_height_px` > 0 (1811),
  `RadioCardGroup.columns` 1-4 (2459, nowa górna granica), `SplitSize.Percent.value` 0-100 (1287),
  `AvatarRef.Initials.initials` 1-3 znaki (268, nowa; liczone w znakach, nie bajtach).
  Usunięte z Core (bez wiersza katalogu): gramatyka id (`TableColumn.id`, `Form.scope_id`,
  `ChartSeries`, `StackSegment`, `HeatmapRow`/`Column`, `KvItem.action_id`, `TimelineItem`,
  walidatory `Form`), `CodeBlock.language`, długości id i slotów (`TabItem`, `SidebarItem`,
  `MenuItem`, `NavTab`, `AccordionItem`, `FilterChipDef`, sloty `Split`/`Tabs`/`Sidebar`/
  `RichEditor`), unikalność elementów list, kolejność zakresów (daty, min/max), `Measure::Trimmed`,
  warunkowe `When`, limity `GridTrack`/`GridCol`, rozmiary wykresów, `Badge.max`, `FileInput`,
  `ValueFormat.decimals`, `TimelineItem.ts_ms` i pozostałe warunki wyświetlania. Te ostatnie żyją
  teraz tylko w przeglądarce (`DISPLAY_LIMITS` w `ui-limits.js`, przez `DisplayError`, czyli
  placeholder), razem z wygenerowaną tabelą katalogu. Zakresy dat porównują chwile
  (`2026-12-16T12:00:00` = `2026-12-16T12:00`); w Rust nie ma już reguły kolejności, więc nie ma
  czego normalizować. Wywołania `checkLimits` dla właścicieli bez reguł usunięte (kolumny tabeli,
  `scope_id`, język kodu, serie, segmenty, wiersze mapy ciepła, `KvItem`, walidatory formularza);
  klasa `tf-codeblock--lang-*` usunięta (żaden CSS jej nie używał, a nazwa ze spacją rzucała).
  Testy: Rust `only_catalog_limits_are_refused` (`Heading` 7 odrzucony, inicjały `ABCD` i puste
  odrzucone, `ŁŻĆ` przyjęte, `c++` przyjęte); JS `limits refuse with a DisplayError, by instant,
  characters and condition`, `CodeBlock displays any language name`. Skaner rendererów zawężony do
  „wartość odrzuca się tylko `DisplayError`”: lista wyjątków to szerokość wire, klucz mapy, `TestId`,
  filtr atrybutów, odwołanie do szablonu, korzeń ścieżki, kształt ścieżki i dwie reguły
  `List::validate`, które Core sprawdza. Mutacje: limit inicjałów 4 w Rust; `TypeError` zamiast
  `DisplayError` w `MenuButton` - wywracają.
- **Bloker 2 (aktywacja zakładki w Batchu gubiła dalsze operacje slotów).** Subskrypcja aktywnej
  zakładki jest `plannedSubscriber`: w transakcji działa w miejscu członka, nie w kolejce efektów.
  Nowa instancja szablonu rejestruje swoje sloty od razu (`ctx.adoptSlots` →
  `SlotManager.adoptTree`), DOM dołącza się po zatwierdzeniu, wycofanie je zdejmuje. Test `round 8
  B2: a state change that shows a Tabs template ...` (po kolei i atomowo: slot ukryty, dialog
  zamknięty, bez resyncu). Mutacje: zwykła subskrypcja, brak `adoptSlots` - wywracają.
- **Bloker 3 (SlotClear nie czyścił bufora).** `handleSlotClear` usuwa treść buforowaną dla slotu,
  również gdy slotu jeszcze nie ma; model testu własności tak samo. Test `round 8 B3: SlotClear drops
  the content buffered ...` (po kolei i atomowo); mutacja wywraca.
- **Bloker 4 (Grid gubił rozpiętość).** `placeGridChild` ustawia jeden skrót na oś:
  `gridAxis(start, span)` = `"<start|auto> / span <n>"`. Chromium 149 (Playwright): stary kod
  100x50 dla `col_span 2` / `row_span 3`, także z jawnym startem; nowy 200x150 w obu przypadkach,
  zapis `grid-area: auto / 2 / span 3 / span 2`. Test jednostkowy porównuje dokładne napisy stylu;
  mutacja wywraca.

### Wyrocznia (test własności)

- Wszystkie sloty, które Batch nazywa, są zadeklarowane w powłoce (sloty rysowane przez komponenty
  jako ukryte, bez własnego kontenera), jak wymaga `validate_slot_ownership`.
- Rodzeństwo nigdy nie ma powtórzonych id; model trzyma komponent tylko przy tym samym tagu i id,
  także korzeń slotu (`ComponentRenderer.updatable`), więc zmiana id korzenia `Flex` porzuca
  potomków (błąd modelu z ziarna `0x87651`, sekwencja 1640).
- Nowe operacje: `SlotClear` treści buforowanej, `Tabs` z szablonem aktywowany przez stan serwera
  (`active`), slot `tpl-body` w instancji szablonu, polecenia dialogu na nim.
- Model absolutny jest wyrocznią główną dla obu ścieżek: treść i bufor slotów, `hidden` każdego
  slotu, otwarcie każdego dialogu; dodatkowo komponenty widoczne przy `on` mają `hidden` zgodne ze
  stanem. Porównanie atomowo vs po kolei zostaje dla reszty (DOM, edytor, fokus, stan, kursory).
- Ziarno `0x5eed7`, 600 sekwencji (ok. 9 s); dodatkowo przepuszczone 2000 sekwencji na `0x87651` i
  2000 na `0x5eed7` (zmienne `TF_PROPERTY_SEED` / `TF_PROPERTY_RUNS`). Generator różni się od wersji z
  rundy 7, więc numery 528 i 1640 nie wskazują już tych samych sekwencji; klasa błędu fokusu po
  przejściowym dialogu została znaleziona i naprawiona (niżej).

Pokrycie (600 sekwencji): SlotContent 2919, into:present 2726, leaf 2076, into:main 1178,
visibility 638, into:aside 602, Flex 481, Grid 470, into:aside-body 468, editor 467, Card 465,
Stack 436, Box 440, edit 407, Modal 347, AsideModal 254, SlotClear 243, Split 206, TemplateTabs 203,
into:buffered 193, into:dialog-body 180, kept slot content 178, activate 174, SlotHide 164,
into:tab-body 161, delta 158, SlotShow 157, absent slot declared again 140, command on nothing 142,
into:meta 135, show_modal 114, Tabs 110, patch 110, hide_modal 96, template instantiated by state 82,
into:left 75, into:right 65, into:tpl-body 55, SlotClear of buffered content 49, plan-only slot
targeted 42. Próg: każda operacja co najmniej 25 razy.

Błędy znalezione przez nową wyrocznię (każdy naprawiony, z mutacją):

1. **Fokus po przejściowym dialogu** (`tf-modal`): dialog otwarty w tym samym zadaniu, w którym
   usunięto inny otwarty dialog, zapamiętywał jako cel powrotu odłączony element (albo `body`) i
   fokus przepadał. Teraz przejmuje cel powrotu usuniętego dialogu (`removedReturn`). Mutacja
   wywraca test własności (sekwencja 257).
2. **Szablon dołączany po zatwierdzeniu był poza drzewem logicznym**: zastąpienie `Tabs` w tym samym
   Batchu nie zdejmowało slotów jego instancji. `holds` traktuje drzewo przyjęte przez `adoptTree` jako
   część elementu, do którego dołączy. Mutacja wywraca (sekwencja 458).
3. **Kolizja id przy przyjęciu**: nowa instancja przyjmowana przed usunięciem starej nie dostawała
   slotu o tym samym id. Przyjęte drzewa czekają w `_adopted` i rejestrują się, gdy ich element
   zostanie umieszczony. Mutacja wywraca (sekwencja 136).
4. **Subskrypcja `Tabs` już zastąpionego w Batchu tworzyła instancję i rejestrowała jej slot.**
   `adoptTree` rejestruje tylko, gdy element docelowy jest w umieszczonym drzewie. Test
   `property case: a Tabs replaced earlier in the Batch instantiates nothing`; mutacja wywraca.
5. **`Tabs` nadpisywał `hidden` slotu treści przy każdej aktualizacji** (cofał `SlotHide`). Atrybut
   `hidden` należy do `SlotShow` / `SlotHide`; przełączanie na zakładkę z szablonem używa klasy
   `tf-tabs-content--off`. Test `property case: an in-place Tabs update keeps its content slot
   hidden`; mutacja wywraca.
6. Sprzątanie `Tabs` po zamknięciu panelu rzucało (`SlotManager: instance was destroyed`):
   `releaseTree` po zniszczeniu panelu nic nie robi.

### Liczby

- JS (W7: collab, editor, sdk-runtime, addon-app, components): 398 plików testów, wszystkie zielone.
  `npm test`: 800/801, jedyna porażka to niezwiązany `tentanas/format.test.js`. Test wydajności
  `filtering 10 000 items fits in 30 ms` raz zawiódł pod obciążeniem równoległej kompilacji.
- Rust `tentaflow-sdk-spec --lib`: 720/720; `tentaflow-addon-notes`: 171/171. `cargo check -p tentaflow-core`: bez błędów.
- WASM: 1480 KB / 408 KB gzip (budżet 1536 / 420; runda 7: 1511 / 416).

## Dziewiąta runda przeglądu (1-5)

Każda poprawka ma test regresji sprawdzony mutacją (cofnięcie poprawki wywraca test).

- **1. DisplayError z subskrybentów, aktualizacji i efektów.** Nowy moduł
  `sdk-runtime/display-guard.js`: renderer wkłada strażnika komponentu na stos (`withGuard`) w
  `_render`, `_rehost`, `update` i nowym `plan`; każde wywołanie zwrotne rejestrowane w tym czasie
  jest owijane raz, w miejscu rejestracji (`guarded`): `StateStore.subscribe`,
  `Collection.subscribe`, subskrypcje `__item` w `createStoreScope`, `ctx.effect` i `renderEffect`.
  `DisplayError` z takiego wywołania podmienia element komponentu na placeholder (w transakcji
  po zatwierdzeniu, poza nią od razu); inne błędy idą dalej bez zmian. `DisplayError` z updatera
  odrzuca aktualizację, a nowy render pokazuje placeholder. Bez try/catch w rendererach.
  `plannedSubscriber` przeniesiony do `display-guard.js` (znacznik przechodzi przez opakowanie).
  `Tree.count` przyjmuje teraz każdą liczbę >= 0, jak katalog (wiersz 1883); ułamek nie jest błędem.
  Test `round 9: a value only the renderer cannot show degrades its component ...`: Gauge z
  formatem daty po StatePatch 8.8e15, drzewo z `count: -1` w atomowym Batchu, Gauge na polu wiersza
  kolekcji po delcie; 0 resynców, rewizja i kursor zatwierdzone, placeholder w miejscu komponentu.
  Mutacje: brak `guarded` w `StateStore.subscribe`, w `Collection.subscribe`, brak przejęcia błędu w
  strażniku, stary warunek `Number.isInteger` dla `count` - wywracają.
- **2. Renderery nie zamieniają DisplayError na TypeError.** Jedna funkcja
  `assertValueFormat(fmt, ctx, locale)` w `bind-resolver.js` zamiast czterech kopii (tekst, wykresy,
  tabela, etykiety, suwak); błąd próbnego formatowania przechodzi bez zmian. Skaner w
  `ui-limits.test.js` sprawdza każdy `catch` we wszystkich plikach `sdk-runtime` i odrzuca nowy błąd
  innej klasy niż `DisplayError`. Znalazł jeszcze dwa miejsca: adres URL atrybutu w `BindSpec.attr`
  i adres ikony (`assertSafeAssetSrc`); oba rzucają teraz `DisplayError` (bez treści adresu w
  komunikacie). Ten sam test rundy 9: `Text` z `{number, decimals: 21}` i walutą `EURO` w powłoce
  daje placeholder, powłoka się zatwierdza, bez resynchu. Mutacje: zamiana `DisplayError` waluty na
  `TypeError` (skaner) i ponowne owinięcie błędu w `assertValueFormat` (test panelu) - wywracają.
- **3. Tabs w środku commitu.** (a) Układ powłoki jest częścią drzewa logicznego:
  `registerWithin(root)` zapisuje korzeń układu, a `adoptTree` uznaje drzewo za umieszczone, gdy cel
  leży w układzie poza każdym slotem (`_inLayout`). (b) Aktualizacja komponentu ma część planującą:
  `registerComponentUpdater` czyta `updateFn.plan`, `ComponentRenderer.plan` uruchamia ją w
  `_planNode` w miejscu członka. Dla Tabs plan przełącza konfigurację (z wycofaniem przez
  `onRollback`), usuwa instancje znikających zakładek i wiąże aktywną zakładkę od nowa (instancja
  szablonu powstaje od razu); sama aktualizacja DOM czeka na zatwierdzenie. Usunięcie
  `onRollback` planu przeżywa mutację: wycofany commit kończy się resynchronizacją, która i tak
  buduje panel od nowa, więc różnica jest nieobserwowalna; wycofanie zostaje dla spójności transakcji. (c) Słuchacz kolekcji
  oznaczony `plannedSubscriber` działa w commicie od razu (`_tell`), a `subscribeCollectionRef`
  zachowuje znacznik. Wyrocznia: generator dostał Tabs w układzie powłoki (`ltabs`, szablon z
  dialogiem `ltpl-body`), aktywną zakładkę jako literał zmieniany przez ponowne wysłanie, jako pole
  wiersza kolekcji `__ui.selected` zmieniane deltą, oraz ukierunkowanie: dialog szablonu utworzony w
  Batchu jest potem chowany (`SlotHide`, `hide_modal`). Model w `SlotModel` liczy aktywną zakładkę
  dla każdego źródła. Pokrycie (600 przebiegów, ziarno domyślne): szablon przez stan 70, przez
  edycję 32, przez deltę 59, układ 447, `tpl-body` użyty po utworzeniu 72, `ltpl-body` 253. Trzy
  kontrprzykłady jako stałe przypadki `property case`, każdy porównuje też obie ścieżki w całości.
  Mutacje: brak `_inLayout`, brak wywołania `plan`, brak natychmiastowego słuchacza w `_tell`, utrata
  znacznika w `subscribeCollectionRef` - każda wywraca test własności i odpowiedni przypadek.
  Wyrocznia znalazła przy tym błąd fokusu (ziarno 1): dialog otwarty nad innym, który potem się
  zamknął, oddawał fokus na kartę zamkniętego dialogu. `tf-modal` przekazuje teraz swój cel powrotu
  dialogom otwartym nad nim (stały przypadek `a dialog over a closed dialog returns focus ...`,
  mutacja wywraca).
- **4. Główna powłoka sdk-showcase.** Generator katalogu (`sdk-showcase/src/catalog.rs`) pomija
  opcjonalne BindRefy trybu wielu dokumentów (`doc_id`, `pending_title`), bo ten tryb wymaga pól
  innych typów, których próbka nie ustawia, i wydłuża listy do minimum z tabeli limitów
  (`StatGroup.stats` 2-6). `bundled_panels_pass_the_routing_checks` na bieżących artefaktach WASM:
  test przechodzi; notes 10/10, contacts 13/13, rag 7/7, tentavision 16/16,
  sdk-showcase 5/6 (główna powłoka, `increment` i `run-kv-demo` przyjęte; jedyna odmowa to `n2` niżej). Scenariusz Notes był nieaktualny względem N4, nie regresja: akcja `save_note` nie
  istnieje, tytuł i treść żyją w dokumencie współpracy, a stan edytora nie ma `ed.title`. Scenariusz
  tworzy teraz notatkę z tytułem przez `new_note` z `__ui.link_title` (cel wiki-linku), reszta kroków
  bez zmian; krok `Expect` usunięty razem z wariantem `Step::Expect`. To zmiana w module testowym
  `host_functions/ui.rs` (plik W2), wykonana na wyraźne polecenie tej rundy.
  Odmowa `local_action_not_approved:copy` w `n2` jest zamierzona (addon wysyła wtedy wariant bez
  kopiowania) i była przed tą rundą.
- **5. Brakujące reguły katalogu.** Dodane do `FIELD_LIMITS`, każda z wierszem katalogu:
  `ImageGallery.columns` 1-6 (3406), `Header.meta_chips` <= 6 (1007), `Header.actions` <= 4 (1008),
  `PageHeader.actions` <= 4 (1022), `SectionHeader.actions` <= 3 (1050), `Toolbar.filters` <= 12
  (1062), `Toolbar.trailing_actions` <= 4 (1065), `WelcomeHero.features` <= 5 (1121),
  `StatGroup.stats` 2-6 (1132), `SectionCard.header_actions` <= 3 (1320), `ChipPrefix.text` 1-8
  bajtów (1681, nowa miara `Measure::Bytes`; `ChipPrefix::validate` czyta tabelę zamiast własnej
  stałej) i `BulletList.items` <= 100 (1730). Tabela JS ma pole `bytes`; renderer `Chip` sprawdza
  prefiks. Pominięte świadomie: `AvatarGroup.avatars` "max 8 shown" (ile pokazać, nie odmowa),
  `StatGroup.columns` "2 | 3 | 4 | 6; default = stats.len()" (zbiór, nie zakres, a domyślna wartość
  dla 5 kart wychodzi poza zbiór: sprzeczność w katalogu do rozstrzygnięcia), limity zapytań
  kolekcji i `test_id` (już w `collection.rs`, `inline.rs`, `component.rs`), wartości w stanie
  (`MapView.zoom_path`, `Gauge.value`) i wartości domyślne. Test
  `only_catalog_limits_are_refused` sprawdza 6/7/0 kolumn galerii; usunięcie reguły wywraca test.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 403/403; `npm test`
805/806 (jedyny błąd to znany test TentaNas `format.test.js`); `tentaflow-sdk-spec` 720 + 7;
codec WASM 1481 KB surowy (budżet 1536), 408 KB gzip (budżet 420).

## Dziesiąta runda przeglądu (B1-B7 i uwagi)

Każda poprawka ma test regresji sprawdzony mutacją (cofnięcie poprawki wywraca test).

- **B1. Planowanie Tabs i szablonów poprawne z konstrukcji.** Trzy zasady zamiast łatek:
  (1) Każda instancja szablonu jest rejestrowana w SlotManagerze w miejscu członka, także ta
  utworzona przy renderze powłoki: SlotManager powstaje teraz PRZED renderem układu, a
  `registerWithin(root)` rejestruje układ razem ze wszystkimi drzewami przyjętymi (`adoptTree`)
  pod nim. Wyszukiwanie zadeklarowanych slotów idzie przez `findWithin` (układ i drzewa przyjęte).
  (2) Każda aktualizacja ma własny plan: kontroler Tabs trzyma plany w `WeakMap` po komponencie,
  `update` przy flushu tylko rysuje pasek i wygląd z planu tej aktualizacji (`buildStrip`,
  `applyLook`), niczego nie planuje ani nie przebudowuje ponownie i nie usuwa instancji (robi to
  plan, z wycofaniem). Wycofanie planu przywraca konfigurację i subskrypcję aktywnej zakładki.
  (3) Planowanie obejmuje domknięcie zależności: obserwator kolekcji pochodnej (`attach`) i
  odświeżenie jej warunków (`bindValues`) są `plannedSubscriber`, więc delta do źródła `notes`
  przelicza `tags` w commicie, w miejscu członka, z dziennikiem i wycofaniem.
  Przy okazji znaleziony istniejący błąd: pierwszy efekt powłoki wołał `observe(shell)`, które
  rejestrowało od nowa nieaktualne kontenery i odtwarzało zbuforowaną treść; teraz `watch(shell)`
  (sam obserwator, bez ponownej rejestracji).
  Wyrocznia: generator wytwarza wszystkie trzy przypadki B1 i warianty: powłoka w Batchu (z
  szablonem aktywnym w `initial_state` lub nie), usunięcie i przywrócenie zakładki t1 w jednym
  Batchu (instancja z przywrócenia), aktywna zakładka z kolekcji pochodnej `tags` przy delcie do
  `notes`. Model `SlotModel` liczy to samo; nowa kontrola `orphaned` odrzuca slot, którego
  najbliższy komponent nie ma rekordu renderu (osierocony kontener zniszczonej instancji). Pokrycie
  (600 przebiegów, ziarno domyślne, minimum 25 każdej notatki): powłoka w Batchu 103, szablon
  układu aktywny w `initial_state` 188, zakładka usunięta 121, przywrócona 72, usunięta i
  przywrócona w jednym Batchu 72, instancja z przywrócenia 52, aktywna z kolekcji pochodnej 87,
  instancja przez kolekcję pochodną 52. Ziarna 0, 1, 2, 3, 77, 1234 przechodzą. Trzy stałe
  przypadki `property case` (B1 a, b, c). Mutacje wywracające: `registerWithin` bez drzew
  przyjętych, SlotManager tworzony po układzie, ponowne planowanie przy flushu, pasek usuwający
  instancje (dopiero po dodaniu kontroli `orphaned`), obserwator kolekcji pochodnej bez
  `plannedSubscriber`, `watch` zamienione na `observe`.
- **B2. DisplayError w zatwierdzanej aktualizacji.** W transakcji (plan) DisplayError odrzuca
  aktualizację i komponent renderuje się od nowa z placeholderem; DisplayError w aktualizacji
  wykonywanej po zatwierdzeniu degraduje element w miejscu (`_degradeElement`), drzewo i
  subskrypcje zostają spójne, bez resynchronizacji. Inne błędy idą dalej bez zmian. Test
  `round 10 B2` (Tree z `lazy_load` i `count: -1`). Mutacja (`return false` zamiast degradacji)
  wywraca.
- **B3. Formaty i skale.** Heatmapa kategoryczna sortuje progi (stabilnie) zamiast rzucać
  TypeError; `[10, 5]` działa. `toNumeric` zwraca BigInt albo skończoną liczbę, Intl formatuje
  BigInt dokładnie (`9007199254740993n` z formatem `number` daje `9007199254740993`); skale
  `bytes`/`duration` zamieniają na liczbę i rzucają DisplayError, gdy wynik nie jest skończony;
  zły typ daty to DisplayError. Test behawioralny `round 10 B3` przechodzi przez każdy format i
  skalę z wartościami granicznymi (Text, BindSpec, Gauge, Heatmap; dwa Batche na wartość) i
  wymaga zera resynców. Test znalazł istniejący błąd: `String(mapa)` mapy stanu bez prototypu
  rzucał w rendererze tekstu przy flushu; mapy stanu (`stateMap()` w `state-store.js`) mają teraz
  nienumerowalne `Symbol.toPrimitive` zwracające JSON. Mutacje wywracające: TypeError przy
  nieposortowanych progach, RangeError dla BigInt poza 2^53, TypeError zamiast DisplayError dla
  złego typu liczby i daty, brak `Symbol.toPrimitive`.
- **B4. Degradacja i właściciel elementu.** `_degradeElement` zapisuje podmianę
  (`_replaced`), kopiuje `hidden` na placeholder, zwalnia sloty i niszczy element; `shown(el)`
  idzie łańcuchem podmian, `renderTemplate` zwraca `element` przez `shown`, a SlotManager
  umieszcza i usuwa przez `shown`. Ukryta instancja szablonu degraduje ukryta, jej zakładka pokazuje
  placeholder, a usunięcie zakładki usuwa placeholder. Test `round 10 B4`; mutacje (brak
  `_replaced.set`, brak kopii `hidden`) wywracają.
- **B5. Liniowa rejestracja drzew.** `_treesUnder` to jedno DFS ze zbiorem `seen`, najgłębsze
  najpierw; każde drzewo odwiedzone raz. Test `round 10 B5`: 14 poziomów zagnieżdżonych Tabs z
  szablonami, liczba wywołań `_registerOwnSlots` <= 2 * (poziomy + 1). Mutacja (brak `seen`)
  wywraca.
- **B6. StatGroup.** `check_limits` mierzy brakujące lub puste pole wartością domyślną z
  `ComponentMeta` (`default_measure`: `Option` nie ma wartości, `default` to 0, literał jest
  parsowany), więc brak `stats` jest odrzucany jak pusta lista. `FieldLimit` ma nowe `one_of`;
  `StatGroup.columns` przyjmuje tylko {2, 3, 4, 6} (wiersz 1133), 0 i 255 są odrzucane. Tabela JS
  (`ui-limits.js`, wygenerowana) ma `oneOf`; renderer StatGroup woła `checkLimits`. Test
  `only_catalog_limits_are_refused` dostał przypadki: 5 kart bez kolumn i 3/3 przyjęte, kolumny 0,
  5, 255 i brak `stats` odrzucone. Sprzeczność katalogu zostaje: domyślne `columns =
  stats.len()` dla 5 kart wychodzi poza zbiór, więc wartość domyślna nie jest sprawdzana zbiorem
  (sprawdzana jest tylko jawna).
- **B7. Łańcuch powrotu fokusu `tf-modal`.** Dialogi odłączane w tym samym zadaniu trafiają do
  zbioru `leaving` do mikrozadania przywracania; `_restoreFocus` przekazuje cel powrotu
  dialogom z `[...openStack, ...leaving]`. Gdy nie ma gdzie wrócić, a fokus jest w dialogu, fokus
  jest zdejmowany (`blur`). Test `tf-modal.test.js` (A, B, C; A i B usunięte razem; zamknięcie C
  wraca do otwierającego) i stały przypadek wyroczni dla `blur`; obie mutacje wywracają.
- **Uwagi.** (1) Przegląd `bundled_panels_pass_the_routing_checks` w `host_functions/ui.rs` (moduł
  testowy pliku W2, na polecenie rundy) sprawdza teraz, że każdy krok `Open`/`Reopen` dostał
  przyjętą `PanelShell`, więc główna powłoka i ponowne otwarcie notatki są asercją, nie wydrukiem.
  (2) AvatarGroup pokazuje najwyżej 8 awatarów (wiersz 1718) niezależnie od `max_visible`; 10
  awatarów z `max_visible: 10` daje 8 i `+2`; mutacja wywraca. (3) Wycofanie planu Tabs zostaje i
  ma test obserwowalny `round 10: a rolled-back Tabs update ...`: po wycofaniu aktualizacji
  usuwającej t1, gdy panel czeka na powłokę, `change` na starym pasku tworzy instancję szablonu;
  mutacje (brak przywrócenia `cfg`, brak całego `onRollback`) wywracają.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 413/413; `npm test`
815/816 (jedyny błąd to znany test TentaNas `format.test.js`, kody odmów innego zadania). `tentaflow-sdk-spec` lib 720/721:
jedyny błąd to `wire_numbers_are_append_only`, brak w `wire-numbers.lock` wpisów
`ClientLogLevel` i `ServerFnResult` (typy modułów klienta innego zadania, nie W7); testy limitów i
`walk.rs` przechodzą. `bundled_panels_pass_the_routing_checks`: przechodzi z nową asercją powłoki;
notes 10/10, contacts 13/13, rag 7/7, tentavision 16/16, sdk-showcase 5/6 (zamierzona odmowa `n2`).
Codec WASM: 1500 KB surowy (budżet 1536), 422 KB gzip (budżet 420), czyli PONAD budżetem o 2 KB.
W rundzie 9 było 1481 / 408. Wzrost pochodzi głównie spoza W7: w tym czasie inne zadanie dodało
do codeca kontrolę ramek modułów klienta (`tentaflow-protocol-wasm/src/body.rs`,
nowy `tentaflow-sdk-spec/src/protocol/ui/client_module.rs`, +381 wierszy w `schema/data.rs`).
Udział W7 w tej rundzie to pole `one_of` w `FieldLimit` i `default_measure` (szacunkowo poniżej
1 KB gzip). Pomiaru bez cudzych zmian nie wykonałem: wymagałby cofnięcia cudzych plików we
wspólnym drzewie. Budżet do rozstrzygnięcia przez koordynatora.

## Jedenasta runda przeglądu (B1-B8, uwagi, budżet WASM)

Każda poprawka ma test regresji sprawdzony mutacją. Narzędzie mutacji cofa teraz wyłącznie własną,
dokładną podmianę tekstu (znacznik wokół mutanta, zamiana odwrotna), bez kopii zapasowej i bez
kopiowania całego pliku; w drzewie nie ma plików `.mutbak`.

- **B1. Przynależność do drzewa z jednego logicznego źródła.** `holds()` i `adoptedInto` zastąpiła
  mapa `joins` (odłączony korzeń -> element, do którego dołącza) i `logicalParent(el)`.
  `_member(vn)` liczy przynależność z planowanych dzieci (`kids`): węzeł należy do drzewa tylko
  wtedy, gdy jest planowanym dzieckiem swojego rodzica albo leży w obszarze dzieci kontenera bez
  planu; drzewa zwolnione (`_released`) są wyłączone. `_placed(el)` idzie logicznym rodzicem do
  najbliższego zarejestrowanego slotu i pyta o przynależność jego treści. Fizyczne `contains` nie
  rozstrzyga niczego. Testy `round 11 B1` (Tabs usunięty z zachowanego Flex nie bierze treści
  slotu; instancja szablonu porzucona przez wcześniejszego członka nie umieszcza drzew przyjętych,
  trzy poziomy Tabs). Wyrocznia: generator wytwarza sekwencję B1 (Flex bez Tabs, aktywacja t1,
  treść `tpl-body`, Flex przywrócony z Tabs); pokrycie przy ziarnie domyślnym: usunięcie 37,
  przywrócenie 26. Mutacje wywracające: brak wyłączenia obszaru dzieci, brak kontroli zwolnienia.
- **B2. Nakładka stanu tworząca własny slot.** `handleSlotContent` stosuje `state_overlay` raz,
  wewnątrz transakcji, a dopiero potem szuka slotu; gdy slotu nie ma, fragment trafia do
  `_pendingContent` (teraz `Map<slot, fragment>`, z dziennikiem rejestru), a `registerSlot`
  odtwarza go w commicie. `_applySlotContent` usunięte. Test `round 11 B2`; mutacja (szukanie
  slotu przed nakładką) wywraca. Przeniesienie nakładki poza commit jest mutantem równoważnym.
- **B3. Druga planowana aktualizacja zdegradowanego elementu.** Operacja liścia sprawdza
  `_renewedAfterDegrade`: gdy element pokazuje placeholder z wcześniejszego kroku tego samego
  flushu, komponent renderuje się od nowa (`renew` w ComponentRendererze: nowy render, zapis
  podmiany, zwolnienie slotów, podmiana w DOM) zamiast aktualizacji, która by resynchronizowała.
  Plan Tabs porzuca instancje szablonów oznaczone `data-tf-degraded`. Dwa testy `round 11 B3`
  (dokładna sekwencja recenzenta: placeholder, rewizja 1, bez resynchronizacji; Tree przełączony
  na drugą ścieżkę węzłów pokazuje nowy stan). Mutacja (brak `renew` w operacji liścia) wywraca.
  Gałąź `renew` dla kontenerów i `isLive` okazały się nieosiągalne (kontener nie zgłasza
  DisplayError przy flushu, a próbny render widzi zły stan) i zostały usunięte razem z testem.
- **B4. Ta sama treść przywraca zdegradowany komponent.** Pominięcie przy równości
  (`componentDeepEqual`) nie dotyczy poddrzew z placeholderem (`_degradedIn`). Testy `round 11 B4`
  (to samo drzewo i ten sam Tabs wysłane ponownie renderują się od nowa); obie mutacje wywracają.
- **B5. Mapy pośrednie.** `writeAtPath` tworzy pośrednie mapy przez `stateMap()` (segmenty klucza i
  indeksu), tak samo korzenie, `applyReset`, `destroy`, snapshot i mapy robocze `canApplyAll`.
  `Object.create(null)` zostaje tylko w definicji `stateMap` i w `holder`. Test `round 11 B5`
  (`{"a":5}` po patchu `v.a`, `{"k":1}` po patchu `l[0].k`); obie mutacje wywracają.
- **B6. Liniowa przynależność.** `_member` ma pamięć na zapytanie (każda para węzeł-cel liczona
  raz), `_slotsIn` jeden filtr ze wspólną pamięcią, `_treesUnder` pamięć głębokości ze zbiorem
  `onPath`. Test `round 11 B6`: zagnieżdżone Flex razem z łańcuchem zagnieżdżonych Tabs z
  szablonami i `SlotClear('main')`; liczba odczytów `parentNode` i wywołań `contains` przy
  głębokości 8/16/32 to 114/218/426, każdy iloraz < 2,6. Mutacje (brak pamięci `_member`, brak
  pamięci głębokości) wywracają.
- **B7. Wycofanie kolekcji pochodnej.** `DerivedCollection._saveState` przywraca liczniki,
  skompilowane warunki, ich klucz i `cut`; dziennik jest na początku `_rebuild` i
  `_onSourceChange`. Zwykła delta jest proporcjonalna do zmiany: dziennik nie kopiuje już map
  (wcześniej `new Map(items)`, `new Map(folded)` i kopia liczników przy każdym commicie), tylko
  zapisuje poprzednią wartość każdego zmienionego klucza (`_put`, `_drop`, dziennik w
  `commitScope` kolekcji); reset tworzy nowe mapy zamiast czyścić stare, więc wycofanie zachowuje
  je w całości. Testy: wycofana delta i wycofana zmiana warunku przywracają liczniki i warunki;
  `cut` kolekcji ponad `max_items`; nowy test kosztu: delta jednego wiersza w commicie przy 500 i
  4000 wierszach wykonuje tyle samo zapisów do map (z kopią: 2033 wobec 16033), a wycofanie
  przywraca wiersze, liczniki i całe źródło po wycofanym resecie. Mutacje wywracające: kopia map
  wierszy, kopia liczników, brak zastosowania dziennika, zapis wiersza lub licznika bez
  dziennika, czyszczenie map przy resecie, dziennik usunięty z `_rebuild` lub `_onSourceChange`,
  brak przywrócenia liczników, warunków, klucza lub `cut`.
- **B8. Fokus po usunięciu kilku dialogów.** Dialogi odłączone w jednym zadaniu rozlicza jedno
  mikrozadanie `settleLeaving`: cele powrotu są rozwiązywane łańcuchem przez usuwaną grupę,
  dialogi otwarte, które wracałyby do grupy, dostają rozwiązany cel, a fokus jest przywracany raz,
  przez dialog otwarty najpóźniej (`_openedAt`), i tylko do celu wewnątrz najwyższego dialogu,
  który został otwarty; w przeciwnym razie fokus przechodzi do tego dialogu. Fokus przeniesiony
  świadomie gdzie indziej zostaje. Test `tf-modal.test.js` (obie kolejności usuwania, b2 usunięty
  razem z C, kontrolka A pod B). Wszystkie cztery mutacje wywracają.
  Wyrocznia znalazła przy tym niespójność samego testu własności (przebieg 227): test ustawiał
  fokus na edytorze pod otwartym dialogiem układu, czego użytkownik nie może zrobić; po usunięciu
  dialogu szablonu fokus słusznie wracał do dialogu otwartego, a nie za niego. Test ustawia teraz
  fokus tylko tam, gdzie użytkownik może go postawić.
- **Uwagi.** (1) Tabs: `applyActive` zaznacza `''`, gdy aktywny identyfikator jest pusty albo nie
  należy do zakładek (tf-tabs traktuje brak wartości i `"null"` jako pierwszą zakładkę). Test
  `round 11: a Tabs whose active id is null or unknown marks no tab`; mutacja wywraca. Obraz
  wyroczni (`panelPicture`) zawiera wartość paska zakładek. (2) Test granic (runda 10 B3) sprawdza
  teraz oczekiwane wartości: tekst każdego formatu dla Text i BindSpec (wartość, której format nie
  pokaże, degraduje BindSpec, a Text pokazuje ją jako napis), `value` i `display-value` Gauge,
  komórki każdej skali Heatmap, po obu Batchach na wartość. Mutacje (brak subskrypcji tekstu, brak
  subskrypcji komórek) wywracają. (3) StatGroup: jawne 5 kolumn jest dozwolone. Zmiana katalogu,
  wiersz 1133: `1: columns u8 // 2 | 3 | 4 | 5 | 6; default = stats.len()` (było `2 | 3 | 4 | 6`).
  `limits.rs`: `one_of(&[2.0, 3.0, 4.0, 5.0, 6.0])`; test `walk.rs` przyjmuje 5 kart w 5
  kolumnach, odrzuca 0, 7 i 255. Sprzeczność z rundy 10 (domyślne 5 kolumn poza zbiorem) znika.
  (4) Wyszukiwanie przeciwne: ziarna 1-9 po 800 przebiegów (w tym z nowym generatorem B1)
  przechodzą.
- **Budżet WASM.** Pomiar symboli (build bez `strip`, tabela nazw) potwierdził, że wzrost był mój,
  a nie innego zadania, jak napisałem w rundzie 10: `check_limits` w rundzie 10 był wołany przez
  wspólne przejście drzewa (`walk.rs`), więc codec linkował `check_limits`, `default_measure`,
  `FieldLimit::admits` i całą tabelę `FIELD_LIMITS` z napisami. Codec tych reguł nie potrzebuje
  (limity katalogu sprawdza Core, renderery sprawdzają je z tabeli JS generowanej z `limits.rs`).
  Zmiana: `TreeVisitor` ma hak `shaped_fields` (z `ShapedFields`: właściciel, wariant, metadane
  pól, dostęp do wartości), wołany przez przejście dla każdego ukształtowanego komponentu;
  `check_limits` wywołuje go tylko `Validator` (Core). Wizytator codeca `RequiredFields` używa
  domyślnej, pustej implementacji, więc kod limitów nie jest linkowany. Jedno źródło prawdy
  zostaje (`limits.rs` dla Core i generatora tabeli JS). Symbole: przed: kod 1094770 B, dane
  591484 B, funkcje limitów 2687 B w 4 funkcjach; po: kod 1085302 B, dane 577168 B, funkcji
  limitów 0. Codec po wasm-bindgen: przed 1500 KB / 422 KB gzip, po 1477 KB / 406 KB gzip (budżet
  1536 / 420, bez podnoszenia).

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 427/427; `npm test`
829/830 (jedyny błąd to znany test TentaNas `format.test.js`, kody odmów innego zadania);
`tentaflow-sdk-spec` 722/722 (lib) + 7/7. `check -p tentaflow-core`: `build.rs` wygenerował tabelę
`www/js/generated/ui-limits.js` z `oneOf: [2, 3, 4, 5, 6]`; kompilacja biblioteki kończy się trzema
błędami `missing field org_id in event_bus::Event` w `tentaflow-core/src/addon/mod.rs` (praca innego
zadania, plik spoza W7). Plików W2 w tej rundzie nie zmieniałem.

## Dwunasta runda przeglądu (B1-B7, uwaga o `canApplyAll`)

Każda poprawka ma test regresji sprawdzony mutacją (narzędzie z rundy 11: znacznik wokół mutanta,
zamiana odwrotna, bez kopii; node z `--test-force-exit`). Po rundzie w drzewie nie ma znaczników
`__MUT__` ani plików `.mutbak`.

- **B1. Degradacja liczona na drzewie logicznym.** `_degradedIn(vn)` nie przeszukuje już
  fizycznego DOM. Dla węzła z planowanymi dziećmi pyta rekurencyjnie dzieci (`vn.kids`), a własny
  element (przez `renderer.shown()`) sprawdza z pominięciem obszaru dzieci kontenera. Nowe
  publiczne `degradedTree(root, skip)` przechodzi stosem po elementach pokazywanych teraz, nie
  wchodzi w treść slotów (`data-slot-id`) i dołącza drzewa przyjęte, odłączone w tym flushu
  (`_adopted` bez `parentNode`, niezwolnione, kluczowane przez `joins`). Testy `round 12 B1`
  (Flex z tekstem, Tree z liczbą węzłów -1, jeden Batch dodaje Tree, poprawia liczbę na 2 i wysyła
  identyczny Flex; wariant z instancją szablonu utworzoną i zdegradowaną w tym samym Batchu).
  Mutacje wywracające: brak rekurencji po `kids`, brak przejścia po drzewach przyjętych.
- **B2. Plan Tabs widzi zdegradowanych potomków.** Plan porzuca instancję, gdy
  `ctx.degradedWithin(instance.element)` (ten sam `degradedTree` przez `slotTrees.degraded`), a nie
  tylko atrybut korzenia instancji. Test `round 12 B2` (Gauge w Flex w szablonie, wartość daty
  8.8e15, potem 1000, ponownie wysłany Tabs); mutacja (sam atrybut korzenia) wywraca.
- **B3. Usunięcie odnowionego liścia sprząta subskrypcje.** `destroy(element)` niszczy także
  `shown(element)`, a `renew` wykonuje `release` i `destroy` starego elementu przed zapisem
  podmiany, więc nie niszczy nowego. Test `round 12 B3` (subskrypcje [0,0,0] po usunięciu), test
  rundy 11 B3 sprawdza dodatkowo, że nowy element nadal subskrybuje. Mutacje (destroy bez
  `shown`, odwrócona kolejność w `renew`) wywracają.
- **B4. Wycofanie pochodnej kolekcji przywraca `_sourceLoading`.** `_saveState` zapisuje i
  odtwarza `sourceLoading`. Test: delta bez resetu z `finalChunk: false`, próbny commit pustej
  ostatniej delty wycofany, ponowne zastosowanie ostatniej delty powiadamia subskrybentów
  (`seen.at(-1) === 2`). Mutacja (brak odtworzenia) wywraca.
- **B5. tf-modal: zamknięcia atrybutem i usunięcia rozliczane razem.** Zamknięcie atrybutem nie
  oddaje już fokusu synchronicznie; tak jak odłączenie dołącza do grupy `leaving` (`_leave()`,
  jedno zadanie mikrotaskowe na grupę), a `settleLeaving` bierze dialogi odłączone albo bez
  `open`. Każdy automatyczny powrót fokusu trafia tylko do celu wewnątrz najwyższego otwartego
  dialogu (albo dowolnie, gdy żaden nie jest otwarty). `_restoreFocus` usunięte. Test "dialogs
  closed and removed in one task settle together, never behind a dialog still open" (obie
  kolejności, dwa dialogi otwarte w jednym zadaniu). Mutacje wywracające: brak kontroli
  najwyższego dialogu, filtr grupy bez zamkniętych atrybutem, synchroniczny powrót przy zamknięciu
  atrybutem. Istniejące testy czekają teraz na mikrotask po zamknięciu; porównania
  `document.activeElement` są porównaniami tożsamości (`assert.ok(a === b)`), bo nieudane
  `assert.equal` na elementach happy-dom formatował je przez minuty i wyglądał jak zawieszenie.
- **B6. Usunięcie N rodzeństwa Tabs w jednym przejściu.** `_followTree` zbiera węzły wszystkich
  usuniętych i woła `_slotsIn(vns)` raz; `_member(vns)` przyjmuje listę ze wspólną pamięcią.
  Test szerokości: wiersz Flex z N Tabs (sloty `ws{i}`) zastąpiony jednym tekstem, N = 32, 64,
  128, 256, każdy iloraz < 2.6. Liczniki: 43 / 75 / 139 / 267; mutant (pętla po węźle) 1252 /
  4548 / 17284 / 67332.
- **B7. Preflight odrzuconego lub pominiętego Batcha nie zmienia świeżości.** `UiFreshness.fork()`
  kopiuje oczekiwany `msg_id`, dotknięcia slotów i ścieżek, podłogę, lokalne sloty i ścieżki oraz
  podłogę epoki; `checkBatch` sprawdza kroki stanu na kopii. Testy `round 12 B7` (inny panel, inna
  epoka); mutacja (żywa świeżość) wywraca. Dziennik świeżości do wycofania commitu dodałem i
  usunąłem: każde wycofanie kończy się resynchronizacją, a nowa powłoka resetuje świeżość, więc
  jego skutek był nieobserwowalny.
- **Uwaga: `canApplyAll` bez kopii identyfikatorów.** Symulacja używa nakładki `idOverlay(base)`
  (zbiory dodanych i usuniętych nad mapą bazową, przy resecie nad pustą). Test kosztu liczy też
  `Set.prototype.add` i obejmuje preflight przed commitem; test `max_items` dostał przypadki
  różnych identyfikatorów. Mutacje (kopia, brak każdej z dwóch kontroli `has`) wywracają.
- **Audyt decyzji opartych na DOM w ścieżce commitu.** Przejrzałem sdk-runtime pod kątem
  `contains`, `parentNode`, `querySelector`, `hasAttribute` w planowaniu. Zamienione: `_degradedIn`
  i plan Tabs. Pozostałe miejsca nie planują albo czytają stan już zatwierdzony: fokus w
  `placeChildren`, obsługa MutationObserver, `replaceWith` renderera, przebudowa paska Tabs,
  `_stagedRoot` (pierwsze dziecko zatwierdzonego DOM), `_autoRegisterTree` na odłączonych nowych
  drzewach.
- **Audyt stanu dotykanego przez preflight.** `store.canApplyAll` pracuje na mapach roboczych,
  `collections.canApplyAll` jest symulacją tylko do odczytu (nakładka), świeżość jest kopiowana
  (`fork`), `checkShellBatch` ma własną świeżość i tymczasowy magazyn, `_accepts` renderuje cień,
  który po sobie sprząta. Żaden żywy stan nie jest zmieniany przed commitem.

- **`reissue` niesie otwarte karty (prośba W9).** Limit mapy uchwytów (64 wpisy, §2.4) usuwa
  wpisy dokumentów spoza `__ui.tabs` "z `include_state`", a wywołanie `reissue` wysyłało tylko
  `{doc_ids, nonce}`. Teraz parametry to `{doc_ids, nonce, "__ui.tabs": <wartość>}`: klucz to
  kropkowana ścieżka, jak przy `include_state`, wartość to klon bieżącej wartości `__ui.tabs`
  (lista rekordów kart) odczytany w chwili wysłania, albo null, gdy jej nie ma. `PanelDocs`
  dostał od panelu `uiValues(paths)` (to samo `UiState.valuesFor`, którego używa
  `include_state`). Katalog `RichEditor` nie ma pola, które by tę ścieżkę nazywało, więc renderer
  nazywa ją stałą `REISSUE_INCLUDE_STATE` zgodnie z §2.4; ogólniejsze rozwiązanie wymagałoby
  nowego pola katalogu. Test `reissue carries the open tabs as __ui.tabs`; mutacja (parametry bez
  wartości kart) wywraca.
- **Uruchamianie testów.** Pliki testów sdk-runtime z własnym mini-runnerem (bez testów
  `node:test`) pod `--test --test-force-exit` w Node 26 wyczerpują stertę po przejściu testów;
  bez tej flagi kończą się w ułamku sekundy. Pełny zestaw uruchamiam bez niej (narzędzie mutacji
  używa jej tylko dla plików `node:test`), z `--test-concurrency=2` i przez kolejkę budowania.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 437/437; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 839/840 (jedyny błąd to znany test
TentaNas `format.test.js`, kody odmów innego zadania). W tej rundzie nie zmieniałem kodu Rust ani
plików W2; codec WASM bez zmian (1477 KB / 406 KB gzip z rundy 11).

## Trzynasta runda przeglądu (1-6)

Kolejność wg recenzji: najpierw dwie poprawki ścieżki głównej Notatek, potem brzegowe. Każda ma test
regresji sprawdzony mutacją (narzędzie jak w rundzie 12). Po rundzie w drzewie nie ma znaczników
`__MUT__` ani plików `.mutbak`.

- **1. Historia nie pobiera wersji przez uchwyt innego dokumentu.** Przy przejściu A -> B
  `applyOptions` podawał już wersję wybraną dla B, a `syncCompare` w `tf-rich-editor` działał
  jeszcze na wpisie A, więc wychodziło `GetVersion(wersja B, uchwyt A)` przed `Leave(A)` i
  `Open(B)`. Renderer przekazuje teraz opcję `versionDoc` (dokument, do którego należy wybrana
  wersja), a `syncCompare` pokazuje porównanie tylko dla wpisu tego dokumentu; dla innego
  zamyka poprzednie porównanie. Porównanie B rusza dopiero, gdy edytor pokazuje B. Test
  `switching A to B with a version picked for B never fetches it through A (round 13 #1)`
  (żadnej ramki `get_version`, `Open(B)` wychodzi); mutacja (brak warunku dokumentu) wywraca.
- **2. Nowa notatka utworzona przed załadowaniem bibliotek edytora zachowuje uchwyt.**
  `PanelDocs.evaluate()` bez magazynu dokumentów kończył się od razu, więc `creating` i powiązanie
  z intencją akcji nie powstawały: mapa, Hello i ack przychodziły przed `docStore()`,
  `creating_path` zostawał, uchwyt nie był przyjęty, a wychodził zbędny `note_reissue`. Teraz bez
  magazynu `evaluate()` śledzi `creating` (`trackCreating`) od początku; ack kończy `creating`
  jak zwykle, a mapa jest rozliczana po załadowaniu magazynu istniejącą ścieżką późnego
  utworzenia (przyjęcie albo zwolnienie uchwytu). Test `"new note" answered before the editor
  libraries load keeps its handle and asks nothing more (round 13 #2)` (mapa, Hello i ack przed
  magazynem); mutacja wywraca.
- **3. Lokalne `retry` nie blokuje powrotu dokumentu do kolekcji.** Negatywny wynik `reissue`
  (ack `error`/`ok` po automatycznym ponowieniu, `rate_limited` ponad limit, inne odrzucenia, w
  tym `no_ack`) trafia teraz do `reissuePhase` (dawniej `mapPhase`, razem z `gone`/`retry` z
  mapy), a nie do `local`, które zostaje wyłącznie dla odmów `Open`. `reissuePhase` liczy się
  tylko poza kolekcją (`needsRequest`, `publishView`), więc dokument, który wraca do kolekcji,
  od razu dostaje `Open`. Usunięcie wpisu mapy czyści `reissuePhase`. Test `a refused reissue
  never holds a document that comes back to the collection; a removed map entry asks again
  (round 13 #3)`; mutacje (wynik do `local`, brak czyszczenia przy usunięciu wpisu) wywracają.
  Czyszczenie `reissuePhase` przy powrocie do kolekcji dodałem i usunąłem: przeżyło mutację, bo
  w kolekcji ten stan i tak nie jest czytany.
- **4. Błąd kodowania `reissue` nie zostawia edytora w ładowaniu.** `sendAction` przy błędzie
  kodowania woła `onOutcome(error)` i zwraca null; `sendReissue` traktował null jako "czekaj na
  powłokę" i blokował zaplanowane ponowienie. Teraz `intent === null` oznacza oczekiwanie na
  powłokę tylko wtedy, gdy ta sama paczka nadal czeka (`this.reissueBatch === batch`). Test
  `a reissue that fails to encode retries after its error, not after a shell that never comes
  (round 13 #4)`; mutacja wywraca.
- **5. Dialog zamknięty i otwarty ponownie w jednym zadaniu.** Ponowne otwarcie brało jako cel
  powrotu fokus wewnątrz dialogu (odrzucony) i gubiło otwierającego, więc następne zamknięcie
  oddawało fokus do `body`. Teraz, gdy dialog czeka w grupie `leaving`, a fokus jest jeszcze w
  nim, poprzedni `_returnFocus` zostaje. Test `a dialog closed and opened again in one task
  still returns focus to its opener (round 13 #5)`; mutacja wywraca.
- **6. Zwalnianie instancji szablonów liniowo.** Każda żywa instancja usuniętego Tabs zwalniała
  swoje drzewo osobno, a każde zwolnienie pytało o wszystkie zarejestrowane sloty. Menedżer
  slotów pamięta korzenie drzew, których sloty już wyrejestrował (`_followedOut`, z cofaniem
  przy rollbacku); `releaseTree` pod takim korzeniem nie przeszukuje slotów ponownie (w takim
  drzewie żaden slot nie jest już rejestrowany, `adoptTree` rejestruje tylko w drzewach
  umieszczonych). Test liniowości rozszerzony: N usuwanych Tabs z żywymi szablonami obok N
  zachowanych slotów, N = 32/64/128/256: 179 / 339 / 659 / 1299 operacji (przed poprawką
  2419 / 8915 / 34195 / 133907, jak w recenzji); mutacja (brak pominięcia) wywraca.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 443/443; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 845/846 (jedyny błąd to znany test
TentaNas `format.test.js`, kody odmów innego zadania). Bez zmian w Rust, w plikach W2 i w codecu
WASM.

## Czternasta runda przeglądu (1-5)

Najpierw poprawka ścieżki głównej (1), potem brzegowe. Każda ma test regresji sprawdzony mutacją.
Po rundzie w drzewie nie ma znaczników `__MUT__` ani plików `.mutbak`.

- **1. Nowa notatka zamknięta przed załadowaniem magazynu.** Mapa, Hello i ack przychodziły przed
  magazynem, potem zamknięcie karty usuwało wpis mapy, więc po załadowaniu numer uchwytu był
  nieznany: brak `Leave`, Hello buforowane, wpis w `lateCreates`. `PanelDocs` zapamiętuje teraz
  wartości mapy widziane przed magazynem (`earlyMap`); po załadowaniu `settleEarlyMap()`
  rozlicza wpisy, których mapa już nie ma, zwykłym `takeMapEntry` (rozpoznane późne utworzenie,
  brak zainteresowania, więc `Leave` uchwytu i odrzucenie buforowanych ramek przez klienta). Test
  `a new note closed before the editor libraries load leaves its handle and keeps nothing (round
  14 #1)`; mutacje (brak rozliczenia, brak zapamiętania) wywracają. Dodatkowe usuwanie z
  `lateCreates` przeżyło mutację (gałąź późnego utworzenia już je usuwa) i zostało usunięte.
- **2. Późna odpowiedź `reissue` nie podmienia nowszego uchwytu.** Regresja poprawki 3 z rundy
  13: po `no_ack` dokument wracał do kolekcji i dostawał uchwyt 12 przez `Open`, a późna mapa z
  bieżącym jeszcze `nonce` dawała `Leave(12)` i przyjęcie 13 (wariant `gone` odkładał zmiany).
  Udane wysłanie `Open` unieważnia teraz poprzednią próbę `reissue` (`ds.attempt = null`), więc
  późny uchwyt jest zwalniany, a późny wynik negatywny ignorowany. Test `a late reissue answer
  after the collection gave the document back is ignored (round 14 #2)`; mutacja wywraca.
- **3. Porażka uchwytu z `reissue` przed Hello nie blokuje powrotu do kolekcji.** Brak Hello w
  20 s albo drugie `Closed` przed Hello ustawiały `ds.local = 'retry'` (a drugi przypadek
  zostawiał `closedReason = 'unavailable'`). `claim` zapisuje teraz źródło uchwytu
  (`handleSource`: `open` albo `map`), a `attemptFailed` dla uchwytu z mapy kończy tylko próbę
  `reissue`: `reissuePhase = 'retry'`, wyzerowany licznik `closedBeforeHello` i wyczyszczony
  `closedReason`; porażka uchwytu z `Open` nadal ustawia `local`. Powrót do kolekcji otwiera
  dokument (§2.4), a własny uchwyt `Open` ma znowu jedno automatyczne ponowienie. Test `a reissue
  handle that fails before its Hello never holds a document the collection gives back (round 14
  #3)`; mutacje (zawsze `local`, bez czyszczenia `closedReason`, bez zerowania licznika, bez
  zapisu źródła) wywracają.
- **4. tf-modal: zamknięcie, podmiana aktywnego pola i ponowne otwarcie w jednym zadaniu.**
  Fokus spadał na `body`, więc ponowne otwarcie gubiło otwierającego. Dialog czekający w grupie
  `leaving` zachowuje poprzedni `_returnFocus`, gdy fokus jest w nim albo spadł na `body`;
  fokus przeniesiony celowo w inne miejsce zostaje nowym celem powrotu. Test rundy 13 #5
  rozszerzony o oba przypadki; mutacje (stary warunek, bezwarunkowe zachowanie) wywracają.
- **5. Utrata `content_template_id` przy zachowanych slotach liniowo.** Każdy Tabs zwalniał swoją
  instancję osobno i każde zwolnienie pytało o wszystkie sloty. Podczas przygotowania treści
  członka `releaseTree` odkłada drzewo do kolejki (`_releaseQueue`), a koniec przygotowania
  wykonuje jedno `_followTree` dla usuniętych węzłów i zwolnionych drzew razem. Następne człony
  Batcha widzą sloty już wyrejestrowane, rollback działa jak dla usuniętych węzłów. Zwolnienie
  poza przygotowaniem członka (np. zmiana aktywnej karty z patcha stanu) działa od razu jak
  dotąd. Test liniowości rozszerzony o ten przypadek, N = 32/64/128/256: 680 / 1352 / 2696 /
  5384 operacji (przed poprawką 5153 / 18497 / 69761 / 270593); mutacja wywraca.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 446/446; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 848/849 (jedyny błąd to znany test
TentaNas `format.test.js`, kody odmów innego zadania). Bez zmian w Rust, w plikach W2 i w codecu
WASM.

## Piętnasta runda przeglądu (1-5)

Każda poprawka ma test regresji sprawdzony mutacją. Po rundzie w drzewie nie ma znaczników `__MUT__`
ani plików `.mutbak`.

- **1. Regresja kolejki zwolnień (14.5): nowa instancja z tym samym slotem.** W jednym Batchu
  SlotContent przełączał kartę z A na B (ten sam szablon z modalem), a SlotHide(dialog-body) i
  `hide_modal` szły dalej. Odroczone wyrejestrowanie starej instancji sprawiało, że `adoptTree`
  nowej pomijał slot o tym samym id, a potem kolejka go usuwała: slot widoczny, modal otwarty.
  Teraz podczas przygotowania członka odkładane są oba rodzaje zmian (`_staging = { released,
  adopted }`), a na końcu członka jedno `_followTree` najpierw wyrejestrowuje usunięte i
  zwolnione drzewa, potem rejestruje nowe węzły i przyjęte instancje, przed następnym członkiem.
  Test `round 15 #1` (osobno i w jednym Batchu: slot ukryty, modal zamknięty); mutacja
  (natychmiastowa rejestracja) wywraca. Dodatkowy filtr przyjętych drzew zwolnionych w tym samym
  członku przeżył mutację (żaden kształt członka nie przyjmuje i nie zwalnia tej samej instancji
  w jednym przygotowaniu) i został usunięty.
- **2. Panel zamknięty przed załadowaniem bibliotek.** `close()` czyścił `lateCreates`, a
  obietnica magazynu kończyła się na `closed`, więc uchwyt 61 nie dostawał `Leave`. `PanelDocs`
  dostał klienta collab strony (`client`, domyślnie `collabClient`), a `CollabClient` licznik
  połączeń (`connection`). Wpisy `earlyMap` pamiętają połączenie; `close()` przed magazynem
  (`leaveEarlyCreates`) opuszcza uchwyty utworzenia rozpoznane jako własne (`creating` albo późne
  utworzenie tej epoki), tylko na tym samym połączeniu. Test `round 15 #2` (bez i z wymianą
  połączenia, z obcym wpisem mapy, którego nie wolno opuścić); trzy mutacje wywracają.
- **3. Późny wpis utworzenia przy `Open` w locie.** Po `no_ack` utworzenia dokument trafiał do
  kolekcji i szedł `Open`; późny wpis `new_note` bez `nonce` był przyjmowany, bo liczył się tylko
  transport wpisu, a późniejsze `OpenRefused` zrzucało żywy uchwyt. Gałąź późnego utworzenia
  traktuje teraz `Open` w locie jak uchwyt zdobyty inaczej: późny uchwyt jest opuszczany, późne
  `gone`/`retry` nic nie zmienia. Przyjęcie odpowiedzi sprzed magazynu zostaje (bez magazynu nie
  ma `Open`). Test `round 15 #3` (wariant uchwytu i `gone`); mutacja wywraca.
- **4. Nieaktualny status po zamknięciu uchwytu.** `DocEntry.closed()` publikował status przed
  `handleClosed`, które czyściło `closedReason` (automatyczne ponowienie albo koniec próby
  `reissue`), więc edytor pokazywał `unavailable`. `handleClosed` publikuje status ponownie
  (`entry.notify()`), gdy zmieniło powód. Test `round 15 #4` sprawdza komunikat edytora:
  `rich_editor_updating` przy automatycznym ponowieniu, potem `rich_editor_open_failed`; mutacja
  wywraca.
- **5. tf-modal: inny dialog otwarty w zadaniu, w którym poprzedni się zamknął.** Każdy dialog
  dołączający do grupy `leaving` (zamknięty atrybutem albo usunięty) zapisuje swój cel powrotu w
  `removedReturn`, więc nowy dialog, który zastaje fokus na `body`, przejmuje go. Celowe
  przeniesienie fokusu nadal wygrywa. Test `round 15 #5`; mutacja (tylko usunięcie) wywraca.
- **Przegląd przeciwny tych kształtów.** (1) Przełączenie przez patch stanu i domyślna treść
  SlotClear działają poza przygotowaniem członka, więc zmiany idą od razu jak wcześniej (test
  rundy 8 B2 nadal przechodzi). (2) Resync przed załadowaniem magazynu traktuje wpis utworzenia
  jak każdą wartość z poprzedniej epoki (nie jest przyjmowany; Hello zostaje w buforze klienta, dopóki następna ramka bez właściciela
  nie uruchomi sprawdzenia TTL w `collab-client.js:316`, samo upłynięcie 120 s go nie usuwa),
  tak samo jak z załadowanym magazynem; nie zmieniałem tego. (3) Późny wpis utworzenia przy
  `reissue` w locie jest przyjmowany jak dotąd, a późniejsza odpowiedź `reissue` z bieżącym
  `nonce` zastępuje go zwykłą ścieżką. (4) Pozostałe ścieżki zmiany stanu wpisu przez panel
  (brak Hello w czasie) już wołały `notify()`. (5) Dialog usunięty i zastąpiony był już objęty.
  Uwaga nieblokująca (wspólny licznik ponowień uchwytu z mapy i z `Open`) zostaje bez zmian:
  poprawka 14.3 już zeruje licznik przy końcu próby `reissue`.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 451/451; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 853/854 (jedyny błąd to znany test
TentaNas `format.test.js`, kody odmów innego zadania). Bez zmian w Rust, w plikach W2 i w codecu
WASM.

## Szesnasta runda przeglądu (1-4) i trzy błędy z pokazu (A-C)

Każda poprawka ma test regresji sprawdzony mutacją. Po rundzie w drzewie nie ma znaczników `__MUT__`
ani plików `.mutbak`.

- **A. Ukośniki w fragmentach wyszukiwania Notatek.** Fragment FTS w zakładce Szukaj to komponent
  Markdown (`fts_row_template`, `allowed_features: [Strong]`), nie Text, więc poprawka jest w
  `data-markdown-renderer.js`, a nie w `data-text-renderer.js` (tam wstępna zmiana została cofnięta
  dokładnie). Zgodnie z CommonMark ukośnik przed znakiem interpunkcyjnym ASCII jest maskowany przed
  rozpoznaniem znaczników (znak prywatny U+E000 + kod) i oddawany jako sam znak w tekście,
  odnośnikach i obrazach; w kodzie inline ukośnik zostaje. Test `Markdown backslash escapes`;
  mutacja (bez maskowania) wywraca.
- **B. Menu folderu w drzewie otwierało się pod edytorem.** `position: fixed` nie wystarczało:
  przodek z transformacją, filtrem albo `contain` staje się blokiem zawierającym, a sąsiedni panel
  z własnym kontekstem nakładania rysuje się nad menu. Zakotwiczony panel `tf-menu` wchodzi teraz
  do warstwy górnej (`popover="manual"`, `showPopover`) przy otwarciu i wychodzi z niej po
  wygaszeniu; atrybut istnieje tylko wtedy, więc zamknięte menu ma dotychczasowy wygląd.
  `controls.css` zeruje domyślne pudełko popovera (inset, margines, kolor, przewijanie), a
  pozycjonowanie z odwróceniem przy krawędzi ekranu zostaje. happy-dom 20.11.2 nie ma
  `showPopover`, więc `_dom-test-harness.js` dostał zastępnik zgodny z kontrolami przeglądarki,
  który zapisuje zawartość warstwy górnej. Test `tf-menu: an anchored panel is in the top layer`
  (także menu przeniesione w inne miejsce); trzy mutacje wywracają. Zbędne zdjęcie atrybutu przy
  odłączeniu przeżyło mutację i zostało usunięte.
- **C. Podpowiedź skrótu w polu „Szukaj lub przejdź do...”.** Katalog ma już pole
  `SearchBox.shortcut_hint` (klucz 4), ale renderer odkładał je do `data-shortcut-hint`, którego
  nic nie wyświetlało. `tf-searchbox` ma atrybut `shortcut` i rysuje pigułkę `tf-kbd` przy prawej
  krawędzi, dopóki pole jest puste; wiodące `Mod+` pokazuje się jako ⌘ na Apple i `Ctrl+` gdzie
  indziej. Pigułka pojawi się w Notatkach dopiero, gdy `go_to_box` w `ui_workspace.rs` ustawi
  `shortcut_hint: Some("Mod+K")` (Rust, poza W7). Wyszukiwarka zakładki Szukaj już wysyła `⏎`,
  więc teraz pokazuje tę pigułkę. Test `SearchBox shortcut_hint shows as a key pill`; dwie mutacje
  wywracają.
- **1. Zachowana instancja szablonu traciła slot.** Gdy dwie instancje tego samego szablonu
  rejestrowały ten sam id slotu, druga była pomijana i po usunięciu pierwszej slot znikał.
  `SlotManager` trzyma teraz czekające instancje (`_shadowed`, w dzienniku rejestru), a
  `unregisterSlot` promuje pierwszą nadal umieszczoną. Test `round 16 #1` (karty a+b, pojedynczo i
  w jednym Batchu, także usunięcie całych kart z treścią slotu w tym samym Batchu); mutacje
  (bez promocji, bez warunku `_placed`) wywracają.
- **2. Późne `new_note` po odmowie `Open`.** Wysłanie `Open` dla dokumentu z późnym utworzeniem
  trwale unieważnia przyjęcie wyniku utworzenia (`openedOverCreates`, czyszczone z epoką): późny
  uchwyt jest opuszczany, odmowa zostaje. Zastępuje to warunek rundy 15 (`Open` w locie). Test
  `round 16 #2` (odmowa `unavailable` i `busy`); mutacja wywraca.
- **3. Drugie `Closed{Unavailable}` przed Hello.** `attemptFailed` czyści `closedReason` dla obu
  źródeł uchwytu, więc edytor pokazuje `rich_editor_open_failed`, a nie `rich_editor_unavailable`.
  Test `round 16 #3`; mutacja wywraca.
- **4. tf-modal: powrót fokusu zależał od kolejności usunięcia.** W jednym zadaniu A zamyka się,
  B otwiera, a potem znika pole A z fokusem: B zapisywał to pole jako cel powrotu, a w mikrozadaniu
  odłączone pole nie wskazywało już A. Otwierany dialog od razu wyprowadza cel z dialogów, które
  odeszły w tym zadaniu (`followOut`, wspólne z `settleLeaving`). Test `round 16 #4`; mutacja
  wywraca.
- **Korekta opisu rundy 15.** W przypadku resyncu przed magazynem Hello(61) nie wygasa sam po
  120 s: zostaje w buforze klienta, dopóki następna ramka bez właściciela nie uruchomi sprawdzenia
  TTL (`collab-client.js:316`). Opis rundy 15 poprawiony.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 456/456; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 858/859 (jedyny błąd to znany test
TentaNas `format.test.js`, kody odmów innego zadania). Bez zmian w Rust, w plikach W2 i w codecu
WASM.

## Siedemnasta runda przeglądu (1-8)

Każda poprawka ma test regresji sprawdzony mutacją. Testy menu (`components/tf-menu.test.js`, nowy
plik) używają prawdziwych komponentów (`tf-menu`, `tf-button`, `tf-modal`, `tf-window`,
`tf-command-palette`, renderer MenuButton, `openActionMenu`) i sekwencji pointerdown + click albo
keydown, bez atrap. Po rundzie w drzewie nie ma znaczników mutacji ani plików `.mutbak`.

- **1. MenuButton poza warstwą górną.** Renderer MenuButton ustawia `menu.anchor = trigger`, więc
  panel sortowania, tagów i akcji notatki jest w warstwie górnej, a pointerdown na wyzwalaczu nie
  zamyka menu, które klik zaraz otwierał ponownie: drugi klik zamyka, trzeci otwiera w warstwie
  górnej. Test `a MenuButton opens in the top layer`; mutacja (bez kotwicy) wywraca. Uwaga: menu
  zakotwiczone odwraca się tylko w pionie, więc `top_*`/`left_*`/`right_*` MenuButton nie są
  odwzorowane; dodatki używają wyłącznie `BottomEnd`, który odpowiada domyślnemu położeniu.
- **2. Menu nad paletą poleceń.** `tf-menu` zamyka się, gdy fokus przechodzi poza menu i jego
  kotwicę (`focusin` w fazie przechwytywania): paleta, dialog przejmujący fokus. Zamknięty panel
  jest `inert` i wychodzi z warstwy górnej po wygaszeniu. `openActionMenu` oddaje fokus kotwicy
  tylko wtedy, gdy fokus nie stoi już gdzie indziej (inaczej zabierałby go palecie); fokus na
  `body` nadal wraca do kotwicy. Test `the command palette taking focus ends an open menu`; trzy
  mutacje (bez `focusin`, bez warunku fokusu, bez warunku `body`) wywracają.
- **3. Jedno Escape zamykało menu i dialog.** Escape menu jest obsługiwane w fazie
  przechwytywania na `document` z `preventDefault()`, więc działa przed każdym dialogiem
  niezależnie od kolejności rejestracji. `tf-modal` już pomijał Escape z `defaultPrevented`;
  `tf-window` pomija je teraz też (wcześniej szukał otwartego menu, które w fazie przechwytywania
  jest już zamknięte). Test `one Escape closes the menu, not the dialog or the window`; mutacje
  (faza bąbelkowa, bez `preventDefault`, bez warunku w `tf-window`) wywracają.
- **4. Usunięte menu nadal słuchało wyzwalacza.** `disconnectedCallback` zdejmuje nasłuch
  `keydown` z kotwicy, a `connectedCallback` go przywraca. `_enterTopLayer` i `_bindViewport`
  nic nie robią dla menu poza dokumentem (bez `InvalidStateError` i bez pętli klatek animacji
  śledzącej kotwicę odłączonego menu, która trzymała proces testów). Test `a removed menu no longer
  opens from its trigger`; trzy mutacje wywracają (ostatnia jako zawieszenie procesu).
- **5. Klawiatura w shadow DOM.** `_onKey` bierze głęboki aktywny element
  (`deepActiveElement`, eksportowany z `tf-menu.js`, przez `shadowRoot.activeElement`), więc
  strzałki, Enter i spacja działają w menu w komórce `tf-table`. Test `the arrows and Enter work in
  a menu inside a shadow root`; mutacja wywraca.
- **Nieblokujące: atrybut `popover` po przeniesieniu.** `disconnectedCallback` zdejmuje atrybut
  `popover`, więc menu przeniesione w trakcie wygaszania i otwarte potem bez kotwicy nie zostaje
  ukryte jako zamknięty popover. Test `a menu moved during its fade`; mutacja wywraca.
- **6. `_shadowed` trzymał odłączone drzewa.** Drzewo, które odchodzi (zwolnione przez komponent w
  `_followTree` albo usunięte ze strony w `_autoUnregisterTree`), zabiera swoje czekające elementy
  (`_dropShadowed`). `_shadowed` ma własny wpis dziennika (`_journalShadowed`) zapisywany tylko
  przez commit, który go zmienia; `_journalRegistry` go już nie kopiuje. Test
  `a waiting slot element leaves the waiting list with its tree` w `slot-manager.test.js`; obie
  mutacje wywracają. Ścieżka wycofania nie ma osobnego testu mutacyjnego.
- **7. tf-modal: cel z `removedReturn`.** Otwierany dialog wyprowadza z dialogów, które odeszły w
  tym zadaniu, także cel przejęty z `removedReturn`, nie tylko pole z fokusem. Sekwencja A→B,
  zamknięcie A i B, usunięcie pola B, otwarcie C, usunięcie pola A wraca po zamknięciu C do
  pierwszego wyzwalacza. Test `round 17 #7`; mutacja wywraca.
- **8. Ucieczki Markdown.** Maskowanie znakami prywatnymi zastąpione: najpierw wyszukiwane są
  fragmenty kodu (dosłowne, z ukośnikami), potem każdy znak po ukośniku zastępuje NUL, a znak
  zapisywany jest z mapy POZYCJI, nigdy dekodowany z wartości znaku. Wzorce działają na zakresach
  tego samego tekstu (`appendSpan`, grupy z flagą `d`). Test `Markdown escapes never decode user
  text` (`U+E041` zostaje sobą, `` `C:\` `` zostaje kodem); dwie mutacje wywracają.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 463/463; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 865/866 (jedyny błąd to znany test
TentaNas `format.test.js`, kody odmów innego zadania). Bez zmian w Rust, w plikach W2 i w codecu
WASM.

Uwaga proceduralna: przy diagnozie #6 przywróciłem `slot-manager.js` z kopii zrobionej tym samym
poleceniem tuż przed wstawieniem znaczników diagnostycznych, a nie dokładnym cofnięciem zamian.
Treść jest identyczna ze stanem sprzed diagnozy (sprawdzone: brak znaczników, testy przechodzą).

## Osiemnasta runda przeglądu (1-6 i uwagi)

Każda poprawka ma test regresji sprawdzony mutacją, na prawdziwych konsumentach (renderer SDK
Table z `tf-table`, wtyczka uchwytów tabeli w prawdziwym `tf-rich-editor`, `openActionMenu`,
`tf-command-palette`). Po rundzie w drzewie nie ma znaczników mutacji ani plików `.mutbak`;
mutacje cofane wyłącznie dokładną odwrotną zamianą.

- **2. Menu uchwytu tabeli traciło kontekst.** Strzałka na zamkniętej kotwicy nie otwiera już
  menu wprost: wywołuje aktywację samego wyzwalacza (`click()` na kontrolce kotwicy, wewnętrzny
  przycisk `tf-button`), czyli tę samą ścieżkę otwarcia konsumenta, która ustawia cel pozycji
  (`menuTarget` uchwytów). Fokus trafia na pierwszą/ostatnią pozycję tylko wtedy, gdy menu się
  otworzyło. Test w `tf-rich-editor.test.js` (prawdziwa tabela Y.js, uchwyt wiersza: klik, Esc,
  ArrowDown, Enter dodaje wiersz); mutacja (bezpośrednie `open()`) wywraca.
- **3. Menu akcji wiersza Table bez kotwicy.** `data-table-renderer.js` ustawia
  `menu.anchor = trigger`. Test w `tf-menu.test.js` renderuje prawdziwą Table z `row_actions` w
  `tf-table`: warstwa górna, drugi klik zamyka, ArrowDown na wyzwalaczu ustawia fokus na pierwszej
  pozycji, strzałki i Enter działają w shadow root (zastępuje test rundy 17 z ręczną kotwicą);
  mutacje (bez kotwicy, płytki aktywny element) wywracają. Przegląd wszystkich `tf-menu` w
  `www/js`: bez kotwicy były jeszcze menu karty `tf-kanban` (dostał kotwicę; usunięta zbędna
  osłona ponownego otwarcia `MENU_REOPEN_GUARD_MS` i ręczne pozycjonowanie warstwy) i menu karty
  agenta w `agents.js` (kotwica przy przełączeniu). Pozostałe z wyzwalaczem już ją ustawiały;
  `Menu` (0x0407) jest wbudowane bez wyzwalacza, a menu kontekstowe kanwy przepływów nie ma
  wyzwalacza.
- **1. Treść slotu w usuwanym drzewie.** `_followTree` najpierw usuwa z listy oczekujących
  elementy odchodzących drzew, dopiero potem wyrejestrowuje sloty, więc promocja nie wybiera
  drugiego kontenera z tego samego drzewa. Test w `slot-manager.test.js` (dwa `x` w usuwanym
  drzewie, trzeci w zostającym: slot i treść trafiają do trzeciego); mutacja (stara kolejność)
  wywraca.
- **4. Paleta traciła cel powrotu fokusu.** `tf-command-palette` zapamiętuje
  `focusReturnOf(deepActiveElement())`: pozycja menu jest zastępowana wyzwalaczem jego menu
  (`focusReturnOf` w `tf-menu.js`), bo menu znika, gdy fokus z niego wychodzi. Paleta używa też
  wspólnego `deepActiveElement` z `tf-menu.js` zamiast własnej kopii. Test (już bez
  `restoreFocus:false`: Escape w palecie zwraca fokus do wyzwalacza); mutacja wywraca.
- **5. Setter kotwicy.** Menu poza dokumentem nie dodaje nasłuchu na wyzwalaczu ani nie pozycjonuje
  się (robi to `connectedCallback`), więc ponowne przypisanie kotwicy po `remove()` nie otwiera
  odłączonego menu, a `open()` i kotwica przed pierwszym podłączeniem nie rzucają. Test (oba
  przypadki); mutacja wywraca.
- **6. Kolejność łańcucha fokusu.** `removedReturn` jest wyprowadzany z dialogów, które już
  odeszły, w chwili odejścia dialogu (gdy jego pole jest jeszcze w nich), więc późniejsze
  usunięcie pól A i B nie gubi pierwszego wyzwalacza. Test `round 18 #6`; mutacja wywraca.
  Wyprowadzanie `removedReturn` przy otwarciu (runda 17 #7) stało się niewidoczne dla testów
  (mutacja przeżyła) i zostało usunięte; test rundy 17 nadal przechodzi.
- **Uwagi nieblokujące.** `chat.js` (Escape zamykający szufladę / tryb audio) i
  `org-structure/tree-tab.js` (koniec prezentacji) pomijają Escape z `defaultPrevented`.
  `agents.js` nasłuchiwał nieistniejącego zdarzenia `tf-menu-action`; komponent emituje `action`,
  więc konsument słucha teraz `action` (pozycje menu karty agenta wcześniej nic nie robiły).
  Kolejności „najpierw zamknij, potem `action`” w `tf-menu` nie zmieniłem: łamie konsumentów,
  których słuchacz `close` czyści kontekst (uchwyty tabeli zerują `menuTarget`, drzewo SDK
  porzuca wiersz), co opisuje komentarz przy `_onSelect`.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 465/465; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 867/868 (jedyny błąd to znany test
TentaNas `format.test.js`, kody odmów innego zadania). Bez zmian w Rust, w plikach W2 i w codecu
WASM.

## Dziewiętnasta runda przeglądu (1-6)

Każda poprawka ma test regresji na prawdziwych konsumentach, sprawdzony mutacją cofaną dokładną
odwrotną zamianą; po rundzie nie ma znaczników mutacji ani plików `.mutbak`. Kolejność
„najpierw `action`, potem zamknięcie” w `tf-menu` zostaje.

- **1. Menu uchwytu tabeli i karty kanbanu przy pierwszym otwarciu z klawiatury.** `tf-menu`
  śledzi rodzaj ostatniego wejścia (klawisz w fazie przechwytywania ustawia, `pointerdown`
  zeruje). Menu otwarte klawiszem, gdy fokus jest na jego kotwicy (Enter, Spacja, strzałka),
  przenosi fokus na pierwszą pozycję, jak przycisk menu; otwarte wskaźnikiem zostawia fokus.
  Uchwyty tabeli ustawiają kotwicę na pasku przy `focusin`, więc ArrowDown działa przed
  pierwszym kliknięciem. `tf-kanban` tworzy menu dopiero przy otwarciu, więc obsługuje
  ArrowDown/ArrowUp na kebabie sam (`_kebabKey`, nowe `focusLast()` w `tf-menu`) i zatrzymuje
  propagację klawisza, którego nasłuch dokumentu świeżego menu przesunąłby fokus o pozycję dalej.
  Testy: `tf-rich-editor.test.js` (świeży edytor: Enter przenosi fokus do menu, ArrowDown bez
  klikania otwiera menu i Enter dodaje wiersz), `tf-menu.test.js` (otwarcie wskaźnikiem po
  wcześniejszym klawiszu zostawia fokus na wyzwalaczu), nowy `tf-kanban.test.js` (ArrowUp na
  ostatniej pozycji, Enter na pierwszej). Mutacje (bez przeniesienia fokusu, bez kotwicy przy
  `focusin`, bez zerowania przez wskaźnik, bez `_kebabKey`, bez zatrzymania propagacji,
  `focusLast` na `focusFirst`) wywracają.
- **2. Escape w dialogu wyłączał tryb skupienia.** Skrót panelu w `addon-app.js` pomija klawisz,
  gdy otwarty jest jakikolwiek `tf-modal` (nowy eksport `modalOpen()`), albo gdy klawisz
  pochodzi z `tf-window` lub nieinline'owego `tf-menu`; menu inline jest częścią panelu. Test w
  `addon-app.test.js` (żywy panel: Escape w polu prawdziwego `tf-modal` zamyka dialog i
  zostawia tryb skupienia; F2 z pozycji menu i z okna nie uruchamia skrótu; z menu inline
  uruchamia). Mutacje każdego warunku wywracają.
- **3. Zamknięty dialog miał żywe kontrolki.** `tf-modal` ustawia `inert` na tle, gdy nie jest
  otwarty (także w czasie wygaszania i przed pierwszym otwarciem). Test w `tf-modal.test.js`;
  mutacja wywraca.
- **4. Powrót fokusu z palety do ukrytego wyzwalacza.** Paleta zapamiętuje element z fokusem i
  rozwiązuje cel dopiero przy zamknięciu. `focusReturnOf` zastępuje pozycję menu jego
  wyzwalaczem, a potem idzie w górę (także przez hosta shadow root) do pierwszego elementu
  widocznego (`checkVisibility`) i zdolnego do fokusu; dla przycisku „więcej” wiersza drzewa,
  ukrytego po zamknięciu menu, jest to wiersz. Test w `tf-menu.test.js` z prawdziwym rendererem
  Tree SDK, regułami drzewa z `controls.css`, Shift+F10, Ctrl/Cmd+K i Escape; drugi przypadek
  pomija widoczny opakowujący element bez fokusu. Mutacje (bez widoczności, bez warunku
  fokusu, cel rozwiązany przy otwarciu) wywracają; zbędne `isConnected` usunięte.
- **5. Łańcuch fokusu zależny od kolejności usuwania.** `_leave` rozwiązuje od razu każde
  ogniwo wskazujące do odchodzącego dialogu (otwarte i już odchodzące dialogi dostają jego cel
  powrotu), póki kontrolka jest jeszcze w nim. Dzięki temu `settleLeaving` bierze cel ostatnio
  otwartego dialogu wprost, a otwarcie robi jeden krok przez dialog, który odszedł; funkcja
  `followOut` i przemapowanie stosu w `settleLeaving` stały się niewidoczne dla testów i zostały
  usunięte. Test `round 19 #5` (A potem B; w jednym zadaniu zamknięcie A, usunięcie jego pola,
  zamknięcie B, usunięcie pola; z C i bez C; odwrotna kolejność B, A; dialog bez celu nie kasuje
  celu wcześniejszego). Mutacje wywracają; wszystkie testy wcześniejszych rund przechodzą.
- **6. Akcja `openActionMenu` otwierająca okno.** Przed uruchomieniem pozycji fokus wraca na
  wyzwalacz, więc okno zapamiętuje wyzwalacz, nie pozycję usuwanego menu. Test w
  `tf-menu.test.js` z prawdziwym `openConfirmWindow` (okno bierze fokus, po jego zamknięciu fokus
  jest na wyzwalaczu); mutacja wywraca.
- **Nie zrobione: Spacja w `chat.js`.** Kolizja push-to-talk ze Spacją na przyciskach w trybie
  audio jest realna, ale moduł czatu nie ma uprzęży testowej, a poprawka bez testu regresji
  łamałaby zasady; zostawiam do decyzji.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 471/471; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 873/874 (jedyny błąd to znany test
TentaNas `format.test.js`). Bez zmian w Rust, w plikach W2 i w codecu WASM.

## Dwudziesta runda przeglądu (1-3)

Trzy blokery w globalnym stosie `tf-modal`. Każdy ma test regresji sprawdzony mutacją cofaną
dokładną odwrotną zamianą; po rundzie nie ma znaczników mutacji ani plików `.mutbak`.

- **1. Dialog ukrytej karty blokował skróty.** `modalOpen()` liczy tylko dialogi na stosie,
  które są widoczne (`checkVisibility`: podłączone i bez ukrytego przodka), więc dialog
  pozostawiony otwarty w nieaktywnej karcie nie blokuje skrótów panelu. Test w
  `addon-app.test.js` na żywym panelu: Tabs z szablonem dialogu w kartach A i B, przełączenie A
  na B, zamknięcie dialogu B jego przyciskiem, Mod+S uruchamia skrót. Test dodaje regułę
  `[hidden] { display: none; }` z arkusza przeglądarki, której happy-dom nie ma. Mutacja (stary
  licznik stosu) wywraca.
- **2. Odłączony dialog wracał na stos.** `_update` dodaje nasłuch klawiszy i miejsce na stosie
  tylko dialogowi podłączonemu; zmiana atrybutu po usunięciu już go nie rejestruje, a ponowne
  podłączenie przechodzi `_update` od nowa. Test w `tf-modal.test.js`: po usunięciu i zmianie
  tytułu `modalOpen()` jest fałszywe, a kolejny dialog po zamknięciu oddaje fokus swojemu
  wyzwalaczowi (z odłączonym dialogiem na szczycie stosu fokus nie wracał). Mutacja wywraca.
- **3. Przeniesienie dialogu kasowało cel powrotu.** Natychmiastowe rozwiązywanie ogniw w
  `_leave` dotyczy tylko dialogu zamkniętego atrybutem (zostaje w stronie). Usunięty dialog
  zachowuje swoje kontrolki, a przeniesiony wraca przed mikrozadaniem, więc ogniwa wskazujące do
  usuniętych dialogów rozwiązuje `settleLeaving` (dowolna kolejność daje ten sam wynik), a dialog
  przeniesiony do grupy nie należy. Test w `tf-modal.test.js`: A z fokusem na drugim polu, B,
  w jednym zadaniu odłączenie A i wstawienie przed B; po zamknięciu B fokus wraca na drugie pole
  A. Mutacje (rozwiązywanie także przy odłączeniu, brak rozwiązywania w `settleLeaving`)
  wywracają; pominięcie podłączonych w `settleLeaving` było niewidoczne i zostało usunięte.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 474/474; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 876/877 (jedyny błąd to znany test
TentaNas `format.test.js`). Bez zmian w Rust, w plikach W2 i w codecu WASM.

## Dwudziesta pierwsza runda przeglądu (1-5)

Punkty 2-5 wracały co rundę z jednej przyczyny: kolejność stosu i łańcuch powrotu fokusu były
liczone przyrostowo, zależnie od kolejności usuwania, wstawiania i mikrozadań. Model stosu
`tf-modal` jest uproszczony zamiast kolejnych poprawek punktowych. Każdy punkt ma test regresji
sprawdzony mutacją cofaną dokładną odwrotną zamianą; po rundzie nie ma znaczników mutacji ani
plików `.mutbak`.

- **Model.** Stos trzyma dialogi w kolejności otwarcia (`_openedAt` nadany przy otwarciu).
  Dialog przeniesiony w tym samym zadaniu zachowuje wpis; ten, który przy mikrozadaniu
  (`settleLeaving`) jest nadal poza stroną, traci go, a ponowne podłączenie później jest nowym
  otwarciem (nowy wpis, fokus do środka). Każdy dialog przy otwarciu zapisuje listę powrotu:
  element z fokusem, a za nim lista dialogu, w którym ten element leży. Przy fokusie na body
  (dialog zastępowany w tym samym zadaniu) przejmuje listy dialogów, które odeszły, od ostatnio
  otwartego. Przy zamknięciu wygrywa pierwszy wpis w stronie, widoczny i spoza zamkniętego
  (inert) dialogu, leżący w dialogu pokazanym na wierzchu. Usunięte: `removedReturn`,
  natychmiastowe przemapowywanie ogniw w `_leave`, przemapowanie w `settleLeaving`, `holderOf`,
  flagi `opening`/`closing` (stan otwarcia to obecność na stosie) i `_leaveStack`.
- **1. Ukryty dialog przechwytywał klawiaturę.** Jeden pomocnik `topModal()` (ostatnio otwarty
  dialog ze stosu, który jest widoczny) obsługuje `modalOpen()`, pułapkę Tab, Escape i
  przywracanie fokusu. Test na żywym scenariuszu kart w `addon-app.test.js` (rozszerzony test
  rundy 20 #1): po zamknięciu dialogu B fokus nie trafia do ukrytego A, Tab nie jest
  przechwycony, Escape nie zamyka A, Mod+S działa. Mutacje (stos bez widoczności, Escape/Tab
  wg samego stosu, powrót fokusu wg samego stosu) wywracają.
- **2. Przeniesienie zmieniało kolejność stosu.** Test `round 21 #2`: A i B otwarte, A
  przeniesione w jednym zadaniu; Escape zamyka B. Mutacja (zdjęcie ze stosu przy odłączeniu)
  wywraca.
- **3. Usunięcie kontrolek odłączonego dialogu.** Test `round 21 #3`: A usunięte, potem jego
  pole z odłączonego A, potem zamknięcie B; fokus wraca do pierwszego wyzwalacza. Mutacja
  (lista bez listy dialogu-właściciela) wywraca.
- **4. Kolejność usuwania zmieniała cel zastępującego dialogu.** Test `round 21 #4`: A i B
  otwarte z różnych wyzwalaczy, usunięte w obu kolejnościach, C je zastępuje; po zamknięciu C
  fokus wraca do wyzwalacza B w obu przypadkach. Mutacja (bez porządku wg otwarcia) wywraca.
- **5. Ponowne podłączenie po mikrozadaniu.** Test `round 21 #5`: po usunięciu i zmianie
  tytułu poza stroną `modalOpen()` jest fałszywe; po ponownym podłączeniu fokus wchodzi do
  dialogu, a Escape go zamyka. Mutacje (wpis bez nowego otwarcia, rejestracja odłączonego)
  wywracają. Dopisana też asercja, że fokus przeniesiony gdzie indziej w czasie zamykania
  zostaje (gałąź była niewidoczna dla testów).
- **Usunięte testy**, które nowy model uczynił zbędnymi (żadna mutacja nie wymagała ich do
  wywrócenia): rund 15 #5, 17 #7, 18 #6, 19 #5, 20 #2 i 20 #3.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 472/472; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 874/875 (jedyny błąd to znany test
TentaNas `format.test.js`). Bez zmian w Rust, w plikach W2 i w codecu WASM.

## Dwudziesta druga runda przeglądu (1-7)

Każdy punkt ma test regresji sprawdzony mutacją cofaną dokładną odwrotną zamianą; po rundzie nie
ma znaczników mutacji ani plików `.mutbak`. Bez buildu release-fast.

- **1. Escape w „Oznacz wersję” zostawiał tło (ścieżka pokazu).** `confirmDialog` i
  `promptDialog` używają jednego pomocnika `showModalWindow`: okno dostaje atrybut `modal`
  (własne tło, które odchodzi z oknem, pułapka Tab, zablokowana paleta, powrót fokusu), a
  obietnica rozstrzyga się raz: każde wyjście bez wyboru (Escape, przycisk zamknięcia, tło,
  usunięcie okna, czyli zdarzenie `closed`) daje anulowanie, wybór zamyka okno przez
  `close(true)`. Ręczne tło zniknęło. Sprawdzeni wszyscy wołający (wersje: znakowanie i
  przywracanie, `mesh.js`, `ml-studio.js` x2, `addons/settings.js`); `meeting-live.js` miał
  własną kopię okna z tym samym błędem, usuniętą na rzecz wspólnego `confirmDialog`. Nowy test
  `lib/editor/version-actions.test.js` na prawdziwych `markVersionFlow` i `restoreVersionFlow`
  (okno modalne; Escape i klik w tło dają anulowanie bez okna i tła); mutacje (bez `modal`, bez
  `closed`, bez zamknięcia po wyborze, bez nasłuchu tła) wywracają.
- **2. Regresja rundy 19 #5.** Powrót przy rozstrzygnięciu bierze łańcuch list całej
  odchodzącej grupy, od ostatnio otwartego (dialog otwarty na pustym fokusie ma pustą listę, a
  ten pod nim zna swój wyzwalacz). Przywrócony test rundy 19 #5 z nowym przypadkiem (pole A
  usunięte, B otwarte na body, oba zamknięte w jednym zadaniu, także z zastępującym C).
- **3. Paleta.** Zamiast `tf-modal[open]` sprawdza `modalOpen()` (dialog ukrytej karty nie
  blokuje Cmd+K; pokazany nadal blokuje). Test w `tf-menu.test.js`.
- **4. Jeden Escape zamykał okno i dialog nad nim.** Wspólna decyzja `isTopOverlay` w
  `tf-window.js` porównuje warstwy okien i pokazanych dialogów (`_overlayLayer`); okno nie bierze
  Escape ani Tab, gdy nad nim jest dialog. Dialog nie potrzebuje tego sprawdzenia, bo dialogi
  leżą nad oknami (mutacja przeżyła, sprawdzenie usunięte). Test w `tf-menu.test.js`.
- **5. Kolejność rysowania a stos.** Tło dialogu dostaje przy otwarciu warstwę 9990 + numer
  otwarcia, więc przeniesiony A nadal rysuje się pod B. Asercja w teście rundy 21 #2.
- **6. Dialog w zamkniętym dialogu.** Jedna funkcja `shown` (wyrenderowany i bez przodka
  `inert`) służy stosowi i celom powrotu fokusu. Test w `tf-modal.test.js`.
- **7. Wykładniczy wzrost list powrotu.** `chainOf` łączy listy bez powtórzeń z zachowaniem
  kolejności. Test: para dialogów zastępowana parą przez 8 rund ma listy długości 1.

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 478/478; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 880/881 (jedyny błąd to znany test
TentaNas `format.test.js`). Bez zmian w Rust, w plikach W2 i w codecu WASM.

## Dwudziesta trzecia runda przeglądu (1-6)

Każdy punkt ma test regresji sprawdzony mutacją cofaną dokładną odwrotną zamianą; po rundzie nie
ma znaczników mutacji ani plików `.mutbak`. Bez buildu release-fast.

- **1. Okno wylogowania.** `logout-guard.js` używa `showModalWindow` (eksport z
  `confirm-dialog.js`): bez własnego tła, każde wyjście bez wyboru (Escape, przycisk zamknięcia,
  tło, usunięcie okna) rozstrzyga się jako zostanie zalogowanym, także w trakcie „Poczekaj na
  zapis”: zapis zakończony po wyjściu niczego już nie rozstrzyga. Zmiana sesji usuwa okno od razu
  (bez animacji), więc tytuł notatki nie przeżywa sesji. `confirm-dialog.js` importuje
  `tf-window.js`, bo od niego zależy zamknięcie. Nowy test w `doc-panel.test.js` (Poczekaj,
  Escape, potem zapis: wynik false, okno i tło znikają); test kopiowania zamyka okno Escape.
- **2. Enter po Escape w „Oznacz wersję”.** `tf-window.close()` po przyjęciu zamknięcia ustawia
  `inert` i wysyła zdarzenie `closing`; `showModalWindow` rozstrzyga anulowanie już na
  `closing`, nie po 240 ms. Test w `version-actions.test.js` (Escape, Enter po 50 ms: null).
- **3. Okno otwarte z dialogu.** Nowy moduł `components/overlay-stack.js` to jeden stos okien i
  dialogów (ostatnio podniesiony na górze): nadaje warstwy, wybiera nakładkę biorącą Escape i
  Tab (`topOverlay`) oraz miejsca, do których wolno wrócić fokusem (`reachable`, `topBlocker`:
  dialog albo okno modalne zasłania wszystko pod sobą). Okno otwarte nad dialogiem rysuje się
  nad nim razem z tłem, bierze Escape i Tab; dialog pod nim nie ściąga fokusu. Klatka okna
  oddaje mu fokus tylko, gdy nadal jest na górze, więc dialog otwarty w tym samym zadaniu go
  zachowuje. Zamykane okno jest `inert`, więc następny Escape trafia do nakładki pod nim.
  `TfWindow.open({modal})` używa atrybutu `modal` (tło okna na stosie) zamiast ręcznego tła z
  licznikiem; `tf-menu` nie bierze warstwy z licznika (zakotwiczone menu jest w top layer,
  pozostałe mają warstwę z arkusza). Usunięte `nextOverlayLayer`, `isTopOverlay`,
  `_overlayLayer`, `_bringToFront`. Testy w nowym `components/overlay-stack.test.js`.
- **4. Warstwy nad toastami.** Warstwa wynika z pozycji na stosie: najniższa warstwa rodzaju
  (okno 1001, dialog 9990) nad nakładką poniżej, z sufitem 9997 (pod nakładką aktualizacji 9998
  oraz toastami i nakładką połączenia 9999). Ponowne otwieranie i podnoszenie nie wspina się;
  zamknięty dialog oddaje warstwę od razu. Tło okna modalnego dzieli warstwę z oknem i stoi
  przed nim w dokumencie (mutacja osobnej warstwy tła przeżyła, więc jej nie ma).
- **5. Dialog zagnieżdżony.** Kolejność rysowania na stosie stawia nakładkę zagnieżdżoną w
  znacznikach innej po niej, niezależnie od kolejności otwarcia; Escape przy fokusie w dialogu
  wewnętrznym zamyka ten wewnętrzny. Test w `tf-modal.test.js`.
- **6. Łańcuch powrotu między zadaniami.** Dialog otwarty przy fokusie na body przejmuje także
  listę pokazanego dialogu, nad którym się otwiera. Test w `tf-modal.test.js` (wyzwalacz, A, pole
  A usunięte, B, A zamknięte, mikrozadanie, B zamknięte: fokus na wyzwalaczu).

Liczby: zestaw JS (collab, editor, sdk-runtime, addon-app, components) 488/488; wyrocznia z
ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; `npm test` 890/891 (jedyny błąd to znany test
TentaNas `format.test.js`). Bez zmian w Rust, w plikach W2 i w codecu WASM.

## Dwudziesta czwarta runda przeglądu (1-9)

Wszystkie punkty odtworzone. Punkty 3-8 miały jedną przyczynę: okna, dialogi i okno aktualizacji
dzieliły warstwy, ale klawisze, powrót fokusu i kolejność rysowania liczył każdy rodzaj nakładki
po swojemu. Zamiast kolejnych poprawek `components/overlay-stack.js` jest teraz jedynym modelem:

- **Jeden odbiornik klawiszy** (`overlay-stack.js:174`): Escape i Tab trafiają tylko do nakładki na
  wierzchu (`_overlayKey`). Okna i dialogi nie rejestrują już własnych `keydown`.
- **Jeden powrót fokusu** dla dialogów, okien modalnych i okna aktualizacji (`openOverlay`,
  `closeOverlay`, `detachOverlay`, `settleLeaving`, `overlay-stack.js:225-286`): logika list
  powrotu przeniesiona bez zmian z `tf-modal.js`; `tf-window` nie ma już własnego `_returnFocus`.
  Fokus po nakładce wraca przez `focusReturnOf` (przeniesione z `tf-menu.js` razem z
  `deepActiveElement`, bez kopii). Po otwarciu fokus idzie do nakładki na wierzchu (`focusTop`).
- **Kolejność rysowania = kolejność klawiszy** (`paintOrder`, `overlay-stack.js:123-150`): drzewo
  zagnieżdżenia liczone raz (rodzic = najbliższa pokazana nakładka w drzewie złożonym), rodzeństwo
  sortowane jak w przeglądarce: warstwa, a przy równej warstwie kolejność w stronie. Podniesienie
  nakładki podnosi też nakładki, które ją zawierają (`raiseOverlay`, `overlay-stack.js:96`).

Każdy test regresji wywraca się na kodzie sprzed rundy (pliki podmieniane na wersję z HEAD); po
rundzie nie ma znaczników mutacji ani plików `.mutbak`. Bez buildu release-fast.

- **1. Zmiana sesji w trakcie „Poczekaj na zapis” wylogowywała nowego użytkownika.**
  `endSession()` opróżniał magazyn, co rozstrzygało `waitSaved()` przed mikrozadaniem `closed`.
  Teraz zmiana sesji od razu rozstrzyga decyzję jako anulowanie (`decide(false)`,
  `logout-guard.js:124-127`), wynik przyjmowany jest tylko dla sesji, w której zadano pytanie
  (`current()`, `logout-guard.js:110-116`), a wynik zapisu jest sprawdzany przed przyjęciem
  (`logout-guard.js:146`). Test `doc-panel.test.js`: „a session change while the save is awaited
  cancels the logout” (magazyn słucha zmiany sesji przed dialogiem, jak na stronie).
- **2. Tytuł notatki nad ekranem logowania po świadomym wylogowaniu.** Nasłuch zmiany sesji
  zostaje do zdarzenia `closed` (`logout-guard.js:128`), więc `clearSession()` z `app.js` usuwa okno
  od razu, przed `renderLogin()`. Test `doc-panel.test.js`: „the logout's own session change takes
  the dialog away before the login screen shows”.
- **3. Fokus po dialogu folderu na `body`.** Powrót fokusu dialogów przechodzi przez
  `focusReturnOf` (`overlay-stack.js:277`), ten sam mechanizm co paleta: ukryty przycisk „więcej”
  oddaje fokus wierszowi. Test `tf-menu.test.js`: „a dialog opened from a tree row menu returns
  focus to the row” (prawdziwe drzewo SDK, arkusz z `controls.css`, Shift+F10, Enter, Escape).
- **4. Jeden Escape zamykał dwa okna.** Jeden odbiornik klawiszy (wyżej), a obsłużony Escape okna
  jest oznaczany `preventDefault` (`tf-window.js:427`). Test `overlay-stack.test.js`: „one Escape
  closes only the window raised by a click”.
- **5. Zamykane okno zabierało fokus nowszemu dialogowi.** Okno oddaje fokus przez wspólny stos w
  chwili przyjęcia zamknięcia (`closeOverlay`, `tf-window.js:576`), nie po animacji; usunięcie po
  240 ms niczego już nie przenosi. Test `overlay-stack.test.js`: „a window fading out leaves focus
  with a dialog opened meanwhile” (zegar `setTimeout` z `mock.timers`).
- **6. Sufit 9997 rozdzielał rysowanie od klawiszy.** `paintOrder` porządkuje jak przeglądarka
  (warstwa, potem kolejność w stronie), więc przy równej warstwie `topOverlay()` wskazuje ten, który
  jest narysowany wyżej. Test `overlay-stack.test.js`: „dialogs at the layer ceiling take keys in
  the order they paint”.
- **7. Zagnieżdżenie.** Dialog otwarty wewnątrz A podnosi A (A nad B), bierze fokus i klawisze;
  rodzic otwarty po dziecku oddaje fokus dziecku (`focusTop`); drzewo liczone raz zamiast
  rekurencji odwiedzającej te same nakładki wykładniczo. Testy `overlay-stack.test.js`: „a dialog
  opened inside another rises with it, takes focus and the keys” i „deeply nested dialogs are
  ordered in one pass” (40 poziomów; limit 20 s to tylko zabezpieczenie przed zawieszeniem, stary
  kod się w nim nie mieści).
- **8. Menu nad wymaganą aktualizacją.** Okno aktualizacji jest nakładką na wspólnym stosie
  (`asOverlay`, `update-overlay.js:97-117`, warstwa 9998 ponad sufitem): po pokazaniu bierze fokus
  (przycisk „Odśwież”), Escape i Tab, a menu w top layer zamyka się istniejącą regułą `focusin`
  tf-menu (fokus wyszedł poza menu). Ukrycie oddaje fokus. Nowy test
  `modules/update-overlay.test.js`.
- **9. Edytor zmiennych Flow Buildera.** `variables.js:158` używa `showModalWindow` (własne tło
  okna, każde wyjście bez zapisu daje `null`); okno historii wersji w `flows-builder.js:1912` to
  `TfWindow.open({ modal: true })`, zamykane po przywróceniu przez `win.close(true)`. Ręczne tła
  usunięte. Nowy test `modules/flows-builder/variables.test.js`. Ten sam wzorzec (ręczne
  `.tf-window-backdrop`) jest jeszcze w ok. 25 miejscach innych modułów (m.in. `agents.js`,
  `users.js`, `mesh.js`, `services.js`, `legal/index.js`); poza zakresem W7, niezmienione.

Zmiany w istniejących testach: `tf-menu.test.js` (runda 19 #6) czeka na mikrozadanie po
`win.remove()`, bo okno oddaje fokus tak jak dialog; importy `deepActiveElement` w
`tf-menu.test.js` i `tf-kanban.test.js` wskazują `overlay-stack.js`.

Liczby: zestaw JS (collab, editor, sdk-runtime, actions, addon-app, components, update-overlay,
flows-builder) 542/542; wyrocznia z ziarnami 1, 5 i 9 po 800 przebiegów przechodzi; pełny zestaw
971 testów, 970 zielonych (jedyny błąd to znany test TentaNas `format.test.js`). Bez zmian w Rust,
w plikach W2 i w codecu WASM.

## Dwudziesta piąta runda przeglądu (1-4)

Każdy test regresji wywraca się bez swojej poprawki: dowód przez ręczne cofnięcie własnego fragmentu
JS w kopii pliku (kopia w katalogu roboczym sesji, potem przywrócenie), bez żadnej operacji Git na
drzewie. Bez buildu release-fast.

- **1. Paleta poleceń nad wymaganą aktualizacją i powrót fokusu pod nią.** Paleta pyta stos nakładek:
  Mod+K nic nie robi, gdy jest nakładka blokująca (`topBlocker()`, `tf-command-palette.js:226`),
  zamiast selektorów `tf-window[modal], dialog[open]` i `modalOpen()`. Paleta zamyka się, gdy fokus
  ją opuszcza (nasłuch `focusin` w fazie przechwytywania, `tf-command-palette.js:177`, `:211`), więc
  okno aktualizacji, które bierze fokus, kończy ją, zamiast zostawić ją narysowaną nad sobą. Powrót
  fokusu przechodzi przez `reachable` (`tf-command-palette.js:205`); element pod nakładką blokującą
  nie dostaje fokusu, dostaje go ta nakładka. `aboveThePanel` w `addon-app.js:1697` też pyta
  `topBlocker()`, więc modalne okno blokuje skróty panelu również przy fokusie na stronie.
  `modalOpen()` usunięte z `tf-modal.js`; `shownOverlay` sprawdza też `isConnected`
  (`overlay-stack.js:121`), żeby odłączona nakładka nie blokowała. Testy `update-overlay.test.js`:
  „the palette neither opens over a required update nor outlives one”, „the palette closed under a
  dialog that just opened leaves focus to the dialog”; `addon-app.test.js`: „a modal window keeps
  the panel shortcuts, also with focus on the page”.
- **2. Własny powrót fokusu okna formularza.** Usunięty nasłuch `closed`, który po wygaszeniu
  ustawiał fokus na kotwicy. Kotwica jest teraz pierwsza na liście powrotu stosu: nowa właściwość
  `opener` okna (`tf-window.js:84`, `:118`), ustawiana przez `form-window.js:133`. Przy okazji
  `form-window.js` używa `deepActiveElement` ze stosu zamiast własnej kopii. Testy
  `lib/actions/form-window.test.js`: „a form window gives focus to its anchor, not to a control
  focused elsewhere”, „a form window fading out leaves focus with a dialog opened meanwhile”
  (zegar `setTimeout` sterowany przez `mock.timers`).
- **3. Tab z menu w dialogu i Escape szuflady palety bloków.** Odtworzone oba. Sprawdzenie „otwarte
  menu trzyma fokus” jest w jednym odbiorniku klawiszy stosu (`menuHoldsFocus`,
  `overlay-stack.js:177`, `:188`), więc dotyczy dialogów i okien jednakowo; z `tf-window.js` zniknęło
  osobne sprawdzenie `tf-menu[open]`. Bez tego dialog z ostatniej pozycji menu przenosił fokus na
  swoją pierwszą kontrolkę, a menu bez fokusu zostawało otwarte. Szuflada w `flows-builder.js:590`
  pyta `topOverlay()` zamiast `tf-modal[open]`. Testy `overlay-stack.test.js`: „Tab from a popup menu
  in a dialog closes the menu, the dialog leaves the key alone”; `flows-builder/bpmn.test.js`: „the
  open palette drawer leaves Escape to a modal window above it” (prawdziwy `mount` edytora BPMN;
  `offsetParent` przycisku szuflady podstawiony, bo happy-dom nie liczy układu).
- **4. Zasady.** (a) Okno aktualizacji jest teraz `tf-modal` (`update-overlay.js:38-91`) zamiast
  ręcznego okna; `tf-modal` dostał atrybut `system` (warstwa 9998, nad sufitem 9997 pozostałych
  nakładek, pod toastami i nakładką połączenia, `tf-modal.js:38`, `:257`) oraz obsługę `autofocus`
  (`tf-modal.js:223`), więc fokus trafia na „Odśwież”. Style w `css/update-overlay.css` opisują już
  tylko zawartość. Test `update-overlay.test.js`: „a modal window opened after a required update
  stays under the prompt”. (b) `holdsAcrossShadows` usunięte z `tf-menu.js`; menu używa `within`
  ze stosu (`overlay-stack.js:50`). (c) Eksporty stosu bez użycia na zewnątrz zdjęte
  (`LAYER_CEILING`, `shownOverlay`); `topOverlay` (szuflada), `topBlocker` (paleta, panel
  dodatku) i `reachable` (paleta) mają teraz użytkowników poza stosem, więc zostają.

## Odstępstwa

1. **`PanelClose.open_intent` w codec wasm.** Codec już przyjmuje czwarty argument
   (`tentaflow-protocol-wasm/src/lib.rs:754`, `open_intent: Option<u64>`), a JS wywołuje
   `encodeUiPanelClose(addonId, panelId, 0n, openIntent)`. Wcześniejsza uwaga o braku tego argumentu
   była nieaktualna; to nie jest odstępstwo.
2. **`DocStore.resolve(addonId, docId)`** bez mapy uchwytów; rozstrzyganie mapy jest w `PanelDocs`.
   (Przyjęte.)
3. **"Poczekaj na zapis" po 10 s**: jeśli coś nadal nie jest zapisane, dialog zostaje otwarty z
   listą pozostałych notatek (decyzja użytkownika), zamiast kończyć sesję i tracić zmiany.
   (Przyjęte.)
4. **Walidacja strukturalna atomowego `Batch` w codec wasm jest tylko przejściem drzewa**
   (`atomic_batch_check` w `tentaflow-protocol-wasm/src/lib.rs`: `walk_shell` / `walk_component`
   ze specyfikacji - wszystkie zadeklarowane szablony, jeden licznik 1000, głębokość, znane tagi i
   pola, kształt enumów i unii - plus pola wymagane z `ComponentMeta.fields`). Pełne
   `validate_shell` + `validate_tree` (odwołania, handlery, id rodzeństwa, deklaracje klienta)
   przekracza budżet rozmiaru: 1662 KB / 467 KB gzip przy limicie 1536 / 420. Wariant przejścia:
   1470 / 404 (bazowo 1458 / 399). Reguły `validate_shell` poza przejściem zostają po stronie Core.
   Deklaracje slotów sprawdza `validateSlotDecls` w transakcji (błąd = wycofanie), a puste i
   powtórzone id odrzuca też `walk_shell`. Przyjęte warunkowo.
5. **Atomowość DOM fragmentów `SlotContent`** (odrzucone): zastąpione w czwartej rundzie przez
   render w odłączonym drzewie i podmianę po zatwierdzeniu.

## Zależności od W2 / W1 przed weryfikacją e2e

- W2: obsługa `PanelClose{open_intent}` w Core, ramki `Open` / `Opened` / `OpenRefused` (collab),
  odmowa powłoki zamkniętej epoki, `PanelError{AddonUnloaded}` bez korelacji, `retry_after_ms` w ack
  `rate_limited`, `QueueWaitExpired` dla `PanelOpen`.
- Addon Notatek: pola `RichEditor` 16-24 / `DocHistory` 2-4, akcja `note_reissue`, mapa
  `HandleEntry`, `persist_shapes`.
