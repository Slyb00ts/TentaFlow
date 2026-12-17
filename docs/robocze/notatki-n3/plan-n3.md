# N3 - rozpoznanie kodu i podział na pakiety (2026-12-09)

Dokument roboczy etapu N3 planu `docs/NOTATKI_PLAN.md` (wiersz N3 w §11: migracja, nowy obszar roboczy na
kolekcjach, foldery, tagi, kosz, wiki-linki, FTS; treść nadal markdown w dzisiejszym polu tekstowym; stary
graf i stare wyszukiwanie jako tryby; kryterium: budżety przełączania i zapisu). Pakiety czytają go jako
wspólny kontrakt. Decyzje właściciela w sekcji D. Ścieżki względem korzenia repo; numery linii orientacyjne -
szukaj po nazwach. "Do potwierdzenia" = ustalone z odczytu kodu, wymaga testu w P0.

## A.0 Rozjazdy plan / kod i proponowane poprawki planu

| # | Plan zakłada | Kod | Proponowana zmiana |
|---|---|---|---|
| H1 | Migracja N3 to `005` (§5.4, §11) | `addons/notes/migrations/005_analysis_backoff_link_versions.sql` już istnieje (poprawki N1: backoff analizy, `note_link_versions`). `addon_migrations_applied` odrzuca migrację o zmienionej treści (hash, `src/addon/migrations.rs` `apply_single_migration`) | N3 = `006_workspace.sql`; N4 = `007`, N5 = `008`; poprawić §5.4, §11, §12 |
| H2 | Kosz przez `trashed_at` | `notes.deleted_at` już jest miękkim usunięciem: ponad 30 zapytań filtruje `deleted_at IS NULL` (`db.rs`, `analysis.rs`), analiza robi sprzątanie wektorów po `deleted_at` (`analysis.rs` ok. 729-743). Wiersze notatek nigdy nie są usuwane twardo | `deleted_at` znaczy "w koszu od"; bez zmiany nazwy (rename łamie instrukcje replikowane z węzłów sprzed migracji); przywrócenie ponownie kolejkuje analizę |
| H3 | `005` tworzy `folder_shares`, `attachments`, przebudowę `note_shares` (`project`, `grant`), kolumny `project_id`, `icon`, `origin='imported'` | Używane dopiero w N4 (załączniki), N5 (`grant` - podpis Core), N7 (udostępnianie folderów, projekty), N8 (import). `origin` ma CHECK (`001_init.sql`) - nowa wartość wymaga przebudowy tabeli `notes` | Decyzja D2 (zasada "tylko używane" vs tekst planu) |
| H4 | `note_tags` lokalna, wyliczana z `#tag` w treści i z właściwości | `note_tags` replikowana, wyłącznie jawne tagi z `TagInput` (`db.rs` `set_tags`); brak `props_json` | Jawne tagi do `notes.props_json.tags`; `note_tags` = indeks sumy tagów jawnych i z treści, przeliczany przy zapisie i przez indeksowanie w ticku |
| H5 | `note_links` lokalna z `dst_title`, `anchor` | `note_links` replikowana, `kind` CHECK (`similar`, `entity`, `manual`), PK (src, dst, kind); ręczne linki `db::manual_link` i picker `ui.rs` `manual_link_picker` | Wiki-linki w osobnej tabeli `note_wikilinks` (cel po tytule, rozwiązywany per czytelnik); `note_links` zostaje dla analizy do N5; los ręcznych linków - D10 |
| H6 | FTS5 jest w buildzie (rusqlite `bundled`) | Nikt w repo nie używa FTS5; `libsqlite3-sys` 0.37 (`Cargo.lock`). Składanie spec mapuje `ł`->`l` (`tentaflow-sdk-spec/src/fold.rs:147`); `unicode61 remove_diacritics 2` składa tylko znaki z rozkładem kanonicznym - `ł` prawdopodobnie nie (do potwierdzenia) | P0: test FTS5 na wszystkich platformach budowanych z Notatkami i test `ł`; wariant zastępczy w A.9 |
| H7 | Kolekcje: zmiany danych do wszystkich połączeń z prawem odczytu (§4.1) | Core wymaga `base_seq == cursor` per połączenie i nie przenumerowuje (`src/addon/ui_session.rs` `CollectionTrack::apply`); showcase ma jeden zbiór wspólny dla wszystkich (`addons/sdk-showcase/src/n2.rs`) | Notatki mają widok per czytelnik i kilku nadawców (akcja, tick, replikacja). Bez zmiany każda zmiana niewidoczna dla odbiorcy albo wyścig nadawców kończy się resetem panelu. Decyzja D1 |
| H8 | "Istniejąca paleta już wiąże Ctrl/Cmd+K globalnie" (§4.7, §9.2) | `tf-command-palette` nie jest osadzona w dashboardzie (tylko `www/component-demo.html`); nie ma dostawców; filtruje `toLowerCase().includes` bez składania znaków; `Mod+K` jest w `RESERVED_CHORDS` paneli (`www/js/modules/addon-app.js`) | Paleta platformy budowana w N3 (D16), dostawcy addonu deklarowani w `PanelShell` (dawne G17) |
| H9 | `Ctrl/Cmd+\` i `Ctrl/Cmd+Shift+\` (§9.2, mockup `data-kbd="Mod+\"`) | Gramatyka akordów nie zna `Backslash` (`tentaflow-sdk-spec/src/protocol/ui/shortcut.rs` `NAMED_KEYS`, `addon-app.js` `CHORD_NAMED_KEYS`) | Dopisać klawisz w spec i przeglądarce, test w Chrome, Safari, Firefox |
| H10 | Liczniki widoków, folderów i tagów (mockup n01: "Wszystkie 2 431", "Kosz 3") | `CollectionQuery` ma filtr, sort i tekst, nie ma agregacji ani listy wartości pola (`tentaflow-sdk-spec/src/protocol/ui/inline.rs`) | S2, S3 (sekcja B) |
| H11 | Sortowanie wybierane w menu listy ("Przypięte na górze") | `QuerySortKey` statyczny | S4 |
| H12 | Aktywny wiersz, klawiatura ↑ ↓ Enter na liście (mockup, lista skrótów) | `List` bez ścieżki zaznaczenia (`data/tables.rs` `List`) | S5 |
| H13 | Karty notatek, link otwiera cel w nowej karcie (§9.1, §9.2) | `LocalAction` bez operacji na liście (`handler.rs:147`); brak odczytu pola elementu kolekcji po id (tytuł karty) | S6, S7; D15 |
| H14 | Przeciąganie notatki na folder lub tag | `drag_start`/`drop` mapowane na zdarzenia DOM (`component-renderer.js:1007-1009`), bez ładunku i strefy upuszczenia | D14 |
| H15 | - | Stan widoku w blobie KV `sess:<user>:<epoch>` (`ui.rs` `Session`, 30 pól: mode, scope, search, active, `g_*`, `s_*`, `d_*`) | Pola widokowe do `__ui`; w KV zostają dyktowanie (do N4) i stan strumienia wyszukiwania |
| H16 | "Zapisano" p95 < 600 ms od ostatniego znaku | Zapis po utracie fokusu (`tf-textarea` change); `addon-action-budget.spec.js` mierzy `save_title` od kliknięcia, nie od ostatniego znaku | `Debounce` na `Input` + zapis przy blur; nowy pomiar (A.11) |
| H17 | Zapisy replikują się bezpiecznie | UPDATE trafiający w 0 wierszy na replice to luka kolejności ponawiana bez końca (`src/addon/storage_sql_exec.rs:668-680`); źródło przechwytuje także instrukcje z 0 wierszy (`build_capture`, `sync/runtime.rs` `record_sql_capture` - do potwierdzenia). Każdy zapis Notatek ma ACL w WHERE (`db.rs` `update_note_field`, `delete_note`) | N3 dodaje pierwsze twarde usuwanie i częsty autozapis, więc ryzyko staje się realne. Zasady zapisu R1-R5 (sekcja F), D6 |
| H18 | - | Skrzynka stosuje operacje w HLC w obrębie partycji (`sync/runtime.rs` `inbox_apply_order`); partycją UPDATE jest skrót zapytania i parametrów, więc dwa zapisy jednej notatki nie mają gwarantowanej kolejności na replice | Autozapis mnoży zapisy: LWW w wyrażeniu SET (R3) |
| H19 | - | Brak bramki wersji schematu addonu przy odtwarzaniu SQL (grep `bundle_hash`/`migration_hash` w `src/sync/` nie trafia w ścieżkę SQL addonów - do potwierdzenia) | Instrukcja z kolumną z `006` na węźle bez `006` kończy się błędem. D13 |
| H20 | - | Poprawki N1 w toku: `links.rs` `notified_stmt` (`UPDATE note_link_versions SET notified = ? WHERE ... AND notified < ?`) jest replikowany; na replice, gdzie własny tick już przesunął `notified`, trafia 0 wierszy (H17). `notified` ma sens tylko lokalnie | Zgłosić agentowi N1 przed scaleniem; w N3 tabela lokalna (D3) albo licznik w KV instancji |
| H21 | - | E2E Notatek zależą od identyfikatorów starego UI (`nc-<n>-title`, `note-title`, `split-grow`): `addon-action-budget.spec.js:141-154`, `addon-ordering.spec.js`, `addon-workspace.spec.js` | Przeniesienie w P8 |
| H22 | i18n w pięciu językach dla addonów wbudowanych (N2 D4) | Teksty i komunikaty błędów po polsku w Rust (`ui*.rs`, `feedback_err`); brak `addons/notes/i18n/`; kontrola przy budowaniu: `tentaflow-core/build.rs` (`i18n_tables::check_bundled_tables`) | Cały addon na `BindRef::I18n` w N3 (bez tego build odrzuci tabelę niekompletną) |
| H23 | Organizacja syntetyczna 200 x 1 000 (§11 N5) | `COLLECTION_MAX_ITEMS` = 10 000 (`collection.rs`) | Użytkownik z udostępnieniem całej organizacji może widzieć więcej - D18 |

## A.1 Poprawki N1 w toku (agent równoległy)

- Drugi klucz sortowania listy: `db.rs` `list_notes` ma już `ORDER BY n.updated_at DESC, n.id`. Po N3 sortuje klient
  (`QuerySortKey` + niejawny klucz `id`), a zapytanie SQL listy znika razem z `send_list`.
- Backoff analizy: kolumny `failures`, `next_attempt_at` w `005`; zostaje do N5.
- Odświeżanie panelu powiązań: `links.rs` + `note_link_versions` + ścieżki `links.stale.<id>.v<n>`. W N3 panel powiązań
  przechodzi do sekcji "Powiązania" panelu kontekstu; mechanizm wersji zostaje dla linków z analizy do N5, ale z poprawką H20.
- Zależność: P5 startuje po scaleniu `005` (treść zamrożona przez hash). `readers_of` i wysyłka porcjami
  `ui::render_to` (`RENDER_AUDIENCE_MAX` = 256) z `links.rs` są wzorem rozsyłania w A.4.

## A.2 Model danych Notatek dziś

| Tabela | Migracja | Rola | Co z nią w N3 |
|---|---|---|---|
| `notes` | 001 | treść, tytuł, właściciel, `origin` CHECK (`typed`, `dictated`), `deleted_at` | nowe kolumny (A.3), `deleted_at` = kosz |
| `note_shares` | 001, 003 | ACL (user, group, org; org tylko read) | bez zmian (D2) |
| `note_tags` | 001 | jawne tagi | indeks sumy tagów (H4) |
| `entities`, `note_entities`, `merge_suggestions`, `note_chunks`, `analysis_queue`, `vector_outbox`, `entity_merge_log` | 001, 002, 004, 005 | stary auto-graf i wyszukiwanie | bez zmian do N5 (stary graf i wyszukiwanie zostają jako tryby) |
| `note_links` | 001 | linki z analizy i ręczne | bez zmian; ręczne - D10 |
| `note_link_versions` | 005 | wersje panelu powiązań | H20 |

Jedna baza SQLite na organizację (`src/addon/fs_sandbox.rs`), każda instrukcja DML przechwycona i odtwarzana na innych
węzłach (`storage_sql_exec.rs` `exec_for_addon`, `transaction_for_addon`). Migracje biegną przez `execute_batch` na puli
addonu (`migrations.rs:285`), poza przechwytywaniem: każdy węzeł migruje własną kopię, więc migracja musi być
deterministyczna (bez `now()`, bez losowości).

## A.3 Migracja `006_workspace.sql` (dokładnie)

Addytywna, deterministyczna, bez przebudowy istniejących tabel (wariant rekomendowany w D2 i D3; w razie innych
decyzji pakiet P5 dopisuje odpowiednie części).

1. `notes`: `ALTER TABLE ADD COLUMN`
   - `folder_id TEXT` (NULL = korzeń; tylko notatki właściciela);
   - `pinned INTEGER NOT NULL DEFAULT 0`;
   - `props_json TEXT NOT NULL DEFAULT '{}'` (jawne tagi; dalsze właściwości od N8);
   - `title_ms INTEGER NOT NULL DEFAULT 0`, `content_ms INTEGER NOT NULL DEFAULT 0` (znacznik ostatniego zapisu pola dla LWW, R3);
   - `purged_at INTEGER` (nagrobek po trwałym usunięciu, D6);
   - `feed_seq INTEGER NOT NULL DEFAULT 0` (lokalny zegar zmian węzła, pisany WYŁĄCZNIE triggerem).
2. `folders(id TEXT PK, org_id, owner_user_id, parent_id NULL, name, position TEXT, created_at, updated_at, deleted_at NULL)`;
   `position` jako klucz ułamkowy (tekst porównywany leksykograficznie), żeby przesunięcie nie przenumerowywało rodzeństwa.
3. `note_wikilinks(src_note_id, ord, target_norm, target_title, anchor, label, PRIMARY KEY (src_note_id, ord))`,
   indeks `(target_norm)`; `target_norm` = złożony tytuł (spec `fold`, małe litery, zwinięte spacje).
4. `note_title_aliases(note_id, title_norm, created_at, PRIMARY KEY (note_id, title_norm))` - tylko gdy D9 = aliasy.
5. `note_feed_clock(id INTEGER PRIMARY KEY CHECK (id = 1), seq INTEGER NOT NULL)` z jednym wierszem; lokalna dla
   węzła (D3) albo pisana wyłącznie triggerami. Utraty notatek zapisuje `note_feed_removals(seq, note_id,
   subject_type, subject_id, PRIMARY KEY (seq, note_id, subject_type, subject_id))` per podmiot, nie jeden licznik
   węzła.
6. `note_fts`: FTS5 `(note_id UNINDEXED, title, body, tags)`, tokenizer wg A.9; NIE external content po niejawnym
   `rowid` (tabela `notes` ma klucz TEXT, a `VACUUM` może zmienić niejawne `rowid`).
7. Triggery:
   - `notes` AFTER INSERT / UPDATE OF title, content, deleted_at, purged_at: FTS (wstaw, zastąp, wyczyść dla kosza i nagrobka);
   - `notes` AFTER INSERT / UPDATE: podbicie `note_feed_clock.seq` i `feed_seq` wiersza (rekurencja triggerów jest
     domyślnie wyłączona, więc wewnętrzny UPDATE nie odpala triggera ponownie);
   - `note_tags` AFTER INSERT/DELETE: kolumna `tags` w FTS + `feed_seq` notatki;
   - `note_shares` AFTER INSERT: `feed_seq` notatki; cofnięcie/usunięcie udziału: wiersz utraty dla jego podmiotu;
     kosz: wiersze dla wszystkich podmiotów udziałów (właściciel widzi notatkę w koszu); nagrobek: wiersz właściciela;
     zmiana właściciela: wiersz poprzedniego właściciela (catch-up rozwiązuje je per czytelnik, A.4);
   - `folders`: zegar folderów (osobne pole albo ten sam zegar).
   Triggery działają tak samo dla zapisu lokalnego, odtworzenia replikowanego i migracji; ich wewnętrzne zapisy nie są
   przechwytywane (przechwytuje się instrukcję hosta, `storage_sql_exec.rs` `build_capture`).
8. Wypełnienie danych istniejących (deterministycznie, w tej samej transakcji):
   - `props_json` = `json_object('tags', json_group_array(tag ORDER BY tag))` z `note_tags`;
   - `note_fts` z bieżących `title`, `content`, tagów notatek żywych;
   - `title_ms`, `content_ms` = `updated_at * 1000`;
   - `feed_seq` = numer kolejny po `id` (deterministyczny), `note_feed_clock` = maksimum;
   - notatki usunięte przed N3: `deleted_at = MAX(deleted_at, <stała daty wydania wpisana w plik>)` (D5) - ta sama
     wartość na każdym węźle, bez zegara migracji.
9. Indeksy: `notes(owner_user_id, folder_id)`, `notes(feed_seq)`, `notes(deleted_at)` (jest), `folders(owner_user_id, parent_id)`.

Czego nie da się zrobić w SQL (tagi `#` i wiki-linki z treści istniejących notatek): indeksowanie w ticku porcjami,
idempotentnie (`DELETE ... WHERE src_note_id = ?` + `INSERT OR IGNORE`), według `feed_seq > znacznik_indeksu`
(znacznik w KV instancji albo tabeli lokalnej). Ta sama ścieżka obsługuje notatki zmienione przez replikację.

Zachowanie danych: żadna kolumna ani wiersz nie znika; treść, tytuły, udostępnienia, tagi, encje i linki zostają.
Notatki "usunięte" przed N3 pojawiają się w Koszu (dziś "Usuń" działało bez potwierdzenia) i mają 30 dni od daty wydania.

W przód / wstecz: framework nie ma migracji odwrotnych. Starsza binarka na zmigrowanej bazie: nowe kolumny mają
wartości domyślne, triggery odwołują się wyłącznie do kolumn i tabel istniejących, więc zapisy starego kodu działają
dalej. Dlatego triggery NIE mogą wołać funkcji rejestrowanej przez nowy Core (`tf_fold`) - po cofnięciu binarki
każdy zapis do `notes` padłby na "no such function". `007` (N4) i `008` (N5) budują na `006` bez przebudowy.

