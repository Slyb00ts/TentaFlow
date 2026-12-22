# Notatki 2.0 - plan przebudowy (addon, wspólna wiedza, SDK UI, edytor, graf)

Plan z 2026-12-02 opisuje punkt wyjścia na gałęzi `main` przy `ff6c9ba93`.
[Aktualny stan realizacji](#11-etapy) obejmuje też późniejsze zmiany w SDK i Core.
Wydanie 4 - po trzech weryfikacjach względem kodu (sekcja 15), uwagach właściciela do mockupów i jego
dwunastu decyzjach (sekcja 13).

Źródła (wiążące w kolejności): wymagania właściciela z 2026-12-02 (sekcja 1), `CLAUDE.md` (zasady
jakości), `docs/TENTAGRAF_ZAKRES_I_BEZPIECZENSTWO.md` (dalej [Z]), `docs/TENTAGRAF_PLAN_IMPLEMENTACJI.md`
(dalej [T]), `docs/RAG_UNIFICATION_PLAN.md` (dalej [U]), `docs/ADDON_BINARY_PROTOCOL_v1.md` (dalej [B]),
`docs/ADDON_UI_COMPONENT_CATALOG_v1.md` (dalej [K]), `docs/TENTAENGINE_INTEGRATION_PLAN.md` (dalej [E]),
`design/` (system projektowy).

Konwencje:
- ścieżki bez prefiksu są względem `tentaflow-core/`; `www/` = `tentaflow-core/www/`;
  `spec/` = `tentaflow-sdk-spec/src/protocol/ui/`;
- numery linii odpowiadają HEAD `ff6c9ba93` i przesuną się w trakcie prac - przed edycją sprawdzić `grep`;
- zasady obowiązujące każdy etap: bez stubów i TODO, bez aliasów starych nazw, bez nazw `_v2`/`_new`,
  martwy kod usuwany w tym samym etapie, komentarze w kodzie po angielsku, i18n w pięciu locale,
  komponenty `tf-*`, liczba mnoga przez `{count|...}`, zero znaku U+2014;
- "pochodna" = dane, które da się odbudować ze źródła prawdy (wektory, graf, indeksy); "źródło prawdy" =
  SQLite addonu Notatki.

Mockupy do tego planu: `mockups/notatki-20261202/` (mapowanie w sekcji 14).

---

## 0. Streszczenie

1. Notatki zostają addonem WASM, a brak szybkości naprawiamy w SDK: interakcje czysto ekranowe wykonuje
   przeglądarka, akcje do backendu idą jednym uporządkowanym torem na użytkownika i panel, a każdy
   komunikat z backendu niesie stempel, po którym przeglądarka odrzuca spóźnione - UI nie wraca do
   starego stanu.
2. Treść notatek trafia do **tego samego flow ingest co Projekty** (fragmenty -> embedding -> dense + BM25
   -> TentaGraf). Magazynami pochodnymi zarządza Core, nie addon.
3. **Prywatne notatki każdego użytkownika mają własny magazyn wiedzy**, którego nikt inny nie otwiera.
   Notatki udostępnione trafiają do **magazynu wspólnego** z filtrem czytelników egzekwowanym przez Core
   w trakcie wyszukiwania i przy budowie grafu.
4. Grafy łączy się obliczeniem, nie kopiowaniem: wspólny, deterministyczny klucz encji i **indeks złożony
   budowany w pamięci na czas zapytania** z magazynu osobistego, wspólnego i (opcjonalnie) projektów.
5. Edytor to WYSIWYG nad markdownem z paskiem narzędzi, tabelami, obrazami i dyktowaniem; graf rysuje
   WebGL2 z układem liczonym w workerze, z wyszukiwaniem i filtrami wykonywanymi lokalnie.
6. Udostępnioną notatkę kilka osób edytuje **jednocześnie, na żywo** (CRDT: Yjs w przeglądarce, yrs w
   Rust), także między węzłami mesh; nie ma konfliktów zapisu do rozstrzygania.
7. Udostępniona notatka jest u odbiorcy od razu (decyzja właściciela: bez przyjmowania). Drogę
   "udostępnij ofierze, wstrzyknij polecenie, wynieś dane" zamykają pozostałe zabezpieczenia: obrazy z
   obcych adresów nie ładują się nigdzie (nagłówek `img-src` dla całego dashboardu), odpowiedź z notatek
   nie ma narzędzi zmieniających dane, a przypisy pokazują autora źródła.

---

## 1. Wymagania właściciela (wiążące)

| # | Wymaganie | Gdzie w planie |
|---|---|---|
| W1 | Notatki zaprojektowane od nowa, znacznie bardziej użyteczne i przyjemne, lepsze niż Obsidian | 7, 8, 9 |
| W2 | Wektory i grafy przez to samo co Projekty - jeden wspólny flow, warstwa `knowledge` | 6 |
| W3 | Opcjonalne podpięcie notatki do projektu, gdy zainstalowany jest natywny addon Projekty | 6.8 |
| W4 | Udostępnianie notatki użytkownikom i grupom; grafy udostępnionych notatek łączą się | 5.3, 6.5, 6.7 |
| W5 | Grafy notatek łączą się z grafami projektów mimo osobnych baz | 6.7 |
| W6 | Notatki wypełniają cały dostępny ekran | 4.6 (K9), 9.1 |
| W7 | SDK ma przestać wysyłać każde kliknięcie do backendu; UI nie może wracać do starych stanów | 4 |
| W8 | Markdown oraz prosty graficzny edytor: rozmiar i grubość czcionki, tabele, listy, obrazy | 7 |
| W9 | Dyktowanie głosowe przez STT | 7.6 |
| W10 | Graf połączeń ultra szybki i płynny dla tysięcy połączeń, z wyszukiwaniem | 8 |
| W11 | Plan sprawdzony dwa razy, potem mockupy w stylu pozostałych (płynne animacje, szybka nawigacja) | 15, 14 |

---

## 2. Stan obecny (ustalone w kodzie)

### 2.1 Addon Notatki

- Jedna baza SQLite na organizację dla wszystkich użytkowników: `<orgs>/<org>/addons/<instancja>/data.db`
  (`src/addon/fs_sandbox.rs:120-122`); ACL przez `acl_read_clause` / `acl_write_clause`
  (`addons/notes/src/db.rs:80-110`).
- Edytor to zwykła `Textarea`; brak podglądu markdownu, paska narzędzi, wiki-linków i backlinków, mimo
  `content_format='markdown'` (`addons/notes/src/ui.rs:1496-1519`).
- Zapis następuje dopiero po utracie fokusu (zdarzenie `change`, `www/js/components/tf-textarea.js:93`).
- Brak folderów, przypinania, kosza w UI, filtrowania po tagach; "Usuń" bez potwierdzenia
  (`ui.rs:1598-1621`); "Nowa notatka" od razu wstawia pusty wiersz.
- Zapis całej treści bez kontroli wersji - dwóch edytujących nadpisuje się po cichu (`db.rs:677-690`);
  dyktowanie potrafi nadpisać tekst wpisany, ale jeszcze nie zapisany (`ui_dictate.rs:670-711`).
- Własny, osobny potok analizy (`analysis.rs`, 2480 linii): własny chunking, aliasy `notes-llm` /
  `notes-embeddings`, przestrzenie wektorów `notes` / `entities`, encje z kluczem
  `ent_<fnv64(typ|nazwa)>` niezgodnym z TentaGrafem. Analiza biegnie na ścieżce kliknięcia
  (`ui.rs:2474-2497`): jedno kliknięcie może czekać na wywołanie LLM i do 64 wywołań embeddingów.
- Wyszukiwanie: kNN k=40 po chunkach wszystkich użytkowników, ACL dopiero po fakcie (`search.rs:21`).
- Strumień odpowiedzi wyszukiwania biegnie wewnątrz handlera akcji do 90 s (`ui_search.rs:45`) i jest
  przerywany tylko przez kolejną akcję podbijającą licznik generacji (`:69-75`).
- Graf: `tf-relation-graph` (Canvas 2D, odpychanie O(n²), limit 500 węzłów); każdy filtr i kliknięcie
  węzła przeładowuje 800 notatek z bazy (`ui_graph.rs:1544-1557`).
- Teksty UI na sztywno po polsku w Rust; locale z `PanelOpen` jest ignorowane.
- Martwy kod po starej wersji: `src/api/dashboard/handlers_notes.rs` (poza drzewem modułów),
  `www/js/modules/notes.js`, `www/css/notes.css`, tabela core `notes` (`src/db/migrations.rs:12764-12774`).
- Migracje addonu biegną tylko dla `org-default` (`src/addon/lifecycle.rs:1709`), a rejestr migracji nie
  ma organizacji w kluczu (`src/addon/migrations.rs:236-245`). Plan zakłada jedną organizację; naprawa
  rejestru dla wielu organizacji jest poza zakresem i odnotowana w ryzykach.

### 2.2 SDK UI addonów

- Protokół **już definiuje** zachowania po stronie klienta: `Handler::Local(LocalAction)` z 17 wariantami,
  `Both` z optymizmem, `FailurePolicy` (`spec/handler.rs:122-183`), przestrzenie stanu `__draft` i
  `__optimistic` oraz macierz zdolności lokalnych ([B] §8.3, §10.3.1). Runtime w przeglądarce je pomija:
  `www/js/modules/addon-app.js:291-318` obsługuje tylko `backend` i `both`. Żaden addon ich nie używa.
- `BindSpec` typu `list` i `two_way` rzuca "not implemented" (`www/js/sdk-runtime/component-renderer.js:883-893`).
- Brak porządku: Core uruchamia każdą akcję w osobnym zadaniu (`src/api/dashboard/ws_binary.rs:975-1006`),
  blokada sesji jest zwalniana przed wywołaniem addonu (`src/dispatch/ui_channel.rs:433-434`), a pula
  instancji WASM wykonuje je równolegle (`src/addon/mod.rs:2179-2262`).
- `SlotContent` i `state_overlay` nie mają wersji - wygrywa ten, kto dotrze ostatni
  (`www/js/sdk-runtime/slot-manager.js:155-213`); `SlotShow` / `SlotHide` / `SlotClear` są stosowane
  bezwarunkowo (`addon-app.js:241-248`). To jest mechanizm cofania się UI.
- [B] §6.5 wymaga, by każdy komunikat wywołany akcją niósł `correlation_id = Action.msg_id`;
  implementacja wysyła push z `correlation_id` 0 (`ws_binary.rs:484`).
- Stan sesji addonu to jeden blob JSON kluczowany `użytkownik:epoka`, czytany i zapisywany bez CAS
  (`addons/notes/src/ui.rs:239-322`); epoka to licznik per połączenie od 1 (`src/addon/ui_session.rs:235`),
  więc dwie karty jednego użytkownika dzielą blob.
- `addon_connections` mapuje (addon, użytkownik) na jedno połączenie (`ui_session.rs:544,600-602`); druga
  karta je nadpisuje, a `PanelClose` z dowolnej karty usuwa dla wszystkich. Gdy połączenia nie ma,
  walidacja jest pomijana, a komunikat i tak trafia do wszystkich połączeń użytkownika
  (`src/addon/host_functions/ui.rs:127-170,217-220`).
- Odrzucony `StatePatch` ginie bez resynchronizacji (`state-store.js:527-533`); kanał rozgłoszeniowy
  (512 pozycji) gubi komunikaty po cichu (`ws_binary.rs:476`); rozłączenie kasuje sesję (`:1056`), a
  `addon-app.js` nie ma obsługi ponownego połączenia.
- Uzgadnianie DOM jest pozycyjne; renderery nie mają ścieżki aktualizacji w miejscu
  (`slot-manager.js:220-222`), więc zmieniony węzeł jest podmieniany razem z fokusem i kursorem.
- Koszty stałe każdego kliknięcia: `console.log` całych obiektów (`addon-app.js:127,150,211,220,293,468,497`),
  `tracing::info!` z pełnymi parametrami i wynikiem (`ui_channel.rs:445,453`), synchroniczny wiersz
  `audit_log` z łańcuchem skrótów przy każdym zapytaniu SQL addonu (`host_functions/sql.rs:193-205`),
  bajty UI jako tablica liczb JSON (`host_functions/ui.rs:208-211`) trzymane w pierścieniu 4096 zdarzeń
  (`src/addon/event_bus.rs:57,163`), kopia ostatniego ekranu w `ui_panels` (`ui.rs:192-198`), pełny
  katalog użytkowników przy każdej akcji (`addons/notes/src/db.rs:33`), głęboka kopia całego stanu przy
  każdym patchu (`state-store.js:536,599`).
- Układ: `.main` ma `padding: 24px 32px` (`www/css/style.css:475-481`), a `.addon-app-shell` dokłada
  `24px 28px 26px` (`www/css/addon-app.css:9-23`). Pełny ekran mają tylko strony z `tf-screen`
  (`style.css:4377-4381`); addony z niego nie korzystają.

### 2.3 Warstwa wiedzy

- `services/knowledge` zna jeden rodzaj źródła: `KnowledgeKind::Project` (`scope.rs:17-20`), uchwyt
  `project:<id>` (`:199-214`), fabryki `for_project` / `for_project_ingest` (`:54-66`). `ctx.knowledge` to
  pojedynczy zakres (`flow_engine/node_adapter.rs:219`); `KnowledgeGrants` nie istnieje.
- TentaGraf przyjmuje dowolną pulę SQLite, ale schemat zakłada, że dokument to plik projektu:
  `tg_documents.doc_id REFERENCES source_files(file_id)` (`schema.rs:59-66`), kontrola istnienia pliku w
  `commit_document` (`store.rs:396-408`), pokrycie liczone po `source_files` dla całego magazynu
  (`store.rs:784-827`): jeden gotowy dokument bez grafu wyłącza graf w wyszukiwaniu dla wszystkich
  (`retrieve.rs:630-632`).
- Zapis grafu magazynu biegnie pod jedną bramką procesu, trzymaną przez embeddingi i KNN synonimów
  (`services/tentagraf/mod.rs:197-214`); macierz encji mieści się w keszu do 256 MiB, czyli około
  65 tys. encji przy 1024 wymiarach (`synonyms.rs:185,226`).
- Tożsamość encji jest czystą funkcją nazwy: `entity_id = "e" + sha256("entity" 0x1f norm)[..32]`,
  bez soli, normalizacja ze stemplem `tg_meta.normalization` (`normalize.rs:15,27-53`). **Ta sama nazwa ma
  ten sam identyfikator w każdej bazie** - naturalny klucz łączenia grafów, dziś niewykorzystany.
- Wyszukiwanie grafowe czyta jedno źródło naraz (`retrieve.rs:543-608`); filtr bloku jest nakładany
  dopiero po PPR (`flow_engine/node_adapters/vector.rs:609-618`).
- `ref_id = f(doc_id, chunk_index)` (`services/vector/doc_vectors.rs:38-51`) i `passage_id = ref_id`;
  wagi BM25 są liczone w obrębie dokumentu i wpisane w zapisany wektor (`lexical.rs:35-65`).
  `VectorBackend` nie ma aktualizacji pól ani odczytu po identyfikatorze (`backend.rs:65-150`).
- Addon nie ma dziś drogi do zapisu przez wspólny flow: `ingest_invoke_v1` ustawia `knowledge: None`
  (`src/addon/host_functions/ingest_invoke.rs:155-164`).
- Replikacja addonów przechwytuje każdy zapis DML jako instrukcję z parametrami i odtwarza go na innych
  węzłach bez uruchamiania kodu addonu (`src/addon/storage_sql_exec.rs:253-259,431-477,618-683`);
  `UPDATE`, który nie trafia w wiersz, jest traktowany jako luka kolejności i ponawiany (`:668-679`).

---

## 3. Cele i budżety (mierzalne, sprawdzane testami)

| Obszar | Budżet |
|---|---|
| Interakcja czysto ekranowa (zakładka, panel, zaznaczenie, modal, filtr listy) | < 16 ms, zero ruchu sieciowego |
| Pisanie w edytorze | każdy znak < 16 ms, nigdy nie czeka na sieć |
| Przełączenie notatki | < 50 ms z pamięci, < 150 ms p95 na zimno |
| Otwarcie aplikacji do pierwszej interakcji | < 300 ms przy ciepłym keszu, < 800 ms na zimno |
| "Zapisano" (zmiana utrwalona w bazie węzła) | p95 < 600 ms od ostatniego znaku; przy utracie połączenia zmiany czekają w otwartej karcie |
| Zmiana drugiej osoby widoczna w edytorze | p95 < 200 ms na jednym węźle, < 500 ms między węzłami |
| Szybkie wyszukiwanie (tytuły, tagi) | < 30 ms, lokalnie |
| Wyszukiwanie hybrydowe bez odpowiedzi modelu | p95 < 400 ms |
| Handler na torze szeregowym | twardy limit 2 s; dłuższa praca idzie strumieniem z Core albo zadaniem w tle |
| Graf 5 000 węzłów / 20 000 krawędzi | 60 kl./s na zintegrowanej karcie |
| Graf 20 000 węzłów / 100 000 krawędzi | co najmniej 30 kl./s, interakcja bez zacięć |
| Pierwszy obraz grafu | < 200 ms przy zapamiętanym układzie |
| Wyszukiwanie w grafie | < 30 ms, lokalnie |
| Cofnięcie UI do starego stanu | zero przypadków w teście szybkiego klikania (sekcja 12) |

Budżety lokalnego handlera i rundy do backendu pochodzą z [B] §15. Czasy pracy głównego wątku,
wyświetlenia zawartości i potwierdzenia zapisu mierzy [scenariusz C.8](../tests/e2e/addon-action-budget.spec.js).

---

## 4. SDK UI - warstwa kliencka

Zasada: **addon deklaruje, przeglądarka wykonuje**. Wszystko nowe jest danymi w `tentaflow-sdk-spec`,
nie kodem JavaScript addonu, bo to samo drzewo ma renderować TentaEngine, także na ESP32 `no_std`
([E] decyzja 3). Limity z `spec/handler.rs:20-27` zostają. Gdzie [B] już coś definiuje, wdrażamy [B],
nie wymyślamy drugiego mechanizmu.

### 4.1 Porządek i świeżość (K4-K7)

Model: **jeden uporządkowany tor na (addon, użytkownik, panel) + stempel podstawy na każdym komunikacie**.

- **Tor**. Akcje jednego użytkownika do jednego panelu wykonują się szeregowo, niezależnie od tego, z
  której karty przyszły (klucz toru to nie połączenie - blob sesji i dane są wspólne dla kart). Kolejka
  toru leży poza pulą 64 zadań połączenia (`ws_binary.rs:43`), ma ograniczoną długość i przy przepełnieniu
  odsyła potwierdzenie `rate_limited` zamiast blokować gniazdo.
- **Tory deklarowane przez akcję**: `serial` (domyślny), `latest` (nawigacja, wyszukiwanie: z kolejki
  zostaje tylko najnowsza; dwie nigdy nie biegną równocześnie), `stream` (praca długa: wykonywana przez
  Core i dostarczana do przeglądarki bez trzymania instancji WASM - 4.7).
- **Limit czasu** handlera na torze `serial` i `latest`: 2 s. Addon, który musi pracować dłużej, używa
  `stream` albo zadania w tle. Wyszukiwanie Notatek ze strumieniem w handlerze jest przepinane w tym samym
  etapie co tory (inaczej domyślny `serial` zamroziłby panel na 90 s).
- **Stempel**. Każde wywołanie addonu (akcja, tick, zadanie w tle) dostaje od hosta `basis_seq` = numer
  ostatniej zakończonej akcji tego połączenia i panelu w chwili startu; host wpisuje go do koperty każdego
  komunikatu wysłanego w tym wywołaniu razem z `correlation_id = Action.msg_id` ([B] §6.5). Addon stempla
  nie ustawia i nie może go podrobić. Nośnikiem jest `AddonState.call_provenance`, już przepisywane per
  wywołanie (`src/addon/mod.rs:2293-2299`); tick dostaje je tak samo.
- **Reguła odrzucania w przeglądarce**. Klient pamięta dla każdego slotu i każdej ścieżki stanu numer
  ostatniej intencji, która ich dotknęła. Intencją jest też akcja lokalna (4.2) - ona również zużywa numer.
  Komunikat o podstawie starszej niż ostatnia intencja dla dotykanego slotu albo ścieżki jest pomijany.
  Reguła obejmuje `SlotContent`, `SlotShow`, `SlotHide`, `SlotClear`, `Command`, nakładki stanu (per
  ścieżka, nie per slot) i `StatePatch`.
  *Odstępstwo N1 (2026-12-08)*: `Command` celowo nie przechodzi przez bramkę świeżości. Każdy `Command`
  akcji przychodzi w kolejności toru, przed komunikatami późniejszych wywołań, a Core odrzuca każdy
  komunikat wywołania wypartego. Nieaktualny `Command` nie może więc wyprzedzić nowszego.
- **Wyparte wywołanie**. Gdy tor `latest` przyjął nowszą akcję, host odrzuca dalsze komunikaty UI
  starszego wywołania błędem ABI, żeby addon przerwał pracę; zapis bloba sesji przez wyparte wywołanie
  jest odrzucany (zapis warunkowy po numerze akcji).
- **Kolejność na drucie**. Potwierdzenie akcji idzie tą samą uporządkowaną kolejką połączenia co jej
  komunikaty i po nich. Kolejka ma ciągły numer; luka albo przepełnienie wyzwala resynchronizację.
- **Resynchronizacja i ponowne połączenie**. Host nie trzyma stanu ani treści slotów
  (`ui_session.rs:149-160`), więc resynchronizacja to ponowne wywołanie addonu (`PanelReset` z [B]) dla
  tego połączenia. Klient obsługuje `PatchRejected`, lukę w kolejce i ponowne połączenie tą samą ścieżką;
  stan `__ui` (4.2) i lokalny dokument edytora (7.7) przeżywają ją nietknięte.
- **Adresowanie**. Epoka panelu jest unikalna w procesie. Komunikaty widoku trafiają do połączenia, które
  wywołało akcję. Zmiany danych (kolekcje, 4.3) trafiają do wszystkich połączeń, które mają otwarty panel
  i prawo odczytu - druga karta, drugie urządzenie, współdzielona notatka. Komunikat bez połączenia
  docelowego jest odrzucany, nie rozgłaszany. Przy rozsyłaniu host przepisuje epokę i rewizję per
  połączenie.
  *Stan N1 (2026-12-08)*: komunikaty pracy w tle trafiają tylko do połączeń użytkownika tła, czyli stałej
  tożsamości instancji (użytkownik, dla którego addon uruchomiono), które mają panel otwarty. Rozsyłanie
  do wszystkich użytkowników z prawem odczytu przychodzi z kolekcjami w N2.
- **Rewizje stanu** nadaje host pod blokadą sesji; addon przestaje trzymać `rev:` w KV. Dotyczy Notatek
  oraz addonów z licznikiem w zmiennej statycznej instancji (contacts, rag, sdk-showcase, tentavision),
  który przy puli instancji i tak jest błędny.

*Ustalenia N1 (2026-12-08, rozpoznanie kodu i decyzje właściciela)*:
- Stan był gorszy niż w 2.2: komunikat UI szedł do wszystkich połączeń użytkownika także wtedy, gdy połączenie docelowe było znane (`UiCborPush` niósł tylko `user_id`), a `ActionAck` i komunikaty akcji jechały różnymi zadaniami. Wykonanie: kolejka UI na połączenie z ciągłym `msg_id` w kopercie [B] §4 (nowy wariant `MessageBody::UiChannelEnvelope`, klucz `basis_seq`), `ActionAck` tą samą kolejką po komunikatach; bez podbicia `SCHEMA_VERSION` (karta ze starymi zasobami traci pushe do przeładowania).
- Numerem intencji jest `correlation_id` transportu żądania (monotoniczny przez życie strony); stempel komunikatów akcji to numer jej własnej intencji, a ticku i pracy w tle - ostatnia zakończona.
- Wypieranie na torach `latest` / `stream` dotyczy pary (połączenie, `action_id`), nie całego toru. Wyparte wywołanie dostaje `ABI_ERR_OPERATION`, potwierdzenie - nowy `ErrorCode::ActionSuperseded` (0x1207).
- `PatchRejected` nie leci do Core: klient robi resynchronizację (zamknięcie i ponowne otwarcie panelu). Akcje w locie nie są odtwarzane po ponownym połączeniu.
- **Limit 2 s (decyzja właściciela)**: w N1 mierzony (metryka, test budżetu, lista przekroczeń), twarde przerwanie w N2 po inwentaryzacji długich akcji pozostałych addonów.
- **Tor `stream` (decyzja właściciela)**: nowe funkcje hosta `ui_stream_bind_llm` / `ui_stream_cancel` - Core przejmuje strumień LLM addonu i sam wpisuje go w stan panelu, filtr przypisów `[n]` jako opcja w Core. Wycinek 4.7 przeniesiony do N1.
- **Analiza Notatek (decyzja właściciela)**: zdjęta z kliknięcia, wykonywana z ticku usługi do N5.
- **Translator (decyzja właściciela)**: piąty addon z własnym licznikiem i strumieniem w handlerze, wchodzi do N1.
- Wskazówka `layout = "workspace"` i podpięcie trybu skupienia do paska zostają w N2.

*Uzupełnienie N1 (2026-12-08, decyzje po spisaniu powyższego)*:
- **Tory na komponentach**: akcje z deklaratywnych pól `*action_id` (`SearchBox`, `FileInput`, `AudioCapture` i pięć innych) mają własne pole `lane`. Brak pola = `serial`, a o torze akcji decyduje deklaracja odczytana jako ostatnia ([B] §10.3).
- **`on_complete` strumienia**: wiązanie strumienia może wskazać akcję wyłącznie hosta (panel jej nie deklaruje, więc przeglądarka nie może jej wywołać), którą Core uruchamia jako `serial` z końcowym tekstem i `finish_reason`, gdy strumień skończy się sam, albo z częściowym tekstem i `replaced`, gdy nowe wiązanie przejmie jego ścieżkę. Wiązanie zakończone przez anulowanie, wyparcie, zamknięcie/ponowne otwarcie panelu, rozłączenie albo zatrzymanie addonu kończy się po cichu. Reguły: `ADDON_HOST_FUNCTIONS.md`.
- **Wiązanie z każdego toru**: `ui_stream_bind_llm` wolno wywołać z akcji na torze `serial`, `latest` i `stream`, nie tylko `stream`. Wiązanie i tak kończy się przy nowym wiązaniu, anulowaniu, zamknięciu panelu i rozłączeniu, a akcja `serial` (np. napisy na żywo) musi zachować każde wywołanie. Nowsze wywołanie akcji `latest` / `stream` nadal kończy wiązania jej wcześniejszych wywołań.
- **Utwardzenie po przeglądzie**: `PanelOpen` sprawdza, czy addon jest włączony i widoczny dla użytkownika (administrator omija tylko widoczność); limity 16 zadań na tor, 32 tory i 16 otwartych paneli na połączenie; podstawą komunikatu pracy w tle jest ostatnia intencja zakończona przed STARTEM wywołania, nie przed jego wysłaniem. Szczegóły: [B] §4.3, §6.5.

*Ustalenia N2 (2026-12-08, rozpoznanie kodu i decyzje właściciela)*: pełne rozpoznanie, rozjazdy plan/kod
(G1-G18) i podział na pakiety w `docs/robocze/notatki-n2/plan-n2.md`. Decyzje właściciela:
- **Limit 2 s twardo poza strumieniem**: tory `serial` i `latest` przerywają akcję po 2 s (pułapka epoki,
  błąd w potwierdzeniu, instancja odrzucona), tor `stream` ma limit 120 s. rag `ask-question` przechodzi na
  strumień z Core, długie operacje rag i tentavision na zadania w tle w imieniu użytkownika. Tylko desktop
  (mobilny runtime nie ma pułapki czasowej); egzekwowanie włączone po przeniesieniu długich akcji.
- **Zdolności lokalne**: `Confirm` domyślnie, `Copy` za zgodą administratora, zgoda per addon.
- **Notatki na kolekcjach dopiero w N3**; w N2 nowe mechanizmy sprawdza sdk-showcase, Notatki dostają tylko
  `layout = "workspace"`.
- **i18n addonów**: pięć języków obowiązkowo dla addonów wbudowanych, angielski jako zapas dla zewnętrznych.
Zmiany planu z rozpoznania: wykonawca akcji lokalnych obsługuje też `Command`, którego przeglądarka dziś nie
stosuje (G1); `Both.optimistic` w N2 tylko `set` / `delete` / `merge_map` (G4); segment względny do elementu
to zastrzeżony klucz `__item`, nie nowy rodzaj segmentu (G6); tryb skupienia przez ścieżkę
`["__ui","__focus_mode"]` i nietrwałe nadpisanie paska (G13); i18n przez `BindRef::I18n` (G14); dostawcy
palety przechodzą do N3 (G17).
*Uzupełnienie N2 (2026-12-09)*: strumień uruchomiony przez addon nie przenosił tożsamości addonu ani
`flow_meta` (kolekcja RAG), które ścieżka blokująca (`routing/chat.rs`) przenosi - pytanie RAG na
strumieniu szukałoby bez filtra kolekcji. Decyzja właściciela: poprawka w Core w N2 (ścieżka strumieniowa
przenosi te same metadane, przypisy przepływu docierają do addonu), potem `ask-question` na
`ui_stream_bind_llm_v1`. Pozostałe długie akcje rag i tentavision są już zadaniami w tle.

*Ustalenia N3 (2026-12-09)*: rozpoznanie i podział na pakiety w `docs/robocze/notatki-n3/plan-n3.md`. Migracja N3 to `006` (numer `005` zajęły poprawki N1), dalej N4 = `007`, N5 = `008`; migracja N3 dodaje tylko to, czego N3 używa. Decyzje właściciela: ciągłość kolekcji przez nakładające się okna zmian (zmiana kontraktu N2: delta przyjęta, gdy `base_seq <= cursor < seq`); tabele pochodne (indeks FTS, tagi, wiki-linki, zegar rozsyłki) lokalne dla węzła już w N3; retencja przechwyceń w N3 i zapis 600 ms po ostatnim znaku; wszystkie węzły mesh aktualizowane razem; paleta `Ctrl/Cmd+K` platformy w N3; pozostałe rekomendacje z sekcji D dokumentu przyjęte.

### 4.2 Stan i akcje po stronie klienta (K1, K2)

- **Wykonawca akcji lokalnych**: wszystkie warianty `LocalAction`, także te osadzone w polach
  deklaratywnych komponentów (`layout-sidebar-tabs-renderer.js:226-229`), `Both` oparte na istniejącym
  mechanizmie optymistycznych edycji (`state-store.js:389-429`) z `FailurePolicy::RevertOptimistic`.
- **Bramka zdolności** z [B] §10.3.1: zdolności lokalne deklarowane w manifeście i zatwierdzane przez
  administratora (`Copy`, `Confirm` nie są domyślne). Dziś host rejestruje pusty zbiór (`ui.rs:540`).
- **Przestrzeń `__ui`**: nowy korzeń zarezerwowany obok `__draft` i `__optimistic` ([B] §8.3 do
  uzupełnienia). Zapisuje go wyłącznie przeglądarka; addon podaje tylko wartości domyślne w `PanelShell`.
  Host odrzuca zapis addonu do `__ui` na wszystkich czterech drogach (`StatePatch`, nakładka slotu,
  `initial_state` poza deklaracją domyślnych, `StateSnapshot`). W przeglądarce `__ui` jest osobną
  partycją magazynu, której migawka, reset i resynchronizacja nie dotykają. Flaga `persist` zapisuje
  wskazane ścieżki w `localStorage` pod kluczem (serwer, użytkownik, addon, panel).
- **`include_state`**: nowe pole `Handler` - lista ścieżek `__ui`, które przeglądarka dołącza do
  parametrów akcji. To jedyna droga, którą stan klienta trafia do addonu.

### 4.3 Kolekcje (K3)

- Dane listy jako stan kluczowany po `id` + szablon wiersza przysłany raz. Nowe typy w `spec`: rejestr
  szablonów w `PanelShell`, segment ścieżki względny do elementu, deskryptor zapytania o stałym,
  nierekurencyjnym kształcie (lista warunków `pole operator wartość` łączonych przez "i", lista kluczy
  sortowania, pola przeszukiwane tekstem), synchronizacja przyrostowa `since_seq`.
- Filtrowanie, sortowanie i wyszukiwanie wykonuje klient; porównanie tekstu przez składanie znaków
  diakrytycznych z tablicy w `spec` (ta sama tablica dla HTML i dla klienta natywnego).
- Lista wirtualizowana; zmiana jednej notatki to jedna operacja na jednym kluczu.
- Magazyn stanu przestaje kopiować cały korzeń przy każdym patchu - cofanie przez dziennik zmian, żeby
  koszt operacji zależał od zmiany, nie od rozmiaru stanu.

### 4.4 Uzgadnianie drzewa (K8)

- Uzgadnianie po `id` zamiast po pozycji; host waliduje unikalność `id` wśród rodzeństwa.
- Renderery dostają kontrakt `update(poprzednie, nowe)`. Zakres pierwszego wdrożenia: wszystkie kontenery
  i komponenty używane przez Notatki; renderer bez `update` nadal jest podmieniany. Kolejne grupy
  komponentów dochodzą etapami.
- Węzeł z fokusem nie jest przenoszony w DOM (przeniesienie odbiera fokus); zmienia się kolejność
  rodzeństwa wokół niego.

### 4.5 Odchudzenie ścieżki kliknięcia i prywatność logów (K10)

- Usunięcie `console.log` z `addon-app.js` i logowania parametrów oraz wyniku akcji w `ui_channel.rs`.
- `event_bus`: zdarzenia UI bez bajtów ekranu (sam nagłówek); pierścień nie przechowuje treści.
- `ui_panels`: kopia ostatniego ekranu czyszczona przy `PanelClose` i rozłączeniu.
- Kontekst użytkownika bez pobierania całego katalogu: host fn `directory_user_v1` zwraca jeden wpis (te same reguły organizacji i aktywności co lista), Notatki rozwiązują każdego autora raz na akcję. *Zmiana względem wydania 4 (N0)*: planowany kesz per sesja odpadł, bo w kodzie nie ma zdarzenia zmiany katalogu (konta, grupy i członkostwa zapisuje kilkanaście modułów, w tym materializator synchronizacji); kesz z niepełnym unieważnieniem zostawiałby dostęp osobie usuniętej z grupy.
- Audyt SQL addonu (decyzja D8): przez **trwałą skrzynkę nadawczą** wzorem `src/events/audit_outbox.rs`,
  ze znacznikiem czasu zdarzenia; skrót łańcucha liczony przy wstawieniu pod blokadą bazy. Kolejność jest
  zachowana między wierszami addonu, a względem pozostałych autorów łańcucha może się przesunąć - to
  trzeba zaakceptować świadomie. Parametry SQL nie są audytowane (stan obecny, tylko skrót zapytania).
  *Wykonanie (N0)*: skrzynka `addon_audit_outbox` w `events.db` (wiersz trwały przed powrotem wywołania, łańcuch liczony przy przeniesieniu do `audit_log` pod blokadą bazy głównej, klucz `request_id` chroni przed duplikatem); tą samą drogą idzie audyt `directory.*`; utracone wiersze i zaległość skrzynki są metrykami `tentaflow_addon_audit_lost_total` / `tentaflow_addon_audit_outbox_backlog`; retencja `events.db` usuwa partiami, żeby nie trzymać blokady zapisu.

### 4.6 Układ pełnoekranowy (K9)

- Wskazówka w manifeście: `[application] layout = "workspace"` (musi być znana przed utworzeniem powłoki,
  `addon-app.js:90-93`, więc nie w `PanelShell`).
- Powłoka addonu w trybie `workspace` korzysta z istniejącego mechanizmu `tf-screen`
  (`style.css:4377-4381`) zamiast równoległej reguły; własny padding powłoki (`addon-app.css:9-23,45-49`)
  jest wyłączony, `padding-bottom: env(safe-area-inset-bottom)` zostaje.
- **Zwijanie paska aplikacji** (wymaganie właściciela): pasek boczny dashboardu dostaje przycisk zwijania
  do samych ikon (około 56 px, podpowiedzi z nazwami) i pamięta stan w `localStorage`. Dziś pasek ma stałe
  260 px (`style.css:275`) i nie zwija się. To zmiana powłoki dashboardu, z której korzysta każdy ekran.
  Tryb skupienia addonu zwija go na czas skupienia i przywraca stan użytkownika po wyjściu.

### 4.7 Komponenty i zdolności pierwszej strony (K11, K12)

| Element | Zakres |
|---|---|
| `RichEditor` | edytor z sekcji 7; trzyma dokument lokalnie i wymienia zmiany kanałem współedycji (4.8) |
| `RelationGraph` (0x0703) | wymiana silnika w miejscu na WebGL2 (sekcja 8); jedynym użytkownikiem są Notatki |
| `List` | wirtualizacja + szablon (4.3) |
| Paleta | `tf-command-palette` osadzona w powłoce dashboardu w N3 (wcześniej tylko w `component-demo.html`), `Ctrl/Cmd+K` jest akordem dashboardu; nawigacja platformy jako dostawca, addon deklaruje źródła z kolekcji, komendy i sekcję backendu w `PanelShell.palette` ([B] §10.10) |
| `ShareDialog` | okno udostępniania z wyborem osób, grup i projektów; rozszerza `tf-person-picker` o grupy; ten sam wzór powtarzają Projekty i TentaQuant (zasada repo nr 7) |
| `Split`, `Tabs`, `Tree` | przeciąganie, przełączanie i rozwijanie lokalne, stan w `__ui` |
| Strumień z Core | wyniki wyszukiwania, odpowiedź modelu i widok grafu trafiają z Core do komponentu po uchwycie widoku wybitym przez Core (6.6, 6.9), bez przejścia przez addon |
| Dyktowanie | `AudioCapture` w trybie `transcribe`: Core woła STT sam i odsyła tekst do edytora. Autoryzacja jak dziś w dwóch miejscach, które ta ścieżka zastępuje: panel otwarty na tym połączeniu (`src/dispatch/addon_document_upload.rs:103-112`), uprawnienia `audio.capture` i `stt` dla (addon, użytkownik), alias wyłącznie zadeklarowany w manifeście addonu, limit częstości, wiersze audytu i przypisanie kosztu jak w `host_functions/stt.rs:113-128,212-219`. Dźwięk w kawałkach do 512 KiB, wypowiedź do 30 s |
| Załączniki | host fn wybijająca uprawnienie odczytu związane z (użytkownik, dokument, czas ważności); nowa ścieżka odczytu dokumentu addonu z dashboardu po tym uprawnieniu i sesji; `ProjectAttachmentWorker` (`www/js/lib/project-attachment-worker.js`) uogólniony w miejscu i używany także przez Projekty; bez Service Workera (twarde odświeżenie) odczyt przez adres `blob:`; obrazy trzymane w pamięci sesji, żeby przełączenie notatki nie pobierało ich ponownie |
| i18n addonów (K13) | tabele tekstów per locale w paczce addonu, referencje `t(klucz)` rozwiązywane w przeglądarce |
| Pomiary (K14) | znaczniki czasu rundy akcji i renderu, histogram w panelu deweloperskim, testy budżetów w CI |

Nowe komponenty pierwszej strony (edytor, graf) wymagają później natywnych odpowiedników w TentaEngine;
do tego czasu klient natywny pokazuje je przez widok WWW.

### 4.8 Współedycja: magazyn dokumentów i pokój w Core (decyzje D4, D11, D12)

Zdolność SDK dla `RichEditor`, niezależna od addonu, który jej używa. Zasada po weryfikacji 3 (15.3):
**scalanie, konwersja i utrwalanie dokumentu robi Core; addon nie linkuje `yrs`** i rozstrzyga tylko, kto
ma dostęp.

- **Magazyn dokumentów**. Addon deklaruje w manifeście tabelę porcji (`[[collab_store]]`, stały kształt
  kolumn). Core czyta ją i pisze do niej przez tę samą warstwę wykonania SQL co addon
  (`src/addon/storage_sql_exec.rs`), więc zapisy są przechwytywane i replikowane jak każde inne - ale bez
  wywołania WASM, bez limitu paliwa i bez różnicy na telefonach, gdzie addony biegną w interpreterze.
- **Każdy zapis porcji przechodzi przez Core**: klawiatura uczestnika, blok flow, narzędzie agenta, import
  i przywrócenie wersji (host fn `collab_apply { doc_id, markdown | update, mode: create | append }`).
  Addon nigdy sam nie wstawia porcji. Zaczep po wykonaniu zapisu lokalnego i po odtworzeniu zapisu
  replikowanego (`apply_replicated_write`) podaje każdą nową porcję otwartemu pokojowi i materializatorowi
  (5.2) - pokój nie może się dowiedzieć o porcji później niż baza.
- **Pokój dokumentu**. Klucz: organizacja + instancja addonu + dokument. Przy otwarciu notatki addon woła
  host fn `collab_open { doc_id, access }` (tylko z akcji użytkownika, nigdy z ticku, tła ani instancji
  usługowej); wywołanie niesie identyfikator połączenia z proweniencji wywołania (4.1). Core wybija uchwyt
  związany z (użytkownik, połączenie, dokument, odczyt albo zapis) i przydziela mu identyfikator klienta
  Yjs. Pokój ładuje stan z magazynu przy pierwszym wejściu.
- **Uzgadnianie stanów** (kroki 1 i 2 protokołu Yjs: wymiana wektorów stanu i różnic): klient z pokojem
  przy wejściu, po ponownym połączeniu i po wykryciu luki; pokój z pokojem między węzłami przy połączeniu
  węzłów i okresowo. Zgubiona albo przestawiona ramka naprawia się sama przy następnym uzgodnieniu - to
  konieczne, bo zarówno kanał push dashboardu, jak i zdarzenia mesh potrafią gubić komunikaty pod
  obciążeniem (`src/dispatch/ui_cbor_broadcast.rs:11`, `src/mesh/pipeline.rs:3329-3331`).
- **Transport do przeglądarki**: nowe warianty `MessageBody` (dopisywane na końcu) i istniejący
  uporządkowany, ograniczony strumień subskrypcji (`src/dispatch/subscription.rs:26-30,153-170`), a nie
  nowy rodzaj `UiPayload` - ramki jednego połączenia w kanale UI nie mają gwarancji kolejności
  (`ws_binary.rs:987-1009`). Autoryzacja jak przy wysyłce dokumentów addonu
  (`src/dispatch/addon_document_upload.rs:103-112`). Ramki do 256 KiB; większa porcja (wklejka, zaległość
  po przerwie) jest dzielona na ramki, nie odrzucana.
- **Utrwalanie**. Pokój zapisuje wszystko, co zmieniło jego stan, niezależnie od tego, skąd przyszło
  (lokalny uczestnik albo inny węzeł na żywo): paczka na autora co około 300 ms albo 64 KiB, identyfikator
  wiersza wyliczony z treści porcji, `INSERT OR IGNORE`. Ta sama porcja utrwalona przez dwa węzły daje
  jeden wiersz, a awaria węzła źródłowego w oknie paczki nie gubi tekstu, który inni już widzą.
  "Zapisano" w UI znaczy: utrwalone w bazie węzła.
- **Uprawnienia**:
  - porcje od uczestnika z odczytem są odrzucane; porcja może zawierać wyłącznie zmiany spod
    identyfikatora klienta przypisanego do uchwytu; limit rozmiaru zmian oczekujących na brakujące
    poprzedniki;
  - `collab_revoke { doc_id, user }` wołane przez addon w akcji zmiany udostępnień zamyka uchwyty od razu;
    po każdym odtworzonym zapisie replikowanym do bazy addonu Core ponownie pyta addon o dostęp
    uczestników otwartych pokojów;
  - między węzłami cofnięcie dostępu **ogranicza, nie wyklucza** spóźnione zapisy: węzeł, do którego
    zmiana udostępnień jeszcze nie dotarła, może przez czas opóźnienia synchronizacji przyjąć porcję od
    osoby, której dostęp właśnie cofnięto. Ryzyko przyjęte i opisane w sekcji 10.
- **Obecność** (kursory, zaznaczenia, kto jest w notatce) płynie tym samym kanałem, nigdy nie jest
  zapisywana, ma zegar i wygasa po 30 s bez odświeżenia; po rozłączeniu węzła jego uczestnicy znikają.
  Tożsamość i kolor nadaje Core z sesji.
- **Między węzłami (D12)**. Nowy rodzaj kanału UFP/2 dopisany do listy dozwolonych
  (`src/mesh/ufp2/discriminators.rs:107-140`) z bramką zaufania (`src/mesh/frame_policy.rs`) i **własnym
  odbiorcą zdarzeń** - nie przez wspólną pętlę zdarzeń mesh, na której stosowane są też paczki
  synchronizacji (`src/mesh/pipeline.rs:2967-2981`). Komunikaty: ogłoszenie i opuszczenie pokoju,
  uzgodnienie stanów, porcje, obecność. Węzeł uprawniony do pokoju to taki, do którego rejestr
  synchronizacji i tak wysłałby wiersz tej notatki (ta sama funkcja wyznaczania celów).
- **Bez podbijania `SCHEMA_VERSION`**: węzeł, który nie zna nowego rodzaju kanału, odrzuca ramkę i
  zapisuje to w logu (`src/mesh/ufp2/codec.rs:123-131`), a zmiany i tak dostaje rejestrem. Współedycja na
  żywo działa więc między zaktualizowanymi węzłami, bez wymuszonej wspólnej aktualizacji i bez
  przeładowania przeglądarek, które przy treści tylko w pamięci (D3) kasowałoby niewysłane zmiany.
- **Tryb z węzłem nadrzędnym**: gdy polityka synchronizacji instancji kieruje SQL do innego węzła
  (`src/addon/host_functions/sql.rs:666-713`), pokój żyje na tym węźle; do rozpisania w N4b.
---

## 5. Model danych Notatek (addon, źródło prawdy)

### 5.1 Tabele

| Tabela | Kolumny kluczowe | Uwagi |
|---|---|---|
| `notes` | `id`, `org_id`, `owner_user_id`, `folder_id`, `pinned`, `props_json` (tagi jawne, ikona, status, data, pola własne, szablon, dzień i metadane importu), `origin` (`typed` / `dictated`), `created_at`, `deleted_at` (w koszu od), `purged_at` (nagrobek), stemple LWW `<pole>_ms` + `<pole>_by` dla `title`, `content`, `props`, `pinned`, `folder`, `trash`, `feed_seq` (tylko trigger); `project_id`, `project_grant` | replikowana; kolumny dochodzą w etapie, który ich używa (D2 N3); `title` / `content` zostają do N4 |
| `note_view` (**lokalna dla węzła**) | `note_id`, `title`, `content` (markdown), `content_state` (wektor stanu), `content_sha256`, `word_count`, `updated_at` | materializacja dokumentu liczona przez Core na każdym węźle osobno; z niej korzystają lista, FTS, indeksowanie wiedzy i eksport |
| `note_updates` | `id` (skrót treści porcji), `note_id`, `update` (bajty, na drucie `{"$bytes": base64}`), `author_user_id`, `node_id`, `created_at` | źródło prawdy o treści; magazyn dokumentów z 4.8; wyłącznie `INSERT OR IGNORE`, pisze Core |
| `note_versions` | `id` (skrót z `note_id` i migawki), `note_id`, `kind` (`Session` / `Restore` / `Write`), `snapshot`, `authors`, `ins_chars`, `del_chars`, `restored_from`, `name`, `name_ms`, `name_by`, `node_id`, `created_at` | Replikowana. Dla tej samej migawki Yrs zostają dane pierwszego zapisu i najnowsza nazwa. |
| `folders` | `id`, `owner_user_id`, `parent_id`, `name`, `position` (klucz ułamkowy), `deleted_at`, stemple LWW `name`, `place`, `trash` | drzewo per właściciel; w folderze leżą tylko notatki właściciela; replikowana (N3) |
| `note_shares` | `note_id`, `subject_type` (`user` / `group` / `org`; `project` od N7), `subject_id`, `access` (`read` / `write`), `revoked` (nagrobek), `share_ms` / `share_by`; `grant` (podpis Core, 6.5) od N5 | jedyny zapis to upsert po pełnym kluczu z LWW w `SET`; cofnięcie to `revoked = 1`, nie `DELETE`; przebudowa CHECK dla `project` w N7 |
| `note_title_aliases` | `note_id`, `title_norm` | dawne tytuły, które wiki-linki nadal wskazują (D9 N3); replikowana |
| `note_purges` | `note_id`, `deleted_at`, `purged_at` | żądanie trwałego usunięcia jednego zdarzenia kosza; tylko `INSERT OR IGNORE`, trigger robi nagrobek na każdym węźle; replikowana |
| `folder_shares` | `folder_id`, `subject_type`, `subject_id`, `access`, `grant` | N7; dziedziczone przez notatki w poddrzewie (rekurencyjne CTE w podzapytaniu, bez N+1) |
| `note_wikilinks` (**lokalna**) | `src_note_id`, `ord`, `target_norm`, `target_title`, `anchor`, `label` | `[[...]]` z treści, cel nierozwiązany: rozwiązanie per czytelnik (tytuł przed aliasem, własna, najnowsza); `note_links` zostaje dla linków z analizy do N5, ręczne powiązania tylko do odczytu (D10 N3) |
| `note_tags` (**lokalna**) | `note_id`, `tag` | suma tagów jawnych (`props_json.tags`) i `#tag` z treści; pisana przez indeksowanie addonu |
| `attachments` | `id`, `note_id`, `doc_ref`, `mime`, `size`, `sha256`, `width`, `height` | N4; bajty w magazynie dokumentów addonu |
| `note_fts` (**lokalna**) | FTS5 `note_id UNINDEXED, title, body, tags, extra`, tokenizer `unicode61 remove_diacritics 2`; klucz `rowid` z `note_fts_keys` | triggery na `notes` (od N4 na `note_view`); `extra` = transliteracja liter bez rozkładu (`ł`, `ø`, `ß`, ...) wbudowanym `replace()`; wagi `bm25(note_fts, 0.0, 10.0, 1.0, 4.0, 1.0)` są pozycyjne po wszystkich kolumnach |
| pozostałe **lokalne** (N3) | `note_title_norms`, `note_fts_keys`, `note_feed_clock`, `note_feed_removals`, `note_feed_marks`, `note_feed_members`, `note_drafts`, `note_node` | zegar i dziennik utrat rozsyłki kolekcji, znaczniki ticku, szkice wydane przez serwer, losowe id węzła dla stempli LWW |

### 5.2 Treść jako dokument współedycji (CRDT)

Decyzje właściciela: edycja na żywo od pierwszego wydania edytora (D4), silnik Yjs + yrs (D11), także
między węzłami (D12). Projekt po weryfikacji 3 (15.3).

- **Dokument**. Treść i tytuł notatki to jeden dokument Yjs o schemacie edytora (7.2), z numerem wersji
  schematu. Każda zmiana to porcja; porcje można stosować w dowolnej kolejności i wielokrotnie - wynik jest
  ten sam. Nie ma konfliktów zapisu ani blokad.
- **Źródło prawdy** to `note_updates`: wyłącznie wstawianie, identyfikator wiersza wyliczony z treści.
  Replikacja przenosi parametry binarne i odtwarza wstawienia bez warunków
  (`src/addon/storage_sql_exec.rs:285-290,462-475`), więc kolejność dotarcia porcji na inny węzeł nie ma
  znaczenia. Wiersz, który dotrze przed wierszem swojej notatki, czeka (klucz obcy, `:361-368`).
- **Tabele lokalne węzła**. Wszystko, co da się wyliczyć z dokumentu, jest liczone na każdym węźle osobno
  i **nie jest replikowane**: `note_view` (tytuł, markdown; N4) oraz już od N3 `note_wikilinks`, `note_tags`,
  `note_fts` i pozostałe tabele lokalne z 5.1. Mechanizm istnieje od N3: `[[local_table]]` w manifeście,
  klasyfikacja autoryzatorem SQLite; instrukcja tylko na tabelach lokalnych nie jest przechwytywana,
  instrukcja mieszająca lokalne i replikowane jest odrzucana (`mixed_local_replicated`), a replikowany zapis
  do tabeli lokalnej kończy się konfliktem terminalnym. Triggery replikowanej instrukcji mogą pisać tabele
  lokalne. Powód: materializacja pisana zwykłym `UPDATE` i replikowana nie zbiega się, a każdy zapis
  całej treści rósłby w tabeli przechwyceń i w rejestrze.
- **Materializator w Core**. Po zamknięciu pokoju, po chwili bezczynności w otwartym pokoju i po
  odtworzeniu replikowanych porcji Core wylicza markdown i tytuł z dokumentu (ten sam crate co edytor, 7.2)
  i przekazuje je addonowi wywołaniem systemowym `collab.materialized { doc_id, title, markdown,
  content_state }`; addon aktualizuje swoje tabele lokalne (linki, tagi) i podpowiada indeksowanie wiedzy
  (6.4). Klient nigdy nie pisze materializacji - zamknięcie karty nie zostawia więc nieaktualnego tytułu
  ani indeksu.
- **Zapis bez klienta** (bloki flow, narzędzia agentów, import): addon woła `collab_apply` z markdownem;
  Core zamienia go na porcję i stosuje. "Dopisz" wstawia bloki na końcu dokumentu i jest dobrze określone
  także wtedy, gdy ktoś właśnie edytuje.
- **Pierwsza porcja istniejących notatek** jest czystą funkcją (identyfikator notatki, markdown): stały
  identyfikator klienta, deterministyczne kodowanie, `INSERT OR IGNORE`. Każdy węzeł migruje własną kopię
  bazy, więc bez tego dwa węzły wstawiłyby dwie różne porcje początkowe i treść by się zdublowała.
- **Stan scalony lokalnie**. Core trzyma dla każdego dokumentu scalony stan w tabeli `__tentaflow_*`
  (z definicji lokalnej), żeby otwarcie pokoju nie czytało wszystkich porcji od początku.
- **Kompaktowanie replikowanego dziennika porcji nie wchodzi do pierwszego wydania.** Usuwanie wierszy
  predykatem zreplikowane na inny węzeł skasowałoby tam porcje, których kompaktujący węzeł nie widział.
  Gdy dojdzie: usuwanie wyłącznie po jawnej liście identyfikatorów scalonych wierszy, jeden właściciel
  kompaktowania, wiersz łączny wstawiany przed usunięciem. Do tego czasu wzrost ogranicza paczkowanie
  utrwalania (4.8).
- **Historia**. Core utrwala migawkę zmienionego dokumentu po odejściu ostatniego uczestnika lub po
  10 minutach bez edycji, gdy zapisano wszystkie oczekujące zmiany. Osoba z prawem zapisu może nadać
  wersji nazwę, porównać zmiany i odtworzyć tytuł oraz treść. Czytelnik widzi tylko liczbę wersji.
  Przed odtworzeniem Core zapisuje bieżącą wersję i sprawdza, czy od porównania nie zmieniła się
  migawka Yrs, łącznie z usunięciami. W razie zmiany zwraca `stale`. Po odświeżeniu porównania trzeba
  potwierdzić przywracanie ponownie. Wszyscy uczestnicy widzą wynik jako zwykłą edycję na żywo.
- **Limity**: materializacja do 1 MiB markdownu (dziś 256 KB); ramki transportu do 256 KiB; wiersz porcji
  mieści się w limicie 4 MB na zapytanie z parametrami (`src/addon/host_functions/abi_helpers.rs:46`).
- Kosz (od N3): `deleted_at` oznacza "w koszu od"; przenosi tylko właściciel, przywracanie przez 30 dni.
  Trwałe usunięcie to nagrobek (wiersz bez treści, `purged_at`) przez `note_purges`, nigdy `DELETE` wiersza
  notatki. Retencję wykonuje tylko węzeł, który przeniósł do kosza (`trash_by`). Kolejność dla wiedzy w 6.10.
- "Nowa notatka" to szkic pod id wydanym przez serwer (`note_drafts`, 7 dni); wiersz powstaje przy pierwszym
  zapisie i tylko dla użytkownika, któremu wydano id.

**Warunki wstępne w silniku synchronizacji** (przed N4, wspólne dla całej platformy):
1. Retencja tabeli przechwyceń `__tentaflow_sync_captures` i kompaktowanie rejestru - **wykonane w N3**
   (D12): przechwycenia `ledgered` po 10 min, wpisy inbox `applied` po 1 h, kompaktowanie zastąpionych
   `UPDATE` po kluczu głównym po 24 h i potwierdzeniu przez każdy cel (`docs/SYNC_LEDGER_PLAN.md`). Wstawiania
   (`note_updates`) nie są kompaktowane, więc dla porcji współedycji nadal obowiązuje paczkowanie z 4.8.
2. Limit bajtów paczki wysyłanej do węzła (dziś 128 operacji bez limitu rozmiaru, przy limicie komunikatu
   16 MiB; `src/mesh/pipeline.rs:869`, `src/mesh/iroh_manager.rs:148`) - za duża paczka jest wybierana
   ponownie przy każdej próbie i blokuje całą kolejkę do tego węzła.
3. Ograniczenie pamięci podręcznej celów wysyłki (`src/sync/runtime.rs:117-124`), która rośnie o wpis na
   każdy nowy wiersz.

### 5.3 Uprawnienia i udostępnianie

- Czytelnicy skuteczni notatki = właściciel + udostępnienia notatki + udostępnienia folderów nadrzędnych.
- Tylko właściciel zmienia udostępnienia; `write` pozwala edytować treść, nie udostępniać dalej.
- Udostępniona notatka jest u odbiorcy od razu: do czytania, w wyszukiwaniu, w grafie i w odpowiedziach z
  notatek (decyzja D6: bez przyjmowania). Ryzyko wstrzyknięcia poleceń przez cudzą notatkę ograniczają
  zabezpieczenia z sekcji 10; odbiorca może wyłączyć cudze notatki z odpowiedzi modelu przełącznikiem
  zakresu "Moje | Moje i udostępnione" w wyszukiwaniu.
- Udostępnienie całej organizacji wymaga uprawnienia `notes.share_org`.
- Zmiana udostępnienia jest wykonywana synchronicznie w akcji użytkownika i kończy się widocznym błędem,
  jeśli Core jej nie przyjął (6.5); ponawianie w tle jest tylko zabezpieczeniem.

### 5.4 Migracje

- `005_analysis_backoff_link_versions.sql` należy do poprawek N1 (backoff analizy, `note_link_versions`).
  Migracji o zapisanym hashu nie wolno zmieniać (`addon_migrations_applied` odrzuca zmienioną treść), więc
  numeracja etapów przesunęła się o jeden.
- `006_workspace.sql` (etap N3) jest **wyłącznie addytywna**, bez przebudowy tabel: nowe kolumny `notes` i
  `note_shares` (5.1), `folders`, `note_title_aliases`, `note_purges`, tabele lokalne, FTS na dotychczasowej
  treści, triggery zegara rozsyłki, FTS i nagrobka. Źródłem prawdy pozostaje markdown w `notes.content`.
  Triggery używają wyłącznie wbudowanych funkcji SQLite (nie `tf_fold`), więc starsza binarka nadal zapisuje
  notatki po wycofaniu. Wypełnienie jest deterministyczne: stałe w pliku, kolejność po `id`, bez zegara;
  notatki usunięte przed N3 trafiają do kosza z `deleted_at = MAX(deleted_at, 1796860800)` (2026-12-10Z).
  `#tag` i `[[...]]` z treści istniejących notatek wyprowadza tick addonu porcjami (znacznik `indexed`).
  `folder_shares`, `attachments` i rozszerzenie `note_shares` o `project` / `grant` dochodzą w etapach, które
  ich używają (D2 N3).
- `007` (etap N4, razem z edytorem): `note_updates`, `note_versions`, `attachments`, lokalna `note_view`;
  pozostałe tabele lokalne istnieją od `006` i przechodzą na zasilanie z materializacji. Core buduje
  pierwszą porcję każdej notatki z jej markdownu (deterministycznie, 5.2) i materializuje ją do
  `note_view`. Kolumny `title` / `content` w `notes` znikają w kolejnej migracji, gdy wszystkie węzły mają
  już porcje.
- `008` (etap N5, razem z usunięciem `analysis.rs` i starego wyszukiwania): usuwa `entities`,
  `note_entities`, `analysis_queue`, `merge_suggestions`, `note_chunks`, `entity_merge_log`,
  `vector_outbox`, `note_link_versions` oraz dawne wiersze powiązań rodzaju `similar` / `entity`.
- Uzupełnienia, których nie da się wyrazić w SQL, wykonuje kod (addon albo Core) porcjami i idempotentnie,
  tak żeby wynik był taki sam na każdym węźle.
- Migracja wymagająca nowej kolumny lub tabeli: zapis replikowany z węzła po migracji czeka na replice bez
  niej jako `schema_pending` i stosuje się po jej migracji (limit 10 000 na addon). Bramki wersji schematu
  addonu nie ma; węzły aktualizuje się razem (D13 N3).

---

## 6. Wspólna wiedza: notatki jako źródło w `services/knowledge`

### 6.1 Topologia: magazyn osobisty i magazyn wspólny

| Magazyn | Zawartość | Kto czyta | Filtr |
|---|---|---|---|
| Osobisty (jeden na właściciela) | notatki, których jedynym czytelnikiem jest właściciel | tylko właściciel | brak - zakres wybijany wyłącznie dla właściciela |
| Wspólny (jeden na instancję addonu) | notatki mające choć jednego czytelnika poza właścicielem | każdy, kto jest czytelnikiem którejś notatki | klasy ACL (6.5) |

Dlaczego nie jeden magazyn na organizację: zapis grafu biegnie pod jedną bramką na magazyn, a macierz
encji i kesz grafu mają limity pamięci (2.3) - przy 200 użytkownikach po 1 000 notatek jeden magazyn
oznaczałby kolejkę wszystkich zapisów organizacji i plik rzędu dziesiątek GB. Podział daje: równoległe
zapisy, małe indeksy, prywatność z konstrukcji (błąd filtra nie może ujawnić notatki, której nie ma w
magazynie wspólnym) i proste usunięcie danych osoby (jeden katalog).

- Udostępnienie notatki przenosi jej dokument z magazynu osobistego do wspólnego, cofnięcie ostatniego
  udostępnienia - z powrotem. Przeniesienie to ponowny ingest w magazynie docelowym z pełnym trafieniem w
  kesze (embeddingi po skrócie fragmentu, kesz OpenIE kopiowany po skrótach), a potem usunięcie ze
  źródłowego. Bez wywołań modeli.
- Zapytanie użytkownika o "moje notatki" czyta zawsze dwa magazyny: osobisty i wspólny - połączone
  indeksem złożonym (6.7). Stały, mały rozrzut, niezależny od liczby osób w organizacji.

### 6.2 Nowy rodzaj źródła

- `KnowledgeKind::AddonSource`; uchwyt `addon:<id instancji>/<źródło>` (identyfikator instancji ma postać
  `<pakiet>-<8hex>`, `src/addon/lifecycle.rs:495-504`). Addon deklaruje źródło w manifeście:
  `[[knowledge_source]] id = "notes"`.
- Pliki w drzewie instancji, zarządzane wyłącznie przez Core: `knowledge/u/<użytkownik>/knowledge.db` +
  `vectors/` oraz `knowledge/shared/knowledge.db` + `vectors/`. Realizacja zapowiedzi z [T:186-189].
- Własna pula połączeń (LRU jak `project_db`), własny łańcuch migracji, udział w zamrożeniu magazynu przy
  przenoszeniu katalogu danych (`src/addon/storage_sql.rs:98-104`), sprzątanie przy odinstalowaniu.
- `vector_scope` magazynu wiedzy jest inny niż identyfikator instancji, żeby funkcje wektorowe addonu
  (`host_functions/vector.rs:607,634`) nie mogły zaadresować przestrzeni `passages` z pominięciem filtra.
- Klucze procesowe (`write_gate`, kesz grafu, macierz synonimów) = rodzaj źródła + organizacja + magazyn;
  dziś są kluczowane gołym `source_id` (`flow_engine/node_adapters/tentagraf_build.rs:263,306`).
- Addon nie dostaje ścieżki ani puli do `knowledge.db`.

### 6.3 Dokument zamiast pliku

- Tabele w `knowledge.db`: `kn_documents(doc_id PK, owner_user_id, title, src_content_sha256, acl_sha256,
  acl_class, status, change_seq, meta_json)`, `kn_doc_readers(doc_id, principal)`,
  `kn_acl_classes(class_id, readers_sha256, change_seq)`, `kn_doc_edges(src_doc, dst_handle, dst_doc, kind,
  weight)`, `kn_queue(doc_id, due_at, attempts)` (kolejka ingestu tego węzła),
  `kn_embed_cache(fragment_sha256, model, embedding)`.
- Schemat TentaGrafu dostaje parametr "tabela dokumentów": `source_files(file_id)` dla projektów,
  `kn_documents(doc_id)` dla źródeł addonów. `SCHEMA_V1` jest dziś stałą wklejaną w migrację V8
  `project.db` (`src/project_studio/project_db.rs:871`), więc parametryzacja to generowanie tekstu schematu,
  bez zmiany wyniku dla projektów. Miejsca do przepięcia: klucz obcy `tg_documents`, kontrola istnienia w
  `commit_document` i `write_cache`, zapytania pokrycia, `sweep`, nazwy pól `GraphStatus` wychodzące na
  drut (`tentaflow-protocol/src/project_studio.rs:389-391`). Testu złotego schematu `project.db` dziś nie
  ma - dochodzi w N5 jako zabezpieczenie tej zmiany.
- **Pokrycie** dla magazynu z filtrem czytelników liczy się wyłącznie po dokumentach widocznych dla
  pytającego. Notatka wyłączona z ekstrakcji (przełącznik, za krótka, limit dzienny) dostaje fragmenty ze
  stanem `FragmentOpenIe::NotApplicable` (`services/tentagraf/store.rs:48-56`) i liczy się jako pokryta.
  Bez tego jedna cudza, nieprzetworzona notatka wyłączałaby graf wszystkim i zdradzała swoje istnienie.

### 6.4 Uzgadnianie: Core pobiera, addon podpowiada

Zamiast replikowanej kolejki w bazie addonu (odtwarzanie na innych węzłach psułoby ją, 2.3):

- Addon wystawia dwa wywołania tylko dla hosta: `knowledge.manifest { magazyn, kursor }` -> lista
  (`doc_id`, `content_sha256`, `acl_sha256`, usunięty) oraz `knowledge.fetch { doc_ids }` -> tytuł, treść,
  czytelnicy z uprawnieniami Core (6.5), jawne krawędzie.
- Core porównuje manifest z `kn_documents` i pobiera różnice. Stan uzgodnienia (kursor, liczba prób) żyje
  w `knowledge.db`, które nie jest replikowane.
- Wyzwalacze uzgodnienia na węźle: podpowiedź addonu po lokalnym zapisie (host fn `knowledge_changed`),
  flaga "nieuzgodnione" ustawiana przez Core po odtworzeniu replikowanego zapisu instancji mającej źródło
  wiedzy (zaczep w `apply_replicated_write`), pierwsze użycie magazynu po starcie.
- Magazyn osobisty jest budowany na węźle leniwie - gdy jego właściciel pierwszy raz użyje Notatek na tym
  węźle. Węzeł nie liczy embeddingów dla osób, które na nim nie pracują.
- Zapytanie do magazynu wspólnego z flagą "nieuzgodnione" najpierw uzgadnia ACL (lista skrótów ACL
  notatek udostępnionych jest krótka), dopiero potem szuka - cofnięcie dostępu wykonane na innym węźle
  działa przed pierwszym odczytem.

### 6.5 Uprawnienia

- **Podanie czytelników wymaga zgody Core.** Przy akcji użytkownika "udostępnij" addon woła
  `knowledge_share_grant { doc_id, principal }`; Core sprawdza jako ten użytkownik, czy principal istnieje
  i czy wolno go użyć (grupa z katalogu, projekt - przejście `require_member`, organizacja - uprawnienie
  `notes.share_org`), i zwraca podpisane uprawnienie. Addon przechowuje je w `note_shares.grant` i
  okazuje przy `knowledge.fetch`. Czytelnik bez ważnego podpisu jest pomijany. Tak samo krawędź do
  projektu. Błędny albo złośliwy addon nie wstrzyknie treści w wyszukiwanie członków cudzego projektu.
- `KnowledgeScope.documents: DocumentFilter` = `All` (projekty, magazyn osobisty) albo `Readers(zbiór
  principali)` (magazyn wspólny). Zbiór wylicza Core przy wybijaniu zakresu: użytkownik, jego grupy,
  organizacja, projekty przechodzące `require_member` (z dziedziczeniem po przodkach; zbiorczy wariant
  `readable_projects` liczony z jednej migawki, bo dzisiejszy pyta o każdy projekt osobno,
  `src/project_studio/knowledge.rs:79-92`).
- **Klasy ACL**: klasa = unikalny zbiór czytelników. `kn_documents.acl_class` jest **rozstrzygające**:
  każde trafienie i każda budowa indeksu grafu sprawdza je w bazie. Pole `acl_class` na wektorze jest
  tylko filtrem wstępnym `acl_class IN (...)` (`services/vector/filter.rs:88`; działa dla dense, sparse i
  `fetch_fragments`), nakładanym w jednym miejscu pod blokami (warstwa `doc_vectors`), także dla operacji
  `hybrid`, która dziś woła backend bezpośrednio (`node_adapters/vector.rs:852-891`).
- **Zmiana ACL**: `VectorBackend` dostaje `update_fields` (silnik to umie: `zvec_collection_update`
  istnieje w `tentaflow-zvec-sys`, nieużywane). Kolejność przy zawężaniu: najpierw baza (od tej chwili
  trafienia są odrzucane), potem pola wektorów. Przy rozszerzaniu kolejność dowolna. Udostępnienie folderu
  przepisuje całe poddrzewo - czas rośnie z liczbą notatek, wskaźnik postępu w UI.
- **Graf z filtrem czytelników**: indeks dla zapytania powstaje wyłącznie z widocznych dokumentów. Cztery
  zapytania ładujące dostają złączenie widoczności: `fact_rows`, `passage_rows`, `passage_entity_links`,
  `entity_pair_weights` (ta ostatnia liczy dziś wszystkie wiersze fakt-fragment,
  `services/tentagraf/store.rs:854-898`). Fakt jest widoczny, gdy ma widoczny fragment wspierający; encja,
  gdy jest wspomniana w widocznym fragmencie; krawędź synonimu, gdy oba końce są widoczne. Filtr faktów
  (`tentagraf-filtr`) i PPR nie widzą cudzej treści.
- **Ocena faktów**: macierz wektorów tylko dla widocznych faktów, w keszu LRU z limitem bajtów;
  normalizacja min-max po widocznych faktach (zachowuje dzisiejszą semantykę `retrieve.rs:325-350`).
- **Kesz indeksu** per (magazyn, zbiór klas). Ważność: `change_seq` każdej widocznej klasy, podbijany
  przez zatwierdzenie, usunięcie i zmianę klasy dokumentu w tej klasie. Zmiana w klasie niewidocznej nie
  unieważnia kesza. Limity kesza grafu (dziś 4 wpisy / 256 MiB, `retrieve.rs:680-683`) stają się
  konfigurowalne z limitem bajtów jako nadrzędnym.
- Kanały poboczne ocenione i przyjęte albo zamknięte: `tg_entities.display_name` od pierwszego autora
  (różni się tylko wielkością liter); kesz OpenIE po skrócie tekstu (czas odpowiedzi); liczniki
  `tentagraf_entities_added` / `_facts_added` / `_graph_version` w metadanych przebiegu i na dzienniku
  Zdarzeń - dla magazynu wspólnego nie są publikowane; limit 100 sąsiadów w KNN synonimów może zgubić
  parę widocznych encji (jakość, nie poufność).

### 6.6 Host functions

| Funkcja | Zakres | Działanie |
|---|---|---|
| `knowledge_changed { doc_ids }` | `knowledge.write` | podpowiedź: te dokumenty się zmieniły |
| `knowledge_share_grant { doc_id, principal }` | `knowledge.write` | walidacja i podpis czytelnika albo krawędzi projektu (6.5) |
| `knowledge_share_apply { doc_id }` | `knowledge.write` | synchroniczne zastosowanie nowej listy czytelników; błąd wraca do akcji |
| `knowledge_view { kind: search / ask / graph, zapytanie, zakres }` | `knowledge.read` | Core wybija **uchwyt widoku** związany z użytkownikiem i połączeniem; dane widoku płyną z Core do komponentu w przeglądarce, addon dostaje tylko identyfikatory własnych notatek do nawigacji |
| `knowledge_status { doc_ids }` | `knowledge.read` | stan indeksowania do wskaźnika w UI |

- `knowledge.read` obejmuje wyłącznie źródło własne instancji. Widok obejmujący projekty wymaga osobnego
  uprawnienia zatwierdzanego przez administratora (`knowledge.federate`), a treść projektu i tak nie
  przechodzi przez addon - renderuje ją komponent pierwszej strony z danych Core. Addon nie ma jak
  przeczytać wiedzy projektu i zapisać jej u siebie.
- Tożsamość pytającego bierze host z kontekstu wywołania, nigdy z argumentów. Wywołania z ticku, zadania w
  tle i instancji usługowej (która trzyma `user_id` z chwili startu, `src/addon/mod.rs:2092-2103`) nie
  dostają odczytów wiedzy.
- Katalog źródła dla narzędzi agentów (`core.knowledge_sources`, `_file_summaries`, `_digest`): dla
  notatek zwraca listę notatek (tytuł, data, tagi) i początek treści zamiast streszczenia; streszczeń
  modelowych notatek nie generujemy.

### 6.7 Łączenie grafów: indeks złożony

Dane zostają tam, gdzie są. Łączenie jest obliczeniem.

- **Klucz**: `entity_id` jest tą samą funkcją nazwy we wszystkich bazach. Magazyny łączy się tylko przy
  zgodnym `tg_meta.normalization` i stemplu modelu embeddingów; inaczej źródło jest pomijane z powodem.
  W pierwszym wydaniu łączenie wyłącznie po dokładnej normie; krawędzie synonimów zostają wewnątrz
  magazynów. Wagi par encji z różnych magazynów sumują się.
- **Zbiór źródeł**: `KnowledgeGrants { principal, scopes }` w `ctx.knowledge_grants` ([Z §2.2]) - nowy typ.
  Każdy zakres wybijany osobno z własną kontrolą: magazyn osobisty (właściciel), wspólny (`Readers`),
  projekt (`require_member`, wszystko albo nic).
- **Indeks złożony**: z indeksów członków (każdy już przefiltrowany) powstaje jeden graf w pamięci - węzły
  encji scalone po `entity_id`, fragmenty i fakty z prefiksem źródła (bo `passage_id = ref_id` może się
  powtórzyć między magazynami), jawne krawędzie z `kn_doc_edges` także między źródłami. Jedno PPR po
  całości z jednym udziałem masy fragmentów.
- **Listy dense i BM25** z poszczególnych magazynów łączy istniejące `interleave_hits`
  (`src/project_studio/knowledge.rs:290`), przeniesione do `services/knowledge`; fuzja z listą grafu jak
  dziś w bloku `vector`.
- **Co się zmienia w kodzie** (zakres N5 i N7): blok `vector` (`op_search`, `tentagraf_hits`,
  `fetch_fragments` per magazyn), blok `knowledge_search`, narzędzia w `tool_exec.rs` biorące identyfikator
  projektu z uchwytu (`:384,395,1078`), przypisy (`project_studio/citations.rs` zakłada jedno źródło -
  fragment dostaje uchwyt źródła, a numeracja zostaje jedna).
- **Limity**: do 8 źródeł w zapytaniu (jak `MAX_SEARCHED_SOURCES`); kesz indeksów złożonych z limitem
  bajtów, klucz = krotka kluczy członków.
- **Zastosowania**: (1) wyszukiwanie i graf Notatek - zawsze osobisty + wspólny; (2) zakres "Notatki +
  projekty"; (3) czat projektu z notatkami użytkownika podpiętymi do tego projektu; (4) agent ogólny:
  `core.knowledge_list` pokazuje "Notatki" jako źródło.
- **Grafy użytkowników** łączą się tą samą drogą: udostępniona notatka jest w magazynie wspólnym,
  więc jej encje i linki spotykają się z prywatnymi notatkami odbiorcy w indeksie złożonym.

### 6.8 Podpięcie notatki do projektu (opcjonalne)

| Poziom | Co robi użytkownik | Skutek |
|---|---|---|
| Podpięcie | wybiera projekt w nagłówku notatki | `notes.project_id` + krawędź do `project:<id>` (podpisana przez Core); notatka w zakładce "Notatki" projektu dla tych, którzy mogą ją czytać; czat projektu sięga do niej tylko dla osób z dostępem do notatki |
| Udostępnienie projektowi | dodaje projekt w oknie udostępniania | czytelnik `p:<id>` = każdy, kto przechodzi `require_member` (prawo odczytu wiedzy projektu, z dziedziczeniem); utrata prawa odbiera dostęp przy następnym zapytaniu |

- Zależność jednokierunkowa i opcjonalna: host fn `projects_for_user` (zakres `projects.read`) zwraca
  projekty użytkownika albo informację, że aplikacji nie ma - wtedy UI nie pokazuje nic projektowego.
- Bez zapisu do `project.db`.
- **Projekt jest widoczny tylko dla jego członków.** Znacznik projektu w nagłówku notatki, węzeł projektu,
  jego etykieta i krawędzie w grafie są wysyłane wyłącznie do przeglądających, którzy przechodzą
  `require_member`; pozostali nie dostają ich wcale (nie "nieaktywne"), więc udostępniona notatka nie
  zdradza istnienia ani nazwy projektu.
- Projekt zarchiwizowany zostaje czytelny dla członków, tak jak jego wiedza
  (`tentaflow-protocol/src/project_studio/access.rs:127-134`); zbiorcze wyliczanie projektów przy wybijaniu
  zakresu musi więc obejmować zarchiwizowane.

### 6.9 Widok grafu dla UI

- Addon prosi o widok (`knowledge_view kind=graph`), Core wybija uchwyt i **komponent grafu pobiera bufory
  bezpośrednio z Core** w częściach przez protokół binarny. Bufory nie przechodzą przez stan UI ani przez
  pamięć WASM (limit komunikatu UI to 2 MiB, `host_functions/abi_helpers.rs:49`; graf 50 000 węzłów go
  przekracza).
- Bufory kolumnowe: węzły (`id u32`, `rodzaj u8`, `waga f32`, `grupa u16`), krawędzie (`src u32`, `dst u32`,
  `rodzaj u8`, `waga u8`), etykiety leniwie. Numery węzłów są lokalne dla uchwytu (gęste, od zera); układ
  zapamiętuje się po stabilnym skrócie klucza węzła, nie po liczniku globalnym, który zdradzałby rozmiar
  i ruch w magazynie wspólnym.
- Warstwy: notatki, encje, tagi, projekty (tylko dla członków), osoby; krawędzie: wiki-link, wzmianka,
  relacja z faktu, podpięcie do projektu, most do encji projektu.
- Aktualizacje przyrostowe w obrębie uchwytu (dodane i usunięte węzły oraz krawędzie).
- Widok przechodzi przez ten sam filtr widoczności co wyszukiwanie.

### 6.10 Ingest i usuwanie

- Core wykonuje `IngestRequest` wspólnego flow `rag_ingest_flow` z treścią markdown (`text/markdown`
  trafia do `text_extract`, `services/document/extract.rs:108-134`) i zakresem zapisu, którego addon nie
  umie wytworzyć. `doc_id` i klasa ACL podróżują w wybitym zakresie, nie w `envelope.meta`, które każdy
  blok edytowalnego flow może przepisać (`node_adapters/store.rs:67-88`).
- **Tryb markdown bloku `chunk`**: dzisiejsze `outline::split` jest strojone pod akty prawne (granicami są
  tylko nagłówki poziomu 2 i 3, `1)` to punkt wyliczenia, `#` w bloku kodu staje się nagłówkiem,
  `services/document/outline.rs:27-31,160-165,311-325`). Tryb markdown: świadomy bloków kodu, granicą jest
  nagłówek każdego poziomu, wiersz kontekstu to ścieżka nagłówków **bez tytułu notatki** (zmiana tytułu
  nie unieważnia fragmentów). Notatka bez nagłówków dzieli się oknem zdań, jak dziś.
- **Kesz embeddingów** po skrócie fragmentu i modelu przed blokiem `embed_chunks`
  (`kn_embed_cache`). Zapis dokumentu zostaje całościowy: `ref_id` zależy od indeksu fragmentu, a wagi
  BM25 od całego dokumentu, więc częściowy zapis dałby błędne identyfikatory i wagi. Oszczędzamy wywołania
  modeli (embedding przez kesz, ekstrakcję przez kesz OpenIE), nie zapisy.
- **Wspólny wykonawca ingestu dokumentów**: obowiązki wykonawcy projektów (oznaczanie niepowodzeń,
  wycofanie nieaktualnego grafu, ponowne próby; `src/project_studio/ingest.rs:2376,2492,2907`) są
  wydzielane do `services/knowledge` i używane przez oba źródła - bez drugiej kopii.
- **Bramka z priorytetami**: dzisiejszy semafor ingestu to jedna kolejka FIFO na 2 dokumenty
  (`services/ingest_gate.rs:14-18`); dostaje klasy priorytetu, notatki poniżej plików projektu.
- **Opóźnienie**: 20 s od ostatniej zmiany (najpóźniej po 2 min ciągłego pisania), termin w `kn_queue`,
  więc przeżywa restart.
- **Dwa poziomy świeżości**: natychmiast w transakcji zapisu addonu - wiki-linki, tagi, FTS; po
  bezczynności w Core - embedding, BM25, encje i fakty.
- **Słowa w krótkich notatkach**: IDF liczone w obrębie dokumentu degeneruje się dla notatki z jednym
  fragmentem; lista słów w wyszukiwaniu Notatek pochodzi więc z FTS addonu i jest łączona z listą znaczeń.
- Jedna przestrzeń embeddingów: alias `rag-embeddings`. Zmiana modelu pod aliasem unieważnia wektory i
  uruchamia ponowne liczenie, wzorem `invalidate_foreign_vectors` (`src/project_studio/tentagraf.rs:507-541`).
- Koszt pod kontrolą: przełącznik "Graf wiedzy z treści notatek", minimalna długość, dzienny limit
  wywołań na użytkownika. Bez modelu działają wektory, słowa i graf jawnych połączeń.
- Pierwsze zasilenie istniejących notatek po N5: w tle, porcjami, per użytkownik przy pierwszym użyciu.
- **Usuwanie** (kosz opróżniony, cofnięte udostępnienie): najpierw wiersz w `knowledge.db` (od tej chwili
  trafienia są odrzucane), potem wektory z trwałym ponawianiem, wkład w graf, wiersze kesza OpenIE bez
  innych użytkowników, załączniki, wersje. Wektory nie należą do transakcji SQLite - stąd kolejność, nie
  "jedna transakcja".

### 6.11 Synchronizacja między węzłami

Synchronizacji podlega tylko SQLite addonu ([Z:148]). `knowledge.db` i wektory są pochodną, budowaną na
węźle leniwie (6.4). Operacje w rejestrze synchronizacji zawierają treść notatek i nie są dziś usuwane po
zastosowaniu - trwałe usunięcie notatki wymaga polityki kompaktowania rejestru (ryzyko, sekcja 13).

---

## 7. Edytor

### 7.1 Zasada

Markdown jest formatem zapisu i wymiany. Użytkownik, który go nie zna, nigdy nie musi go zobaczyć.

- Trzy tryby jednego dokumentu: **edycja wizualna** (domyślna), **źródło** (markdown w `tf-code-editor`,
  tryb `markdown` już istnieje), **czytanie**.
- Tryb źródła edytuje lokalną kopię markdownu i przy wyjściu nakłada różnicę jako zwykłe zmiany dokumentu.
  Gdy w notatce są inne osoby, źródło jest tylko do odczytu - dwa sposoby edycji naraz nie mają dobrze
  określonego wyniku.
- Skróty markdownu działają w trybie wizualnym (`# `, `- `, `1. `, `> `, `[ ] `, `**x**`, ``` ` ```).

### 7.2 Silnik (decyzje D2, D11)

Komponent `tf-rich-editor` na **ProseMirror osadzonym w `www/js/vendor/`** razem z **Yjs** i jego
powiązaniem z ProseMirror (wspólny dokument, kursory innych osób, cofanie tylko własnych zmian). Obie
biblioteki w przypiętych wersjach, z wyznaczonym właścicielem aktualizacji, każda jako jeden plik ESM.
Schemat dokumentu jest ścisły i równy temu, co umiemy zapisać do markdownu. Precedens osadzania: three.js,
noVNC. Wszystko pod `www/` trafia do manifestu zasobów i jest pobierane z wyprzedzeniem
(`build.rs:1174-1234`), więc pliki silnika trzeba z tego wyłączyć albo przyjąć ich rozmiar dla
wszystkich. Po stronie Rust ten sam format obsługuje crate `yrs`, wyłącznie w Core (4.8).

**Jeden konwerter treści.** Zamiana markdownu na dokument i dokumentu na markdown to jeden crate w Rust,
kompilowany do Core i do WASM dla przeglądarki (wzór: kodek protokołu). Używają go materializator, zapis
bez klienta, import i tryb źródła, więc nie ma dwóch implementacji, które mogłyby się rozjechać.
Powiązanie Yjs z ProseMirror usuwa ze wspólnego dokumentu węzły niezgodne ze schematem - błąd konwertera
oznaczałby ciche skasowanie zaimportowanej treści u wszystkich, stąd test: wynik konwertera otwarty w
prawdziwym edytorze nie traci żadnego węzła (sekcja 12). Dokument niesie numer wersji schematu.

### 7.3 Dialekt i bezpieczeństwo treści

- CommonMark + tabele GFM, listy zadań, przekreślenie, `==wyróżnienie==`, przypisy.
- Wiki-linki `[[Tytuł]]`, `[[Tytuł#Nagłówek]]`, `[[Tytuł|etykieta]]`; osadzenia `![[Tytuł]]`; tagi `#tag`;
  wzmianki `@osoba`.
- Rozmiar i kolor tekstu: zakres z atrybutami w stylu Pandoc, `[tekst]{size=l}` / `{color=accent}`;
  wartości tylko ze skali systemu projektowego (S, M, L, XL; kolory tonów), nigdy dowolny CSS.
- Obrazy: `![opis](att:<id>){width=480}`. Schemat `att:` i tytuły wiki-linków są zawsze parsowane i
  zamieniane na adresy przez komponent; nigdy nie trafiają do `href` ani `src` wprost.
- Nieznana składnia zostaje jako blok surowy, wraca do pliku bez zmian i **jest pokazywana jako tekst** w
  każdym trybie i w każdym miejscu, które renderuje fragment notatki (wyniki, przypisy, czat).
- Wklejany HTML jest zamieniany na dialekt przez białą listę.
- **Zewnętrzne obrazy nie ładują się same - nigdzie.** Reguła obejmuje edytor oraz renderer `Markdown` SDK
  (`www/js/sdk-runtime/data-markdown-renderer.js:287-294` ładuje dziś każdy adres `http(s)`) i każdą
  powierzchnię pokazującą tekst notatki albo odpowiedź modelu. Dashboard dostaje nagłówek
  `img-src 'self' blob: data:` (dziś CSP nie ogranicza obrazów, `src/api/dashboard/server.rs:542-548`) po
  przeglądzie istniejących użyć. Zaślepka obrazu ma przyciski "Załaduj" i "Zapisz w notatce".

### 7.4 Pasek narzędzi

Jeden wiersz nad treścią, przyklejony przy przewijaniu, celowo krótki (decyzja właściciela z 2026-12-02:
edytor nie ma być rozbudowany):
cofnij / ponów | styl akapitu (Tekst, Nagłówek 1-3, Cytat, Kod) | rozmiar (S, M, L, XL) | pogrubienie,
kursywa, podkreślenie | lista punktowana, numerowana, zadań | link, obraz, tabela | dyktowanie | więcej.
Pod "więcej" i w menu `/`: przekreślenie, wyróżnienie, kolor, wiki-link, blok wyróżniony, linia, wcięcia.
Przełącznik trybu (wizualny / źródło / czytanie) jest na pasku stanu. Zaznaczenie tekstu pokazuje mały
pasek kontekstowy.

### 7.5 Tabele i obrazy

- Tabela: wstawianie siatką, `Tab` przechodzi i dopisuje wiersz, uchwyty dodawania i usuwania wierszy i
  kolumn, wyrównanie, przeciąganie kolejności, wklejanie z arkusza. Zapis jako tabela GFM.
- Obraz: wklejenie, przeciągnięcie, przycisk; wysyłka w tle z postępem w miejscu wstawienia (kawałki do
  512 KiB), uchwyt szerokości, podpis, podgląd pełnoekranowy. Odczyt przez ścieżkę z 4.7.

### 7.6 Dyktowanie

- Przycisk mikrofonu w pasku; dok dyktowania z poziomem sygnału, czasem i podpowiedziami komend.
- Tekst wstawiany **w miejscu kursora, w przeglądarce**; zapis idzie tą samą drogą co pisanie (7.7), więc
  dyktowanie nie może nadpisać tekstu pisanego.
- Dźwięk: `www/js/lib/mic-capture.js` (VAD, 16 kHz) -> Core -> STT przez alias `notes-stt`, z autoryzacją
  z 4.7. Addon WASM nie uczestniczy w wypowiedzi; nagranie nie jest zapisywane.
- Hipoteza częściowa: jeśli usługa STT jej nie daje, powstaje przez ponowną transkrypcję rosnącego bufora
  nie częściej niż co 1,5 s i tylko w trakcie mowy; koszt mieści się w limicie częstości.
- Komendy głosowe: nowa linia, nowy akapit, nagłówek, lista, zakończ dyktowanie.

### 7.7 Zapis

Decyzja D3: treść notatek żyje w przeglądarce **tylko w pamięci karty**. Nic nie trafia na dysk
(żadnego IndexedDB ani kesza treści).

- **Zapis jest wyłącznie automatyczny** - nie ma przycisku ani skrótu "Zapisz". Każda zmiana jest od razu
  w lokalnym dokumencie i w tej samej chwili płynie kanałem na żywo (4.8) do Core, który ją utrwala w
  ciągu kilkuset milisekund. Przy nagłej awarii przeglądarki ginie najwyżej ostatni ułamek sekundy. Wskaźnik stanu: "Zapisano", "Zapisywanie", "Offline - zmiany czekają w tej
  karcie".
- Utrata połączenia przy otwartej karcie: pisanie trwa, zmiany czekają w pamięci i po powrocie
  połączenia scalają się same, także ze zmianami innych osób.
- Lokalny dokument żyje w magazynie przeglądarki kluczowanym identyfikatorem notatki, poza drzewem
  komponentów - wymiana komponentu przy uzgadnianiu ekranu (4.4) go nie niszczy. Po ponownym połączeniu
  klient prosi o nowy uchwyt pokoju dla każdej otwartej notatki (uchwyt jest związany z połączeniem) i
  uzgadnia stany.
- Zamknięcie karty albo przeglądarki z niewysłanymi zmianami ostrzega; po zamknięciu te zmiany giną. To
  samo dotyczy wymuszonego przeładowania po aktualizacji platformy. To świadomy koszt decyzji D3.
- Start aplikacji zawsze pobiera listę i otwartą notatkę z serwera; budżet "ciepłego" startu z sekcji 3
  dotyczy ponownego wejścia w tej samej karcie.

---

## 8. Graf - silnik wizualizacji

### 8.1 Technika

- Silnik `tf-relation-graph` wymieniony w miejscu: **WebGL2**, rysowanie instancyjne (węzły jako kwadraty z
  kołem liczonym w shaderze, krawędzie jako instancyjne odcinki), jedno wywołanie rysowania na warstwę.
- **Jeden kontekst GL na stronę.** Graf główny, graf lokalny notatki, karty i podział korzystają z jednego
  silnika i jednego płótna przenoszonego między miejscami; nieaktywny widok zwalnia zasoby. Obsługa
  `webglcontextlost` z odtworzeniem buforów (`tf-bloch-sphere.js:8-9` unika WebGL właśnie przez utratę
  kontekstu przy wielu płótnach).
- Układ liczy **worker w JavaScripcie** (decyzja D7): siły z przybliżeniem Barnes-Hut (O(n log n)),
  pozycje wracają jako przekazywany `Float32Array`. Tak działa mockup: rysowanie trzyma 60 kl./s, a
  pierwsze ułożenie 20 000 węzłów trwa około 12 s (kolejne wejścia są natychmiastowe dzięki zapamiętanemu
  układowi). Przeniesienie do WASM zostaje możliwością na później, gdyby pierwsze ułożenie okazało się za
  wolne na słabszym sprzęcie.
- Układ zapamiętywany per użytkownik i zakres, po stabilnym skrócie klucza węzła (6.9). Otwarcie grafu
  pokazuje gotowy obraz; symulacja dogrzewa tylko nowe węzły.
- Poziomy szczegółowości: etykiety tylko dla najważniejszych węzłów w kadrze, słabe krawędzie gasną przy
  oddaleniu.
- Trafianie kursorem przez indeks przestrzenny, nie przez odczyt pikseli.

### 8.2 Interakcje (wszystkie lokalne)

- Powiększanie, przesuwanie, przeciąganie i przypinanie węzła; najechanie podświetla sąsiedztwo; kliknięcie
  otwiera kartę podglądu, dwuklik otwiera notatkę.
- **Wyszukiwanie w grafie**: podpowiedzi po etykietach, trafienia podświetlone, kamera dolatuje do wyniku.
- Filtry: rodzaj węzła, tag, folder, właściciel, projekt, zakres dat, głębokość od zaznaczenia, próg wagi -
  maska atrybutów na GPU, nie zapytanie do serwera.
- Grupy kolorów, ścieżka między dwoma węzłami, oś czasu, "mosty do projektów" jako osobna warstwa.
- Graf lokalny notatki w prawym panelu (głębokość 1-3).
- Dostępność: ten sam zbiór jako lista z klawiaturą; ruch respektuje `prefers-reduced-motion`.

### 8.3 Dane

Bufory z 6.9 pobierane przez komponent bezpośrednio z Core po uchwycie widoku, w częściach,
z aktualizacjami przyrostowymi. Zmiana filtra, zaznaczenia i wyszukiwanie nie wywołują addonu ani Core.

---

## 9. Aplikacja - układ i przepływy

### 9.1 Obszar roboczy (archetyp "Editor/workbench" z `design/patterns/page-anatomy.md`)

Cały ekran obok paska aplikacji, bez marginesów zewnętrznych, bez przewijania strony:

- **Bez osobnego paska trybów** (decyzja właściciela z 2026-12-02): dublował drzewko i zabierał miejsce.
- **Pasek górny** (wiersz kart): po lewej przycisk panelu bocznego (gdy panel jest zwinięty), karty
  otwartych notatek, po prawej Szukaj, Graf, Tryb skupienia, Ustawienia i przycisk panelu kontekstu (gdy
  jest zwinięty). Oba panele zwija i rozwija ta sama para ikon w tych samych miejscach.
- **Graf i Szukaj otwierają się jako karty** (najwyżej jedna każdego rodzaju); panel boczny pokazuje
  filtry aktywnej karty. "Udostępnione mi" i "Kosz" to widoki w drzewku.
- **Panel boczny** (zwijany, szerokości przeciągane): sekcje Widoki, Foldery, Tagi, Projekty oraz
  wirtualizowana lista notatek bieżącego zakresu z lokalnym filtrem. Dwa układy do wyboru, zapamiętywane:
  lista pod drzewkiem albo lista obok drzewka.
  - "Foldery": plus w nagłówku sekcji (nowy folder wpisywany w miejscu), menu folderu (podfolder, zmiana
    nazwy, przeniesienie, usunięcie), przeciąganie notatki na folder.
  - "Tagi": tag powstaje przez wpisanie `#nazwa` w treści albo plusem w nagłówku sekcji (dodaje tag do
    otwartej notatki); tag bez notatek znika; menu tagu: zmiana nazwy we wszystkich notatkach, scalenie,
    usunięcie. Tagi należą do notatek; w zakresie folderu albo projektu lista pokazuje użyte tam tagi jako
    szybkie filtry.
  - "Projekty": lista pochodzi z aplikacji Projekty; notatkę podpina się z jej nagłówka albo przeciągając
    ją na projekt.
- **Praca**: nagłówek notatki bez ścieżki folderów - tytuł z pinezką po prawej, pod nim jeden wiersz meta
  (autor, stan zapisu, odbiorcy, projekt, folder, tagi); pasek narzędzi, treść o czytelnej szerokości
  wiersza (do 760 px, wyśrodkowana; tabele mogą wychodzić szerzej), pasek stanu; podział na dwie notatki.
- **Kontekst** (zwijany): Powiązania (linki przychodzące i wychodzące, wzmianki bez linku), Spis treści,
  Graf lokalny, Właściwości, Historia.
- **Pasek aplikacji TentaFlow zwija się do ikon** i pamięta stan - to zmiana platformy, nie addonu (4.6).
- **Układ jest zapamiętywany w przeglądarce**: stan i szerokości paneli, wybrany układ panelu bocznego,
  zwinięcie paska aplikacji. Nośnikiem jest `localStorage` (dashboard już tak trzyma preferencje widoku:
  język, minimapa Flow Buildera, widok zadań Projektów); dla addonów zapisuje to runtime SDK z flagi
  `persist` przestrzeni `__ui` (4.2). Baza w przeglądarce nie jest potrzebna - to kilkanaście małych
  wartości, które muszą być dostępne przed pierwszym rysowaniem.
- Tryb skupienia chowa wszystko poza treścią.
- **Powierzchnie pływające** (menu, listy wyboru, podpowiedzi, karty podglądu, paleta) mają niemal
  nieprzezroczyste tło z rozmyciem - tekst pod spodem nie może być czytelny.

### 9.2 Nawigacja

- `Ctrl/Cmd+K`: istniejąca paleta platformy z dostawcą Notatek - przejście do notatki (natychmiast po
  tytułach i tagach), komendy, a niżej wyniki pełnego wyszukiwania dochodzące strumieniem.
- Skróty tylko takie, których przeglądarka nie zabiera (`Ctrl+N`, `Ctrl+P`, `Ctrl+W` i `Alt`+strzałki są
  zajęte): pewne są `Ctrl/Cmd+K`, `Ctrl/Cmd+S`, formatowanie w edytorze (`Ctrl/Cmd+B/I/U`), `[[`, `/`,
  `Ctrl/Cmd+\` (panel boczny), `Ctrl/Cmd+Shift+\` (kontekst). Pełna lista powstaje w N2 po teście w
  Chrome, Safari i Firefoksie; wszystko jest też w palecie.
- **Link w notatce otwiera cel w nowej karcie** (wiki-link, powiązanie, węzeł mini-grafu); jeśli cel jest
  już otwarty, aktywuje jego kartę. Link nigdy nie zastępuje bieżącej notatki. Kliknięcie na liście
  otwiera w bieżącej karcie, a `Ctrl/Cmd`+klik w nowej.
- Każda notatka ma stały adres. Otwarcie adresu notatki, do której nie ma dostępu, wygląda tak samo jak
  otwarcie nieistniejącej.

### 9.3 Wyszukiwanie

- Poziom natychmiastowy: tytuły, tagi, foldery - lokalnie.
- Poziom pełny: znaczenie + słowa + graf z filtrem widoczności; filtry: tag, folder, autor, projekt, data,
  "ma obraz", "udostępnione"; zakres "Notatki" albo "Notatki + projekty".
- "Odpowiedź z notatek": odpowiedź modelu z przypisami przez wspólny flow wyszukiwania, strumieniowana z
  Core do komponentu. Przypisy pokazują źródło i autora. Flow odpowiedzi nie ma narzędzi zmieniających
  dane; agent ogólny, w którego kontekście są fragmenty cudzego autorstwa, wymaga potwierdzenia przed
  narzędziem o skutkach ubocznych.

### 9.4 Udostępnianie

Jedno okno: pole wyszukujące osoby, grupy i (gdy są Projekty) projekty; rola Odczyt / Edycja; przełącznik
"Cała organizacja (odczyt)" dla uprawnionych; informacja, co odbiorcy zobaczą; "Kopiuj link". Odbiorca
dostaje powiadomienie; notatka jest od razu w jego widoku "Udostępnione mi", wyszukiwaniu i grafie. Osoby
z rolą Edycja piszą w notatce razem, na żywo: widać ich kursory i awatary w nagłówku.

### 9.5 Pozostałe

- Szablony i notatka dzienna; przypinanie; ikona notatki; właściwości (status, data, dowolne pola).
- Historia wersji z porównaniem i ochroną przed przywróceniem po kolejnej edycji (5.2).
- Import plików Markdown lub ZIP z sejfem Obsidiana obejmuje foldery, wiki-linki, załączniki, tagi
  i metadane YAML. Eksport zapisuje własne aktywne notatki z załącznikami do ZIP.
- Stany: pusta aplikacja z trzema drogami startu (napisz, podyktuj, zaimportuj), offline, indeksowanie w
  toku, brak modelu (graf jawny działa, semantyczny czeka).
- Na telefonie widoczna jest jedna strefa naraz, u dołu pasek trybów, a nad klawiaturą pasek narzędzi.

[Zakres N8, ograniczenia i procedura pomiaru czasu](robocze/notatki-n4/n8.md)

### 9.6 Poza zakresem pierwszego wydania

Komentarze, publiczne linki poza organizację, wzory matematyczne
i diagramy, wtyczki użytkownika, wiele organizacji na jednej instancji addonu.

---

## 10. Bezpieczeństwo i prywatność

| Ryzyko | Zabezpieczenie |
|---|---|
| Wyciek prywatnych notatek przez wspólny indeks | Prywatne notatki nie są w magazynie wspólnym; magazyn osobisty otwiera tylko zakres właściciela (6.1) |
| Wyciek udostępnionych notatek poza czytelników | Klasa ACL w bazie rozstrzygająca przy każdym trafieniu, filtr wstępny na wektorach, indeks grafu tylko z widocznych dokumentów, pokrycie liczone po widocznych (6.3, 6.5); test różnicowy dwóch użytkowników |
| Udostępnij ofierze -> wstrzyknij polecenie -> wynieś dane | Bez przyjmowania udostępnień (decyzja D6), więc cudza treść może trafić do kontekstu modelu odbiorcy. Obrona: zewnętrzne obrazy nie ładują się nigdzie + `img-src` dla całego dashboardu (7.3, D10); flow odpowiedzi bez narzędzi zmieniających dane, potwierdzenie narzędzi agenta przy cudzych fragmentach (9.3); fragmenty jako dane w ogrodzeniu; przypis pokazuje autora; zakres "Moje" wyłącza cudze notatki z odpowiedzi (5.3). Ryzyko resztkowe: model może dać się zwieść treści cudzej notatki co do samej odpowiedzi |
| Addon czyta wiedzę projektów i zapisuje ją u siebie | `knowledge.read` tylko dla własnego źródła; treść innych źródeł płynie z Core do komponentu z pominięciem addonu; osobne uprawnienie na widok łączony (6.6) |
| Addon wpisuje czytelnika albo krawędź, do których użytkownik nie ma prawa | Podpis Core wydawany w akcji użytkownika po sprawdzeniu jako ten użytkownik (6.5) |
| Addon podszywa się pod innego użytkownika | Tożsamość z kontekstu wywołania; brak odczytów wiedzy z ticku, tła i instancji usługowej (6.6) |
| Udostępniona notatka zdradza istnienie projektu | Elementy projektu wysyłane tylko członkom (6.8) |
| Adres notatki zdradza jej istnienie | Jednolita odpowiedź "nie znaleziono" (9.2) |
| XSS przez markdown albo wklejony HTML | Schemat dokumentu jako biała lista; bloki surowe jako tekst; `att:` i tytuły zawsze parsowane (7.3) |
| Treść notatek w logach i buforach | Lista z 4.5: konsola, `tracing`, pierścień zdarzeń, `ui_panels` |
| Treść notatek na dzienniku Zdarzeń i w tabelach zgodności | Przebiegi ingestu i odpowiedzi dla notatek zapisują długości, czasy i identyfikatory, nie tekst (wzór Meeting Bota w `CLAUDE.md`); zapis wywołań modeli w Compliance Core podlega polityce organizacji - decyzja D9 |
| Treść notatek w przeglądarce na wspólnym komputerze | Treść tylko w pamięci karty, nic na dysku (decyzja D3, 7.7) |
| Współedycja: zapis bez prawa, podszycie się, zalanie pokoju | Uchwyt pokoju wybija Core po decyzji ACL addonu; porcje od czytelnika i spod cudzego identyfikatora klienta odrzucane; `collab_revoke` zamyka uchwyty; tożsamość obecności nadaje Core; limity (4.8). Ryzyko resztkowe: między węzłami cofnięcie dostępu działa z opóźnieniem synchronizacji |
| Załącznik dostępny bez prawa do notatki | Uprawnienie odczytu wybijane przez Core per użytkownik, dokument i czas; odczyt po sesji (4.7) |
| Dyktowanie jako otwarta bramka do modeli | Autoryzacja i limity z 4.7 |
| Cofnięcie dostępu nie działa od razu | Zmiana synchroniczna z widocznym błędem; baza rozstrzyga przed wektorami; uzgodnienie ACL przed odczytem na innych węzłach (6.4, 6.5) |
| Po usunięciu zostają kopie | Kolejność usuwania z 6.10; rejestr synchronizacji - ryzyko otwarte (13) |
| Zmiana udostępnień bez śladu | Wiersz audytu przy każdej zmianie udostępnienia i przy trwałym usunięciu |
| Zbyt duży koszt modeli | Limity z 6.10, priorytet poniżej ingestu projektów, limit częstości dyktowania |

---

## 11. Etapy

Każdy etap kończy się działającym produktem i testami.

| Etap | Zakres | Zależy od | Kryterium ukończenia | Stan |
|---|---|---|---|---|
| N0 | Pomiary (K14); odchudzenie ścieżki kliknięcia i prywatność logów (4.5); usunięcie martwego kodu starych notatek (tabelę core `notes` usuwa już migracja v112 `drop_notes_table`; nowa migracja nie jest potrzebna) | - | Histogram rundy akcji przed i po; brak treści notatek w logach i buforach | ukończony 2026-12-08: histogram przed/po w `docs/robocze/notatki-n0/` (test `tests/e2e/addon-action-budget.spec.js`: p95 bez zmian, 0 trafień treści w konsoli i logu serwera, wcześniej 4 i 2); pierścień zdarzeń bez treści, `ui_panels` usunięte, audyt SQL przez skrzynkę; przegląd niezależny wykonany, uwagi poprawione |
| N1 | Zwijany pasek aplikacji (4.6); porządek i świeżość (4.1) razem z ponownym połączeniem; przepięcie strumienia wyszukiwania Notatek z handlera; przepięcie addonów z własnymi rewizjami | N0 | Test szybkiego klikania bez cofnięć; dwie karty; zerwanie i powrót połączenia; panel nie zamiera przy długiej odpowiedzi | ukończony 2026-12-08: `tests/e2e/addon-ordering.spec.js` (szybkie klikanie bez cofnięć, dwie karty, restart węzła, długa odpowiedź strumieniowa) 5/5 przebiegów, `sidebar-collapse.spec.js` zielony, `addon-action-budget.spec.js` z wymuszonym p95 `open_note` 22-23 ms (bez dawnego 1520 ms) i `save_title` 15-20 ms; przegląd niezależny wykonany, 14 uwag poprawionych; translator (C#) sprawdzony tylko kompilacją i testami SDK, bo publikacja WASM nie działa w tym środowisku; narzędzie `analyze_pending` usunięte już w N1 (analiza na ticku usługi) |
| N2 | Klient w SDK: 4.2, 4.3, 4.4, 4.6, i18n addonów; uzupełnienie [B] | N1 | Zakładki i panele bez ruchu sieciowego; lista 10 000 wierszy przewija się płynnie; addon na pełnym ekranie | ukończony 2026-12-09: E2E na buildzie release-fast przechodzą: addon-local-ui (0 ramek addonu, Event Timing p95 56 ms przy limicie bazowa+16 ms, bez zapasu), addon-collections 3/3 (10 000 wierszy: p95 klatki 16,9-18,3 ms, filtr p95 ok. 4 ms, ≤32 wiersze w DOM, ponowne otwarcie bez delt), addon-workspace 3/3, addon-hard-limit 3/3 (powiadomienie z kodem 0x1F03 po ok. 2,0 s, kolejka rusza dalej); regresje addon-ordering 5/5, addon-action-budget, sidebar-collapse zielone; dwa niezależne przeglądy (Core/SDK/addony 12 uwag, przeglądarka 20 uwag) poprawione; pytanie RAG na strumieniu Core, pozostałe długie akcje rag i tentavision jako zadania w tle |
| N3 | Notatki: migracja `006`, nowy obszar roboczy na kolekcjach, foldery, tagi, kosz, wiki-linki, FTS, paleta `Ctrl/Cmd+K` platformy; tabele lokalne węzła i retencja przechwyceń w synchronizacji; treść nadal jako markdown z dzisiejszym polem tekstowym; stary graf i stare wyszukiwanie zostają jako tryby | N2 | Budżety przełączania i zapisu | ukończony 2026-12-10: kryteria C.1-C.10 zaliczone, budżety A.11 egzekwowane w trzech przebiegach (m.in. `save_content` p95 ok. 325 ms, `fts_search` ok. 15 ms, `local_ui` 0 ramek addonu), błędy B1-B11 naprawione; wyniki w `docs/robocze/notatki-n3/wyniki-e2e.md`, kontrakt i decyzje D1-D19 w `docs/robocze/notatki-n3/plan-n3.md`; ścieżka ABI SQL w CBOR addonów C# (`hello-dotnet`, `translator`) niesprawdzona w E2E, bo `dotnet publish` nie działa w tym środowisku (NU1101) |
| N3a | Wydajność rundy akcji: po `open_note` i przełączeniu zakładki edytor, panel kontekstu i stan idą jedną wiadomością `Batch`; panel kontekstu czyta swoje listy jednym lub dwoma zapytaniami zamiast 13; stan "Zapisano" wychodzi zaraz po zatwierdzeniu zapisu, przed indeksem, kanałem zmian, kolejką analizy i panelem kontekstu. Chromium wstrzymuje zwykłe zadanie do narysowania klatki po zdarzeniu wejścia (ok. 13 ms), więc odpowiedź serwera nie może trafić do klatki samego kliknięcia; właściciel nie idzie drogą Worker/SAB i nie dodaje lokalnego kesza | N3 | Wynik akcji serwerowej w klatce po kliknięciu: `open_from_list`, `switch_tab` i `fts_search` p95 ≤ 20 ms, `save_note` bez debounce p95 ≤ 16 ms; `local_ui` nie dodaje klatki względem bazowej bez akcji; headless Chromium na maszynie referencyjnej | zrobione 2026-12-11: p95 (dwa przebiegi, release-fast) `open_from_list` 19,5/19,4 ms, `switch_tab` 19,8/19,7 ms, `fts_search` 10,8/11,9 ms, `save_roundtrip` 11,3/12,3 ms (40 próbek), `local_ui` 56 ms = bazowa; zapas otwarcia i przełączenia tylko 0,2-0,6 ms; szczegóły `docs/robocze/notatki-n3/wyniki-e2e.md` |
| N4 | Warunki wstępne w synchronizacji (5.2); crate konwertera; edytor `RichEditor` na ProseMirror + Yjs, pasek narzędzi, tabele, obrazy i załączniki, dyktowanie; reguła obrazów zewnętrznych i `img-src`; magazyn dokumentów, pokój i materializator w Core (4.8), tabela lokalna `note_view`, migracja `007` z deterministyczną pierwszą porcją, zasilanie pokoju porcjami z rejestru | N2, N3 | Markdown w obie strony bez strat na korpusie; wynik konwertera otwarty w edytorze nie traci węzłów; dwie osoby piszą w jednej notatce na żywo; migracja na dwóch węzłach nie dubluje treści; dyktowanie nie koliduje z pisaniem | Edytor, konwerter i współedycja przeszły próby w przeglądarkach. [Pomiary i przekroczenia budżetów](robocze/addon-client-server/W10-WYNIK.md) obejmują dokumenty do 200 KiB. |
| N4b | Współedycja na żywo między węzłami: nowy rodzaj kanału mesh z własnym odbiorcą, ogłaszanie pokojów, uzgadnianie stanów pokój-pokój, obecność; bez podbijania `SCHEMA_VERSION` | N4 | Dwie osoby na dwóch węzłach widzą swoje kursory i zmiany na żywo; zerwanie łącza między węzłami nie gubi zmian; węzeł bez aktualizacji dalej dostaje zmiany rejestrem | Wdrożono [współedycję między węzłami](robocze/notatki-n4/N4b.md) na replikach i zdalną sesję na węźle nadrzędnym. Sprawdzono ponowne połączenie, zapis podczas restartu i cofnięcie dostępu przy otwartym dokumencie. |
| N5 | Wiedza: `AddonSource`, magazyn osobisty i wspólny, uzgadnianie, wspólny wykonawca ingestu, bramka z priorytetami, tryb markdown bloku `chunk`, kesz embeddingów, `DocumentFilter`, klasy ACL, `update_fields`, `KnowledgeGrants` i indeks złożony dla dwóch magazynów notatek, widoki z Core; migracja `008`, usunięcie `analysis.rs`, `search.rs`, narzędzia `analyze_pending`, aliasów `notes-llm` / `notes-embeddings` (także wierszy `model_aliases`) i przestrzeni `notes` / `entities` (także plików i wpisów rejestru) | N3 | Pomiar ścieżki zapisu i odczytu na organizacji syntetycznej (200 x 1 000) **przed zamrożeniem projektu**; [test różnicowy ACL i pomiary addonu](robocze/notatki-n4/n5-acl.md); trafność filtra wektorowego względem pełnego przeglądu; wyszukiwanie słów w krótkich notatkach | Wdrożono [źródła i indeksy wiedzy](robocze/notatki-n5/plan-pomiaru.md#stan-integracji). Na 200 000 dokumentów sprawdzono widoczność dla 200 czytelników. [Pomiar wektorów](robocze/notatki-n5/wektory.md) obejmuje cztery zakresy dostępu. |
| N6 | Graf: silnik WebGL2, worker układu, pobieranie buforów po uchwycie, graf lokalny; usunięcie `ui_graph.rs` | N2, N5 | Budżety grafu | Wdrożono i [zmierzono graf w Chromium](robocze/notatki-n6/wyniki-grafu.md). Trzy przebiegi aż do 50 000 węzłów i 250 000 krawędzi osiągnęły 60 kl./s. |
| N7 | `ShareDialog`, udostępnianie folderów, podpięcie do projektu, projekty w indeksie złożonym, "Notatki" w `core.knowledge_list` | N5 | Zapytanie łączące notatkę i plik projektu zwraca oba z poprawnymi przypisami; osoba spoza projektu nie widzi żadnego jego śladu | Wdrożono udostępnianie, kartę Notatki w Projektach i [ochronę wyników oraz historii](robocze/notatki-n4/n7-prywatnosc.md). Sprawdzono odebranie praw przy otwartym widoku i odpowiedź z przypisami do notatki oraz pliku projektu. |
| N8 | Historia wersji w UI, import i eksport, szablony, telefon | N4, N7 | Import sejfu testowego bez utraty linków | [Sprawdzono](robocze/notatki-n4/n8.md) import, eksport, szablony, wersje i układ na wąskim ekranie. Klawiatura ekranowa wymaga próby na urządzeniu. |

Numery migracji w pierwotnym planie oznaczają etapy projektowe. Baza addonu przechodzi
kolejno przez [migracje SQLite](../tentaflow-core/addons/notes/migrations/). Migracja `007`
wprowadza dokumenty współedycji, a `021` rozdziela zmiany położenia folderów od zmian ich liczników.
Migracja `022` zapisuje lokalnie, którym czytelnikom wolno pokazać powiązanie notatki z projektem.
Po odebraniu członkostwa czytelnik z niezależnym prawem do notatki nadal widzi jej treść.
Z wiersza znika identyfikator projektu, a z paska bocznego jego nazwa.
Migracja `023` wiąże widok z liczbą zapisanych zmian dokumentu. Eksport i kopiowanie
szablonu czekają na aktualną treść także po synchronizacji zmian ze starszą datą.
Migracja `024` rozdziela kolejkę analizy Markdown od powiadomień o innych zmianach
notatki. Opis próby na 200 tys. dokumentów zawiera [raport N5](robocze/notatki-n4/n5-acl.md).

Po otwarciu widoku pełne drzewo tworzy się raz. Kolejne zmiany docierają jako operacje
`merge_map` i `delete` z kluczem folderu. Osobny kursor pozwala uzupełnić brakujące wiersze
w palecie i oknie przenoszenia. Zasady dostępu i wybór zmienionych danych należą do addonu
WASM. Wspólny komponent `Tree` zachowuje wiersze, ikony i fokus w przeglądarce.

Przy przełączaniu notatek klient sprawdza aktualną kartę i stan uprawnień przed wyświetleniem
metadanych. [SlotFragment w SDK](robocze/addon-client-server/SPEC.md#31-atrybuty-i-makra)
pozwala przekazać gotowy fragment z modułu serwera do renderera przeglądarki. W tym samym
panelu edytora zmieniają się tylko te elementy paska, które różnią się między notatkami.


---

## 12. Testy

- **SDK**: test własności kolejności (losowe opóźnienia akcji, ticków i strumieni - ekran zawsze równy
  ostatniej intencji, także gdy ostatnią była akcja lokalna); modal zamknięty lokalnie nie wraca; dwie
  karty i dwa urządzenia; luka w kolejce i przepełnienie; zerwanie połączenia w trakcie akcji; zapis do
  `__ui` przez addon odrzucony na czterech drogach; fokus i kursor przy uzgadnianiu; budżety w Playwright.
- **Notatki**: zbieżność dokumentu przy losowej kolejności i powtórzeniach porcji, także na dwóch węzłach;
  konwerter w obie strony na korpusie oraz otwarcie jego wyniku w prawdziwym edytorze bez utraty węzłów;
  migracja `007` wykonana niezależnie na dwóch węzłach daje jedną porcję początkową i niezdublowaną treść;
  materializacja po dostarczeniu porcji wyłącznie rejestrem (bez pokoju) i po zamknięciu karty tuż po
  pisaniu; przywrócenie wersji.
- **Notatki N3** (wykonane): migracja `006` na prawdziwych migracjach SQLite (`src/testdb.rs`) i jej
  determinizm - dwie repliki z tymi samymi notatkami zapisanymi w odwrotnej kolejności dają identyczne
  bajty `notes`, `note_tags`, `note_fts`, zegara i znaczników; triggery na ścieżkach `exec_for_addon`,
  `transaction_for_addon`, `apply_replicated_write` i `accept_remote`; tabele lokalne nie pojawiają się w
  przechwyceniach (`every_write_statement_respects_the_local_table_split`); LWW pól i kosza w obu
  kolejnościach dostarczenia; zmiana udziału kontra cofnięcie i kontra usunięcie trwałe; parser `#tag` i
  `[[...]]` z testami patologicznymi; FTS5 i składanie polskich liter (sondy `tests/fts_probe.rs`);
  ciągłość kolekcji dwóch nadawców (Core, spec, C#, przeglądarka); E2E `notes-workspace`,
  `notes-folders-trash`, `notes-wikilinks-fts`, `addon-action-budget` (budżety A.11 na 2 000 i 10 000
  notatek). Dodatkowo sprawdzono aktualizację starszej instalacji z danymi testowymi.
  Przed wydaniem pozostaje próba migracji `006` na kopii rzeczywistej bazy użytkownika.
- **Współedycja**: dwie i pięć osób piszących w jednym akapicie; czytelnik nie może pisać; dołączenie w
  trakcie; zerwanie i powrót połączenia z niewysłanymi zmianami; dwie osoby na dwóch węzłach, w tym przy
  zerwanym łączu między węzłami; obecność nie trafia do bazy; porcja uszkodzona odrzucona, duża dzielona na
  ramki; zgubiona ramka naprawiana uzgodnieniem stanów; porcja spod cudzego identyfikatora klienta
  odrzucona; cofnięcie dostępu przy otwartym pokoju zamyka uchwyt; awaria węzła źródłowego w oknie paczki
  nie gubi tekstu; paczka synchronizacji większa niż limit komunikatu nie blokuje kolejki.
- **Edytor**: korpus markdownu w obie strony bez różnic; wklejanie HTML z typowych źródeł; białe listy;
  obraz zewnętrzny nie generuje żądania sieciowego w żadnej powierzchni.
- **Wiedza**: test różnicowy - dla każdej pary użytkowników żaden fragment, fakt ani encja spoza
  widocznych dokumentów nie pojawia się w wynikach, w wejściu filtra faktów ani w widoku grafu; izolacja
  pokrycia (cudza nieprzetworzona notatka nie wyłącza grafu); cofnięcie udostępnienia na dwóch węzłach;
  awaria między zmianą klasy w bazie a zmianą pól wektorów; usunięcie; przeniesienie między magazynami bez
  wywołań modeli; niezgodny model embeddingów pomija źródło z powodem; limit wektorów zakresu; złoty test
  schematu `project.db` (nowy).
- **Graf**: generator syntetyczny 5 000 / 20 000 / 50 000 węzłów; klatki i czas pierwszego obrazu; utrata
  kontekstu GL; poprawność trafiania kursorem.
- **Bezpieczeństwo**: scenariusz "udostępnij i wstrzyknij" (cudza notatka w kontekście nie wywoła
  narzędzia bez potwierdzenia; brak żądań do obcych hostów z żadnej powierzchni; zakres "Moje" wyklucza
  cudze fragmenty); addon bez
  `knowledge.federate` nie dostaje treści projektu; czytelnik bez podpisu jest pomijany.
- **E2E** (Playwright): napisz, sformatuj, wstaw tabelę i obraz, podyktuj, połącz, udostępnij, pisz razem na
  żywo, znajdź, zobacz w grafie - jako dwóch użytkowników.

---

## 13. Decyzje właściciela i ryzyka

Decyzje podjęte 2026-12-02. "Rekomendacja" to wariant, który proponował plan; trzy decyzje (D3, D4, D6)
i D7 poszły inaczej i plan został do nich dostosowany.

| # | Sprawa | Decyzja | Rekomendacja planu |
|---|---|---|---|
| D1 | Addon WASM czy aplikacja natywna | **Addon + przebudowa SDK** | ta sama |
| D2 | Silnik edytora | **ProseMirror osadzony w `vendor/`** | ta sama |
| D3 | Treść notatek w przeglądarce | **Tylko pamięć karty, nic na dysku** | trwały dziennik za zgodą administratora |
| D4 | Jednoczesna edycja | **Na żywo (CRDT) od pierwszego wydania** | wersje + scalanie, CRDT później |
| D5 | Ekstrakcja encji z notatek | **Domyślnie włączona z limitem dziennym** | ta sama |
| D6 | Przyjmowanie udostępnień | **Bez przyjmowania** | wymagane przyjęcie |
| D7 | Układ grafu | **JavaScript w workerze** | Rust do WASM |
| D8 | Audyt SQL addonu | **Trwała skrzynka nadawcza poza ścieżką żądania** | ta sama |
| D9 | Tekst notatek w zapisie wywołań modeli | **Według polityki organizacji, z informacją dla użytkownika** | ta sama |
| D10 | Nagłówek `img-src` | **Dla całego dashboardu, po przeglądzie użyć** | ta sama |
| D11 | Silnik współedycji | **Yjs w przeglądarce + yrs w Rust** | ta sama |
| D12 | Współedycja między węzłami mesh | **Od razu, z kursorami** | najpierw jeden węzeł |

Skutki decyzji odmiennych od rekomendacji:
- **D3**: niewysłane zmiany giną przy zamknięciu karty albo awarii przeglądarki (jest ostrzeżenie); start
  zawsze pobiera dane z serwera.
- **D4 + D12**: największy nowy zakres planu - magazyn dokumentów, pokój i materializator w Core, kanał
  przez mesh, dwie osadzone biblioteki w przeglądarce, `yrs` w Core, crate konwertera, tabele lokalne węzła
  i trzy poprawki w silniku synchronizacji jako warunek wstępny (5.2). Pierwsze wydanie edytora zależy od
  tego w całości (etapy N4, N4b). Wbrew wcześniejszemu założeniu **nie trzeba podbijać `SCHEMA_VERSION`**
  ani aktualizować wszystkich węzłów naraz (4.8).
- **D6**: cudza treść trafia do kontekstu modelu odbiorcy bez jego zgody; zostają zabezpieczenia z
  sekcji 10 i ryzyko resztkowe tam opisane.

Ryzyka:
- **Współedycja opiera się na bibliotekach, których nie ma jeszcze w repo** (`yrs`, Yjs, powiązanie z
  ProseMirror). Weryfikacja 3 sprawdziła projekt względem naszego kodu, ale zachowanie tych bibliotek
  (kodowanie dokumentu, usuwanie węzłów niezgodnych ze schematem, kontrola identyfikatorów klienta w
  porcji) jest przyjęte z dokumentacji i wymaga próby technicznej na początku N4.
- **Tabele lokalne węzła** to nowy mechanizm w warstwie replikacji addonów; błąd w nim oznacza rozjazd
  tytułów i treści między węzłami albo wyciek materializacji do rejestru.
- **Wzrost dziennika porcji**: bez kompaktowania (5.2) długo edytowana notatka zbiera tysiące wierszy;
  czas otwarcia chroni lokalny stan scalony, a rozmiar bazy i rejestru - warunki wstępne z 5.2. Do pomiaru.
- **Magazyn wspólny przy masowym udostępnianiu** (cała organizacja udostępnia wszystko) wraca do skali
  jednego magazynu: bramka zapisu i macierz synonimów. Rozstrzyga pomiar w N5; wyjście awaryjne to
  wyszukiwanie synonimów przez indeks wektorowy zamiast macierzy w pamięci.
- **Trafność filtrowanego wyszukiwania wektorowego**, gdy użytkownik widzi mały ułamek magazynu wspólnego
  (kod sam odnotowuje zaniżanie, `services/vector/doc_vectors.rs:257-260`) - kryterium w N5.
- **Rejestr synchronizacji przechowuje treść operacji** bez usuwania - trwałe usunięcie notatki wymaga
  kompaktowania; do uzgodnienia z właścicielem rejestru. Przy współedycji rejestr niesie każdą porcję
  zmian, więc rośnie szybciej.
- **Wiele organizacji**: rejestr migracji addonów nie ma organizacji w kluczu (2.1).
- **Zgodność markdownu w obie strony** - schemat edytora musi być dokładnie tym, co umie serializator.
- **Zakres SDK** - 4.1-4.8 zmieniają wspólny kod wszystkich addonów; kontrakt `update` rendererów wchodzi
  etapami.
- **TentaEngine** - edytor i graf wymagają później natywnych odpowiedników.
- **Limit 1 000 000 wektorów na zakres** (`services/vector/namespace.rs:101-105`) - magazyn wspólny może go
  potrzebować więcej; do sprawdzenia w N5.
- **Pierwsze ułożenie dużego grafu** w JavaScripcie trwa kilkanaście sekund przy 20 000 węzłów (D7).

---

## 14. Mapowanie na mockupy (`mockups/notatki-20261202/`)

| Ekran | Plik | Sekcje planu |
|---|---|---|
| N01 Obszar roboczy (referencyjny) | `n01-obszar-roboczy.html` | 9.1, 9.2, 7.4 |
| N02 Edytor: formatowanie, tabela, obraz, menu `/`, wiki-link | `n02-edytor.html` | 7.3-7.5 |
| N03 Dyktowanie | `n03-dyktowanie.html` | 7.6 |
| N04 Graf (działający WebGL, tysiące węzłów, wyszukiwanie) | `n04-graf.html` | 8, 6.9 |
| N05 Paleta i wyszukiwanie z odpowiedzią | `n05-szukaj.html` | 9.2, 9.3 |
| N06 Udostępnianie | `n06-udostepnianie.html` | 9.4, 5.3, 6.5 |
| N07 Projekt: podpięcie i mosty grafu | `n07-projekt.html` | 6.7, 6.8 |
| N08 Historia wersji i wspólna edycja na żywo | `n08-historia.html` | 5.2, 4.8 |
| N09 Stany: pusty start, import, offline, indeksowanie, kosz | `n09-stany.html` | 9.5 |
| N10 Telefon | `n10-telefon.html` | 9.5 |

---

## 15. Weryfikacja planu

Plan przeszedł dwie niezależne weryfikacje względem kodu (odczyt źródeł na HEAD `ff6c9ba93`, bez
uruchamiania). Obie potwierdziły ustalenia sekcji 2 i obie wymusiły zmiany projektu.

### 15.1 Weryfikacja 1: wiedza, dane, etapy

| Zastrzeżenie | Zmiana w planie |
|---|---|
| Pokrycie grafu liczone po całym magazynie: jedna cudza notatka wyłącza graf wszystkim i zdradza swoje istnienie | Pokrycie po widocznych dokumentach, stan `NotApplicable` (6.3) |
| Jeden magazyn na organizację nie skaluje zapisu (bramka, macierz synonimów, rozmiar pliku) | Magazyn osobisty per właściciel + magazyn wspólny (6.1); pomiar przed zamrożeniem projektu (N5) |
| Replikowana kolejka zmian psuje się na innych węzłach; cofnięcie dostępu nie dociera do magazynu pochodnego | Uzgadnianie przez pobieranie, stan w `knowledge.db`, flaga po odtworzeniu, uzgodnienie ACL przed odczytem (6.4) |
| Warunkowy `UPDATE` blokady optymistycznej jest ponawiany bez końca przy replikacji | Zapis wyłącznie przez wstawianie; po decyzji D4 jest to dokument współedycji zapisywany porcjami (5.2) |
| Migracja usuwała tabele używane przez kod kasowany dwa etapy później | Podział na `006` addytywną (N3) i `008` w etapie usuwania kodu (N5); uzupełnienie danych w addonie (5.4) |
| Brak aktualizacji pól wektora; usunięcie nie jest jedną transakcją | `update_fields`, klasa w bazie rozstrzygająca, kolejność operacji (6.5, 6.10) |
| "Przyrostowy `store`" niezgodny z `ref_id` i BM25 | Kesz embeddingów, zapis całościowy (6.10) |
| `outline::split` nie dzieli markdownu po sekcjach | Tryb markdown bloku `chunk` (6.10) |
| Kolejka i priorytet ingestu nie istnieją w założonej postaci | Wspólny wykonawca, bramka z priorytetami, `kn_queue` (6.10) |
| Kesz indeksu per zbiór klas niedookreślony; wariant z przestrzenią faktów niespójny z oceną | `change_seq` klasy, cztery filtrowane zapytania, macierz widocznych faktów (6.5) |
| Federacja nie przejdzie przez dzisiejsze bloki jednego zakresu | Lista zmienianych bloków i narzędzi, ponowne użycie `interleave_hits` (6.7) |
| Principal projektu bez zdefiniowanego zbioru członków | `p:<id>` = przechodzi `require_member`, wariant zbiorczy, projekty zarchiwizowane (6.5, 6.8) |
| Tożsamość, cykl życia i obejścia magazynu źródła addonu | 6.2 (ścieżki, pula, zamrożenie, zakres wektorów, klucze procesowe) |
| Brak obowiązków sprzątania | N0 i N5 (11) |

### 15.2 Weryfikacja 2: SDK, współbieżność, bezpieczeństwo

| Zastrzeżenie | Zmiana w planie |
|---|---|
| Stempel akcji nie zamykał cofania: ticki i tło bez reguły, akcje lokalne poza zegarem, tylko część rodzajów komunikatów, nakładki per slot, wyparte wywołanie dalej pisze stan | Stempel podstawy na każdym wywołaniu, akcje lokalne zużywają numer, reguła dla wszystkich rodzajów i per ścieżka, odrzucanie wypartego wywołania po stronie hosta, potwierdzenie w tej samej kolejce (4.1) |
| Tor per połączenie nie chroni wspólnego stanu dwóch kart; routing gubił uzasadnione przypadki | Tor na (addon, użytkownik, panel), epoka unikalna, widok do połączenia, dane do wszystkich uprawnionych (4.1) |
| Domyślny tor szeregowy zamroziłby panel na czas strumienia i mógł zatkać gniazdo | Kolejka poza pulą połączenia, limit 2 s, tor `stream` z Core, przepięcie wyszukiwania w N1 (4.1, 11) |
| Udostępniona notatka jako droga wstrzyknięcia i wycieku przez obrazy | Obrazy zewnętrzne, `img-src`, narzędzia, zakres "Moje" (5.3, 7.3, 9.3, 10); proponowane przyjmowanie udostępnień właściciel odrzucił (D6) |
| Addon mógłby czytać wiedzę projektów i ją wynosić; czytelnicy i krawędzie brane na słowo | Zakres `knowledge.read`, widoki z Core, podpis Core (6.5, 6.6) |
| Audyt przez kolejkę nie zachowuje kolejności globalnej i nie jest trwały | Trwała skrzynka nadawcza, uczciwie opisana kolejność (4.5, D8) |
| Lista miejsc z treścią notatek niepełna | 4.5 i 10 (pierścień zdarzeń, `ui_panels`, dziennik Zdarzeń, tabele zgodności) |
| `$ui` kolidowało ze specyfikacją i było kasowane przez migawkę | Korzeń `__ui`, osobna partycja, odrzucanie zapisów addonu (4.2) |
| Akcje lokalne bez bramki zdolności i z drugim mechanizmem optymizmu | Bramka z [B] §10.3.1, budowa na istniejącym mechanizmie (4.2) |
| Kolekcje bez nazwanych typów; magazyn stanu kopiuje wszystko | Lista nowych typów, dziennik zmian (4.3) |
| Resynchronizacja bez źródła danych; brak ponownego połączenia | Ponowne wywołanie addonu, ciągła kolejka, etap N1 (4.1) |
| Dyktowanie i załączniki bez autoryzacji; wzorzec załączników nie ma tokenu serwera | Wymienione kontrole, uprawnienie wybijane przez Core (4.7) |
| Dane grafu nie mieściły się w limitach; zbyt wiele kontekstów GL; fałszywe "bez kopii" | Pobieranie z Core po uchwycie, jeden kontekst, jedna kopia na takt (6.9, 8.1) |
| Renderery nie mają ścieżki aktualizacji | Kontrakt `update` etapami (4.4) |
| Usuwanie i dziennik w przeglądarce | 6.10, 7.7 |
| Pełny ekran, paleta, skróty, głębokie linki, drobne nieścisłości cytowań | 4.6, 4.7, 9.2, 2.2 |

### 15.3 Weryfikacja 3: współedycja na żywo (po decyzjach właściciela)

Projekt z wydania 3 (CRDT w addonie, materializacja pisana przez klienta) nie przeszedł weryfikacji
względem kodu i został przebudowany.

| Zastrzeżenie | Zmiana w planie |
|---|---|
| Etap N3 nie mógł działać bez edytora i schematu z N4 | Dokument współedycji wchodzi razem z edytorem w N4; N3 zostaje przy markdownie (5.4, 11) |
| Pierwsza porcja budowana na każdym węźle osobno dublowałaby treść | Deterministyczna pierwsza porcja i `INSERT OR IGNORE` (5.2) |
| Pokój nie dowiadywał się o porcjach z rejestru, z bloków flow i z importu | Każdy zapis porcji przez Core, zaczep po zapisie lokalnym i replikowanym, uzgadnianie stanów (4.8) |
| Materializacja pisana przez klienta: nieaktualna po zamknięciu karty, niezbieżna między węzłami, rosnąca bez końca w rejestrze | Materializator w Core, tabele lokalne węzła, bez replikacji materializacji (5.1, 5.2) |
| Kompaktowanie predykatem kasowałoby cudze porcje na innych węzłach | Poza pierwszym wydaniem; reguły na przyszłość zapisane (5.2) |
| `yrs` i konwerter w addonie: limity paliwa, interpreter na telefonach, druga kopia biblioteki | Scalanie i konwersja tylko w Core; addon przechowuje bajty (4.8) |
| Braki autoryzacji: cofnięcie dostępu, identyfikator klienta, połączenie | `collab_revoke`, przypisany identyfikator klienta, uchwyt związany z połączeniem, opisane ryzyko resztkowe (4.8, 10) |
| Podbicie `SCHEMA_VERSION` niepotrzebne i kosztowne; przekaźnik na wspólnej pętli zdarzeń | Nowy rodzaj kanału bez podbicia, własny odbiorca (4.8) |
| Sprzeczne limity i budżety ("zapisano" przed utrwaleniem, porcja 256 KiB przy dokumencie 2 MiB) | "Zapisano" znaczy utrwalone, ramki zamiast limitu porcji, limit materializacji 1 MiB (3, 4.8, 5.2) |
| Trzy konwertery do utrzymania w zgodzie | Jeden crate dla Core i przeglądarki; test z prawdziwym edytorem; wersja schematu (7.2) |
| Historia jako pełne stany bez odbiorcy; brak wyzwalacza wersji dziennej | Migawki Yrs po zakończeniu edycji i odtwarzanie przez Core z kontrolą bieżącej wersji (5.2) |
| Ponowne połączenie przy treści tylko w pamięci | Dokument poza drzewem komponentów, nowy uchwyt po połączeniu (7.7) |
| Rejestr synchronizacji: brak retencji przechwyceń, paczki bez limitu bajtów | Warunki wstępne przed N4 (5.2) |