Testy migracji (P5): na kopii prawdziwej bazy (§12) i na bazie syntetycznej 2 x 2 000 notatek; dwukrotne uruchomienie na
dwóch kopiach daje identyczne bajty tabel `notes`, `note_tags`, `note_fts`; czas migracji 10 000 notatek mierzony
(start węzła).

## A.4 Obszar roboczy na kolekcjach

Układ (§9.1, mockup n01): powłoka `workspace`; górny pasek kart (notatki, Szukaj, Graf); panel boczny (Widoki,
Foldery, Tagi, lista bieżącego zakresu); praca (nagłówek, pasek stanu, `Textarea`); panel kontekstu (Powiązania,
Spis treści - nagłówki z markdownu, Właściwości). Historia, graf lokalny i Projekty nie należą do N3.

Kolekcje i stan:

| Nośnik | Zawartość | Odbiorcy | Wysyłka |
|---|---|---|---|
| Kolekcja `notes` | notatki czytelne dla użytkownika + jego notatki w koszu | czytelnik (per użytkownik) | reset porcjami przy otwarciu bez kursora, delta po kursorze, delty na żywo |
| Stan `folders.tree` | drzewo folderów właściciela z licznikami | właściciel (wszystkie jego karty) | `StatePatch` przez `render_to([owner])` |
| Tagi | wyliczane w przeglądarce z pola `tags` elementów `notes` (S3) | - | - |
| Slot `ctx` | Powiązania wychodzące i przychodzące aktywnej notatki | połączenie akcji | odpowiedź `open_note` |
| Stan `search.fts` | do 50 wyników FTS z fragmentem | połączenie akcji | akcja na torze `latest` |

Element kolekcji `notes` (bez treści, poza krótkim podglądem; treść tylko w pamięci karty, D3):
`id, title, preview (do 120 znaków), created_at, updated_at, owner_id, owner_name, is_owner, can_write, scope
(private | user | group | org), folder_id, pinned, tags[], trashed (bool), trashed_at`. Rozmiar ok. 300-400 B:
2 000 notatek mieści się w jednej porcji (`COLLECTION_CHUNK_TARGET_BYTES` 960 KiB), 10 000 to 4-5 porcji.

Zapytania (klient): widok (`trashed eq false` + `pinned` / `owner_id ne <ja>` / `trashed eq true`), folder
(`folder_id eq __ui.folder`; wartość null wyłącza warunek), tag (`tags contains __ui.tag`), tekst po
`title, tags, owner_name` ze składaniem znaków, sortowanie wg presetu (S4) z niejawnym `id`.

Numer zmian i rozsyłanie (rekomendacja z D1):
- `seq` delty = `note_feed_clock.seq` węzła (trigger, A.3). Zmiana lokalna i replikowana podbija ten sam zegar.
- Akcja: po zapisie wysyła delty własnym połączeniom użytkownika (`render` / `render_to([ja])`), od razu.
- Tick: na początku `on_tick` (przed analizą) czyta `notes WHERE feed_seq > znacznik_rozsyłki` (znacznik węzła w KV
  albo tabeli lokalnej), wylicza czytelników (`links::readers_of`, katalog raz na tick) i wysyła delty porcjami
  po 256 odbiorców. Notatka, która stała się niewidoczna (cofnięte udostępnienie), trafia jako `remove` do jej
  dawnych czytelników tylko wtedy, gdy znamy ich z tej samej rozsyłki; przy następnym otwarciu catch-up dopasowuje
  wiersze `note_feed_removals` do czytelnika (użytkownik, jego grupy, organizacja) i wysyła je jako `remove`.
- Reguła ciągłości (S1): delta dostarczana, gdy `base_seq <= cursor < seq` (okno zmian obejmuje wszystko po kursorze);
  `seq <= cursor` = już posiadana; `base_seq > cursor` = luka i reset. Bezpieczne, bo element niesie pełny stan, a
  `remove` jest idempotentne; dwaj nadawcy (akcja i tick) nie zgubią zmiany, bo spóźniona delta o niższym `seq` nic
  nie nadpisuje.
- Catch-up przy otwarciu: kursor `c` z `PanelOpenContext.collection_cursors`; reset tylko gdy czytelnik stracił
  członkostwo w katalogu (wiersz `*`), wiersze za kursorem zostały przycięte (`removals_floor > c`) albo zmian i
  utrat jest więcej niż `COLLECTION_DELTA_MAX_ITEMS`; inaczej delta `(c, seq]` z widocznych zmienionych notatek i
  `remove` dla dopasowanych utrat, których czytelnik już nie widzi.
- Kilka kart jednego użytkownika i kilka urządzeń: te same delty na wszystkie połączenia użytkownika z otwartym panelem.
  Notatki udostępnione: odbiorcy z `readers_of`. Odbiorcy na innym węźle dostają zmianę z replikacji i rozsyłki ich węzła.

Akcje lokalne i backend:

| Interakcja | Gdzie | Tor |
|---|---|---|
| Zwijanie paneli, szerokości, układ panelu bocznego, rozwinięcie folderu, wybór widoku/folderu/tagu, filtr listy, sortowanie, tryb skupienia, przełączenie karty Szukaj/Graf | lokalnie (`__ui`) | - |
| Lista kart: otwórz w nowej karcie, zamknij, aktywuj (S6) | lokalnie | - |
| Paleta: tytuły, tagi, foldery, komendy | lokalnie (S8) | - |
| Treść notatki przy aktywacji karty | backend `open_note` | `latest` |
| "Nowa notatka" | lokalnie (szkic); pierwszy zapis tworzy wiersz (§5.2) | `serial` |
| Zapis tytułu i treści | `Debounce` 300 ms na `Input` + zapis przy blur, backend `save_note` | `serial` |
| Przypnij, przenieś do folderu, tagi jawne, do kosza, przywróć, folder: nowy / nazwa / przeniesienie | backend | `serial` |
| Usuń trwale jedną notatkę | `Confirm` lokalnie, potem backend | `serial` |
| Opróżnij kosz, usuń folder z zawartością, zmiana nazwy lub scalenie tagu | `Confirm`, potem `job_start` (SDK, wzór `addons/rag/src/ui.rs` `start_job`) z postępem | zadanie |
| FTS | backend `fts_search` | `latest` |
| Stare wyszukiwanie znaczeniowe z odpowiedzią | istniejące `run_search` | `stream` |
| Stary graf | istniejące akcje `graph_*` | jak dziś |

Ścieżki `__ui` (pisze tylko przeglądarka; `persist` = `localStorage`, bez treści notatek - D3):

| Ścieżka | Persist |
|---|---|
| `__ui.side_open`, `__ui.ctx_open`, `__ui.side_width`, `__ui.ctx_width`, `__ui.side_layout` (`stacked` / `beside`), `__ui.tree_expanded`, `__ui.sort` | tak |
| `__ui.tabs` (lista `{id, kind}`, same identyfikatory), `__ui.active_tab` | tak (identyfikatory to nie treść) |
| `__ui.view`, `__ui.folder`, `__ui.tag`, `__ui.filter_text`, `__ui.ctx_section`, `__ui.search_mode` (`fts` / `semantic`), `__ui.list_selected` | nie |
| `__ui.__focus_mode` | nie (G13 N2) |

Skróty (`PanelShell.shortcuts`): `Mod+Backslash` (panel boczny, S9), `Mod+Shift+Backslash` (kontekst), `Mod+S` (D19),
`Escape` (skupienie). Lista ↑ ↓ Enter przez S5. `Mod+K` należy do palety platformy, nie do panelu.

i18n: przestrzenie `notes.workspace.*`, `notes.views.*`, `notes.folders.*`, `notes.tags.*`, `notes.trash.*`,
`notes.links.*`, `notes.search.*`, `notes.palette.*`, `notes.errors.*` oraz przeniesione teksty istniejących modułów
(`graph.*`, `share.*`, `dictation.*`). Pięć plików `addons/notes/i18n/{pl,en,de,es,fr}.json` z identycznymi kluczami;
liczba mnoga przez `{count|...}`; komunikaty błędów jako klucze z argumentami.

Limit 2 s (tory `serial`, `latest`): co może trwać dłużej i gdzie idzie:

| Praca | Miejsce |
|---|---|
| Wypełnienie FTS istniejących notatek | migracja przy starcie (mierzona), nie handler |
| Indeksowanie `#tag` i `[[...]]` notatek z replikacji i sprzed N3 | tick, porcjami |
| Rozsyłka do czytelników udostępnień grupowych i organizacji | tick, porcje po 256 odbiorców |
| Automatyczne opróżnianie kosza po 30 dniach | tick, porcjami |
| Opróżnij kosz, usuń folder z zawartością, zmiana nazwy tagu | `job_start` |
| Analiza (stary graf) | tick (bez zmian) |

## A.5 Foldery

- Drzewo per właściciel, w folderze tylko notatki właściciela (§5.1); notatki innych są w widoku "Udostępnione mi".
- Nowy folder: plus w nagłówku sekcji; nazwa w polu w małym oknie (komponent `Tree` nie ma edycji w miejscu -
  edycja w miejscu odłożona). Menu folderu (`MenuButton`): podfolder, zmiana nazwy, przeniesienie (wybór celu),
  usunięcie.
- Przeniesienie folderu: kontrola cyklu (nowy rodzic nie może być potomkiem) w addonie przed zapisem; jedna instrukcja
  po kluczu `id`.
- Usunięcie folderu: D7. Liczniki w węzłach drzewa liczy addon (`GROUP BY folder_id` po notatkach właściciela) i wysyła
  z drzewem.

## A.6 Tagi

- Źródła: `#tag` w treści (parser w addonie, poza blokami kodu i linkami) + `props_json.tags` (przycisk plus,
  `TagInput`, narzędzie `create_note`). `note_tags` = suma, przeliczana w tej samej transakcji co zapis treści
  (`DELETE ... WHERE note_id = ?` + `INSERT OR IGNORE`, bez ACL w WHERE - R2).
- Normalizacja: małe litery, `#` usunięty, dozwolone litery, cyfry, `-`, `_`, `/` (tagi zagnieżdżone tylko jako tekst).
- Lista tagów i liczniki w przeglądarce (S3); w zakresie folderu lub widoku lista pokazuje tagi tego zakresu.
- Zmiana nazwy i scalenie: przepisanie `#stary` na `#nowy` w treści i w `props_json` notatek z zakresu D8, jako zadanie.
  Usunięcie tagu: z `props_json` i z treści (zamiana `#tag` na `tag`), jako zadanie, z potwierdzeniem.

## A.7 Kosz

- Do kosza: `deleted_at = now`, wyłącznie wg D4; notatka znika z kolekcji pozostałych czytelników (remove w rozsyłce).
- Przywróć: `deleted_at = NULL` + kolejkowanie analizy (sprzątanie wektorów w koszu już się wykonało).
- Retencja 30 dni: tick usuwa porcjami notatki z `deleted_at < now - 30 dni`.
- Trwałe usunięcie (D6, rekomendacja: nagrobek): w jednej transakcji po kluczach - wyczyszczenie `title`, `content`,
  `props_json`, ustawienie `purged_at`; usunięcie wierszy `note_tags`, `note_shares`, `note_wikilinks`,
  `note_title_aliases`, `note_entities`, `note_links`, `analysis_queue`, `note_chunks` notatki; wektory przez
  `vector_outbox`. Wiersz `notes` zostaje, więc późniejszy replikowany UPDATE tej notatki nie zawiśnie (H17).
- Rejestr synchronizacji nadal przechowuje dawne operacje z treścią (§6.11, ryzyko otwarte).
- Pasek kosza: "Kosz czyści się sam po 30 dniach" i "Opróżnij" (mockup n09).

## A.8 Wiki-linki

- Składnia w N3: `[[Tytuł]]`, `[[Tytuł#Nagłówek]]`, `[[Tytuł|etykieta]]`; poza blokami i spanami kodu; `![[...]]`
  (osadzenia) dopiero w N4 z edytorem.
- Parsowanie przy zapisie treści i w indeksowaniu z ticku; zapis do `note_wikilinks` (bez rozwiązania celu).
- Rozwiązanie celu per czytelnik (ACL): notatki czytelne dla użytkownika, nie w koszu, z `fold(title) = target_norm`;
  pierwszeństwo: własne, potem najnowsze; przy kilku trafieniach wybór w małym menu; brak trafienia = "utwórz notatkę"
  (szkic z tym tytułem). Rozwiązanie nigdy nie jest zapisywane globalnie - inaczej link autora mógłby wskazywać
  notatkę, której czytelnik nie widzi.
- Powiązania aktywnej notatki (slot `ctx`, odpowiedź `open_note`): wychodzące (z rozwiązaniem i znacznikiem
  "nie istnieje") i przychodzące (`note_wikilinks.target_norm` = złożony tytuł lub alias notatki, tylko źródła czytelne).
  Stare linki z analizy i ręczne - osobna sekcja do N5.
- Kliknięcie otwiera cel w nowej karcie lub aktywuje istniejącą (§9.2).
- Zmiana tytułu: D9.
- Wiki-linki w treści nie są klikalne w `Textarea` (D11).

## A.9 FTS

- Tabela `note_fts` w bazie addonu, utrzymywana triggerami (A.3), więc spójna także dla zapisów replikowanych;
  zapytania przez `sql_query` (SELECT jest tylko do odczytu, `query_for_addon` to sprawdza).
- Tokenizer (P0 rozstrzyga testem): `unicode61 remove_diacritics 2` daje fragmenty z oryginalną pisownią. Jeśli `ł`
  się nie składa, wariant: kolumna pomocnicza `extra` z transliteracją tylko liter bez rozkładu (`ł`, `ø`, `ß`, ...),
  liczona przez addon przy zapisie. Ta kolumna byłaby pisana instrukcją addonu, a nie triggerem, więc tylko jako
  tabela lokalna (D3). Funkcja SQL w triggerze odpada (A.3, wycofanie binarki).
- Zapytanie: tokeny złożone przez `fold` z SDK, każdy w cudzysłowie z `*` (D17), łączone "i"; ranking
  `bm25(note_fts, 10.0, 1.0, 4.0)` (tytuł, treść, tagi); `JOIN notes` z `acl_read_clause`, `deleted_at IS NULL`; limit 50.
- Fragment: `snippet()` z markerami spoza zakresu znaków drukowalnych; addon zamienia je na wyróżnienie w komponencie
  `Markdown`, z ucieczką całej reszty tekstu (bez obrazów i linków z treści).
- Paleta: najpierw lokalne trafienia z kolekcji (< 30 ms), niżej wyniki FTS przez dostawcę palety (S8).
- Budżet N3: FTS p95 < 200 ms na 10 000 notatek (pomiar w A.11); hybryda z §3 (< 400 ms) należy do N5.

## A.10 Stary graf i stare wyszukiwanie jako tryby

- Karta "Graf" = obecny `ui_graph.rs` (`graph_view_component`, slot szczegółów), bez zmian logiki; "Otwórz notatkę"
  otwiera kartę notatki zamiast przełączać tryb.
- Karta "Szukaj": przełącznik `__ui.search_mode` - "Słowa" (FTS, nowe) i "Znaczenie" (obecny `ui_search.rs` z
  odpowiedzią strumieniową, `run_search` na torze `stream`). Wyjście z karty kończy strumień jak dziś (`leave_view`).
- Usunięte w N3 jako martwy kod: górny pasek z przełącznikiem trybów (`ui.rs` `topbar`, `mode_switch`), lista
  `send_list`/`list_fragment`/`note_card`, sterowanie trybem przez `set_mode` i `push_view_visibility`, ręczny picker
  powiązań (jeśli D10 = tylko odczyt), pola sesji przeniesione do `__ui`.

## A.11 Budżety przełączania i zapisu oraz pomiar

Pomiar rozszerza `tests/e2e/addon-action-budget.spec.js` (sonda Event Timing / MutationObserver, nowe identyfikatory
UI), dane syntetyczne 2 000 notatek wstawione do bazy addonu przed startem panelu (pomocnik testowy) i wariant 10 000.

| Rodzaj | Budżet (§3) | Od - do |
|---|---|---|
| `switch_tab` | p95 < 50 ms (karta już otwarta), < 150 ms na zimno | klik karty -> tytuł i treść w edytorze |
| `open_from_list` | p95 < 150 ms | klik wiersza -> treść |
| `save_content` | p95 < 600 ms | ostatni znak -> "Zapisano" i wiersz w bazie (odczyt testowy) |
| `local_ui` (panel, folder, filtr, sortowanie, karta Szukaj) | < 16 ms ponad bazowe kliknięcie, 0 ramek addonu | Event Timing |
| `quick_filter` | < 30 ms p95 | znak w filtrze -> wynik listy |
| `fts_search` | p95 < 200 ms | Enter -> wyniki |
| `open_app` | < 300 ms ciepło, < 800 ms zimno | nawigacja -> pierwsza interakcja |
| `peer_change` | mierzone, bez budżetu w N3 | zapis w karcie B -> wiersz listy w karcie A innego użytkownika |

## B. Pakiety

Potok schematu jak w N2: spec -> `gen_schema.py` -> `gen_unions.py` -> `scripts/gen-rust.sh` / `gen-csharp.sh`;
zbiory kluczy rendererów (`renderer-field-keys-parity.test.js`) w tym samym pakiecie co nowe pola.

Uzupełnienia SDK (S):

| # | Zakres |
|---|---|
| S1 | Ciągłość kolekcji wg D1 (`ui_session.rs` `CollectionTrack::apply`, [B] §6.9, testy) |
| S2 | `BindRef::CollectionCount { collection_id, conditions }` (liczniki widoków, folderów w liście, kosza) |
| S3 | Kolekcja pochodna: wartości pola tablicowego z licznikami (`CollectionDecl.derive`), renderowana przez `List` |
| S4 | Presety sortowania w `CollectionQuery` wybierane ścieżką `__ui` |
| S5 | `List.selected_path` (`__ui`): podświetlenie aktywnego wiersza, ↑ ↓ Enter, `item_click` |
| S6 | `LocalAction` na liście w `__ui`: dodaj bez duplikatu z limitem, usuń, przesuń (karty) |
| S7 | Odczyt pola elementu kolekcji po id (`BindRef::CollectionField`) - tytuł karty, nagłówek przed odpowiedzią `open_note` |
| S8 | `PanelShell.palette`: źródła z kolekcji (pola tytułu i podtytułu, handler z `__item`), komendy (i18n + `Handler`), sekcja z backendu (akcja `latest`, wynik w stanie) |
| S9 | Klawisz `Backslash` w gramatyce akordów |
| S10 | Ładunek przeciągania i strefa upuszczenia - tylko gdy D14 = tak |

| Pakiet | Agent | Pliki | Treść | Zależy od |
|---|---|---|---|---|
| P0 Sondy | programista-bazy-danych + programista-rust | testy w `addons/notes`, `src/addon/storage_sql_exec.rs` (testy), `src/sync/runtime.rs` (testy) | FTS5 na buildach desktop, iOS, Android, Windows; składanie `ł` w `unicode61`; trigger z kolumną lokalną przy odtwarzaniu replikowanym i `accept_remote`; czy instrukcja z 0 wierszy na źródle trafia do rejestru; zachowanie odtworzenia przy brakującej kolumnie (H19) | - |
| P1 Spec i wire | programista-rust | `tentaflow-sdk-spec/src/protocol/ui/*`, `schema/*`, `scripts/gen_*.py`, `tentaflow-protocol-wasm/src/lib.rs`, `addon-sdk/sdk/src/ui_v1/*`, `docs/ADDON_BINARY_PROTOCOL_v1.md`, `docs/ADDON_UI_COMPONENT_CATALOG_v1.md`, zbiory kluczy rendererów | S1-S9 (S10 wg D14) w spec, walidacji i generatorach | P0 (wynik ciągłości) |
| P2 Core | programista-rust | `src/addon/ui_session.rs`, `src/addon/host_functions/ui.rs`, `src/addon/storage_sql_exec.rs`, `src/addon/lifecycle.rs` (manifest), `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md` | S1 w Core; walidacja S2-S8 w `validate_tree`/`validate_shell`; `[[local_table]]` wg D3 (pominięcie przechwytywania + odrzucenie zapisu replikowanego do tabeli lokalnej); retencja przechwyceń wg D12 | P1 |
| P3a Stan i renderery | programista-frontend | `www/js/sdk-runtime/{collection-store,collection-query,local-actions,bind-resolver,data-list-renderer,data-tree-empty-renderer}.js`, `www/js/components/tf-list.js`, `www/css/controls.css` | S2-S7 i S10 w przeglądarce, `Backslash` w `addon-app.js`; testy jednostkowe | P1 |
| P3c Paleta platformy | programista-frontend | `www/js/components/tf-command-palette.js`, `www/js/app.js`, `www/index.html`, `www/js/modules/addon-app.js`, `www/i18n/*.json` | Osadzenie w powłoce, nawigacja platformy jako dostawca, API dostawców, składanie przez `foldTable()`, sekcja asynchroniczna, dostawca addonu z S8 aktywny przy otwartym panelu | P1 (S8) |
| P4 SDK C# | programista-dotnet | `tentaflow-sdk-dotnet/...` | Nowe pola, złote bajty zgodne z Rust; budują się `translator`, `hello-dotnet` | P1 |
| P5 Dane Notatek | programista-bazy-danych (migracja) + programista-rust (kod) | `addons/notes/migrations/006_workspace.sql`, `src/db.rs`, nowe `src/markup.rs` (parser `#tag`, `[[...]]`, nagłówki - czyste funkcje), `src/folders.rs`, `src/trash.rs`, `src/fts.rs`, `src/feed.rs` (zegar, catch-up, rozsyłka), `src/lib.rs` (tick: rozsyłka przed analizą, indeksowanie, retencja), `manifest.toml` (`[[local_table]]` wg D3) | A.3, A.5-A.9, zasady F; testy na SQLite z prawdziwymi migracjami (wzór `links.rs` `migrated()`) | P0; P2 dla `[[local_table]]`; po scaleniu `005` |
| P6 Obszar roboczy | programista-rust | `addons/notes/src/ui.rs` (przebudowa w miejscu), `ui_graph.rs`, `ui_search.rs`, `ui_share.rs`, `ui_dictate.rs` (i18n, otwieranie kart), nowe `src/ui_workspace.rs`, `src/ui_links.rs`; `addons/notes/i18n/*.json` | A.4, A.10: powłoka, panele, karty, kolekcja `notes`, drzewo folderów, kosz, FTS, paleta, skróty, `Debounce`; usunięcie martwego kodu; cały addon na i18n | P1, P3a (interfejsy), P5 |
| P7 Narzędzia i bloki | programista-rust | `addons/notes/src/blocks.rs`, `blocks.json`, `manifest.toml` (opisy) | `create_note` z tagami w `props_json` i indeksowaniem; `append_note` przez zapis z R3; wyszukiwanie słów w `search_notes` łączone ze starym | P5 |
| P8 E2E | tester-e2e | nowe `tests/e2e/notes-workspace.spec.js`, `notes-folders-trash.spec.js`, `notes-wikilinks-fts.spec.js`; przeniesione `addon-action-budget.spec.js`, `addon-ordering.spec.js`, `addon-workspace.spec.js` | Sekcja C | P6, P7, P3c |
| P9 Przegląd i dokumentacja | code-reviewer, dokumentator | - ; `addons/notes/DESCRIPTION.md`, `docs/NOTATKI_PLAN.md` (§5.4, §11, poprawki A.0), `CLAUDE.md` (Notatki, tabele lokalne, kolekcje) | OWASP (ACL w FTS, catch-up bez wycieku id, parser), jakość, aktualizacja dokumentów | P8 |

Kolejność: P0 -> P1 -> (P2, P3a, P3c, P4 równolegle) -> P6. P5 biegnie od P0 równolegle z P1. P7 po P5. P8 po P6, P7, P3c.

Interfejsy do uzgodnienia przed pracą równoległą: P2 <-> P5 deklaracja `[[local_table]]` i błąd zapisu replikowanego;
P5 <-> P6 `feed::send_own(ctx, note_ids)`, `feed::catch_up(ctx, cursor)`, `fts::search(ctx, q) -> Vec<Hit>`,
`markup::parse(&str) -> Parsed`; P3a <-> P3c rejestr dostawcy palety (`registerPaletteProvider(scope, provider)`).

## C. Kryteria etapu w Playwright

1. **Budżety przełączania i zapisu**: tabela A.11 na 2 000 notatek, po trzy przebiegi; egzekwowane `switch_tab`,
   `open_from_list`, `save_content`, `quick_filter`, `fts_search`; `local_ui` z 0 ramek akcji addonu i 0 żądań HTTP;
   wynik zapisany w `docs/robocze/notatki-n3/` przed i po.
2. **Kolekcje per użytkownik**: dwóch użytkowników, notatka udostępniona B pojawia się na liście B bez przeładowania;
   cofnięcie udostępnienia usuwa ją z listy B; zmiana tytułu przez A widoczna w drugiej karcie A i u B; brak
   `PanelReset` przy 200 zmianach notatek niewidocznych dla B; ponowne otwarcie karty dostaje tylko brakujące
   delty (liczone ramki).
3. **Foldery**: nowy, podfolder, zmiana nazwy, przeniesienie z odmową cyklu, przeniesienie notatki, usunięcie wg D7;
   liczniki zgodne z listą.
4. **Tagi**: `#tag` w treści tworzy tag po zapisie; jawny tag przyciskiem; filtr po tagu lokalnie; zmiana nazwy jako
   zadanie z postępem; tag bez notatek znika.
5. **Kosz**: do kosza (z potwierdzeniem), przywróć, usuń trwale, opróżnij (zadanie); notatka w koszu znika u
   odbiorców; notatka usunięta przed N3 widoczna w koszu po migracji.
6. **Wiki-linki**: `[[X]]` widoczny w Powiązaniach wychodzących, kliknięcie otwiera nową kartę; przychodzące u X;
   link do notatki niewidocznej dla czytelnika wygląda jak nieistniejący; zachowanie po zmianie tytułu wg D9.
7. **FTS**: "lodz" znajduje "Łódź", "umow" znajduje "umowa" i "umowy" (D17); wynik bez notatek bez prawa odczytu
   i z kosza; fragment z wyróżnieniem.
8. **Tryby**: karta Graf rysuje stary graf; Szukaj "Znaczenie" streamuje odpowiedź, wyjście z karty kończy strumień.
9. **Paleta**: `Ctrl/Cmd+K` na dowolnym ekranie dashboardu; w Notatkach trafienia lokalne < 30 ms, potem FTS.
10. **Regresje**: `addon-ordering` 5/5 na nowym UI, `addon-local-ui`, `addon-collections`, `addon-workspace`,
    `addon-hard-limit`, `sidebar-collapse`; zero tekstu notatki w konsoli i logu serwera (jak N0).

## D. Decyzje właściciela

| # | Sprawa | Warianty | Rekomendacja |
|---|---|---|---|
| D1 | Ciągłość kolekcji przy widoku per użytkownik i wielu nadawcach (H7) | a) reguła nakładania: delta przyjęta, gdy `base_seq <= cursor < seq` (zmiana kontraktu N2 w Core i [B] §6.9); b) Core przenumerowuje delty rozsyłki per połączenie (catch-up po przeładowaniu zawsze resetem); c) bez zmian SDK: jedyny nadawca to tick (zmiany innych i własne z opóźnieniem ticku, analiza blokuje tick) | a |
| D2 | Zakres migracji N3 (H3) | a) tylko to, czego N3 używa (A.3), reszta w migracjach etapów, które jej używają; b) jak w §5.4 (puste kolumny i tabele, przebudowa `notes` dla `imported`) | a (zasada "tylko używane", mniej przebudów) |
| D3 | Tabele lokalne węzła (`[[local_table]]`) | a) przenieść z N4 do N3: `note_wikilinks`, `note_tags` (indeks), FTS, zegar rozsyłki, znaczniki indeksowania, `note_link_versions` (H20); b) w N3 wszystko replikowane, lokalne dopiero w N4 | a (N3 wprowadza pierwsze tabele pochodne; unikamy ich późniejszego przenoszenia i H20) |
| D4 | Kto przenosi do kosza | a) tylko właściciel; b) każdy z prawem edycji (dziś `delete_note` używa `acl_write_clause`) | a (odbiorca z prawem edycji nie powinien usuwać cudzej notatki wszystkim) |
| D5 | Notatki "usunięte" przed N3 | a) do kosza z 30 dniami od daty wydania; b) wg pierwotnej daty (starsze niż 30 dni znikają od razu); c) natychmiast trwale | a (dziś "Usuń" działało bez potwierdzenia) |
| D6 | Trwałe usunięcie | a) nagrobek: wiersz bez treści, z `purged_at` (zawieszone replikowane UPDATE niemożliwe); b) twarde `DELETE` wiersza (wymaga zmiany H17 w synchronizacji) | a |
| D7 | Usunięcie folderu z zawartością | a) folder, podfoldery i notatki do kosza razem, z przywróceniem; b) notatki przenoszone do rodzica, folder usuwany | a (jak Obsidian i Finder) |
| D8 | Zakres zmiany nazwy, scalenia i usunięcia tagu | a) tylko notatki użytkownika jako właściciela; b) wszystkie notatki, które może edytować | a |
| D9 | Zmiana tytułu a wiki-linki w innych notatkach | a) stare tytuły jako aliasy (stare linki działają) + opcjonalna komenda "Zaktualizuj linki" w notatkach, które użytkownik może edytować; b) automatyczne przepisanie treści innych notatek; c) nic (linki się rozpadają) | a |
| D10 | Istniejące ręczne powiązania (`note_links.kind = 'manual'`) | a) zostają, widoczne tylko do odczytu w sekcji starych powiązań do N5; nowe powiązania tylko przez `[[...]]`; b) migracja kodem na `[[...]]` dopisane do treści; c) usunięte | a (nie zmieniamy treści użytkowników bez ich wiedzy) |
| D11 | Tryb czytania (podgląd markdownu z klikalnymi wiki-linkami) w N3 | a) nie: linki w panelu Powiązania, czytanie w N4 z edytorem; b) tak: wymaga przeniesienia do N3 reguły "obrazy zewnętrzne nie ładują się" dla renderera `Markdown` (dziś ładuje każdy `http(s)`, `www/js/sdk-runtime/data-markdown-renderer.js:293`) | a |
| D12 | Autozapis a wzrost tabeli przechwyceń i rejestru (§5.2 warunki wstępne są w N4) | a) przenieść retencję przechwyceń do N3; b) w N3 rzadszy zapis (np. przy blur i co 5 s), budżet 600 ms tylko w N4; c) zaakceptować wzrost do N4 | a, z budżetem 600 ms |
| D13 | Węzły mesh z różną wersją Notatek (H19) | a) N3 wymaga aktualizacji wszystkich węzłów razem (jak `SCHEMA_VERSION`, zapis w notach wydania); b) bramka wersji schematu addonu w synchronizacji (osobna praca w Core) | a teraz, b jako zadanie właściciela synchronizacji |
| D14 | Przeciąganie notatki na folder lub tag | a) w N3 tylko menu "Przenieś do..." i paleta; przeciąganie z edytorem w N4; b) w N3 (S10 w SDK) | a |
| D15 | Karty notatek w N3 | a) tak (S6, S7), linki otwierają nowe karty jak w §9.2; b) jedna notatka naraz, karty w N4 | a (wiki-linki z N3 tego potrzebują) |
| D16 | Paleta `Ctrl/Cmd+K` (H8) | a) paleta platformy w całym dashboardzie z nawigacją i dostawcami addonów; b) tylko w panelu Notatek (wymaga zdjęcia `Mod+K` z zastrzeżonych) | a (§9.2) |
| D17 | Dopasowanie słów w FTS | a) po początku słowa (`unicode61`, prefiks: "umow" -> "umowa", "umowy"); b) dowolny fragment (`trigram`, ok. 3 razy większy indeks, minimum 3 znaki) | a |
| D18 | Więcej niż 10 000 widocznych notatek (H23) | a) kolekcja niesie 10 000 najnowszych, reszta przez FTS, paletę i "pokaż starsze" z backendu; b) podnieść limit kolekcji (pamięć, porcje, start); c) zostawić jako znane ograniczenie | a, z pomiarem na 10 000 |
| D19 | `Mod+S` | a) natychmiastowy zapis oczekującej zmiany (bez przycisku, zgodnie z §7.7) i zablokowanie okna zapisu strony przeglądarki; b) skrót wolny | a |

Przyjęte domyślnie (rekomendacja rozpoznania, bez osobnego pytania): `deleted_at` jako znacznik kosza bez zmiany nazwy
(H2); tagi jawne w `props_json` (H4); wiki-linki w osobnej tabeli z rozwiązaniem per czytelnik (A.8); rozsyłka do
innych użytkowników w ticku przed analizą, własne połączenia od razu w akcji; folder tylko z notatkami właściciela;
Spis treści z nagłówków markdownu; nowa notatka jako szkic do pierwszego zapisu.

**Decyzje właściciela (2026-12-09)**: przyjęte rekomendacje wszystkich pozycji D1-D19 (D1 a - reguła nakładania okien;
D3 a - tabele lokalne węzła w N3; D12 a - retencja przechwyceń w N3, zapis 600 ms; D13 a - wspólna aktualizacja węzłów,
bramka wersji schematu addonu jako osobne zadanie właściciela synchronizacji; pozostałe zgodnie z kolumną "Rekomendacja").
Poprawki N1 (H20, backoff) zamknięte przed N3: `notified` usunięte, zapisy po kluczu głównym, `005` sfinalizowana.

## E. Ryzyka

- **Replikacja (H17-H19)**: UPDATE z ACL w WHERE może na replice trafić w 0 wierszy i wisieć w skrzynce na zawsze;
  zapisy jednej notatki mogą zostać zastosowane w innej kolejności; brak bramki wersji. Zasady F zmniejszają, nie
  usuwają ryzyka; potrzebny właściciel synchronizacji (P0 i D13).
- **Zmiana kontraktu kolekcji (D1)** dotyka mechanizmu bez cofnięć z N1 i N2: `addon-ordering`, `addon-collections` pięć razy.
- **Triggery na tabeli replikowanej**: błąd w triggerze blokuje każdy zapis notatek, także odtworzenie replikowane;
  testy P0 na ścieżkach `exec_for_addon`, `transaction_for_addon`, `apply_replicated_write` (również `accept_remote`).
- **FTS5 na platformach mobilnych i Windows** niesprawdzone (H6); brak FTS5 oznacza błąd migracji i zatrzymanie addonu.
- **Rozmiar kolekcji**: 10 000 elementów to 4-5 porcji przy starcie na zimno (budżet 800 ms); podgląd 120 znaków to
  największy składnik elementu.
- **Udostępnienie całej organizacji**: rozsyłka do setek odbiorców na każdą zmianę; porcje po 256, czas ticku mierzony.
- **Tick blokowany przez analizę**: zmiany innych osób z opóźnieniem ticku i analizy; rozsyłka przed analizą, czas ticku mierzony.
- **Przebudowa `ui.rs` (ponad 3 000 linii)** razem z i18n całego addonu: duży pakiet P6; teksty istniejących modułów
  przechodzą na klucze w tym samym etapie (inaczej build odrzuci niekompletne tabele).
- **i18n w `bundle_hash`** wymusza ponowne zatwierdzenie addonu po aktualizacji (jak N2).
- **Poprawki N1 w toku**: H20 do naprawy przed scaleniem `005`; P5 czeka na zamrożoną `005`.
- **Wycofanie binarki**: migracja addytywna, triggery bez funkcji z Core; nowa wersja addonu po wycofaniu Core nie działa.
- **Testy E2E** zależą od identyfikatorów starego UI (H21); przeniesienie przed scaleniem P6, inaczej regresje N1 i N2 znikną z CI.

## F. Zasady zapisu Notatek od N3 (dla P5, P6, P7)

- **R1** Każda instrukcja zapisu wskazuje wiersz kluczem głównym; zbiorowe UPDATE po predykacie (folder, tag) idą
  jako seria instrukcji po kluczach w zadaniu, nie jedną instrukcją.
- **R2** Tabele indeksowe (`note_tags`, `note_wikilinks`) zapisywane przez `DELETE` po kluczu notatki + `INSERT OR IGNORE`;
  bez UPDATE i bez ACL w WHERE (ACL sprawdza instrukcja zapisu notatki w tej samej transakcji).
- **R3** Tytuł i treść: LWW w wyrażeniu SET, nie w WHERE: `SET content = CASE WHEN content_ms < ?t THEN ?v ELSE
  content END, content_ms = MAX(content_ms, ?t)`; wiersz zawsze dopasowany, starszy zapis nie nadpisze nowszego na
  żadnym węźle. Kontrola zmiany przez inną osobę od otwarcia notatki: odczyt `content_ms` przed zapisem, przy różnicy
  komunikat z wyborem (nadpisz, wczytaj, skopiuj moją wersję) - konflikty zapisu znikają dopiero z CRDT w N4.
- **R4** Kolumny pisane triggerem (`feed_seq`) nigdy nie pojawiają się w instrukcjach addonu.
- **R5** Migracje i wypełnienia deterministyczne: stałe w pliku, kolejność po `id`, bez czasu i losowości.

## P1 - wynik

Spec, wire i walidacja S1-S9 w `tentaflow-sdk-spec` (S10 poza zakresem, D14). Klucze tylko dopisane; bajty
wszystkich wiadomości bez nowych pól są identyczne jak w N2 (puste listy i `None` nie trafiają na wire).
Dokumentacja: `docs/ADDON_BINARY_PROTOCOL_v1.md` §6.2, §6.9, §10.3, §10.6-§10.10 (nowa §10.10 Palette),
`docs/ADDON_UI_COMPONENT_CATALOG_v1.md` §1.4 i `List`.

**Wire (klucze i tagi)**

| Element | Klucz / kind | Kształt |
|---------|--------------|---------|
| `CollectionDecl.derive` | 2 | `CollectionDerive { 0 source, 1 field, 2 conditions (pomijane gdy puste) }` |
| `CollectionQuery.sort_presets` / `sort_preset_path` | 4 / 5 | `QuerySortPreset { 0 id, 1 sort }`, ≤ 8, ścieżka `__ui` |
| `List.selected_path` (0x0212) | 10 | `StatePath` `__ui` |
| `PanelShell.palette` | 12 | `PaletteDecl { 0 sources, 1 commands, 2 backend? }` |
| `PaletteSource` | 0-6 | id, label (BindRef), collection_id, title_field, subtitle_field?, conditions, handler |
| `PaletteCommand` | 0-2 | id, label, handler |
| `PaletteBackend` | 0-4 | label, action_id, results_path, min_query_chars (≤ 32), handler |
| `BindRef` | `collection_count` | klucze `kind, conditions?, collection_id` |
| `BindRef` | `collection_field` | klucze `kind, field, id_path, collection_id` |
| `LocalAction` | `list_add` | `kind, path, value (BindRef), max_len (1..=256), select_path?` |
| `LocalAction` | `list_remove` | `kind, path, value, select_path?` |
| `LocalAction` | `list_move` | `kind, path, delta (i64), value` |
| Akord | `Backslash` | w `NAMED_KEYS` (spec) i `CHORD_NAMED_KEYS` + `'\\'` w `PUNCTUATION_KEYS` (`addon-app.js`) |

Golden hex w testach spec: `bind.rs` (collection_count/collection_field), `handler.rs` (list_add/list_move),
`collection.rs` (CollectionDecl z derive i bez), `inline.rs` (CollectionQuery 0xa4 bez presetów / 0xa6 z presetami).
Wyniki palety backendu: `results_path` = `{"query", "items": [{"id", "title", "subtitle"?}]}`, ≤ 50
(`PALETTE_MAX_RESULTS`), parametr akcji `"query"` (`PALETTE_QUERY_PARAM`).

**Funkcje do wywołania**

- **P2 (Core)**:
  - `CollectionTrack::apply` (`addon/ui_session.rs`): zastąpić ręczne porównanie
    `match delta.continuity(cursor) { Apply => ..., AlreadyHeld => CollectionStep::AlreadyHeld, Gap => Err(Gap) }`;
    `cursor == None` (pierwsza delta po otwarciu) nadal przechodzi. Reset obsługuje sama funkcja (`Apply`).
  - Odrzucać `CollectionDelta` dla kolekcji, której `CollectionDecl::is_derived()` (nie zakładać toru albo zwracać
    odmowę); `max_items` kolekcji pochodnej dotyczy tylko klienta.
  - `shell_actions` (`host_functions/ui.rs`): zastąpić ręczne przejście jednym `walk_shell(shell, &mut actions)`;
    `ActionCollector` już obsługuje `declared_action`, którym przychodzi akcja palety (tor `Latest`).
    Dzisiejsze ręczne przejście pomija paletę, więc akcja sekcji backendu nie byłaby dopuszczona.
  - `permissions.rs`: `LocalActionKind::{ListAdd, ListRemove, ListMove}` już dodane (`list_add`/`list_remove`/
    `list_move`, bez zgody administratora); manifest z `[local_capabilities]` musi je wymienić, jeśli ich używa.
  - `validate_shell` waliduje paletę, derive, odwołania i operacje listy bez zmian w Core (`TreeError` bez nowych
    wariantów; błędny `BindRef` kolekcji = `TreeError::Walk(Shape { field: "BindRef" })`).
- **P3a (przeglądarka)**: reguła ciągłości 1:1 z `CollectionDelta::continuity` (skip przy `seq <= cursor`,
  luka przy `base_seq > cursor`); kolekcja pochodna liczona z elementów źródła (`{id, count}`, tekst lub elementy
  tablicy, ≤ 128 B, filtr `conditions`, przy nadmiarze największe `count`, remis po `id`, ładowana razem ze
  źródłem); `collection_count` (null w trakcie ładowania) i `collection_field` w `bind-resolver.js`; presety
  sortowania w `collection-query.js`; `List.selected_path` (podświetlenie, ArrowUp/ArrowDown, Enter = `item_click`,
  klik zapisuje ścieżkę przed `item_click`); `list_add`/`list_remove`/`list_move` w wykonawcy akcji lokalnych
  (semantyka §10.3, równość głęboka, null = nic). Projekcja protocol-wasm: `BindRef` kolekcji typowane
  (`collection_id`, `conditions: [{field, op, value}]`, `id_path`, `field`), akcje listy snake_case
  (`path`, `value`, `max_len`, `select_path`, `delta`), `collections[].derive` (`{source, field, conditions}` albo
  null). Klucz 10 `List` jest już w `LIST_FIELD_KEYS` (parity), renderer go jeszcze nie używa.
- **P3c (paleta dashboardu)**: projekcja `panelShell.palette` (null albo `{sources:[{id, label, collectionId,
  titleField, subtitleField, conditions, handler}], commands:[{id, label, handler}], backend:{label, actionId,
  resultsPath, minQueryChars, handler} | null}`); handler źródła i backendu uruchamiać z `__item` = wybrany element;
  akcję backendu wysyłać na torze `latest` z `params {"query": tekst}`, wyniki pokazywać tylko, gdy
  `results.query` równa się bieżącemu tekstowi. Paleta jest ogólna (dowolny panel), `Mod+K` zostaje akordem dashboardu.
- **P6 (Notatki)**: SDK `ui_v1` reeksportuje nowe typy i stałe (`CollectionDerive`, `DeltaContinuity`,
  `QuerySortPreset`, `PaletteDecl`/`PaletteSource`/`PaletteCommand`/`PaletteBackend`, `LIST_MAX_LEN`, `PALETTE_*`,
  `DERIVED_COUNT_FIELD`, `walk_shell`) oraz helpery `collection_count(id, conditions)` i
  `collection_field(id, "__ui.active_tab", "title")`. Karty jako lista id w `__ui.tabs` (`list_add` z `select_path`,
  `list_remove` z `select_path`, `list_move`), licznik kosza `collection_count`, tagi jako kolekcja pochodna
  z `List.selected_path`, paleta: źródło `notes` + komendy + sekcja backendu FTS. Akcje backendu palety
  i pozostałe nowe warianty działają dopiero po P2/P3a/P3c.

**Generatory i SDK**: `gen_schema.py` czyta pola z `#[cbor(skip_if)]` (wire `Option<...>`), `gen_unions.py` zna
`BindRef.conditions`; schemat: 141 komponentów, 63 struktury inline, 30 unii / 164 warianty. Naprawiony błąd:
nawias `{` w komentarzu dokumentacyjnym ucinał ciało struktury dla parsera (`QuerySortPreset` miał zero pól);
pilnuje tego test `every_inline_struct_has_fields`. Wygenerowane `components_g.rs` i `Components.g.cs`
(C# testy 76/76).

**Testy**: `tentaflow-sdk-spec` 784 + 2 (dotnet golden), `tentaflow-sdk-gen` 56, `tentaflow-addon-sdk` 9 + 12
(nowy `n3_shell_features_validate_and_round_trip`), `tentaflow-protocol-wasm` 6, addony contacts/tentavision/rag/
sdk-showcase/notes (lib) zielone, `renderer-field-keys-parity.test.js` 3/3. Rozmiar WASM (`check-wasm-size.sh`):
1299 KB / 355 KB gzip (przed: 1265 / 348; budżet 1536 / 420).

## P0 - wynik

Sondy pozostawione jako testy: `tentaflow-core/addons/notes/tests/fts_probe.rs` (SQLite i FTS5 na prawdziwych
migracjach Notatek; pomiar czasu `#[ignore]`, uruchamiać `--release --ignored`), w
`tentaflow-core/src/addon/storage_sql_exec.rs` testy `n3_*` (prawdziwa ścieżka przechowywania addonu) oraz w
`tentaflow-core/src/sync/runtime.rs` testy `n3_*` (skrzynka odbiorcza i rejestr). Uruchomione na macOS arm64.
W trakcie P0 `tentaflow-sdk-spec` w drzewie roboczym nie kompilował się (prace P1 w toku), więc testy uruchomiono na
kopii `HEAD` w osobnym worktree z dodanymi wyłącznie plikami sond, `005` i `fold.rs`.

**1. FTS5 jest w buildzie.** `rusqlite` 0.39 / `libsqlite3-sys` 0.37 z cechą `bundled`, SQLite 3.51.3,
`sqlite_compileoption_used('ENABLE_FTS5') = 1` (zmierzone). Tabela FTS5 utworzona jak migracja (wsad na połączeniu z
puli addonu), zapis przez `exec_for_addon`/`transaction_for_addon`, zapytanie `MATCH` z `bm25()` i `snippet()`
przez `query_for_addon` (kontrola tylko-do-odczytu przechodzi). Pozostałe platformy z konfiguracji: `rusqlite`
z `bundled` jest w zwykłych `[dependencies]` `tentaflow-core` bez bramki celu, a `tentaflow` (desktop, Windows) i
`tentaflow-mobile/core` (iOS, Android) biorą `tentaflow-core`; w grafie jest jeden `libsqlite3-sys`
(`cargo tree -i`). Jego `build.rs` (`build_bundled`) dodaje `-DSQLITE_ENABLE_FTS5` bezwarunkowo; dla Androida
dochodzi tylko `SQLITE_TEMP_STORE=3`. FTS5 mogłyby wyłączyć wyłącznie zmienne `LIBSQLITE3_SYS_USE_PKG_CONFIG`
(biblioteka systemowa) lub `LIBSQLITE3_FLAGS` (`-U...`) - nie występują w skryptach ani workflow repo. Addon WASM nie
linkuje SQLite (funkcje hosta). Buildów iOS/Android/Windows nie uruchamiano; konfiguracja dowodzi tego samego źródła i flag.
Pułapka migracji: ponowienie "already exists" w `migrations.rs` przepisuje tylko `CREATE TABLE`/`CREATE INDEX`, więc
`006` pisze jawnie `CREATE VIRTUAL TABLE IF NOT EXISTS` i `CREATE TRIGGER IF NOT EXISTS`.

**2. Tokenizer i polskie litery.** `unicode61 remove_diacritics 2` składa `ą ę ś ć ż ź ó ń` (obie wielkości), NIE
składa `ł`/`Ł` (ani `ø`, `ß`): "lodz" nie znajduje "Łódź", "zolw" nie znajduje "Żółw", "zrodlo" nie znajduje "źródło";
"łodz" i "zołw" znajdują. Prefiks działa: `"umow"*` -> "umowa", "umowy", "umowie", nie "umiar"; cudzysłów w tekście
użytkownika nie wychodzi z tokenu (zapytanie D17 z `fold` SDK). `snippet()` zachowuje oryginalną pisownię
(`\u{2}budżetu\u{3}`). **Błąd w A.9:** wagi `bm25` są pozycyjne po WSZYSTKICH kolumnach, także `note_id UNINDEXED`;
`bm25(note_fts, 10.0, 1.0, 4.0)` daje tytułowi 1, treści 4 i trafienie w treści wygrywa z tytułem (zmierzone).
Poprawnie: `bm25(note_fts, 0.0, 10.0, 1.0, 4.0)`. Wariant zastępczy bez funkcji Core i bez zapisu addonu: kolumna
`extra` wypełniana TRIGGEREM wbudowanym `replace()` (łańcuch dla `ł Ł ø Ø ß ẞ đ Đ æ Æ œ Œ`), tylko gdy notatka zawiera
taką literę, inaczej `''`. Działa ("lodz", "łódź", "zolw" trafiają), więc `extra` NIE wymaga tabeli lokalnej ani
zapisu addonu (A.9 do poprawy). Konsekwencja: trafienie tylko w `extra` nie ma wyróżnienia w `snippet(body)` -
wyróżnienie dla takich trafień po stronie addonu (porównanie po `fold`). Koszt na 10 000 x 2 KB (`--release`, korpus
syntetyczny z 50 słów, każda notatka ma `ł`): indeks `note_fts_data` 4,7 -> 8,5 MB, całe FTS 45,9 -> 50,0 MB, wypełnienie
0,44 -> 0,88 s, zapytanie z `JOIN notes`, `bm25`, `snippet`, limit 50: p95 37 -> 41 ms (pesymistycznie: przy 50 słowach
każde zapytanie trafia w większość notatek). `note_fts_content` przechowuje własną kopię tekstu (41 MB, tyle co
`notes`) - koszt rezygnacji z external content (A.3 pkt 6).

**3. Triggery przy replikacji.** Trigger na `notes` piszący `feed_seq` tego samego wiersza, lokalny zegar
`note_feed_clock` i FTS działa na każdej ścieżce: `exec_for_addon`, `transaction_for_addon`,
`apply_replicated_write` (INSERT i UPDATE) i `accept_remote` (`resolve_sync_conflict`). Przechwycone są wyłącznie
instrukcje hosta (4 z 4 na `notes`, żadna z `feed_seq`); odtworzenie i `accept_remote` nie tworzą przechwyceń.
`accept_remote` dla INSERT najpierw usuwa wiersz po kluczu (`delete_existing_primary_key`, wartość klucza = PIERWSZY
parametr instrukcji), więc odpala trigger AFTER DELETE, potem INSERT (zegar +2); bez triggera DELETE w FTS zostałby
stary wiersz. Pułapki dla P5: (a) `recursive_triggers` wyłączone blokuje tylko ponowne odpalenie TEGO SAMEGO triggera -
zwykły `AFTER UPDATE ON notes` odpala się z UPDATE `feed_seq` wewnątrz triggera INSERT (zegar +2 na wstawienie);
wymagane `AFTER UPDATE OF <kolumny treści>` bez `feed_seq`; (b) UPDATE bez zmiany wartości (także starszy zapis LWW
z R3) też odpala trigger - dodać `WHEN old.x IS NOT new.x ...`; (c) INSERT do `notes` zawsze z `id` jako pierwszym parametrem.

**4. Instrukcje z 0 wierszy.** Źródło: `build_capture` nie patrzy na liczbę wierszy - UPDATE nieistniejącego id,
UPDATE z ACL w WHERE, który nie pasuje, DELETE nieistniejącego wiersza i INSERT OR IGNORE, który nic nie wstawił, są
przechwycone (`rows_affected = 0`) i trafiają do rejestru. Replika: UPDATE z 0 wierszy (brak wiersza ALBO wiersz
odfiltrowany przez WHERE) = `OrderingGap`, nieoznaczony jako zastosowany. Nie jest ponawiany bez końca (H17 do
poprawy): `MAX_INBOX_DEFER_ATTEMPTS` = 64 opróżnienia, potem `ordering_exhausted`, ponowne otwarcie po każdym udanym
zastosowaniu innej operacji najwyżej `MAX_ORDERING_REOPEN_CYCLES` = 3 razy, potem trwały konflikt w
`__tentaflow_sync_conflicts` (istniejące testy `genuinely_orphaned_update_*`, `orphaned_update_ends_as_one_final_*`).
Zapis odrzucony przez ACL na źródle kończy się więc konfliktem na KAŻDEJ replice. INSERT OR IGNORE bez wstawienia i
DELETE bez wiersza: `Ok(0)`, zastosowane. LWW w SET (R3): starszy zapis dopasowuje wiersz (1), wartość bez zmian, bez luki.
**Znalezisko:** `capture_id` = skrót (tabela, `resource_id`, `created_at_ms`, `rows_affected`), a `resource_id` UPDATE/DELETE
= skrót zapytania i parametrów. Dwie identyczne instrukcje w tej samej milisekundzie (jedna transakcja albo dwa
wywołania) dają ten sam `capture_id`, INSERT przechwycenia łamie klucz główny i CAŁE wywołanie kończy się
`SqlConstraint` (19 i 20 na 20 prób w dwóch przebiegach). Dla INSERT `resource_id` = lokalny `last_insert_rowid` (dla INSERT OR IGNORE bez
wstawienia - rowid poprzedniego przechwycenia), więc partycja nie wskazuje wiersza.

**5. Brakująca kolumna lub tabela na replice (H19).** "no such column/table" -> `SqlSyntax`, nie `OrderingGap`:
przy pierwszym opróżnieniu trwały konflikt (bez budżetu odroczeń, `deferred_count` 0, nie `ordering_exhausted`),
wpis w `__tentaflow_sync_conflicts` (`error_kind` `internal`, "sql syntax error"). Po migracji repliki operacja NIE
jest ponawiana (ponowne otwarcie dotyczy tylko luk kolejności); stosuje ją dopiero ręczne `accept_remote`. Bramki
wersji schematu addonu w `src/sync/` nie ma (`bundle_hash`/`migration_hash` nie występują; `bus_schema_versions` to
TentaBus). Ten sam los ma operacja, która dotrze przed instalacją addonu: `apply_replicated_write` otwiera pustą bazę.
D13 a (aktualizacja wszystkich węzłów razem) nie wystarcza: w oknie aktualizacji zapisy z nowych węzłów giną na
starych jako konflikty, a dane się rozjeżdżają.

**6. Koszt zapisu (D12).** Autozapis notatki 5 041 B instrukcją R3: wiersz `__tentaflow_sync_captures` ok. 5 529 B
(dbstat, 100 zapisów), operacja w rejestrze 6 595 B (CBOR; SQL + `params_json` z pełną treścią), wpis outbox 183 B na
cel; replika: wpis inbox 6 769 B + ta sama operacja w `operations`. Razem ok. 12,3 KB na źródle i 13,4 KB na każdej
replice na jeden zapis, zawsze pełna treść. Retencji dziś nie ma: wiersze przechwyceń `ledgered` nigdy nie są
usuwane (nikt ich nie czyta po zaksięgowaniu); `__tentaflow_sync_applied` rośnie o wiersz na operację;
`__tentaflow_sync_conflicts` bez czyszczenia; Fjall (`operations`, `node_log`, `partition_index`, inbox, outbox) bez
kompaktowania - `sync/compaction.rs` `CompactionManager` nie ma wywołania produkcyjnego (tylko testy) i wymaga pakietu
snapshotu partycji. Dla SQL addonu partycja = `addon/<addon>/<tabela>/<resource_id>`, a `resource_id` UPDATE to skrót
parametrów, więc każdy autozapis jest własną partycją: kompaktowanie po partycji nic nie da.
`list_operation_summaries` przegląda wszystkie operacje.

**7. Czas migracji.** Wypełnienie FTS dla 10 000 notatek ok. 2 KB jedną instrukcją `INSERT ... SELECT` w jednej
transakcji (plik WAL, `--release`): 0,44 s bez `extra`, 0,88 s z `extra`. W buildzie debug SQLite jest kompilowany bez
optymalizacji, czasy wyższe.

**Konsekwencje dla pakietów.**
- **P1**: bez zmian z P0 (sondy nie dotyczą spec).
- **P2** (do decyzji właściciela synchronizacji, w P0 nic nie zmieniono w kodzie produkcyjnym):
  `capture_id` z unikalnym składnikiem (licznik lub losowość), bo identyczne instrukcje w jednej milisekundzie wywracają
  zapis; replikowane "no such column/table" jako odroczenie z ponowieniem po migracji addonu (albo bramka poziomu migracji
  addonu, D13 b), inaczej okno aktualizacji gubi zapisy; retencja D12: usuwanie wierszy przechwyceń `ledgered`, przycinanie
  `__tentaflow_sync_applied` (bezpieczne tylko póki wpis inbox z `applied` chroni przed ponownym zastosowaniem), czyszczenie
  rozwiązanych konfliktów, kompaktowanie operacji SQL addonu po wieku i potwierdzeniu wszystkich celów, a nie po partycji;
  `[[local_table]]` (D3) musi pomijać przechwytywanie także dla wpisów robionych przez addon wprost.
- **P5**: `bm25(note_fts, 0.0, 10.0, 1.0, 4.0)`; kolumna `extra` liczona triggerem z `replace()` (bez tabeli lokalnej);
  triggery `AFTER UPDATE OF` bez `feed_seq` i z warunkiem `WHEN` zmiany; trigger AFTER DELETE czyszczący FTS;
  `IF NOT EXISTS` przy `VIRTUAL TABLE`/`TRIGGER`; INSERT do `notes` z `id` jako pierwszym parametrem; nie wysyłać dwóch
  identycznych instrukcji w jednej transakcji; zapisy z ACL w WHERE (dziś `update_note_field`, `delete_note`) zastąpić
  sprawdzeniem ACL odczytem przed zapisem i instrukcją po kluczu (R1), bo każda odmowa staje się konfliktem na replikach.
- **P6**: wyróżnienie fragmentu dla trafień tylko w `extra` po stronie addonu; autozapis 600 ms = ok. 13 KB na replikę na
  zapis notatki 5 KB, więc bez retencji z P2 budżet zapisu D12 a jest ryzykiem.

## P5 - wynik

Zakres: tylko `tentaflow-core/addons/notes/`. Weryfikacja na macOS arm64: `cargo test -p tentaflow-addon-notes`
(167 testów lib + 6 sond `tests/fts_probe.rs`, wszystkie zielone), `cargo clippy --tests` i clippy dla
`wasm32-wasip1` bez ostrzeżeń w nowym kodzie, `cargo build -p tentaflow-addon-notes --target wasm32-wasip1
--profile release-wasm` przechodzi. Testy SQL działają na prawdziwych migracjach (`src/testdb.rs`) w SQLite natywnie;
ścieżki funkcji hosta (render, katalog, zadania) nie są uruchamiane natywnie.

**Migracja `006_workspace.sql`** (tylko addytywna, bez przebudowy tabel). `notes`: `folder_id`, `pinned`, `props_json`
(`{"tags":[...]}` - tagi jawne, przeniesione ze starego `note_tags`), `title_ms`/`content_ms` (R3), `purged_at`
(nagrobek), `feed_seq` (pisany wyłącznie triggerem, R4). Nowe: `folders`, `note_title_aliases`, `note_wikilinks`,
`note_title_norms`, `note_feed_clock` (`seq`), `note_feed_removals` (klucz złożony), `note_feed_marks`
(`indexed`, `fanout`, `removals_floor`), `note_fts_keys`, `note_fts` (`note_id UNINDEXED, title, body, tags, extra`). Notatki usunięte
przed N3 trafiają do kosza z `deleted_at = MAX(deleted_at, 1798761600)` (30 dni od 2027-01-01Z). Kolumna `tags` w FTS
nie ma triggera na `note_tags`: pisze ją raz na notatkę `index::index_stmts` (trigger na każdy wiersz tagu przepisywał
cały wiersz FTS z treścią; pierwszy pełny przebieg indeksu 10 000 notatek spadł z 9,3 s do 2,3 s).

**Tabele.** Lokalne (`[[local_table]]` w `manifest.toml`): `note_tags`, `note_wikilinks`, `note_title_norms`,
`note_fts`, `note_fts_keys`, `note_feed_clock`, `note_feed_removals`, `note_feed_marks`. Replikowane: `notes`,
`folders`, `note_title_aliases`, `note_shares` i pozostałe dotychczasowe. Instrukcje piszące tabele lokalne nie dotykają
replikowanych; replikowane zapisy utrzymują lokalne wyłącznie triggerami. Test
`migration_tests::every_write_statement_respects_the_local_table_split` odtwarza regułę `classify_statement` Core
(authorizer SQLite) dla wszystkich instrukcji zapisu addonu - to test na poziomie SQL, nie przez ścieżkę Core.

**API dla P6** (moduły `pub`):
- `feed`: `catch_up(ctx, cursor: Option<u64>)` (otwarcie panelu, kursor z `PanelOpenContext.collection_cursors["notes"]`),
  `send_own(ctx, &[note_id])` (po akcji, do karty wykonującej), `fan_out()` (tick). Kolekcja `COLLECTION_ID = "notes"`,
  element: `id, title, preview, created_at, updated_at, owner_id, owner_name, is_owner, can_write, scope, folder_id,
  pinned, tags[], trashed, trashed_at`. Wire `seq = (clock + 1) * 32`; kursor niebędący wielokrotnością 32 (przerwany
  reset dzielony na kawałki) daje reset. Reset także przy utracie członkostwa czytelnika, kursorze poniżej
  `removals_floor` lub z przyszłości i zmianie ponad 4096 pozycji (zob. „P6 - poprawki po przeglądzie UI”). Fan-out: partia do 256 notatek, nigdy za znacznikiem `indexed`, `render_to` w porcjach po 256
  użytkowników, każdy aktywny użytkownik dostaje deltę (pustą, gdy nic nie widzi), więc ciągłość
  `base_seq <= kursor < seq` trzyma się dla każdej otwartej karty.
- `fts::search(ctx, q) -> Vec<Hit>` (`Hit { note_id, title, snippet: Vec<(String, bool)>, owner_id, updated_at, is_owner }`,
  limit 50, prefiks każdego słowa, `bm25(note_fts, 0.0, 10.0, 1.0, 4.0, 1.0)`, wyróżnienie przez `fold` dla trafień
  tylko w `extra`).
- `markup::parse(&str) -> Parsed { tags, tag_refs, links, headings }`, `normalize_tag`, `norm_title`, `rewrite_tag`.
- `db`: `save_note(ctx, id, NoteEdit { title, content, seen_title_ms, seen_content_ms, force, origin })
  -> SaveOutcome::{Saved { title_ms, content_ms } | Conflict(SaveConflict { field, current_ms, current_value })}`,
  `create_note(ctx, NewNote { title, content, folder_id, tags, origin })`, `set_explicit_tags`, `set_pinned`,
  `replace_all_shares` (różnica po kluczach), `write_target`; `NoteDetail` ma `title_ms`, `content_ms`, `folder_id`,
  `pinned`, a `tags` to tagi jawne.
- `folders`: `tree_of`, `tree_value`/`tree_patch_op` (stan `folders.tree`), `send_tree_to`, `create`, `rename`,
  `move_folder` (odmowa cyklu), `move_note`; pozycje ułamkowe `position_between`.
- `trash`: `move_to_trash`, `restore` (przywraca też usunięte foldery na ścieżce), `purge` (nagrobek), `RETENTION_SECS`.
- `wikilinks`: `outgoing`, `incoming`, `resolve` - cel rozwiązywany per czytelnik (tytuł przed aliasem, własna,
  najnowsza); niewidoczna notatka wygląda jak brakująca.
- `jobs`: `start(&Job, on_complete)` dla `EmptyTrash`, `DeleteFolder`, `RenameTag` (do istniejącego tagu = scalenie),
  `DeleteTag`; postęp w stanie `jobs.progress` (`{job, done, total}`); routing `job.<name>` w `lib.rs`.

**Tick** (`on_tick`): `index::run_batch` (200 notatek) -> `feed::fan_out` -> analiza -> powiadomienia linków ->
`trash::retention_batch` (32 notatki; `purged_at = deleted_at + 30 dni`, ta sama wartość na każdym węźle).

**Poprawki zapisu.** Usunięte zapisy z ACL w WHERE (`update_note_field`, `set_tags`, `delete_note`,
`write_guard_*`, `owner_guard_clause`); wszystkie zapisy po kluczu po sprawdzeniu dostępu. W `analysis.rs` scalenie,
kompresja ścieżek, decyzja sugestii i cofnięcie scalenia piszą po kluczu po odczycie stanu. Stare UI (do przebudowy w
P6) zapisuje bez znaczników `seen_*` (bez wykrywania konfliktu), a usunięcie idzie do kosza i jest tylko dla
właściciela (D4).

**Pomiary** (`--release`, plik WAL, 10 000 notatek, 20 MB tekstu z polskimi znakami): migracja `006` 1,71 s,
pierwszy pełny przebieg indeksu 2,29 s (partia 200 w ticku ok. 46 ms, całość ok. 50 ticków). Determinizm: dwie
repliki z 2 x 2000 tymi samymi notatkami zapisanymi w odwrotnej kolejności i powtórzona migracja dają identyczne
bajty `notes`, `note_tags`, `note_fts` z tabelami cienia, `note_fts_keys`, zegara i znaczników.

**Ograniczenia i ryzyka.**
- `note_tags` zmienia się z replikowanej na lokalną: węzeł sprzed N3 nadal wysyła zapisy `note_tags`, a węzeł z P5
  je odrzuca (bez ponawiania). Węzły trzeba aktualizować razem.
- Tagi z `ł`/`ø`/`ß` w kolumnie `tags` nie mają transliteracji (`extra` obejmuje tylko tytuł i treść).
- Kursor kolekcji jest lokalny dla węzła (zegar węzła); przeglądarka trzyma kolekcje per serwer, więc to wystarcza.
- Dopóki P6 nie zadeklaruje kolekcji `notes` i stanu `folders.tree`, Core odrzuca delty fan-outu i drzewo; addon ignoruje
  te odmowy bez logów.
- Stare tagi z odstępami zachowują się jako `dom-rodzina` (spacje -> `-`).
- Ostrzeżenie clippy `field_reassign_with_default` w teście `ui_graph.rs:1858` istniało wcześniej; plik należy do P6,
  nie zmieniany.

**Poprawki po przeglądzie (P5/P7).**
- LWW z rozstrzyganiem remisu: każde pole (`title`, `content`, `props`, `pinned`, `folder`, `trash` = `deleted_at`)
  ma parę `<pole>_ms` + `<pole>_by` (id węzła). Zapis wygrywa, gdy `(ms, węzeł)` jest większe; warunek siedzi w `SET`
  (`CASE`), nigdy w `WHERE`, więc przegrany zapis nadal trafia w wiersz (bez luki porządkowej). `db::lww_update_stmt`
  przyjmuje listę `Field` i `Stamp`. Id węzła: losowe, w lokalnej `note_node` (`node::node_id`).
- Zapis: po transakcji LWW odczyt zwrotny; jeśli inny zapis wygrał w międzyczasie, `SaveOutcome::Conflict` i indeks
  nie jest pisany z przegranej treści (indeks zawsze z tego, co zapisane: `db::reindex_stored`).
- Kosz: trash/restore stemplowane LWW. Usunięcie trwałe to `INSERT OR IGNORE INTO note_purges (note_id, deleted_at,
  purged_at)`; wyzwalacz robi nagrobek zawsze, na każdym węźle i w dowolnej kolejności przyjścia: równoczesne
  przywrócenie tego samego zdarzenia kosza przegrywa wszędzie. `deleted_at`/`purged_at` nagrobka to minimum z wpisów
  notatki, stemple maksymalne z `_by = '~'`, więc bajty są identyczne. Wpis przed samą notatką działa przy jej
  wstawieniu; spóźnione udostępnienia i aliasy nagrobka są usuwane. Retencja tylko na węźle, który przeniósł do kosza
  (`trash_by`), notatki sprzed N3 (`trash_by = ''`) - na każdym węźle, tym samym wpisem.
- Id: `new_id` = prefiks + 128 losowych bitów (WASI `random_get`, bez nowej zależności) i zwraca `Result`: bez źródła
  losowości błąd, bez zastępczego id. Szkice: `drafts::issue` wydaje id użytkownikowi (lokalna `note_drafts`, wygasa
  po 7 dniach), `create_note_with_id` przyjmuje tylko otwarty szkic tego użytkownika i zamyka go w tej samej
  transakcji.
- Foldery: LWW `(ms, węzeł)` w `SET` jak pola notatek - części `name`, `place` (`parent_id` + `position`) i `trash`
  (`deleted_at`), kolumny `<część>_ms`/`_by` w `folders` (006). Wspólny budowniczy `db::lww_stmt`.
- Limity: `MAX_TITLE_CHARS` 512, `MAX_CONTENT_BYTES` 256 KB w każdej ścieżce zapisu (panel, bloki, narzędzia, także
  suma dopisania); znaki `\u{2}`/`\u{3}` usuwane przy zapisie. Parser znaczników liniowy (pamięć podręczna
  najbliższego `]]`/`[[`, indeks serii backticków), testy patologiczne z limitem czasu.
- Feed: `send_own` wysyła deltę z `remove` dla utrat czytelnika za znacznikiem fan-outu; reset tylko po utracie
  członkostwa. `watch_members` (co 30 s) porównuje katalog z lokalną `note_feed_members`; utrata grupy,
  dezaktywacja lub usunięcie zapisuje wiersz `*` tego użytkownika i wysyła mu reset.
- Tagi: kandydaci z przeglądu treści i `props_json` notatek właściciela (strony po 200), nie z lokalnego indeksu;
  zapis `props` i treści stemplowany LWW. Wyszukiwanie słów: człon co najmniej 2 znaki.
- `006`: data graniczna dla notatek usuniętych przed N3 to 1796860800 (2026-12-10 00:00 UTC), stała, nie z zegara.
- Nowe tabele lokalne w manifeście: `note_feed_members`, `note_drafts`, `note_node` (razem 11).
- P6 używa już `drafts::issue`/`drafts::is_open`; `db::note_id_taken` usunięte.
- Udostępnienia: jedyny zapis to upsert po pełnym kluczu (`INSERT ... ON CONFLICT DO UPDATE`, `db::share_upsert_stmt`)
  ze stanem (`access`, `revoked`, `created_by`/`created_at`) LWW `(share_ms, share_by)` w `SET`. Cofnięcie to
  stemplowany nagrobek `revoked = 1`, nie `DELETE`; żaden zapis nie jest `UPDATE` trafiającym w 0 wierszy. Usunięcie
  trwałe notatki kasuje jej udostępnienia wyzwalaczem, także spóźnione upserty. Wszystkie odczyty (ACL, zakresy,
  `readers_of`, feed, graf, wyszukiwanie, lista w oknie) pomijają `revoked = 1`; cofnięcie zapisuje usunięcie
  dla fan-outu. Testy: zmiana kontra cofnięcie i zmiana kontra usunięcie trwałe, obie kolejności, identyczne wiersze.

## P7 - wynik

Zakres: `addons/notes/src/blocks.rs`, `blocks.json`, opisy narzędzi w `manifest.toml`. Jedna ścieżka handlerów dla
bloków flow i narzędzi LLM (bez zmian w routingu `lib.rs`).

- **`search_notes` / `notes.search`**: wynik silników znaczenia (`search::run_hybrid`: wektory + graf, przy braku
  aliasów LIKE) łączony z wyszukiwaniem słów (`fts::search`) przez RRF po pozycji (k = 60, remisy po `note_id`),
  `fuse_rankings`. FTS sam stosuje ACL odczytu i pomija kosz; jego trafienia przechodzą jeszcze przez
  `db::search_notes_meta` z wybranym zakresem, więc chip zakresu działa jak w silnikach znaczenia. Nowy zakres
  `shared`. Pozycja wyniku: `score` 0-100 = wynik RRF względem najlepszego, `method` = silnik znaczenia albo
  `words`, `word_match`, fragment z FTS (dokładne słowa), a dla trafień tylko po znaczeniu dotychczasowy. Awaria
  jednego silnika zwraca wynik drugiego; błąd tylko gdy padną oba.
- **`create_note` / `notes.create`**: `db::create_note` (P5) - tagi jawne znormalizowane w `props_json.tags`, indeks
  (`note_tags` = jawne + `#tag`, `note_wikilinks`, forma tytułu, FTS) w tej samej transakcji. Odpowiedź zwraca zapisane
  tagi. Notatka trafia do katalogu głównego; folderów narzędzie nie wystawia (model nie zna identyfikatorów folderów).
- **`append_note` / `notes.append`**: odczyt `db::write_target` z ACL (odmowa bez prawa zapisu, dla kosza i nagrobka),
  potem `db::save_note` z `seen_content_ms` - zapis po kluczu z LWW w SET (R3), bez ACL w WHERE. Konflikt (ktoś
  zapisał od odczytu) powoduje ponowny odczyt i dopisanie do nowszej treści, najwyżej 3 próby; nigdy nie nadpisuje.
- Inne narzędzia nie piszą notatek (`get_related_notes` tylko czyta).

Testy (natywnie, SQLite z prawdziwymi migracjami, `testdb::migrated()`): fuzja RRF i remisy, odrzucenie trafień słów
spoza zakresu/ACL/kosza, tagi w `props_json` i indeks po utworzeniu, dopisanie po kluczu z nowszym znacznikiem,
reindeksacja (`#tag` z dopisku, FTS), wykrycie konfliktu, przegrana starszego zapisu replikowanego, odmowa dla
odczytu tylko i kosza. Ścieżek funkcji hosta (`sql_query`, embeddingi) natywnie się nie uruchamia - testy używają
tych samych budowniczych instrukcji co P5.

Weryfikacja (macOS arm64, w trakcie przebudowy P6): 14/14 testów `blocks::` zielonych; `cargo build --target
wasm32-wasip1 --profile release-wasm` przechodzi; clippy (natywny `--tests` i wasm) bez ostrzeżeń w `blocks.rs`.
Natywna binarka testów wymagała na czas pomiaru zaślepki `state_get_v1` (testy P6 docierają do importu hosta bez
symbolu natywnego); jedyny czerwony test to `ui::tests::every_key_the_sources_name_exists` (P6, i18n).

## P6 - wynik

Zakres: `addons/notes/src/ui.rs` (przebudowany w miejscu), nowe `ui_workspace.rs` i `ui_links.rs`, dostosowane
`ui_graph.rs`, `ui_search.rs`, `ui_share.rs`, `ui_dictate.rs`, `folders.rs` (`label` węzła drzewa z licznikiem),
`lib.rs` (5-argumentowe `on_panel_open` z `PanelOpenContext`), `manifest.toml` (tylko `[local_capabilities]`),
`i18n/{pl,en,de,es,fr}.json` (283 klucze, identyczne zestawy, liczba mnoga `{n|...}`), krok notes w
`bundled_panel_sweep` (Core). Domknięcie luk po przeglądzie koordynatora: nowa akcja lokalna SDK
`flush_debounce` (spec, Core, przeglądarka, C#), kolekcja `folders` w palecie, układ panelu bocznego, tryb
skupienia z Escape, wybór w udostępnianiu bez KV.

**Układ.** `ws-root`: Split `ws-split` (pasek boczny `ws-side` | `ws-main`, szerokość `__ui.side_width`), modal
dialogu `ws-dialog-modal`, modal udostępniania `share-modal`. `ws-main`: pasek kart `ws-tabbar` (`ws-toggle-side`,
`ws-tab-strip` = pozioma `List` kart po `__ui.tabs`, `ws-tab-search`, `ws-tab-graph`, `ws-toggle-ctx`) + Split `ws-work`
(`ws-center` | panel kontekstu `ws-ctx`, szerokość `__ui.ctx_width`). `ws-center`: linia statusu `ws-status` nad
sceną `ws-stage` z trzema panelami: notatka (`ws-note-pane` z slotem `ws-editor`), szukanie (`ws-search-pane`:
słowa `ws-fts-box`/`ws-fts-list`, znaczenie `search-hero-box` + slot `search-results`), graf (`ws-graph-pane`, slot
`graph-detail`). Paski boczne i panel kontekstu przełączają `Mod+\` / `Mod+Shift+\`. Pasek boczny `ws-sidebar`
to wiersz: nawigacja `ws-side-nav` (nowa notatka, przełącznik układu `ws-side-layout`, widoki, foldery, tagi,
kosz, zadania) oraz blok listy (filtr, sortowanie, lista). Blok listy istnieje dwukrotnie: `ws-list-block` pod
nawigacją i `ws-list-block-beside` obok niej (`ws-filter-beside`, `ws-sort-beside`, `ws-note-list-beside`);
widoczny jest jeden, zależnie od `__ui.side_beside`, bo układ nie może przenieść komponentu (ukryta lista
wirtualna rysuje tylko pierwsze wiersze). Tryb skupienia (`ws-focus-mode`, paleta, Escape) chowa oba panele i
pasek kart (zostaje sam przycisk wyjścia); stany paneli zapamiętane przy wejściu (`__ui.focus_side`,
`__ui.focus_ctx`) wracają przy wyjściu. Wszystkie trzy są utrwalane, więc przeładowanie w trybie skupienia zostaje
w nim, a Escape nadal przywraca panele sprzed wejścia (G13 domknięte).

**Ścieżki `__ui`.** Karty: `tabs` (elementy `{id, kind}`: `kind` `note` pod id notatki, `search` i `graph` pod
id równym rodzajowi), `active_tab` (id aktywnej karty; wybiera też panel sceny), `scratch` (pomocnicza lista dla
`list_add` + `select_path`). Pasek boczny: `side_open`, `ctx_open`, `side_width`, `ctx_width`,
`tree_expanded`, `folder`, `tag`, widoki `v_all`, `q_trashed`, `q_pinned`, `q_mine`, `q_shared`, lista
`filter_text`, `sort` (presety updated/created/title), `list_selected`. Szukanie: `search_fts`, `search_sem`,
`fts_query`, `fts_pick`. Dialog: `dlg_text`, `dlg_target`. Graf: `g_mine|g_shared|g_group|g_org`,
`g_person|g_project|g_company|g_topic|g_note`, `g_depth`, `g_min_weight` (każda akcja grafu dołącza wszystkie).
Układ i skupienie: `side_beside` (boolean zamiast `side_layout` = `stacked`/`beside`: `Show` i widoczność slotu
sprawdzają tylko prawdziwość wartości), `__focus_mode`, `focus_side`, `focus_ctx`. Udostępnianie:
`share_pick` (klucz podmiotu klikniętego wiersza). Utrwalane: `side_open`, `ctx_open`, szerokości,
`side_beside`, `tree_expanded`, `sort`, `tabs`, `active_tab`, `__focus_mode`, `focus_side`, `focus_ctx`.

**Lokalnie (bez Core):** widoki, folder i tag jako zakres listy, filtr, sortowanie, przełączanie paneli i kart,
zamknięcie karty (`list_remove`), paleta (źródła `notes`, `folders` i `tags`; komendy: nowa notatka, Szukaj,
Graf, panele, tryb skupienia, układ panelu bocznego), potwierdzenia kosza (Confirm), debounce zapisu 300 ms,
`Mod+S` = `flush_debounce` (oczekujący zapis idzie od razu, jednym wywołaniem; brak oczekującego = nic, bo
zmiana jest już zapisana), `Escape` kończy tryb skupienia (Conditional na `__focus_mode`). Liczniki widoków przez
`collection_count`, tagi z kolekcji pochodnej `tags` (`notes` → `tags`, bez kosza).

**Kolekcja `folders`** (`folders.rs`): elementy `{id, title, count}`, `title` to ścieżka od korzenia
(„Praca / Klienci / Acme”), najwyżej 2000 w kolejności drzewa. Każda wysyłka drzewa (otwarcie panelu i każda
zmiana folderów, `render_to([właściciel])`) wysyła też reset tej kolekcji z `seq = wire_seq(zegar)`; zegar
`note_feed_clock` czytany jest przed drzewem, a każda zmiana folderu go podbija (trigger `folders_feed_*`), więc
późniejsza zmiana zawsze ma wyższy `seq`. Reset stosuje się przy każdym kursorze. Wybór folderu w palecie ustawia
go jako zakres listy (te same kroki co wybór w drzewie).

**SDK: `LocalAction::FlushDebounce`** (wire `flush_debounce`, bez pól, zdolność `flush_debounce` bez zgody
administratora). Uruchamia od razu każdy czekający `Debounce` panelu; ten, który nie czeka, zostaje bez zmian.
Zmiany: `tentaflow-sdk-spec` (`handler.rs` kodowanie/dekodowanie/walidacja, `walk.rs`,
`schema/data_unions.rs` z generatora), Core (`permissions.rs` `LocalActionKind::FlushDebounce`,
`host_functions/ui.rs` `local_action_not_approved:flush_debounce`), przeglądarka (`local-actions.js`),
`tentaflow-protocol-wasm` (`local_action_to_js`), C# (`Components.g.cs` z `gen-csharp.sh`, wektor
`handler_flush_debounce` w `vectors.txt` i `GoldenWireTests`), `ADDON_BINARY_PROTOCOL_v1.md` §10.3/§10.3.1,
README SDK .NET. SDK Rust re-eksportuje typy spec (`gen-rust.sh` bez zmian w wyniku).

**Backend:** `open_note`/`new_note` (szkic pod wcześniej wydanym `ws.new_id` - id wydaje serwer przez
`drafts::issue` przy otwarciu panelu i po każdym `new_note`, a „czy to wciąż szkic” sprawdza `drafts::is_open`;
tworzony przy pierwszym zapisie;
z parametrem `title` od razu - „brakujący link → utwórz”), `save_note` (Input+Debounce i Change; konflikt R3 →
`ws-conflict` z `conflict_overwrite|reload|copy`), `save_tags`, `move_note`, `set_pinned`, `trash_note`,
`restore_note`, `purge_note`, zadania `empty_trash` i dialogowe (usunięcie folderu, zmiana nazwy/usunięcie tagu)
z postępem `jobs.progress` i zakończeniem `job_done` (tylko `__host_completion`), `fts_search`/`palette_fts`
(Latest), `links_refresh`, `merge_*`, graf `graph_refresh|select|deselect`, wyszukiwanie znaczeniowe (Stream),
udostępnianie, dyktowanie.

**Panel kontekstu (`ws-ctx`, `ui_links.rs`):** linki wychodzące rozwiązane dla czytelnika (`ws-ctx-out-*`, brak
celu → `ws-ctx-out-missing-*` tworzy notatkę w nowej karcie), przychodzące (`ws-ctx-in-*`), spis treści z
nagłówków (`ws-ctx-toc`), właściwości (właściciel, zakres, data, folder `ws-ctx-folder`, tagi `ws-ctx-tags`,
liczniki), powiązania automatyczne (`ws-rel-*`, encje, sugestie scalenia `msug-*`, cofnięcie `mundo-*`, status
analizy `analysis-status`), znacznik nieaktualności `ws-ctx-stale`.

**Stabilne test_id** (wybór): `ws-new-note`, `ws-view-all|pinned|mine|shared|trash`, `ws-folder-tree`,
`ws-folder-menu`, `ws-tag-list`, `ws-tag-menu`, `ws-filter`, `ws-sort`, `ws-note-list`, `ws-note-row`,
`ws-trash-bar`, `ws-empty-trash`, `ws-job-progress`, `ws-tab-strip`, `ws-tab`, `ws-tab-label`, `ws-tab-close`, `ws-tab-search`,
`ws-tab-graph`, `ws-focus-mode`, `ws-side-layout`, `ws-list-block` (+ `-beside` i `ws-filter-beside`,
`ws-sort-beside`, `ws-note-list-beside`), `ws-ed`, `note-title`, `note-content`, `ws-ed-saved`, `ws-ed-counter`, `ws-ed-pin|unpin|trash`,
`ws-ed-trashed`, `ws-ed-restore`, `ws-ed-purge`, `ws-ed-readonly`, `ws-ed-gone`,
`ws-conflict` (+ `-overwrite|-reload|-copy`), `ws-status`, `ws-status-text`, `ws-status-close`,
`ws-status-open-copy`, `ws-dlg-input|target|submit|cancel|error`, `ws-fts-box|list|row`, `ws-ctx-*` jak wyżej,
`search-result`, `search-result-open`, `search-citation`, `search-narrow`, `g-view`, `g-canvas`, `g-reload`,
`g-scope-<zakres>`, `g-type-<typ>`, `g-depth`, `g-weight`, `g-detail`, `g-d-open`, `g-conn-select`,
`btn-share-open`, `share-modal|save|cancel`, `btn-dictate`, `dict-pause`, `dict-finish`.

**i18n.** Wszystkie teksty (także błędy warstwy danych przez mapę zdań → `notes.errors.*`) z `i18n/*.json`. Pola
wymagające zwykłego tekstu (Confirm, `aria_label`, tytuł dialogu, stany dyktowania) rozwiązuje addon tymi samymi
tabelami z tą samą regułą liczby mnogiej CLDR. Język wywołania ustalany na wejściu: `on_panel_open` z kontekstu,
akcja z rekordu karty (`tab:<user>:<epoch>`); dzięki temu `tr` nie sięga hosta i natywne testy się ładują.

**Sesja KV (H15):** `sess:<user>:<epoch>` - dyktowanie, stan wyszukiwania znaczeniowego (`s_query`, `s_scope`,
`s_narrow*`, `s_recent`) i `g_selected` (kotwica głębokości grafu). Wyjątki, każdy z powodem:
- rekord karty `tab:` - język wywołania (akcja nie niesie języka), znaczniki wersji edytorów (R3) i treść
  odrzucona przy konflikcie: `include_state` obejmuje tylko `__ui`, a `__ui` pisze wyłącznie przeglądarka, więc
  Core nie może odesłać wartości, które ustala addon (znacznik wersji z zapisu, tekst z bazy);
- szkic udostępniania `sharedraft:<user>:<epoch>`: powstaje na serwerze z zapisanych udostępnień i katalogu
  (nazwy, role), a addon nie może pisać `__ui`; poza tym zmiana poziomu dostępu to zmiana jednego pola elementu
  listy, której żadna akcja lokalna nie wykonuje. Szkic żyje tylko w epoce panelu.
Podpowiedzi udostępniania nie są już w KV (`sharesug:` usunięte): każdy wiersz podpowiedzi niesie w stanie klucz
podmiotu (`share.sug.<i>.key` = `user:<id>`/`group:<id>`), klik kopiuje go do `__ui.share_pick` i dołącza do
`share_pick`; addon odszukuje podmiot ponownie w katalogu (aktywny użytkownik, nie właściciel; istniejąca
grupa), więc wybór wskazuje dokładnie wiersz, który użytkownik widział.

**Weryfikacja (macOS arm64, po domknięciu luk):** natywne testy notes 177 + 6 zielonych (w tym walidacja shellu
`validate_shell` z deklarowanymi zdolnościami - teraz z `flush_debounce` i `conditional`, bez `focus` - i kluczami
i18n, kolekcja `folders`, klucze podmiotów udostępniania); clippy notes `--all-targets` czysty; wasm
`wasm32-wasip1 --profile release-wasm` w `target-addon-wasm` buduje się; `tentaflow-sdk-spec` 786 + 3
(`dotnet_golden` z `handler_flush_debounce`) zielonych; C# `GoldenWireTests` 32/32; przeglądarka
`local-actions.test.js` 22/22 (nowy test `flush_debounce`); `cargo check -p tentaflow-core -p
tentaflow-protocol-wasm` przechodzi. Nieuruchomione: `bundled_panel_sweep` i testy `permissions.rs` Core - testy
biblioteki Core nadal się nie kompilują (`bus/mod.rs` innej sesji odwołuje się do nieistniejącego
`db::repository::bus_test_support`); `release-fast` niewykonany (wspólny katalog budowania zajęty przez
równoległe sesje). Budżet zimnego `switch_tab` < 150 ms niezmierzony (wymaga przeglądarki).

**Decyzje właściciela - wykonane.**

*Pasek kart (pozycje 1, 2, 6).* `ws-tab-strip` to `List` z `orientation = horizontal`, `items_path = __ui.tabs`,
`selected_path = __ui.active_tab`, szablon `ws-tab`, bez wirtualizacji. Aktywna karta jest podświetlona, ←/→
(odwrócone w RTL), Home/End przesuwają wybór, Enter i klik aktywują (`item_click`); semantyka `tablist`/`tab` z
`aria-orientation`. `item_click` = `Conditional` na `active_tab`: `graph` → odświeżenie grafu, `search` → `Noop`,
inaczej `open_note` z `include_state [active_tab]`. Szablon karty: etykieta `ws-tab-label` przez `match` po
`__item.kind` (Szukaj/Graf z i18n, notatka: `match` po `collection_field(notes, __item.id, title)` - null =
„Nowa notatka” `tab_draft` przed pierwszym zapisem, pusty tytuł = „(bez tytułu)”, inaczej tytuł) i przycisk
`ws-tab-close` (`list_remove` elementu z `select_path` + ten sam `Conditional`, więc karta, która przejęła wybór,
ładuje swoją treść). Klik w przycisk wiersza nie wywołuje `item_click` ani nie zmienia wyboru. Elementy kart to
`{id, kind}` budowane `record` (`ui::tab_element`, `ui::add_tab`); `list_add`/`list_remove` rozpoznają kartę po
`id`, a `select_path` dostaje id. Widoczność trzech paneli sceny i zaznaczenie chipów Szukaj/Graf to `match` po
`active_tab` (`ui::pane_visible`); flagi `pane_note|pane_search|pane_graph` i `pane_steps` usunięte.

*Przeładowanie (pozycja 2b).* Przeglądarka wysyła w `PanelOpenContext.ui_state` (klucz 9) utrwalone wartości
`__ui` panelu; Core filtruje je jako dane przeglądarki (tylko `__ui.*`, ≤ 64 wpisy, ≤ 16 384 B, pierwsze
wystąpienie ścieżki). `on_panel_open` czyta `__ui.active_tab` (`ui_v1::panel_ui_value`): poprawne id notatki →
`render_note` (notatka albo wciąż otwarty szkic; brak dostępu = widok „usunięta/niedostępna”), `graph` →
`graph_refresh` z domyślnymi filtrami, w tej samej odpowiedzi na otwarcie. Przycisk `ws-ed-open-active`
i klucz `notes.workspace.open_active` usunięte. Tryb skupienia przeżywa przeładowanie (wyżej).

**Nowe elementy SDK** (spec, schemat i generatory Rust + C#, Core, protocol-wasm, przeglądarka, dokumentacja):
- `List.orientation` (klucz 11, `ListOrientation`; poziomej nie wolno wirtualizować) - `tf-list` (`horizontal`,
  role tablist/tab, ←/→), `data-list-renderer.js`, `controls.css`; klik kontrolki w wierszu nie wywołuje
  `item_click` (obie orientacje).
- `BindRef::Match` (`on, kind, cases, otherwise`; ≤ 16 przypadków, `when` null/bool/liczba całkowita/tekst,
  głębokość ≤ 3) i `BindRef::Record` (`kind, fields`; ≤ 16 pól literal/bound) - `bind.rs`, `inline.rs`,
  `walk.rs`, `bind-resolver.js`, `protocol-wasm` (`bind_ref_to_js`), Rust SDK `match_ref`/`record`, C#
  `Bind.Match`/`Bind.Record`.
- Tożsamość elementów list po `id` (`list_add`/`list_remove`/`list_move`, `select_path` = id wyboru) -
  `handler.rs` (dokumentacja i walidacja `record`), `local-actions.js`.
- `PanelOpenContext.ui_state` (klucz 9) + `panel::retain_client_ui_state` (wywoływane w
  `AddonManager::call_panel_open`), `UiState.keptValues` w `state-store.js`, `encodeUiPanelOpen(...,
  resume_json)` z `{cursors, ui}` (jeden argument zamiast dwóch), Rust SDK `panel_ui_value`, C#
  `PanelOpenContext.UiState`/`UiValue`.
- Wektory złote: `bind_ref_match`, `handler_list_add_record`, `list_horizontal`, `panel_open_context_ui_state`
  (`dotnet_golden.rs`, `vectors.txt`, `GoldenWireTests`).
- Dokumentacja: `ADDON_BINARY_PROTOCOL_v1.md` §6.4 (`ui_state`), §10.3 (tożsamość po `id`), §10.6.1
  (`match`/`record`), §10.7 (`orientation`, kontrolka w wierszu), §12; katalog `List`; README SDK .NET.

**Testy dodane:** spec `list_orientation_is_written_only_when_set`, `match_roundtrip_and_bytes`,
`match_rejects_bad_shapes`, `record_roundtrip_bytes_and_bad_shapes`, `list_ops_limits_and_paths` (record),
`panel_open_context_ui_state_roundtrip_and_omit_when_empty`,
`client_ui_state_keeps_only_ui_paths_within_the_caps`; C# `ContextCarriesTheKeptUiValues` i cztery testy
golden; Rust SDK `ui_v1_roundtrip` (`ui_state`, `panel_ui_value`); notes
`open_note_handler_fits_the_sequence_limits` (element `{id, kind}`), `the_active_tab_picks_exactly_one_pane`;
przeglądarka: `tf-list.test.js` (pozioma lista, klawisze, kontrolka w wierszu), `bind-resolver.test.js`
(match/record), `local-actions.test.js` (tożsamość po `id`, rekordy), `state-store-partitions.test.js`
(`keptValues`), `addon-app.test.js` („a resync sends the persisted __ui values with the open”); Core
`bundled_panel_sweep`: kroki `Reopen` (aktywna karta notatki, karta grafu) z `ui_state`.

**Weryfikacja (decyzje właściciela, macOS arm64):** `tentaflow-sdk-spec` 792 + 3 (`dotnet_golden`) zielone; C#
100/100; Rust SDK 9 + 12; natywne testy notes 193 (+1 ignorowany) zielone, clippy notes `--lib --tests` czysty;
wasm notes `wasm32-wasip1 --profile release-wasm` buduje się (z przejściem na `drafts::issue`/`is_open` P5);
clippy `tentaflow-protocol-wasm` bez nowych ostrzeżeń (pozostałe `clone_on_copy` są w zatwierdzonych liniach);
przeglądarka `tf-list` 18, `bind-resolver` 47, `local-actions` 23, `state-store-partitions` 15,
`data-list-renderer` 1, `n3-collections-ui` 7, `addon-app` 57 zielone; `cargo check -p tentaflow-core --lib
--tests` przechodzi (`bus_test_support` już naprawione); testy Core `panel_open`/`ui_state` 10/10 i
`bundled_panel_sweep --ignored` zielone (notes 16/16 wiadomości przyjętych, w tym dwa `Reopen` z `ui_state`).
Ograniczenie sweepu: kroki notes używają stałego id `note_1_a`, którego serwer nie wydał (`drafts::issue`), więc
szkic nie powstaje, a `Reopen` rysuje widok „niedostępna”; sweep sprawdza routing i walidację, nie treść.
Nieuruchomione: `release-fast`, pomiar budżetu `switch_tab` w przeglądarce, e2e w prawdziwej przeglądarce.

**Pozostałe znane braki:** modal udostępniania po zapisie odświeża panel kontekstu, nie edytor (awatary w
edytorze po ponownym otwarciu notatki); gotowość aliasów grafu wysyłana przy otwarciu panelu (zmiana aliasu
wymaga ponownego otwarcia, akceptowane w N3).

### P6 - poprawki po przeglądzie UI i błędy z E2E

**Usunięcia per czytelnik (przegląd 2).** `006` (niewydana, poprawiona w miejscu): `note_feed_clock` ma już tylko
`seq`; `note_feed_removals` ma klucz `(seq, note_id, subject_type, subject_id)`. Kosz zapisuje wiersz dla każdego
podmiotu udziału w mocy (właściciel nie traci notatki, widzi ją w koszu), nagrobek - właściciela, zmiana
właściciela - poprzedniego właściciela, cofnięcie/usunięcie udziału - jego podmiot. Trigger usunięcia sam
przesuwa zegar, bo kolejność odpalenia względem `notes_feed_au` nie jest określona. Utrata członkostwa
(`watch_members`) zapisuje wiersz `*` tego użytkownika. `feed::removals_stmt` dopasowuje wiersze do czytelnika
(użytkownik/właściciel, organizacja, jego grupy); `catch_up` czyta je PO notatkach (każde usunięcie do zegara
migawki jest już zatwierdzone) i wysyła deltę z `remove` dla dopasowanych notatek, których czytelnik już nie widzi;
`send_own` robi to samo za znacznikiem fan-outu. Reset tylko przy `*`, kursorze poniżej `removals_floor` albo
zmianach i utratach ponad jedną deltę. Fan-out pomija wiersze `*` i przycina dziennik do 20 000 najnowszych
wierszy, nigdy niedoręczonych (`prune_removals_stmts`, podłoga w `note_feed_marks.removals_floor`). Test C.2
`reopen_after_trash_or_unshare_gets_only_the_missing_deltas`: właściciel, odbiorca bezpośredni, członek grupy i
osoba z zewnątrz po koszu/cofnięciu udziału dostają delty (bez resetu) z dokładnie swoimi `remove`.

**Wyścig resetu (przegląd 1).** Nadawcy notes na jednym połączeniu: `catch_up` przy otwarciu (epoka otwarcia),
`send_own` po akcji (ta sama kolejka wyjściowa co odpowiedź akcji) i fan-out z ticku (`render_to`). Reset
dzielony na kawałki wychodzi jednym `send_all`, ale delta fan-outu może wejść między jego kawałki; nowa reguła
ciągłości (w trakcie resetu tylko `base == kursor`) czyni z niej lukę i panel robi resync. Przyjmujemy to:
reset wielokawałkowy jest rzadki (powyżej ~1 MiB listy), resync jest poprawny, a szeregowanie ticku z
otwarciem wymagałoby blokady między instancjami puli. Reset jednokawałkowy jest atomowy; delta starsza niż
kursor jest `AlreadyHeld`.

**FTS (przegląd 3).** Ranking bez kolumn wyniku poza kluczem (`rank_stmt`, LIMIT 50), treść tylko dla tych 50
po kluczu (`substr` do 32 KiB), fragment liczony w Rust (`fts::snippet`, okno 16 słów). Pomiar
`search_p95_on_10k_notes` (`--release --ignored`, prefiks `"ma"*`, 10 000 notatek): p50 103,7 ms, p95 112,5 ms
(budżet 200 ms).

**Błędy (przegląd 6).** `errors::NotesError` w całej warstwie danych (db, fts, drafts, folders, tags, trash,
wikilinks, feed, jobs, node, merge w analysis): odmowy jako warianty z kluczem `notes.errors.<nazwa>`, awarie jako
`Internal { context, detail }` - panel pokazuje wyłącznie tłumaczenie klucza, szczegół (np. tekst SQLite) idzie
tylko do logu (`ui::log_error`), bez treści notatki. Zadania zwracają klucz, narzędzia/bloki zdanie bez szczegółu.
Wewnętrzny potok analizy zostaje na `String` (rozpoznawanie przejściowych błędów LLM, zapis w kolejce).

**Paleta (przegląd 8)** odsyła `query` tak, jak przyszło (do 256 znaków, bez obcinania spacji), przy błędzie
`{query, items: []}`. **Karty (przegląd 11)**: karta szkicu ma etykietę „Nowa notatka”, karta notatki spoza
kolekcji - „Notatka niedostępna”, a widok „niedostępna” zamyka ją po id. Samoczynne usunięcie takich kart przy
otwarciu wymaga zapisu `__ui` przez addon, czego SDK nie daje - zgłoszone jako brak SDK.

**Skróty.** `in_editable`: Escape (wyjście z trybu skupienia) i `Mod+S` (zapis czekającej zmiany - wciska się go
w edytorze) `true`; przełączniki paneli `false`.

**Błędy E2E.**
- B1: każde przełączenie edytora (otwarcie notatki z listy/palety, nowa notatka, karta, zamknięcie karty, graf)
  zaczyna się od `flush_debounce`, więc czekający zapis trafia do pasa panelu przed przełączeniem i do notatki,
  w której go pisano; nowy edytor przychodzi z własnym `ed.title`/`ed.content`.
- B3: edytor szkicu ma te same kontrolki co notatka (udostępnianie, przypięcie, kosz, dyktowanie), ukryte do
  pierwszego zapisu przez `ed.exists`/`ed.draft`; zapis tworzący notatkę przełącza flagi i wysyła panel
  kontekstu, bez przebudowy edytora, w którym użytkownik pisze. Wymaga poprawki CSS niżej.
- C.5: „Do kosza” w edytorze pyta (`confirm`, klucze `notes.trash.move_confirm_*`).
- C.8: wejście na graf i nowa notatka przerywają strumień odpowiedzi (`ui_search::leave_answer`), jak otwarcie
  notatki.
- B2 nie jest błędem addonu: `call_ui_action` → `call_tool_inner` sprawdza uprawnienie `llm` użytkownika, a lista
  adminów `PermissionChecker` przeładowuje się tylko przy starcie i co 5 minut, więc admin utworzony po starcie
  dostaje odmowę przed wywołaniem addonu (stąd `elapsed_ms=0`). Do poprawy w Core.
- Dwie listy, „Brak notatek” obok wierszy i chip „Przypięta” na każdym wierszu: `.tf-stack`, `.tf-flex`,
  `tf-badge` i `tf-empty-state` w `controls.css` ustawiają `display`, co przebija atrybut `hidden`, którym
  renderer realizuje `show` i `visibility`. Do poprawy w CSS przeglądarki (zakres frontendu); pusty select
  sortowania niepotwierdzony z kodu addonu.

**Sweep Core.** Kroki notes biorą id szkicu wydane przez serwer (`Step::TakeIssued("ws.new_id")`, podstawienie
`$issued`) i sprawdzają, że ponowne otwarcie przywraca zapisany tytuł i treść (`Step::Expect`). Binarka testowa
Core nie została zbudowana (brak pamięci, build zatrzymany); sweep czeka na wspólny build koordynatora.

**Weryfikacja.** Natywne testy notes 196 (+2 ignorowane) zielone, clippy notes `--lib --tests` czysty, wasm notes
`wasm32-wasip1 --profile release-wasm` buduje się, pomiar FTS jak wyżej.

**B6 (E2E): panel nie otwiera się przy >= 1 000 notatek.** Przyczyna potwierdzona: `wasm trap: all fuel consumed by
WebAssembly` w `on_panel_open` (limit `DEFAULT_FUEL_LIMIT` 200 M). Pomiar na prawdziwym wasm notes w wasmtime z
licznikiem paliwa, migracjami notes w SQLite i hostem SQL/UI jak w Core (harness poza repo): przed poprawką 300
notatek = 123 M, 1 000 = 215 M; `PanelShell` stale 80 M (62 KB), lista ok. 122 tys. paliwa na notatkę. Brak
kwadratowej pracy w addonie i N+1 w SQL (5 zapytań); koszt w SDK:
- `typed_field::encode_to_value` kodował i dekodował całe poddrzewo dzieci kontenera na każdym poziomie (koszt
  rozmiar x głębokość). Teraz `Component`/`Vec<Component>` idą przez `Component::to_value` (pola są już `Value`),
  bajty identyczne (test kontraktu w `component.rs`). Pozostaje klon poddrzewa na poziom: pełne usunięcie wymaga
  przenoszenia dzieci w 52 generowanych `into_component` (pliki innych sesji).
- `Value::encode` alokował bufor na każdy klucz mapy, by sortować kanonicznie; dla kluczy samych tekstowych lub
  samych uint porządek liczony bez kodowania (długość, potem bajty), sortowanie pomijane, gdy klucze już są w
  porządku (test zgodności z sortowaniem bajtowym). Nowe `CborLen` dla `Value` (dokładny rozmiar).
- `sql_query` w SDK parsował odpowiedź do `serde_json::Value` i dwukrotnie ją głęboko klonował; teraz czyta komórki
  wprost do `SqlValue` (test zgodności z `SqlValue::from_json`).
- notes: porcje liczone przez `minicbor::len` zamiast drugiego kodowania każdego elementu, klucze elementu w
  porządku kanonicznym, `note_preview` jednym przebiegiem do limitu.
Core loguje teraz cały łańcuch błędu (`{:#}`, z kodem pułapki) i stderr gościa (`runtime::guest_wasi`, linie z
`addon`), więc panika addonu jest widoczna przed `unreachable`.

Po poprawce (paliwo, notatki syntetyczne jak w E2E / ok. 900 znaków): 300 = 58 M, 1 000 = 96 M / 103 M,
2 000 = 151 M / 165 M, 3 000 przekracza 200 M, 10 000 = 588 M. Shell 38 M, lista ok. 55 tys. na notatkę, z czego
ok. połowa to dekodowanie JSON odpowiedzi hosta i kodowanie CBOR delt (koszt ABI). Czas samego gościa przy 10 000
ok. 55 ms.

**Decyzja właściciela i druga poprawka.** `DEFAULT_FUEL_LIMIT` podniesiony globalnie do 1 000 000 000 (jedna stała
dla wasmtime i wasmi; budżety ticku 50 M, bloku flow 50 M i bloku robota pozostają osobne; `[resources] fuel_limit`
w manifestach jest tylko deklaracją, nieegzekwowaną). Lista czyta z treści tylko prefiks 240 znaków
(`PREVIEW_INPUT_CHARS`, 2 x podgląd) i flagę `length(content) > 240`, która dokłada wielokropek, gdy prefiks po
zwinięciu białych znaków jest krótszy niż podgląd. Pomiar 10 000 notatek: odpowiedź listy 3,83 MB niezależnie od
długości notatek (wcześniej 7,7 MB przy ok. 900 znakach), paliwo 594 M (mieści się w 1 G), czas gościa ok. 50 ms.
Ryzyko: 3,83 MB to 9% poniżej `MAX_OUT_CAP` 4 MiB przy tytułach ok. 20 znaków; dłuższe tytuły lub więcej tagów
przekroczą limit przy 10 000 (lista pusta, ostrzeżenie w logu). Trwałe rozwiązanie: stronicowanie zapytania
resetu albo binarne ABI SQL (oba do uzgodnienia).

## P2-ui - wynik

Core: `tentaflow-core/src/addon/ui_session.rs`, `src/addon/host_functions/ui.rs`; spec: `walk.rs` (jedna reguła
w `Validator`); dokumentacja: `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md` (`ui_render_cbor`),
`docs/ADDON_BINARY_PROTOCOL_v1.md` §6.9, §10.9, §10.10. `ui_channel.rs` bez zmian (nie było potrzeby).

- **S1 / D1.** `CollectionTrack::apply` używa wyłącznie `CollectionDelta::continuity(kursor)`: `Apply` przechodzi,
  `AlreadyHeld` = pominięcie dla tego połączenia, `Gap` = odmowa i `PanelReset` (`collection_gap`) tylko na tym
  połączeniu. Bez kursora (pierwsza delta po otwarciu) delta przechodzi jak dotąd. Ręczne porównanie
  `cursor != base_seq` usunięte. Luka nie przesuwa kursora.
- **Kolekcja pochodna.** `CollectionTrack` pamięta `is_derived()`; delta do niej -> `CollectionRefusal::Derived`,
  stabilny powód `collection_derived` (akcja: `ABI_ERR_OPERATION`; praca w tle pomija połączenie, bez resetu).
  Kolekcja pochodna pozostaje zadeklarowana, więc `List`/`collection_count` w fragmentach slotów mogą jej używać.
- **`walk_shell`.** `shell_actions` to jedno `walk_shell(shell, &mut ActionCollector)`; ręczne przejście (layout,
  sloty, szablony, skróty) usunięte razem z nieużywanymi importami. Akcja sekcji backendu palety jest deklarowana
  na torze `latest`, handlery źródeł/komend palety też.
- **Walidacja S2-S8.** Zgodnie z P1 robi ją `validate_shell`/`validate_tree`, a Core mapuje błędy na stabilne
  rodzaje. Znaleziona luka: przejście sprawdzało tylko kształt wire, więc reguły `List` między polami
  (`selected_path` i `sort_preset_path` pod `__ui`, presety sortowania, limity `CollectionQuery`, jedno źródło
  elementów) nie obowiązywały dla drzewa złożonego z surowych pól (np. addon C# albo ręczne CBOR). `Validator`
  w spec dekoduje teraz `List` typowanie (`List::try_from_component` -> `List::validate`); błąd =
  `TreeError::Walk(Shape { field: "List" })` -> `component_field_shape`. Test spec
  `list_rules_hold_for_wire_built_trees`.
- **Brakujące mapowanie.** `refusal()` w `host_functions/ui.rs` nie obejmowało `ListAdd/ListRemove/ListMove`
  (dodane przez P1 w `permissions.rs`) - Core się nie kompilował; dodane
  `local_action_not_approved:list_add|list_remove|list_move`.
- **Audyt.** Bez zmian: odmowa trafia do logu i audytu jako `<rodzaj> tag=0x.... bytes=N`; teksty błędów walidatora
  (z id komponentów) nie wychodzą poza testy.

Testy (nowe): `ui_session` - `overlapping_windows_of_two_senders_continue_the_collection`,
`a_catch_up_delta_continues_the_browser_cursor`, `overlapping_windows_count_a_repeated_item_once`,
`a_derived_collection_takes_no_deltas`; `host_functions::ui` -
`an_action_reply_and_a_tick_with_overlapping_windows_reset_no_tab` (dwie karty, akcja + tick, spóźniona starsza
delta = nic, brak resetu), `a_delta_for_a_derived_collection_is_refused`, `palette_actions_are_declared_with_their_lanes`,
`n3_shell_features_are_refused_with_stable_kinds` (paleta bez kolekcji / `results_path` pod `__ui` ->
`shell_declaration`, `collection_count` niezadeklarowanej kolekcji w powłoce, `list_add.max_len` 0 ->
`handler_limits`, `list_move` poza korzeniami lokalnymi -> `handler_path`, `List.selected_path` poza `__ui` z
surowych pól -> `component_field_shape`), `a_slot_fragment_may_count_only_declared_collections`. Istniejący
test luki (`a_delta_that_would_leave_a_gap_resets_that_tab_only`) przechodzi bez zmian.

Wyniki: `cargo test -p tentaflow-core --lib -- ui_session host_functions::ui ui_channel ui_lanes ui_stream`
170 passed, 1 ignored (sweep); `tentaflow-sdk-spec` lib 785 passed; `tentaflow-addon-sdk` 9 + 12 passed; clippy spec
czysty. `dotnet_golden` w spec pada na `bind_ref_collection_count` (wektor w `vectors.txt` P4 bez odpowiednika po
stronie Rust) - nie dotyczy P2. Sweep `bundled_panel_sweep`: contacts 13/13, rag 7/7, tentavision 16/16, notes 6/6,
sdk-showcase 5/6 (jedyna odmowa: powłoka `n2` - `local_action_not_approved:copy`, wcześniej identyczna; sweep nie
zatwierdza `copy`). Notatki: build WASM z `build.rs` nie powiódł się w moim przebiegu (P5/P6 w toku), więc sweep
użył `tentaflow_addon_notes.wasm` z 19:38 z innego przebiegu; osobny build bieżących źródeł notes do wasm
przechodzi (tylko ostrzeżenia unused w `ui_workspace.rs`).
`cargo test -p tentaflow-core --test e2e_smoke_cbor_test` NIE został uruchomiony do końca: w `target_shared` blokada
katalogu buildu przez inne agenty (ponad 2 h), a osobny `CARGO_TARGET_DIR` kompilował `tentaflow-core` ponad godzinę
pod obciążeniem maszyny - do powtórzenia przed P8. Po przebiegu testów przeniesiony import `Component` do modułu
testów `host_functions/ui.rs` (poza testami nieużywany po usunięciu ręcznego przejścia).

Uwaga dla wszystkich: współdzielony `target_shared` miał nieaktualne artefakty uznane za świeże
(`tentaflow-protocol` bez `UiChannelEnvelope`/`AppEntryWire.layout`, wygenerowany `BundledAddon` bez `i18n`),
przez co `tentaflow-core` się nie kompilował mimo poprawnych źródeł. Pomogło `touch
tentaflow-protocol/src/message_body.rs tentaflow-core/build.rs`.

### P2-ui - poprawki po niezależnym przeglądzie (spec/Core)

**Ciągłość kolekcji - reset w porcjach jest transakcją.** Stan odbiorcy to `DeltaCursor { seq, resetting, reported }`
(spec `collection.rs`, eksport w Rust SDK i C# `DeltaCursor`). `continuity(cursor)` dla delty `d`, w tej kolejności:
1. `d.reset && cursor.reported` -> `Apply` (pierwsza delta po `PanelOpen`; addon może zacząć od niższego `seq`);
2. `d.seq <= cursor.seq` -> `AlreadyHeld` (także reset: spóźniony starszy albo kopia tego samego resetu od drugiego nadawcy);
3. `d.reset` -> `Apply` (nowszy reset zaczyna od nowa);
4. `cursor.resetting` -> `Apply` tylko przy `d.base_seq == cursor.seq` (następna porcja), inaczej `Gap`;
5. poza resetem: `d.base_seq <= cursor.seq` -> `Apply`, inaczej `Gap`.

Po `Apply`: `cursor_after(before)` = `{ seq: d.seq, resetting: !d.final_chunk && (d.reset || before.resetting), reported: false }`.
`Gap` i `AlreadyHeld` nie zmieniają stanu. Transakcję otwiera tylko reset (porcjowana zmiana bez `reset` jej nie potrzebuje: okno
sięgające kursora niesie wszystko, co niosą dalsze porcje). Core: `CollectionTrack.cursor: Option<DeltaCursor>`, `None` do
pierwszej delty sesji panelu (przechodzi bez sprawdzenia, ale reset bez `final_chunk` otwiera transakcję). Przeglądarka
(`collection-store.js` `deltaContinuity`): kursor zgłoszony w `PanelOpen` ma `reported = true` do pierwszej zastosowanej
delty; `resetting` = trwa staged reset; kursor `null` - jak dotąd tylko reset (`Apply`), reszta `Gap`; `canApplyAll` musi
symulować `resetting`. Przykład (testy spec, C#, Core): od 300: 349 reset -> `Apply`, 350 -> `Apply`, okno (320, 352] final
-> `Gap`, 351 -> `Apply`, 352 final -> `Apply`, potem (320, 352] -> `AlreadyHeld`, reset 340 -> `AlreadyHeld`.
Odstępstwa od zlecenia: reset z `seq == cursor` też `AlreadyHeld` (nie tylko `<`), a nowszy reset w trakcie resetu to `Apply`.

**Skrót w polu edycyjnym.** `ShortcutDecl` klucz 2 `in_editable: bool` (pomijany gdy false; C# `InEditable`, wasm `inEditable`).
Dozwolony tylko dla akordu z `Mod` albo z klawiszem `Escape`/`F1`-`F12` (`ShortcutDecl::validate`, `ChordError::TypesInEditable`,
w Core rodzaj `shortcut_chord`). Kontrakt przeglądarki: przy `true` akord działa także z fokusem w polu edycyjnym;
`preventDefault` tylko gdy handler coś zrobił. Wektor golden `shortcut_in_editable`.

**`record`.** Nazwa pola zaczynająca się od `__` (np. `__proto__`) jest odrzucana przez `BindRef::validate_record`.

**`PanelOpenContext.user_id`.** `core_panel_open_context` (`addon/mod.rs`) zawsze nadpisuje pole: użytkownik Core albo pusty
tekst, gdy Core go nie zna - nigdy wartość ze strony.

Do zrobienia poza moim zakresem: `addons/notes/src/feed.rs` (testy `continuity(wire_seq(..))` -> `DeltaCursor::at(..)`) i
`addons/notes/src/ui_workspace.rs` (4 literały `ShortcutDecl` potrzebują `in_editable`; Escape z `Textarea` -> `true`).

## P2-sync - wynik

**Skladnia manifestu (D3).**

```toml
[[local_table]]
name = "note_fts"
```

Jedyny klucz `name`: identyfikator SQL `[A-Za-z_][A-Za-z0-9_]*` do 64 znakow, bez `sqlite_` i
`__tentaflow_`, bez powtorzen (bez wielkosci liter); wymaga `[storage] sql = true`. Deklaracja
trafia do bazy addonu (`__tentaflow_local_tables`) przed migracjami, przy instalacji i aktualizacji.

**Gwarancje.**
- Klasyfikacja autoryzatorem SQLite (podzapytania, CTE, widoki, `INSERT ... SELECT`, triggery),
  nie po tekscie. Statement tylko na tabelach lokalnych: wykonany, nigdy nie przechwycony
  (`sql_exec_v1` i kazdy statement `sql_transaction_v1` osobno). Lokalne + replikowane w jednym
  statemencie: odmowa `mixed_local_replicated` (`AbiError::Permission`), takze zapis lokalny,
  ktorego trigger pisze tabele replikowana. Triggery replikowanego statementu moga pisac tabele
  lokalne. Na replice zapis w tabele lokalna: `local_table_refused`, konflikt terminalny w inbox,
  log, bez ponawiania i bez wiersza w tabeli konfliktow addonu (`apply_replicated_write`, takze z
  `accept_remote`).
- `capture_id` = UUID v7: dwa identyczne statementy w jednej milisekundzie nie wywracaja juz
  zapisu; drenaz w kolejnosci `created_at_ms, rowid`.
- Brakujaca tabela/kolumna na replice (H19): `schema_pending`, wpis czeka poza kolejka drenowania,
  wraca po migracji tego addonu (`addon_schema_changed`) i przy starcie; limit 10 000 na addon,
  nadmiar = konflikt; jedno ostrzezenie na addon na drenowanie. D13 b w zakresie "zapis nie ginie
  w oknie aktualizacji" jest tym pokryty; bramki wersji schematu nie ma.
- Retencja (D12), raz na minute z schedulera sync, do 512 wierszy na krok: wiersze przechwycen
  `ledgered` po 10 min; wpis inbox `applied` + znacznik `applied` po 1 h (nie gdy jest snapshot);
  konflikty terminalne bez otwartego konfliktu i zamkniete konflikty po 30 dniach; operacje
  UPDATE po kluczu glownym zastapione nastepnym zapisem autora w ten wiersz (ten sam statement), po 24 h,
  potwierdzone przez kazdy cel, przy aktualnym backfillu, nigdy pierwsza zywa pozycja lancucha -
  zastepowane podpisanym placeholderem (lancuch zostaje gesty). INSERT i DELETE nigdy. Zapis R3 Notatek
  (`... WHERE id = ?`) jest kompaktowany. Szczegoly: `docs/SYNC_LEDGER_PLAN.md`, sekcja z 2026-12-10.
- Nie chronione dla wezlow dolaczonych pozniej: statementy akumulujace po kluczu, zmiana klucza
  glownego wiersza i zapisy innych autorow czytajace nadpisana kolumne. Kompaktowanie dziala tylko z mesh.

**Liczby** (1000 autozapisow notatki 5 041 B, push + ACK, wiek retencji 0): zrodlo 12,7 MB ->
0,60 MB (wiersze przechwycen 5,50 MB -> 0, operacje 6,79 MB -> 13,5 KB, outbox 278 KB -> 0,6 KB,
placeholdery + `node_log` 587 KB); replika 13,9 MB -> 0,60 MB (inbox 6,98 MB -> 0, znaczniki
`applied` 74 KB -> 0). Po retencji ok. 0,6 KB na zapis zamiast 12,7/13,9 KB.

**Testy P0 zmienione celowo.**
`n3_identical_statements_in_one_millisecond_collide_on_capture_id` ->
`..._get_distinct_capture_ids` (brak kolizji w 20 transakcjach, kolejnosc drenazu);
`n3_replica_missing_column_or_table_is_terminal_not_a_gap` -> `..._waits_for_the_schema`
(`schema_pending`, po ALTER oba zapisy sie stosuja);
`n3_op_with_unknown_column_is_a_terminal_conflict_until_accept_remote` ->
`n3_op_with_unknown_column_waits_and_applies_after_migration`. Pozostale `n3_*` bez zmian.
Nowe: tabele lokalne na wszystkich sciezkach zapisu, parser `[[local_table]]`, limit
`schema_pending`, helpery retencji, ksztalty statementow (INSERT i zapisy po predykacie nigdy nie
kompaktowane), pomiar powyzej.

**Uwagi dla P5.** Deklarowac jako lokalne tylko tabele pisane wylacznie triggerami lub instrukcjami
na samych tabelach lokalnych; `INSERT INTO note_fts SELECT ... FROM notes` jako osobny statement
addonu zostanie odrzucony (mixed) - wypelnienia FTS w migracjach i triggerach sa w porzadku.
Zapisy po kluczu (R1) daja kompaktowanie; zapisy po predykacie zostaja w rejestrze na zawsze.

**Poprawki po przegladzie (2026-12-10).**
- Pelna kopia skompaktowanego zapisu (UPDATE/DELETE), wyslana ponownie przez autora lub innego
  peera, nie jest stosowana, jesli wezel ma pozniejszy zapis tego autora w ten wiersz: pozycja
  zostaje placeholderem (`overtaken_on_this_node`, test `compacted_write_pushed_again_is_not_reapplied`).
- Kolejnosc na replice: zapisy SQL jednego autora po `node_seq`, autorzy przeplatani po HLC (test
  `offline_catch_up_replays_one_authors_writes_to_a_row_in_order`: kosz/przywroc/kosz, pin 1->0).
- Kompaktowanie tylko UPDATE i tylko gdy nastepny zapis autora w ten wiersz to ten sam statement
  bez zapisu po predykacie tej tabeli pomiedzy; DELETE juz nie. Kompaktowanie trzyma blokade
  backfillu i czyta epoke na nowo przed kazda operacja.
- Autoryzator odrzuca zapisy do `__tentaflow_*` (takze z triggera) i wlasne do `sqlite_*`; nazwa
  tabeli przechwycenia z autoryzatora (`UPDATE OR IGNORE x`, `DELETE FROM main.x`). Statement
  kompilowany raz, tabele cieni i triggery w pamieci puli per wersja schematu. Odczyt przez CTE liczy sie jako wlasny (wczesniej CTE bylo brane za trigger); cel zapisu to pierwszy wlasny zapis (akcje FK sa raportowane obok).
- `schema_pending`: pozniejsze zapisy tego samego autora czekaja razem z zaparkowanym; odroczenia
  innych autorow nie sa liczone, dopoki addon ma czekajace zapisy; powrot w kolejnosci autorow;
  INSERT z brakujaca kolumna ("has no column named") tez czeka (test
  `writes_behind_a_schema_pending_write_wait_for_it`). Zmieniony celowo test P0
  `n3_op_with_unknown_column_waits_and_applies_after_migration`: zapis "wypelniajacy", ktory ma sie
  stosowac mimo czekajacego, pochodzi teraz od innego autora (zapis tego samego autora czeka).
- Drenaz inbox jednoczesnie jeden, kolejne wywolanie zostawia prosbe o runde (test
  `a_drain_running_absorbs_a_concurrent_request`).
- `accept_remote` wiaze kazda kolumne klucza z pozycji w INSERT, INSERT bez pelnego klucza
  odrzucony (test `accept_remote_binds_every_primary_key_column`, `note_shares`).
- Deklaracja tabel lokalnych zapisywana przed migracjami; retencja utrwala zmiany raz na przebieg.
- Upsert (`INSERT ... ON CONFLICT DO UPDATE`) na sciezce update niesie jako `resource_id` ostatni
  rowid polaczenia; ani kolejnosc (po `node_seq` autora), ani kompaktowanie (klucz wiersza z
  parametrow pelnego PK w statemencie) z niego nie korzystaja. Upsert przerywa ciag zastapien
  wiersza i sam nigdy nie jest kompaktowany (test
  `upsert_update_path_is_keyed_by_its_primary_key_not_its_rowid`).
- Parser ksztaltu statementow przeniesiony do `addon/sql_shape.rs` (wspolny dla retencji i
  `accept_remote`).
