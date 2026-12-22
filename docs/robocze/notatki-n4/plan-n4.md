# N4 - rozpoznanie kodu i podział na pakiety (2026-12-12)

Dokument roboczy etapu N4 planu `docs/NOTATKI_PLAN.md` (wiersz N4 w §11: warunki wstępne w synchronizacji z §5.2,
crate konwertera, edytor `RichEditor` na ProseMirror + Yjs z paskiem narzędzi, tabelami, obrazami, załącznikami i
dyktowaniem, reguła obrazów zewnętrznych i `img-src`, magazyn, pokój i materializator w Core z §4.8, tabela lokalna
`note_view`, migracja `007` z deterministyczną pierwszą porcją, zasilanie pokoju porcjami z rejestru). Kryteria:
markdown w obie strony bez strat na korpusie; wynik konwertera otwarty w edytorze nie traci węzłów; dwie osoby piszą
w jednej notatce na żywo (jeden węzeł; między węzłami to N4b); migracja na dwóch węzłach nie dubluje treści;
dyktowanie nie koliduje z pisaniem.

Pakiety czytają ten plik jako wspólny kontrakt. Ścieżki względem korzenia repo, numery linii orientacyjne - szukaj
po nazwach. Stan wyjściowy: HEAD `9c92269e4` (N3, N3a i migracja ABI addonów na CBOR z kluczami liczbowymi w
`a4cce1487`). "Do potwierdzenia w P0" = ustalone z dokumentacji bibliotek albo z odczytu kodu, wymaga próby.

## A.0 Rozjazdy plan / kod i proponowane poprawki planu

Pozycje oznaczone **[D]** wymagają decyzji właściciela (sekcja D). Pozostałe to poprawki techniczne przyjmowane
domyślnie.

| # | Plan zakłada | Kod pokazuje | Proponowana zmiana |
|---|---|---|---|
| J1 | Transport pokoju do przeglądarki: nowe warianty `MessageBody` i strumień subskrypcji `src/dispatch/subscription.rs`, bo ramki kanału UI nie mają kolejności (`ws_binary.rs:987-1009`, §4.8) | Od N1 kanał UI ma uporządkowaną kolejkę `UiOutbox` (`src/addon/ui_session.rs` ok. 486), a ramki `UiChannelCbor` omijają ogólny dispatcher (`src/api/dashboard/ws_binary.rs` ok. 756). `subscription.rs` to strumienie per `correlation_id` z tokenem wznowienia - nie pasują do długożyjącego pokoju. Przepełnienie `UiOutbox` kończy się `PanelReset`, co dla edytora oznaczałoby utratę stanu panelu | Para `MessageBody::CollabCbor(bytes)` (przeglądarka -> Core) i `MessageBody::CollabEnvelope(bytes)` (Core -> przeglądarka), dopisana na końcu enuma, wzorem `UiChannelCbor`/`UiChannelEnvelope`. Własna, ograniczona kolejka `CollabOutbox` na połączenie; przepełnienie = porzucenie zaległości i jedna ramka `Resync` na uchwyt, po której przeglądarka powtarza krok 1 (Yjs naprawia lukę sam). Bez podbijania `SCHEMA_VERSION` (te warianty nie chodzą między węzłami) |
| J2 | Format ramek pokoju nieokreślony | Reguła właściciela: każdy format na drucie to CBOR z kluczami liczbowymi i numerycznymi dyskryminatorami (`wire_union_meta!`, `wire_enum!`, `tentaflow-sdk-spec/wire-numbers.lock`) | `CollabFrame` jako unia w `tentaflow-sdk-spec/src/protocol/collab.rs`, numery w `wire-numbers.lock`, bajty porcji Yjs jako bstr. Obecność kodowana własnym CBOR, nie formatem lib0 z `y-protocols` (sekcja A.4) |
| J3 | Bajty załączników "w magazynie dokumentów addonu" (§4.7, §5.1 kolumna `doc_ref`) | `src/addon/host_functions/document.rs` to magazyn plików per instancja i węzeł (`<addon_data_dir>/documents/`, rejestr `documents.db`), **niereplikowany**. Notatka z obrazem zsynchronizowana na inny węzeł miałaby zepsuty obraz | **[D1]** |
| J4 | "Magazyn dokumentów" w §4.8 znaczy tabelę porcji współedycji | W kodzie "document store" to `document.rs` (pliki). Dwie rzeczy pod jedną nazwą | W planie i kodzie: "magazyn współedycji", deklaracja `[[collab_store]]`, moduł `src/collab/` |
| J5 | Materializator woła addon wywołaniem systemowym `collab.materialized`, addon pisze tabele lokalne (§5.2) | Core nie ma ścieżki "Core woła addon z danymi" poza `on_request` (narzędzie) i `on_event` (`EventDelivery.event_type` jako tekst, `tentaflow-sdk-spec/src/protocol/export.rs`); tagi i wiki-linki indeksuje już tick addonu po znaczniku `indexed` (`addons/notes/src/index.rs`) | **[D3]** |
| J6 | Tytuł i treść z dokumentu zasilają listę, FTS i rozsyłkę | Zegar rozsyłki to kolumna `notes.feed_seq` replikowanej tabeli, podbijana triggerami na `notes.title/content` (`006_workspace.sql` `notes_feed_au`, `notes_fts_ai/au`). Zapis do tabeli lokalnej, którego triggery piszą tabelę replikowaną, jest odrzucany (`src/addon/storage_sql_exec.rs` `prepare_write` ok. 536) | `note_view` dostaje własne `feed_seq` z lokalnego `note_feed_clock`; triggery FTS i `note_title_norms` przenoszą się z `notes` na `note_view`; czytelnicy rozsyłki (`feed.rs` `reader_stmt`, `fanout_stmt`, `index.rs`) biorą zmiany z obu kolumn (A.3) |
| J7 | Po każdym odtworzonym zapisie replikowanym Core "ponownie pyta addon o dostęp" uczestników otwartych pokojów (§4.8) | Brak takiego wywołania; utratę dostępu wykrywa już tick addonu (`feed.rs` `watch_members`, `lost_access`) | Część **[D3]**: addon woła `collab_revoke` z `watch_members` (zmiana z innego węzła) i synchronicznie z akcji zmiany udostępnień (zmiana lokalna) |
| J8 | `collab_apply` ma tryby `create` i `append` | Treść przepisują także: zmiana nazwy, scalenie i usunięcie tagu (`addons/notes/src/tags.rs` `rewrite_note_stmt`), "Zaktualizuj linki" (N3 D9), zatwierdzenie dyktowania (`ui_dictate.rs` `commit_dictated_content`), zapis edytora (`db.rs` `save_stmts`, LWW R3) | Trzeci tryb `Replace { base_sha256 }` - Core liczy różnicę między markdownem bazowym a nowym i nakłada ją jako zmiany; gdy bieżąca materializacja ma inny skrót, odpowiada `stale` i zadanie czyta notatkę ponownie. Zapis edytora i zatwierdzanie dyktowania przez addon znikają |
| J9 | "Nowa notatka" to szkic (`note_drafts`), wiersz powstaje przy pierwszym zapisie; `note_updates` ma klucz obcy do `notes` | Pierwsza porcja szkicu nie ma wiersza rodzica | `collab_open` i `collab_apply` przyjmują opcjonalne `create_row` (instrukcja `INSERT` do tabeli rodzica z parametrami, przygotowana przez addon); Core wykonuje ją w tej samej transakcji co pierwszy `INSERT OR IGNORE` porcji i odrzuca instrukcję, która nie jest wstawieniem do zadeklarowanego `parent_table` |
| J10 | Konwerter kompilowany także do WASM dla przeglądarki (tryb źródła, import) (§7.2) | - | **[D4]** |
| J11 | ProseMirror i Yjs w `vendor/`, "każda jako jeden plik ESM" (§7.2) | Brak bundlera (`www/package.json` ma tylko `happy-dom`); `vendor/` to ręcznie wgrane pliki (three, noVNC, morphdom, pretext) z `LICENSE`. `y-prosemirror` importuje `yjs`, `lib0` i moduły ProseMirror - dwie kopie `yjs` psują `instanceof` ("Yjs was already imported") | Jeden plik `www/js/vendor/editor/editor-vendor.js` (ProseMirror, `prosemirror-tables`, Yjs, `y-prosemirror`, `y-protocols/awareness`, `lib0`), budowany jednorazowo przez esbuild ze `scripts/vendor-editor/` (`package.json` + `package-lock.json` z dokładnymi wersjami), commitowany razem z `LICENSES.txt` i `VERSIONS.json`. Narzędzia budowania leżą poza `www/` |
| J12 | Pliki silnika wyłączyć z pobierania z wyprzedzeniem albo przyjąć rozmiar (§7.2) | Service worker pobiera z wyprzedzeniem wszystko spod `www/` (już dziś `scalar.standalone.js` 3,5 MB). `build.rs` `collect_wwwroot_files` (ok. 1588) nie pomija `www/node_modules`: lokalny `asset-manifest.js` ma 3352 wpisy `node_modules/happy-dom/...`, a te same pliki trafiają do binarki przez `wwwroot_embed` | Przyjąć ok. 0,5 MB paczki edytora w precache, ładować ją dynamicznym `import()` przy pierwszym montowaniu edytora. Naprawić `collect_wwwroot_files`: pomijać `node_modules` (błąd niezależny od N4, poprawka w P8a) |
| J13 | Zaślepka obrazu zewnętrznego ma "Załaduj" i "Zapisz w notatce" (§7.3) | Po nagłówku `img-src 'self' blob: data:` bezpośrednie załadowanie obcego adresu jest zablokowane przez CSP | Obie akcje idą przez Core: pobranie przez strażnika publicznych adresów `web_research` (`reader.rs`: DNS pinning, rewalidacja przekierowań, limit bajtów, tylko typy obrazów) -> `blob:` (Załaduj, tylko ta karta) albo załącznik (Zapisz w notatce) |
| J14 | Dyktowanie: `AudioCapture` w trybie `transcribe`, Core sam woła STT (§4.7, §7.6) | `AudioCaptureMode` ma tylko `PushToTalk`, `Vad` (`tentaflow-sdk-spec/src/protocol/ui/tokens.rs` ok. 1361). Dyktowanie biegnie przez addon: `document_get` -> `stt_transcribe` -> `commit_dictated_content` do `notes.content`, stan w blobie KV sesji (`addons/notes/src/ui_dictate.rs`, 877 linii) | Dyktowanie jako część `RichEditor` (bez nowego trybu `AudioCapture`): `www/js/lib/mic-capture.js` w przeglądarce, wypowiedź wysyłana istniejącą ścieżką `addon_document_upload`, transkrypcja zamawiana ramką `Transcribe` na kanale pokoju z uchwytem zapisu; Core sprawdza uprawnienia `audio.capture` + `stt`, alias z manifestu, limit częstości, audyt i koszt (jak `host_functions/stt.rs`), kasuje nagranie, odsyła tekst. `ui_dictate.rs` i pola dyktowania w KV znikają (A.6) |
| J15 | Trzy warunki wstępne w synchronizacji (§5.2) | (1) retencja przechwyceń jest (`storage_sql_exec.rs` `prune_ledgered_captures` ok. 1287, N3 D12); (2) paczka nadal liczona tylko w operacjach: `build_push_payload_for_target(&node_id, 128)` (`src/mesh/pipeline.rs:869`, `:4281`) przy `MAX_MSG_BYTES` 16 MiB (`src/mesh/iroh_manager.rs:148`); (3) `PushState.target_cache` (`src/sync/runtime.rs` ok. 127, 1744-1770) to `HashMap` bez usuwania, unieważniany tylko porównaniem epoki | P1: limit bajtów paczki i ograniczenie kesza celów; (1) zamknięte |
| J16 | `007` tworzy `note_versions` (§5.1, §5.4) | Historia w UI to N8; nikt w N4 jej nie czyta | **[D5]** |
| J17 | Dialekt §7.3: osadzenia `![[Tytuł]]`, wzmianki `@osoba`, przypisy, atrybuty `{size=l}` | - | Konwerter i schemat znają całą składnię (warunek bezstratności). W N4 osadzenie rysuje się jako karta linku (tytuł rozwiązany jak wiki-link, bez treści cudzej notatki), wzmianka jako atom z dosłownym tekstem; transkluzja i wybór osoby w N8 |
| J18 | N3 D14: przeciąganie notatki na folder i tag "z edytorem w N4" | Wiersz N4 w §11 tego nie wymienia | Poza N4 (osobne S10 w SDK po N4); przyjęte domyślnie, do potwierdzenia przy D |
| J19 | `tf-rich-editor` jak inne komponenty `tf-*` | Komponenty używają shadow DOM (`tf-code-editor.js:1346` `attachShadow`); zaznaczenie ProseMirror wewnątrz shadow root jest zawodne w Firefox i Safari | `tf-rich-editor` renderuje do light DOM; style w `www/css/controls.css` (zasada nr 7) z prefiksem klasy komponentu. Sprawdzenie w P0 (K12) |
| J20 | Tytuł jest częścią dokumentu (§5.2) | Tytuł to osobne pole z LWW i aliasem przy zmianie (`db.rs` `save_stmts`), `note_title_norms` z triggera na `notes.title` | `Y.Text` `title` w tym samym dokumencie; alias dawnego tytułu wstawia tick addonu, gdy materializacja zmieni tytuł (`INSERT OR IGNORE`, ten sam klucz na każdym węźle) |
| J21 | Scalony stan w tabeli `__tentaflow_*` (§5.2) | Autoryzator odrzuca zapisy addonu do `__tentaflow_*` (test `writes_to_internal_tables_are_blocked_on_every_path`); Core pisze własnym połączeniem do puli addonu | `__tentaflow_collab_state(doc_id, state, upto_rowid, schema)` i `__tentaflow_collab_clients(doc_id, client_id, user_id, issued_ms)`. Dodatkowo autoryzator odrzuca instrukcje addonu piszące tabele zadeklarowane w `[[collab_store]]` (porcje, widok, załączniki) - pisze je wyłącznie Core |
| J22 | Pierwsza porcja: "stały identyfikator klienta" (§5.2) | Yjs zakłada, że para (klient, zegar) jest unikalna. Dwa węzły z różnym markdownem tej samej notatki w chwili migracji (zapis N3 w drodze) wygenerowałyby różne struktury pod tym samym identyfikatorem - uszkodzenie dokumentu, nie duplikat | **[D2]** |
| J23 | Przełączenie notatki < 50 ms z pamięci, < 150 ms p95 na zimno (§3) | Właściciel w N3a ustawił wyżej poprzeczkę: wynik akcji w klatce po kliknięciu, `open_from_list` p95 ≤ 20 ms (zmierzone 19,4-19,8 ms, zapas 0,2-0,6 ms) | Dla notatki typowej (do 5 000 słów) obowiązuje poprzeczka N3a: stan dokumentu wychodzi z `collab_open` przed potwierdzeniem akcji (A.4); notatki długie mierzone osobno z budżetem §3. Ryzyko E2 |
| J24 | Porcje w rejestrze | Parametry binarne przechwyceń trafiają do rejestru w postaci `{"$bytes": base64}` (`storage_sql_exec.rs` `json_to_sqlite_value`) - ok. +33% | Przyjęte; paczkowanie 300 ms / 64 KiB ogranicza liczbę wierszy, nie narzut |
| J25 | Tryb z węzłem nadrzędnym SQL (§4.8, N4b) | `host_functions/sql.rs` `central_storage_target` (ok. 661) kieruje SQL instancji do innego węzła | W N4 `collab_open` dla takiej instancji odmawia kodem `collab_remote_storage`; rozpisanie w N4b |

## A.1 Stan wyjściowy Notatek (po N3/N3a)

- Migracje `001`-`006`; `006_workspace.sql` dodała kolumny LWW (`title_ms/_by`, `content_ms/_by`, ...), `feed_seq`,
  `purged_at`, foldery, tabele lokalne (`[[local_table]]` w `manifest.toml`: `note_tags`, `note_wikilinks`,
  `note_title_norms`, `note_fts`, `note_fts_keys`, `note_feed_*`, `note_drafts`, `note_node`) i triggery zegara, FTS
  oraz nagrobka.
- Treść: `notes.title` + `notes.content` (markdown), zapis przez `db.rs` `save_stmts` (LWW w `SET`, R3 z N3),
  edytor to `Textarea` z `Debounce` 300 ms (`ui_workspace.rs` `save_handlers`, `save_note`).
- Czytelnicy treści (do przepięcia na `note_view`): `blocks.rs`, `db.rs`, `feed.rs`, `index.rs`, `tags.rs`, `fts.rs`,
  `ui_graph.rs`, `ui_links.rs`, `ui_search.rs`, `wikilinks.rs`, `search.rs`, `ui_workspace.rs`, `ui_dictate.rs`,
  `analysis.rs` (żyje do `008`).
- Replikacja: każda instrukcja DML addonu przechwycona (`exec_for_addon`, `transaction_for_addon`) i odtwarzana
  (`apply_replicated_write`); `INSERT OR IGNORE` z 0 wierszy na replice to brak operacji; `schema_pending` dla
  brakującej tabeli; tabele lokalne nieprzechwytywane; zapis lokalny z triggerem piszącym replikowaną - odmowa.
- W workspace nie ma żadnego parsera markdown ani crate'u różnic (`comrak` tylko przechodnio przez `tracel-mlir`).

## A.2 Biblioteki, wersje, licencje

| Biblioteka | Wersja (2026-12-12) | Licencja | Gdzie |
|---|---|---|---|
| `yrs` | 0.28.2, cechy domyślne puste (`sync`, `weak` opcjonalne) | MIT | root `Cargo.toml`, pin dokładny `=0.28.2`: kodowanie pierwszej porcji jest trwałym kontraktem (A.3) |
| zależności `yrs` | `arc-swap` 1.9, `dashmap` 6.2, `thiserror` 2, `smallvec` 1.16, `fastrand` 2, `serde_json` | MIT/Apache | workspace ma `arc-swap` 1.7.1 (yrs wymaga ^1.9 - podnieść w korzeniu), `smallvec` 1.15.2 (wymaga ^1.16 - podnieść), reszta zgodna; sprawdzić `cargo tree -d` w P2 |
| `pulldown-cmark` | 0.13.6 | MIT | parser w konwerterze - **[D6]** |
| `yjs` | 13.6.33 | MIT | paczka edytora |
| `y-prosemirror` | 1.3.7 (peer: `yjs` ^13.5.38, `prosemirror-*`, `y-protocols` ^1.0.1; dep `lib0` ^0.2.109) | MIT | paczka edytora |
| `y-protocols` | 1.0.7 (tylko `awareness`) | MIT | paczka edytora |
| `lib0` | 0.2.121 | MIT | paczka edytora |
| `prosemirror-model/state/view` | 1.25.13 / 1.4.4 / 1.44.3 (+ `transform`, `commands`, `keymap`, `history` nieużywany, `inputrules`, `schema-list`, `dropcursor`, `gapcursor`) | MIT | paczka edytora |
| `prosemirror-tables` | 1.8.5 | MIT | paczka edytora |
| `esbuild` | 0.28.2 | MIT | tylko `scripts/vendor-editor/`, nie trafia do `www/` |

Zgodność formatu: Yjs i yrs dzielą kodowanie porcji v1 (`encodeStateAsUpdate` / `encode_state_as_update_v1`) i
wektor stanu; identyfikator klienta jest 53-bitowy po obu stronach (`yrs` `ClientID::new` maskuje do 53 bitów).
Kodowania v2 nie używamy. `yrs` ma `sync::Awareness` i protokół synchronizacji, ale ich ramek (lib0) nie
wystawiamy na drut (J2). Wszystko MIT - zgodne z licencją projektu; `LICENSES.txt` w `www/js/vendor/editor/`
zbiera teksty licencji wszystkich pakietów paczki.

## A.3 Migracja `007` i tabela lokalna `note_view`

### A.3.1 Plik `addons/notes/migrations/007_collab.sql` (szkic)

Addytywna i deterministyczna (R5 z N3): stałe w pliku, kolejność po `id`, bez czasu i losowości. Nie przebudowuje
`notes`; `title` / `content` i stemple LWW zostają do migracji, która je usunie, gdy wszystkie węzły mają porcje
początkowe (§5.4). Kształt `note_view` z J5/D3 wariant a.

```sql
-- Porcje dokumentu współedycji. Pisze wyłącznie Core (J21); wiersze tylko
-- przybywają (INSERT OR IGNORE), id = hex(sha256(data)).
CREATE TABLE IF NOT EXISTS note_updates (
  id             TEXT PRIMARY KEY,
  note_id        TEXT NOT NULL REFERENCES notes(id),
  kind           INTEGER NOT NULL CHECK (kind IN (0, 1, 2)), -- 0 początkowa, 1 edycja, 2 zapis bez klienta
  data           BLOB NOT NULL,                              -- porcja Yjs v1 ("update" to słowo kluczowe SQL)
  author_user_id TEXT NOT NULL,
  node_id        TEXT NOT NULL,                              -- '' dla porcji początkowej (identyczna na każdym węźle)
  created_at     INTEGER NOT NULL                            -- porcja początkowa: notes.created_at
);
CREATE INDEX IF NOT EXISTS ix_note_updates_note ON note_updates(note_id);

-- Załączniki notatki (metadane). Pisze wyłącznie Core po decyzji uchwytu zapisu.
CREATE TABLE IF NOT EXISTS attachments (
  id             TEXT PRIMARY KEY,          -- hex(sha256(note_id 0x1f sha256)): ten sam obraz w dwóch notatkach = dwa wiersze, ACL po notatce
  note_id        TEXT NOT NULL REFERENCES notes(id),
  sha256         TEXT NOT NULL,
  mime           TEXT NOT NULL,
  size           INTEGER NOT NULL,
  width          INTEGER,
  height         INTEGER,
  name           TEXT NOT NULL DEFAULT '',
  author_user_id TEXT NOT NULL,
  created_at     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_attachments_note ON attachments(note_id);

-- Tylko przy D1 = a: bajty w porcjach po 256 KiB, adresowane treścią.
CREATE TABLE IF NOT EXISTS attachment_chunks (
  sha256 TEXT NOT NULL,
  idx    INTEGER NOT NULL,
  data   BLOB NOT NULL,
  PRIMARY KEY (sha256, idx)
);

-- Materializacja dokumentu, lokalna dla węzła ([[local_table]]).
CREATE TABLE IF NOT EXISTS note_view (
  note_id        TEXT PRIMARY KEY,
  title          TEXT NOT NULL DEFAULT '',
  content        TEXT NOT NULL DEFAULT '',   -- markdown kanoniczny
  content_state  BLOB,                       -- wektor stanu zmaterializowanego dokumentu; NULL = jeszcze tekst sprzed N4
  content_sha256 TEXT NOT NULL DEFAULT '',
  word_count     INTEGER NOT NULL DEFAULT 0,
  schema_version INTEGER NOT NULL DEFAULT 0, -- 0 = wypełnione z notes.content przez 007
  materialized_ms INTEGER NOT NULL DEFAULT 0,
  feed_seq       INTEGER NOT NULL DEFAULT 0  -- pisane wyłącznie triggerem
);
CREATE INDEX IF NOT EXISTS ix_note_view_feed_seq ON note_view(feed_seq);

-- Wypełnienie przed triggerami (nie rusza zegara): lista, FTS i wiki-linki
-- działają od razu, zanim Core zbuduje porcje początkowe.
INSERT INTO note_view (note_id, title, content)
SELECT id, title, content FROM notes WHERE purged_at IS NULL ORDER BY id;

-- FTS i normy tytułu przechodzą z notes na note_view (J6).
DROP TRIGGER IF EXISTS notes_fts_ai;
DROP TRIGGER IF EXISTS notes_fts_au;
-- note_view_fts_ai / note_view_fts_au: te same wyrażenia co w 006 (transliteracja
-- ł, ø, ß, ...), źródłem title/content z note_view; wiersz tylko dla notatki,
-- której notes.deleted_at IS NULL AND notes.purged_at IS NULL.
-- notes_fts_trash: AFTER UPDATE OF deleted_at, purged_at ON notes - usuwa albo
-- odtwarza wiersz FTS z note_view (zapis replikowany może pisać lokalne).
-- note_view_feed_au: AFTER UPDATE OF title, content ON note_view WHEN zmiana -
-- podbija note_feed_clock i note_view.feed_seq (lokalne -> lokalne).
-- note_view_title_norms: zastępuje trigger normy tytułu z 006.
-- notes_collab_purged: AFTER UPDATE OF purged_at ON notes - DELETE note_updates,
-- attachments (i attachment_chunks bez innych odwołań), note_view tej notatki.
-- Kosz nie usuwa porcji: przywrócenie wraca do pełnej historii.
```

Uwagi:
- `REFERENCES notes(id)`: porcja replikowana, która dotrze przed wierszem notatki, czeka jak w §5.2 (klucz obcy,
  `storage_sql_exec.rs` mapowanie błędu FK na lukę kolejności) - do potwierdzenia testem w P6, bo dotąd żadna tabela
  addonu nie miała klucza obcego do `notes` przy replikacji.
- Manifest: `[[local_table]] name = "note_view"` oraz nowa sekcja (J4, J21):

```toml
[[collab_store]]
name = "notes"
parent_table = "notes"            # klucz dokumentu = notes.id; create_row tylko tu (J9)
updates_table = "note_updates"
view_table = "note_view"          # D3 a: pisze Core
attachments_table = "attachments"
attachment_chunks_table = "attachment_chunks"   # D1 a
legacy_title_column = "title"     # źródło porcji początkowej
legacy_content_column = "content"
stt_alias = "notes-stt"           # dyktowanie przez Core (J14); alias musi być zadeklarowany przez addon
```

  Core sprawdza przy włączeniu addonu kształt kolumn każdej zadeklarowanej tabeli (nazwy, typy, klucze) i odmawia
  włączenia przy niezgodności, tak jak dla `[[local_table]]`. Nowe uprawnienie manifestu `collab`.

### A.3.2 Deterministyczna pierwsza porcja

Migracja SQL nie umie zbudować dokumentu Yjs, więc wypełnienie robi Core (zasada z §5.4: "uzupełnienia, których
nie da się wyrazić w SQL, wykonuje kod porcjami i idempotentnie"):

1. Po migracji i przy każdym starcie instancji z `[[collab_store]]` Core przechodzi notatki bez porcji
   początkowej: `SELECT id, title, content, owner_user_id, created_at FROM notes n WHERE purged_at IS NULL AND NOT
   EXISTS (SELECT 1 FROM note_updates u WHERE u.note_id = n.id AND u.kind = 0) ORDER BY id LIMIT 64`, porcjami, w
   tle (nie na ścieżce akcji).
2. Dla każdej notatki: `md = content` dokładnie tak, jak leży w bazie węzła; `client_id = 1 + (u64_be(sha256(
   "tentaflow.notes.init.v1" 0x1f note_id 0x1f sha256(title 0x1f md))[0..8]) & (2^53 - 2))` - wariant D2 a.
   Identyfikator zależy od treści, więc ten sam identyfikator zawsze oznacza te same struktury.
3. Dokument budowany w JEDNEJ transakcji `yrs` na `Doc::with_options(Options { client_id, .. })`, w ustalonej
   kolejności: mapa `meta` (`schema` = 1), `Y.Text` `title`, `Y.XmlFragment` `body` z bloków konwertera; atrybuty
   elementów i formatowanie tekstu wstawiane w kolejności posortowanych kluczy (iteracja `HashMap` dałaby inną
   kolejność struktur w każdym procesie). Wynik: `encode_state_as_update_v1(&StateVector::default())`.
4. Wiersz: `id = hex(sha256(data))`, `kind = 0`, `author_user_id = owner_user_id`, `node_id = ''`,
   `created_at = notes.created_at`; `INSERT OR IGNORE` ścieżką `exec_for_addon` (przechwycony, replikowany). Ten sam
   wiersz z drugiego węzła to `INSERT OR IGNORE` z 0 wierszy - brak operacji (N3 H17).
5. Po zapisie materializator przelicza `note_view` z dokumentu (normalizuje markdown do postaci kanonicznej, D7).

Gwarancje i testy (zasada 10: integralność danych, kontrakt trwały):
- `init_update_is_byte_identical`: ta sama `(note_id, title, md)` w dwóch osobnych procesach daje te same bajty;
  złoty wektor trzech notatek w `tentaflow-richdoc/tests/golden/` - zmiana wersji `yrs` albo konwertera, która
  zmienia bajty, łamie test głośno (stąd pin `=0.28.2` i `v1` w etykiecie identyfikatora).
- `migration_007_on_two_nodes_yields_one_init`: dwie bazy addonu z tymi samymi notatkami (prawdziwe migracje,
  `src/testdb.rs`), wypełnienie na obu, wymiana przechwyceń przez `apply_replicated_write` -> po jednej porcji
  `kind = 0` na notatkę, materializacja bez zdublowanego tekstu.
- `divergent_init_never_corrupts` (wariant D2 a): różny markdown na dwóch węzłach -> dwie porcje pod różnymi
  identyfikatorami, dokument się scala (oba teksty widoczne), detektor zapisuje liczbę takich notatek w logu
  (identyfikatory, bez treści).

## A.4 Pokój w Core

Moduł `tentaflow-core/src/collab/`:

| Plik | Odpowiedzialność |
|---|---|
| `mod.rs` | `CollabService` (globalny), klucz pokoju `(org_id, addon_instance_id, doc_id)`, rejestr pokojów, limit otwartych pokojów na instancję, zwalnianie pokoju 5 min bez uczestników |
| `store.rs` | wczytanie: `__tentaflow_collab_state` + porcje z `rowid > upto_rowid`; utrwalanie paczek (`exec_for_addon`, `INSERT OR IGNORE`, `actor_user_id` = autor); zapis scalonego stanu co 5 s pracy i przy zwolnieniu pokoju; wypełnienie porcji początkowych (A.3.2) |
| `room.rs` | `yrs::Doc` pokoju, uczestnicy (`Participant::Local(handle)`; wariant zdalny dochodzi w N4b), bufory utrwalania per autor, zegary bezczynności |
| `handles.rs` | uchwyt `{id: u64 losowy, user_id, connection_id, doc, access, client_id}`; rejestr `__tentaflow_collab_clients`; zamknięcie przy rozłączeniu, `collab_revoke`, zwolnieniu pokoju |
| `validate.rs` | dekodowanie porcji, kontrola identyfikatora klienta, limity |
| `materialize.rs` | dokument -> model konwertera -> markdown, tytuł, liczba słów, skrót; zapis `note_view` |
| `presence.rs` | obecność w pamięci, wygaśnięcie 30 s, tożsamość i kolor z sesji |
| `attachments.rs` | wysyłka i odczyt załączników po uchwycie (A.5) |
| `dictation.rs` | ramka `Transcribe` -> STT (A.6) |
| `hooks.rs` | zaczepy po zapisie lokalnym i po `apply_replicated_write` na tabeli `updates_table` |

Plus `src/addon/host_functions/collab.rs`, `src/dispatch/collab.rs`, gałąź `CollabCbor` w `ws_binary.rs` obok
`UiChannelCbor`, parsowanie i walidacja `[[collab_store]]` w `src/addon/lifecycle.rs` (manifest), reguła
autoryzatora z J21 w `storage_sql_exec.rs` `prepare_write`.

### A.4.1 Host functions (CBOR, klucze liczbowe, typy w `tentaflow-sdk-spec/src/protocol/collab.rs`)

Nowe funkcje hosta nie podbijają `ADDON_WIRE_REV` (reguła w `tentaflow-sdk-spec/src/lib.rs`).

| Funkcja | Wejście | Wyjście | Zasady |
|---|---|---|---|
| `collab_open_v1` | `{0: doc_id, 1: access (CollabAccess: Read=0, Write=1), 2?: create_row {0: sql, 1: params}}` | `{0: handle u64, 1: client_id u64}` | tylko z wywołania UI ze stemplem (`UiCallStamp.connection_id`), nigdy z ticku, tła ani instancji usługowej; uprawnienie `collab`; uchwyt związany z (użytkownik z kontekstu, połączenie, dokument, dostęp); Core od razu kolejkuje ramkę `Hello` (A.4.3) |
| `collab_apply_v1` | `{0: doc_id, 1: content (union: Markdown{1: text} / Update{1: bstr}), 2: mode (CollabApplyMode: Create=0, Append=1, Replace=2), 3?: base_sha256, 4?: create_row}` | `{0: status (CollabApplyStatus: Applied=0, Stale=1, Unchanged=2), 1: content_sha256}` | zapis bez klienta (bloki flow, narzędzia, zadania tagów, import); identyfikator klienta Core na wywołanie; `kind = 2`; autor = użytkownik kontekstu; limit 1 MiB markdownu |
| `collab_revoke_v1` | `{0: doc_id, 1?: user_id}` (brak = wszyscy) | `{0: closed u32}` | zamyka uchwyty od razu, ramka `Closed{Revoked}` |

Addon nie ma funkcji odczytu dokumentu: materializację czyta zwykłym SQL z `note_view`.

### A.4.2 Ramki `CollabFrame` (unia, numery w `wire-numbers.lock`)

Przeglądarka -> Core (`CollabCbor`): `Join{1: handle, 2: state_vector bstr, 3?: prior_client_id}` (krok 1;
`prior_client_id` przyjęty, gdy rejestr klientów wskazuje tego samego użytkownika i dokument - niewysłane zmiany
sprzed zerwania połączenia nie zostaną odrzucone), `Update{1: handle, 2: seq u64, 3: data bstr}`,
`Presence{1: handle, 2: clock u32, 3?: anchor bstr, 4?: head bstr}` (pozycje względne Yjs, zakodowane binarnie),
`Leave{1: handle}`, `Flush{1: handle}` (`Mod+S`, N3 D19), `ApplyMarkdown{1: handle, 2: text, 3: base_sha256}`
(tryb źródła, D4 a), `Transcribe{1: handle, 2: upload_ref, 3: seq, 4: final bool}` (A.6),
`Part{1: msg u32, 2: index u16, 3: total u16, 4: data bstr}`.

Core -> przeglądarka (`CollabEnvelope`): `Hello{1: handle, 2: doc_id, 3: access, 4: client_id, 5: state_vector,
6?: state bstr}`, `Update{1: handle, 2: data}` (krok 2 i zmiany innych), `Saved{1: handle, 2: upto_seq}`,
`Presence{1: handle, 2: entries [{1: client_id, 2: user_id, 3: name, 4: tone u8, 5: clock, 6?: anchor, 7?: head}]}`,
`PresenceGone{1: handle, 2: client_ids}`, `Transcript{1: handle, 2: seq, 3: text, 4: final}`,
`Closed{1: handle, 2: reason (CollabCloseReason: Revoked=0, Expired=1, NotFound=2, TooLarge=3, Invalid=4,
RemoteStorage=5)}`, `Resync{1: handle}`, `Part{...}`.

Ramka do 256 KiB; większa wiadomość idzie jako `Part` (składanie z limitem 8 MiB oczekujących bajtów na uchwyt).
Dekoder dla przeglądarki w `tentaflow-protocol-wasm` (wzór `ui_plan.rs`: liczby -> nazwy). Złoty wektor ramek w
`TentaFlow.Sdk.Tests/golden/vectors.txt` (generowany, nie edytowany ręcznie).

### A.4.3 Przebieg

- **Otwarcie** (w akcji `open_note`, budżet N3a): `collab_open` -> pokój z pamięci albo wczytany (scalony stan +
  porcje po `upto_rowid`) -> uchwyt -> `Hello` do `CollabOutbox` połączenia, ze stanem pełnym gdy mieści się w
  jednej ramce (typowa notatka), inaczej tylko wektor stanu. `Hello` wychodzi przed potwierdzeniem akcji, więc
  dokument zwykle jest w magazynie przeglądarki, zanim komponent się zamontuje; komponent toleruje obie kolejności.
- **Uzgodnienie**: przeglądarka zawsze odpowiada `Join` (wektor stanu); Core odsyła różnicę i ewentualnie żąda
  brakujących zmian klienta. Po ponownym połączeniu: nowy `collab_open` (uchwyt jest związany z połączeniem) i
  `Join` z `prior_client_id`.
- **Porcja od klienta**: uchwyt `Write`; dekodowanie `Update::decode_v1`; wszystkie WSTAWIANE struktury spod
  `client_id` uchwytu (zbiór usunięć może wskazywać cudze struktury - to normalne usuwanie); rozmiar po złożeniu
  ≤ 4 MiB; oczekujące na brakujących poprzedników ≤ 1 MiB na pokój, inaczej `Resync`. Zastosowanie w pokoju,
  rozesłanie do pozostałych uchwytów pokoju, dopisanie do bufora autora.
- **Utrwalanie**: paczka na autora co 300 ms od pierwszej niezapisanej zmiany albo przy 64 KiB; porcje scalane
  (`Update::merge_updates`), `id = sha256`, `INSERT OR IGNORE` przez `exec_for_addon` w `spawn_blocking`; potem
  `Saved` do uchwytów autora -> "Zapisano". Zaczep po własnym zapisie Core nie zasila pokoju ponownie.
- **Zasilanie z rejestru**: `hooks.rs` po `apply_replicated_write` na `updates_table` podaje porcję otwartemu
  pokojowi (zmiany z innego węzła widać na żywo z opóźnieniem synchronizacji, bez kursorów) i oznacza dokument do
  materializacji. Pokój nie dowiaduje się o porcji później niż baza.
- **Materializacja**: po 2 s bezczynności otwartego pokoju, przy jego zwolnieniu, po porcjach z rejestru bez pokoju
  (zbiorczo, 1 s) i po wypełnieniu porcji początkowych. Skrót bez zmian = brak zapisu. Zapis `UPDATE note_view`
  (lokalny, nieprzechwytywany; triggery FTS/zegara/norm tytułu), potem zdarzenie `collab.materialized` z listą
  `doc_id` do `on_event` addonu (D3 a) - podpowiedź dla natychmiastowej rozsyłki i indeksowania; poprawność nie
  zależy od niego, bo tick i tak przetwarza zmiany po `note_view.feed_seq`.
- **Obecność**: `Presence` od klienta ma tylko zegar i pozycje; Core dokłada identyfikator klienta, użytkownika,
  nazwę i ton koloru (z sesji); wygasa po 30 s bez odświeżenia (klient odświeża co 15 s), znika przy zamknięciu
  uchwytu. Nigdy nie trafia do bazy.
- **Kolejka połączenia**: `CollabOutbox` (np. 256 ramek / 4 MiB); przepełnienie -> porzucenie zaległości, `Resync`
  dla każdego uchwytu połączenia.

### A.4.4 Co N4 zostawia gotowe dla N4b

Pokój ma abstrakcję uczestnika (lokalny uchwyt teraz, pokój zdalny później); identyfikatory klientów losowe
53-bitowe ze sprawdzeniem kolizji z wektorem stanu dokumentu, więc unikalne także między węzłami; obecność niesie
`client_id` i będzie nieść `node_id`; utrwalanie idempotentne po skrócie treści; porcje z rejestru już zasilają
pokój. N4b dopisuje: rodzaj kanału UFP/2 z własnym odbiorcą, ogłaszanie pokojów, uzgadnianie pokój-pokój, obecność
między węzłami, tryb z węzłem nadrzędnym SQL (J25). Numery `CollabFrame` są dopisywane, nie przenumerowywane.

### A.4.5 Testy Core (zasada 10)

Bezpieczeństwo: porcja od uchwytu `Read` odrzucona; porcja ze wstawieniem spod cudzego identyfikatora klienta
odrzucona; `collab_open` spoza wywołania UI odrzucone; `collab_revoke` zamyka uchwyt przy otwartym pokoju; addon nie
zapisze tabeli z `[[collab_store]]` (żadną z czterech ścieżek, wzór testu `__tentaflow_*`). Kontrakt: złote wektory
`CollabFrame`; podział na `Part` i składanie z limitem. Algorytm: zbieżność dokumentu przy losowej kolejności i
powtórzeniach porcji (Core + porcje z rejestru); awaria w oknie paczki - tekst widziany przez innych utrwala każdy
uczestniczący pokój (jeden węzeł: zamknięcie pokoju przed upływem 300 ms nie gubi tekstu).

## A.5 Konwerter `tentaflow-richdoc`

Nowy członek workspace w korzeniu (`tentaflow-richdoc/`), czysty Rust bez tokio i bez systemu plików (zgodny z WASM,
choć w N4 kompilowany tylko do Core, D4). Zależności przez `workspace = true`; `python3
scripts/check-cargo-workspace.py` musi przejść.

- `model.rs` - ścisły model dokumentu: bloki (akapit, nagłówek 1-3, cytat, blok kodu z językiem, listy punktowana /
  numerowana / zadań z elementami, tabela GFM z wyrównaniem kolumn, linia, blok wyróżniony, obraz `att:` z
  szerokością i podpisem, osadzenie `![[...]]`, przypis - definicja, blok surowy) i elementy w linii (tekst ze
  znakami: pogrubienie, kursywa, podkreślenie, przekreślenie, wyróżnienie `==`, kod, link, rozmiar, kolor;
  wiki-link, tag, wzmianka, odwołanie do przypisu, twarde złamanie). Wartości rozmiaru i koloru tylko ze skali
  systemu projektowego.
- `markdown.rs` - `parse(&str) -> Doc` (`pulldown-cmark` z tabelami, listami zadań, przekreśleniem, przypisami +
  własne rozszerzenia w linii: `==`, `{size=..}`, `{color=..}`, `{width=..}`, `[[...]]`, `![[...]]`, `#tag`,
  `@osoba`; nieznana składnia blokowa -> blok surowy z oryginalnym tekstem) i `serialize(&Doc) -> String` w postaci
  kanonicznej. Parser `#tag` i `[[...]]` zgodny z `addons/notes/src/markup.rs` (te same przypadki testowe).
- `ydoc.rs` - `to_ydoc(&Doc, txn)` (deterministycznie, A.3.2) i `from_ydoc(&Doc) -> Doc` w układzie, którego używa
  `y-prosemirror`: element XML o nazwie typu węzła ProseMirror, atrybuty węzła jako atrybuty elementu, znaki jako
  atrybuty formatowania tekstu (nazwa znaku -> obiekt atrybutów znaku). Dokładny układ, w tym znaki tego samego
  typu nakładające się (linki), ustala P0 (K1, K7).
- `diff.rs` - `apply_markdown(txn, base, new)` dla `Append` i `Replace`: różnica po blokach (LCS skrótów bloków),
  w zmienionym bloku różnica znakowa (Myers, własna implementacja, bez nowej zależności), nakładana jako zwykłe
  wstawienia i usunięcia, więc równoległe pisanie innych osób zostaje.
- `schema.rs` - `schema_spec()`: lista typów węzłów, znaków, atrybutów i wartości domyślnych. `tentaflow-core/build.rs`
  zapisuje z niej `www/js/generated/richdoc-schema.js` (deterministycznie, `write_if_changed`); schemat ProseMirror
  w przeglądarce powstaje z tego pliku, więc nie ma dwóch definicji, które mogłyby się rozjechać.
- `text.rs` - tytuł, zwykły tekst do FTS, liczba słów.

Testy (zasada 10, kontrakt trwały i krytyczny algorytm):
- `corpus_round_trip`: korpus `tentaflow-richdoc/tests/corpus/*.md` (każda konstrukcja dialektu, polskie znaki,
  zagnieżdżenia, tabele z `|` w komórkach, kod z backtickami, nieznana składnia, przypadki patologiczne
  `markup.rs`) - `serialize(parse(md)) == md` bajt w bajt dla plików w postaci kanonicznej; dla plików
  niekanonicznych `parse(serialize(parse(md))) == parse(md)` i druga serializacja stabilna (D7).
- `ydoc_round_trip`: `from_ydoc(to_ydoc(d)) == d` dla całego korpusu.
- złote bajty porcji początkowej (A.3.2).
- `diff_preserves_concurrent_edit`: `Replace` na dokumencie, w którym ktoś równolegle dopisał tekst, zostawia
  dopisek.

## A.6 Przeglądarka

### A.6.1 Paczka i struktura

- `scripts/vendor-editor/{package.json,package-lock.json,entry.mjs,build.mjs}` -> `www/js/vendor/editor/
  editor-vendor.js` (ESM, jeden plik, bez `eval`), `LICENSES.txt`, `VERSIONS.json`. Właściciel aktualizacji: osoba
  prowadząca Notatki; aktualizacja = zmiana `package.json`, przebudowa, testy P9.
- `www/js/lib/collab/collab-client.js` - ramki, składanie `Part`, uchwyty, `Join` po `Hello`, ponowne połączenie,
  `Resync`, stan "Zapisano / Zapisywanie / Offline - zmiany czekają w tej karcie".
- `www/js/lib/collab/doc-store.js` - `Map<note_id, {ydoc, awareness, handle, clientId, pending}>` poza drzewem
  komponentów, tylko w pamięci karty (D3); `beforeunload` ostrzega przy niezapisanych zmianach.
- `www/js/lib/collab/presence.js` - most między ramkami `Presence` a obiektem `Awareness` z `y-protocols`, z którego
  korzysta `yCursorPlugin` (stan zdalny wstawiany do `awareness.states` + zdarzenie `change`).
- `www/js/components/tf-rich-editor.js` (light DOM, J19) + `www/js/lib/editor/{schema,keymap,input-rules,toolbar,
  tables,images,slash-menu,paste,modes,dictation,wikilinks}.js`; style w `www/css/controls.css`.
- `www/js/sdk-runtime/specialized-rich-editor-renderer.js` - renderer `RichEditor` (0x0613), rejestracja w
  `bootstrap.js`, zbiory kluczy w `renderer-field-keys-parity.test.js`.

### A.6.2 Komponent `RichEditor` (0x0613, katalog §8)

Pola (klucze liczbowe w kolejności): `doc_path` (ścieżka stanu, w której addon kładzie `{note_id, handle}`),
`read_only` (BindRef), `placeholder` (i18n), `toolbar` (bool), `mode_path` (`__ui`: wizualny / źródło / czytanie),
`status_path` (`__ui`: stan zapisu dla paska stanu), `dictation` (bool - addon włącza, gdy alias STT jest podpięty),
`link_action` (akcja otwarcia wiki-linku w nowej karcie, istniejąca z N3), `link_collection` (kolekcja i pole
tytułu do podpowiedzi `[[` liczonych lokalnie). Nowy komponent to dodatek addon -> Core, bez podbijania
`ADDON_WIRE_REV`.

### A.6.3 Edytor

- Wiązanie `ySyncPlugin(ydoc.getXmlFragment('body'))`, `yCursorPlugin(awareness)`, `yUndoPlugin` (cofanie tylko
  własnych zmian); tytuł jako jednowierszowy edytor związany z `Y.Text` `title`. Każdy znak to lokalna zmiana Yjs
  wysłana ramką `Update` - nic nie przechodzi przez addon ani nie czeka na sieć.
- Pasek §7.4 (jeden wiersz, przyklejony): cofnij / ponów, styl akapitu, rozmiar, B / I / U, listy, link, obraz,
  tabela, dyktowanie, "więcej"; menu `/` i pasek kontekstowy zaznaczenia; skróty markdownu jako reguły wejścia.
- Tabele (`prosemirror-tables`): wstawianie siatką, `Tab` dopisuje wiersz, uchwyty wierszy i kolumn, wyrównanie,
  wklejanie z arkusza (HTML tabeli przez białą listę). Przeciąganie kolejności wierszy - jeśli P0 pokaże, że
  `prosemirror-tables` tego nie ma, odkładamy do N8 (bez własnej implementacji w N4).
- Wklejany HTML: `DOMParser` ProseMirror ze schematu (biała lista), reszta jako tekst. Wklejony markdown (tekst z
  rozpoznanymi blokami) idzie przez Core (`ApplyMarkdown` w miejscu kursora) - D4 a.
- Tryb źródła: `tf-code-editor` (markdown) na lokalnej kopii; wyjście -> `ApplyMarkdown{base_sha256}`; przy innych
  osobach w notatce tylko do odczytu. Tryb czytania: renderer HTML z modelu, wiki-linki klikalne.
- Obrazy: wklejenie, przeciągnięcie, przycisk -> wysyłka kawałkami 512 KiB (istniejąca ścieżka
  `addon_document_upload` z uchwytem zapisu zamiast samego panelu) -> Core zapisuje `attachments` (+ kawałki przy D1
  a) -> węzeł `image{src: att:<id>}`. Postęp w miejscu wstawienia (dekoracja, nie treść dokumentu). Odczyt: Core
  wybija uprawnienie odczytu `(użytkownik, dokument, załącznik, ważność)` z uchwytu `Read`/`Write`; bajty przez
  uogólniony `www/js/lib/project-attachment-worker.js` albo `blob:`; kesz obrazów w pamięci karty.
- Obrazy zewnętrzne: węzeł obrazu z adresem `http(s)` rysuje zaślepkę z "Załaduj" i "Zapisz w notatce" (J13).

### A.6.4 Reguła obrazów zewnętrznych i `img-src` (D10 planu)

- `src/api/dashboard/server.rs` ok. 546: CSP HTML dostaje `img-src 'self' blob: data:` (obok istniejących
  `frame-ancestors`, `base-uri`, `object-src`).
- Przegląd użyć przed włączeniem (P5): `www/js/sdk-runtime/data-markdown-renderer.js` ok. 287-294 (dziś ładuje każdy
  `http(s)` - zaślepka), `www/js/lib/md-lite.js`, `tf-avatar.js` (`src` wstawiany przez `innerHTML` - przy okazji
  zamienić na przypisanie właściwości), `tf-mime-output.js` (`data:`), `tf-live-camera-tile.js` (podpisane adresy
  `/frames/...`; sprawdzić, czy kafelek kamery z innego węzła nie dostaje adresu cudzego originu), `ml-studio.js`,
  `dashboard.js`, `app.js`, iframy `tf-addon-ui-frame` (`srcdoc` dziedziczy CSP rodzica), loga katalogu usług.
- Test (zasada 10, bezpieczeństwo): notatka z obrazem zewnętrznym nie generuje żądania do obcego hosta w edytorze,
  trybie czytania, wynikach wyszukiwania, przypisach i rendererze `Markdown`; nagłówek CSP obecny.

### A.6.5 Dyktowanie obok pisania (J14)

- Mikrofon w pasku włącza dok dyktowania (`mic-capture.js`, VAD, 16 kHz). Na początku wypowiedzi edytor zapisuje
  kotwicę: pozycję względną Yjs kursora (`Y.createRelativePositionFromTypeIndex`).
- Wypowiedź -> `addon_document_upload` -> ramka `Transcribe{handle, upload_ref, seq, final}` -> Core: uchwyt `Write`,
  uprawnienia instancji `audio.capture` i `stt` dla (addon, użytkownik), alias `stt_alias` z `[[collab_store]]`
  zadeklarowany przez addon, limit częstości, audyt i przypisanie kosztu jak `host_functions/stt.rs`, skasowanie
  nagrania -> `Transcript{seq, text, final}`.
- Hipoteza częściowa (gdy usługa jej nie daje: ponowna transkrypcja rosnącego bufora co ≥ 1,5 s w trakcie mowy, w
  limicie częstości) rysowana jest jako dekoracja w kotwicy, nigdy jako treść dokumentu. Tekst końcowy wstawiany
  jako zwykła zmiana Yjs w pozycji kotwicy rozwiązanej w chwili wstawienia; tekst pisany w międzyczasie (także w tym
  samym akapicie) przesuwa kotwicę, nie jest nadpisywany. Spóźniona wypowiedź (`seq` ≤ ostatniej wstawionej) jest
  pomijana. Komendy głosowe (nowa linia, akapit, nagłówek, lista, zakończ) wykonywane jako polecenia edytora.
- `ui_dictate.rs`, pola `d_*` i `dictating` sesji KV oraz `commit_dictated_content` znikają; `origin = 'dictated'`
  ustawia addon przy pierwszym dyktowaniu notatki (zapis pola LWW, jak dziś).

## A.7 Addon Notatki w N4

- `ui_workspace.rs`: `Textarea` treści i pole tytułu zastępuje `RichEditor`; `open_note` woła `collab_open`
  (`Write` albo `Read` wg ACL `db.rs`), szkic z `create_row` (J9); zapis `save_note` i debounce treści znikają;
  `Mod+S` -> ramka `Flush` wysyłana przez komponent.
- Bloki i narzędzia (`blocks.rs`): `create_note` -> `collab_apply(Create, markdown, create_row)`; `append_note` ->
  `Append`; `search_notes`, `get_related_notes` czytają `note_view`.
- Zadania tagów (`tags.rs`, `jobs.rs`) i "Zaktualizuj linki": `collab_apply(Replace, base_sha256)`, przy `Stale`
  ponowne odczytanie notatki w następnym kroku zadania.
- Rozsyłka, indeks, FTS, wiki-linki (`feed.rs`, `index.rs`, `fts.rs`, `wikilinks.rs`, `ui_links.rs`, `ui_search.rs`,
  `ui_graph.rs`, `search.rs`, `analysis.rs`): treść i tytuł z `note_view`; zegar zmian z `notes.feed_seq` i
  `note_view.feed_seq`.
- Tick: aliasy dawnych tytułów przy zmianie zmaterializowanego tytułu (J20); `collab_revoke` z `watch_members` (J7);
  `on_event` `collab.materialized` uruchamia od razu `send_own` i indeksowanie dla podanych notatek.
- Manifest: `[[collab_store]]`, `[[local_table]] note_view`, uprawnienie `collab`, opis bez starego dyktowania;
  `i18n/*.json` w pięciu językach (nowe klucze edytora po stronie dashboardu: `www/i18n/*.json`).

## B. Pakiety

| Pakiet | Agent | Pliki | Treść | Akceptacja | Zależy od |
|---|---|---|---|---|---|
| P0 Próba techniczna | programista-rust + programista-frontend | sondy poza drzewem produktu: `tests/probes/collab-n4/` (przykład Rust na `yrs`, skrypt Node z happy-dom albo strona testowa Playwright); wynik dopisany tu jako "P0 - wynik" | K1-K12 niżej | każde K z wynikiem i decyzją "działa / obejście / blokuje"; sondy nie są scalane do produktu | - |
| P1 Synchronizacja | programista-rust | `src/sync/runtime.rs` (`build_push_payload_for_target`, `PushState.target_cache`), `src/mesh/pipeline.rs` (wywołania z limitem), stała limitu obok `MAX_MSG_BYTES` | Paczka do 8 MiB zakodowanych operacji, zawsze co najmniej jedna (pojedyncza operacja ponad limit komunikatu odrzucana już przy przechwyceniu z widocznym błędem); kesz celów ograniczony (usuwanie wpisów nieaktualnej epoki, twardy limit wpisów) | test regresji: paczka z operacją większą niż reszta kolejki razem nie blokuje kolejki do węzła; kesz nie rośnie ponad limit przy 100 000 nowych wierszy | - (równolegle z P0) |
| P2 Konwerter | programista-rust | `tentaflow-richdoc/` (nowy), root `Cargo.toml` (`yrs = "=0.28.2"`, `pulldown-cmark`, podbicie `arc-swap`, `smallvec`), `tentaflow-core/build.rs` (`richdoc-schema.js`) | A.5 | testy z A.5 zielone; `check-cargo-workspace.py`; `cargo tree -d` bez nowych duplikatów | P0 (K1, K2, K7) |
| P3 Spec i wire | programista-rust | `tentaflow-sdk-spec/src/protocol/collab.rs`, `.../ui/specialized/` (`RichEditor` 0x0613), `wire-numbers.lock`, `schema/*`, `scripts/gen_*.py`, `scripts/gen-rust.sh`, `gen-csharp.sh`, `tentaflow-protocol/src/message_body.rs` (`CollabCbor`, `CollabEnvelope` na końcu), `tentaflow-protocol-wasm/src/` (dekoder ramek), `addon-sdk/sdk/src/` (wrappery host fn), `docs/ADDON_BINARY_PROTOCOL_v1.md`, `docs/ADDON_UI_COMPONENT_CATALOG_v1.md` §8 | A.4.1, A.4.2, A.6.2 | złote wektory (Rust, C#, JS) przechodzą; `wire_numbers_are_append_only`; build SDK C# tylko kompilacją (`dotnet publish` nie działa w tym środowisku - jak N3) | P0 |
| P4a Pokój | programista-rust | `src/collab/{mod,store,room,handles,validate,presence}.rs`, `src/addon/host_functions/collab.rs`, `src/dispatch/collab.rs`, `src/api/dashboard/ws_binary.rs`, `src/addon/lifecycle.rs` (`[[collab_store]]`, uprawnienie `collab`), `src/addon/storage_sql_exec.rs` (reguła J21), `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md` | A.4 bez materializacji, załączników i dyktowania | testy A.4.5 | P2, P3 |
| P4b Materializacja i rejestr | programista-rust | `src/collab/{materialize,hooks}.rs`, wypełnienie porcji początkowych w `store.rs`, zaczep w `storage_sql_exec.rs` (`apply_replicated_write`), dostarczenie `collab.materialized` do `on_event` | A.3.2, A.4.3 (zasilanie z rejestru, materializacja) | `migration_007_on_two_nodes_yields_one_init`, `divergent_init_never_corrupts`, materializacja po porcji dostarczonej wyłącznie rejestrem | P4a, P6 |
| P4c Załączniki, obrazy zewnętrzne, dyktowanie | programista-rust | `src/collab/{attachments,dictation}.rs`, `src/dispatch/addon_document_upload.rs` (autoryzacja uchwytem), pobieranie przez `src/web_research/reader.rs` | A.6.3 obrazy, J13, A.6.5 po stronie Core | test: odczyt załącznika bez prawa do notatki odrzucony; transkrypcja bez `audio.capture`/`stt` odrzucona; pobranie obrazu z adresu prywatnego odrzucone | P4a, P4d-1 (pliki ponad próg replikacji: P4d-2) |
| P4d-1 Magazyn plików addonów: tryb replikowany | programista-rust | `tentaflow-sdk-spec/src/protocol/file_store.rs` (+ `mod.rs`, `lib.rs`, `wire-numbers.lock`, złote wektory), `src/addon/files/{mod,store,replicate,gc,access}.rs`, `src/addon/host_functions/files.rs` (+ rejestracja wasmtime i wasmi), `src/addon/lifecycle.rs` (`[[file_store]]`, uprawnienia, eksport `on_file_access`), `src/addon/storage_sql_exec.rs` (autoryzator, zaczep po `apply_replicated_write`), `src/sync/runtime.rs` (operacje kawałków `addon_file`), `tentaflow-protocol/src/{message_body.rs,envelope.rs}` (wysyłka i odczyt z przeglądarki, `SCHEMA_VERSION`), `src/dispatch/{addon_document_upload,addon_files,mod}.rs`, `addon-sdk/sdk/src/`, `docs/ADDON_BINARY_PROTOCOL_v1.md`, `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md` | sekcja "P4d" niżej: model, deklaracja, metadane, tryb replikowany, funkcje hosta, wysyłka i odczyt, nagrobki, GC, limity | testy z P4d.10 dla P4d-1; złote wektory Rust/C#/JS; `wire_numbers_are_append_only` | P3 |
| P4d-2 Magazyn plików addonów: tryb na żądanie przez mesh | programista-rust | `src/addon/files/{fetch,serve,cache}.rs`, `tentaflow-protocol/src/mesh.rs` (2 komendy + 2 wyniki na końcu), `src/mesh/{command_policy,command_executor}.rs`, `src/code_studio/assertion.rs` (tylko użycie, zakres `addon-file`), `src/sync/runtime/retention.rs` (kompaktowanie kawałków, Q1) | P4d.5-P4d.8: sesja pobrania, serwowanie, kesz z usuwaniem, stan offline, naprawa brakujących plików replikowanych | testy z P4d.10 dla P4d-2 | P4d-1 |
| P5 CSP | programista-frontend (+ programista-rust dla nagłówka) | `src/api/dashboard/server.rs`, pliki z A.6.4 | A.6.4 | brak regresji obrazów na ekranach dashboardu (przegląd w przeglądarce), test braku żądań do obcych hostów | - |
| P6 Migracja i dane addonu | programista-bazy-danych (SQL) + programista-rust | `addons/notes/migrations/007_collab.sql`, `manifest.toml`, `src/migration_tests.rs`, `src/feed.rs`, `src/index.rs`, `src/fts.rs`, `src/wikilinks.rs` | A.3.1, przepięcie czytelników rozsyłki, indeksu i FTS na `note_view` | migracja na prawdziwych migracjach (`testdb.rs`): wypełnienie `note_view`, triggery FTS i zegara na ścieżkach `exec_for_addon`, `transaction_for_addon`, `apply_replicated_write`, `accept_remote`; nagrobek usuwa porcje i załączniki; porcja przed wierszem notatki czeka | P0 |
| P7 Addon | programista-rust | `addons/notes/src/{ui_workspace,ui,blocks,tags,jobs,db,search,ui_search,ui_links,ui_graph,analysis,trash}.rs`, usunięcie `ui_dictate.rs`, `i18n/*.json`, `DESCRIPTION.md` | A.7 | `cargo check` addonu bez ostrzeżeń nieużywanego kodu; build `tentaflow-core` przyjmuje addon (i18n, eksport `tentaflow_wire_rev`) | P3, P4a, P6 |
| P8a Paczka i klient współedycji | programista-frontend | `scripts/vendor-editor/`, `www/js/vendor/editor/`, `www/js/lib/collab/*`, `tf-rich-editor.js` (szkielet z wiązaniem Yjs, tytułem, kursorami), renderer 0x0613, `tentaflow-core/build.rs` (`collect_wwwroot_files` pomija `node_modules`, J12) | A.6.1, A.6.2, wiązanie z A.6.3 | test jednostkowy klienta: składanie `Part`, `Resync`, `Join` po ponownym połączeniu z `prior_client_id` | P0, P3 |
| P8b Edytor | programista-frontend | `www/js/lib/editor/*`, `tf-rich-editor.js`, `www/css/controls.css`, `www/i18n/*.json` | pasek, menu `/`, reguły wejścia, tabele, obrazy (wysyłka, odczyt, zaślepka zewnętrzna), wklejanie, tryby, wiki-linki z podpowiedzią z kolekcji | test parytetu schematu (`richdoc-schema.js` vs schemat i renderery) | P8a, P2 (schemat), P4c |
| P8c Dyktowanie w edytorze | programista-frontend | `www/js/lib/editor/dictation.js`, dok dyktowania w `tf-rich-editor.js` | A.6.5 po stronie przeglądarki | kryterium C.5 | P8a, P4c |
| P9 E2E | tester-e2e | `tests/e2e/notes-editor.spec.js`, `notes-collab.spec.js`, `notes-dictation.spec.js`, `notes-external-images.spec.js`; przeniesienie `addon-action-budget.spec.js`, `addon-ordering.spec.js`, `notes-*.spec.js` z N3 na `RichEditor` | sekcja C | sekcja C, trzy przebiegi budżetów | P7, P8b, P8c, P5 |
| P10 Przegląd i dokumentacja | code-reviewer, dokumentator | `docs/NOTATKI_PLAN.md` (§4.8, §5.1, §5.2, §5.4, §7, §11 wg A.0 i D), `CLAUDE.md` (Notatki: współedycja, `[[collab_store]]`, pułapki J6/J19/J22), `addons/notes/DESCRIPTION.md` | OWASP (uchwyty, identyfikatory klientów, pobieranie obrazów, załączniki, CSP, XSS przez schemat), jakość, usunięcie testów pomocniczych (zasada 10) | uwagi poprawione | P9 |

Kolejność: P0 i P1 od razu (P5 też, niezależny). Po P0: P2, P3, P6 równolegle. P4a po P2 + P3; P4d-1 po P3,
równolegle z P4a; P4d-2 po P4d-1. Potem P4b (z P6), P4c (po P4a + P4d-1) i P8a równolegle; P7 po P4a + P6; P8b i
P8c po P8a i P4c. P9 po P7, P8b, P8c, P5 (scenariusz pliku na żądanie także po P4d-2). P10 na końcu. P6 bierze
kształt tabeli `attachments` z P4d.3 (interfejs P4d <-> P6), a `attachment_chunks` z A.3.1 znika.

Interfejsy do uzgodnienia przed pracą równoległą: P2 <-> P4 `richdoc::{parse, serialize, to_ydoc, from_ydoc,
apply_markdown, schema_spec}`; P3 <-> P4a/P8a numery `CollabFrame` i pola `RichEditor`; P4a <-> P6 kształt tabel z
`[[collab_store]]` i kody błędów walidacji; P4b <-> P7 treść zdarzenia `collab.materialized` (`{doc_ids}`) i
kolumny `note_view`.

### Próba techniczna P0 (konkretne sprawdzenia)

| # | Sprawdzenie | Jak | Wynik oczekiwany / skutek porażki |
|---|---|---|---|
| K1 | Zgodność `yrs` 0.28.2 <-> Yjs 13.6.33 na porcjach v1 | dokument zbudowany w `yrs` (XmlFragment `body` z elementami `paragraph`, `heading{level}`, `table`, tekst ze znakami, `Y.Text` `title`, mapa `meta`) -> `Y.applyUpdate` w Node -> `y-prosemirror` `yXmlFragmentToProseMirrorRootNode` -> JSON ProseMirror równy oczekiwanemu; odwrotnie: zmiany w Yjs -> `encodeStateAsUpdate` -> `yrs` `apply_update` -> ta sama struktura; wymiana wektorów stanu i różnic w obie strony | porażka = zmiana silnika po stronie Core (blokuje etap) |
| K2 | Determinizm kodowania | ten sam dokument budowany dwa razy w osobnych procesach, także z atrybutami wstawianymi z `HashMap`; porównanie bajtów | atrybuty muszą być wstawiane w posortowanej kolejności (A.3.2) |
| K3 | Węzły niezgodne ze schematem w `y-prosemirror` | dokument z nieznanym elementem i nieznanym atrybutem otwarty w edytorze; czy powiązanie usuwa je LOKALNIE, czy także zapisuje usunięcie do dokumentu Yjs (rozsyłane innym) | jeśli zapisuje: konwerter i schemat muszą być równe co do atrybutu, test C.1 obowiązkowy w CI |
| K4 | Otwarcie bez zmian | dokument z konwertera otwarty w edytorze nie emituje żadnej porcji (`ydoc.on('update')`), także dla atrybutów z wartościami domyślnymi | porażka = każde otwarcie pisze porcję; rozwiązanie: konwerter zapisuje wszystkie atrybuty z wartościami domyślnymi |
| K5 | Kontrola identyfikatora klienta w Core | `Update::decode_v1`, wyliczenie wstawianych struktur i zbioru usunięć; koszt dla porcji 64 KiB | wstawienia spod jednego klienta, usunięcia dowolne; koszt < 1 ms |
| K6 | Oczekujące struktury | porcja z brakującym poprzednikiem w `yrs`: gdzie leży (`pending`), jak zmierzyć rozmiar, jak się zachowuje przy późniejszym dostarczeniu | limit 1 MiB z A.4.3 wykonalny |
| K7 | Znaki w `y-prosemirror` | układ atrybutów formatowania dla znaków z atrybutami (link), nakładających się znaków tego samego typu (nazwy z sufiksem skrótu), znacznika `ychange` | dokładny układ dla `ydoc.rs` |
| K8 | Kursory bez `y-websocket` | `yCursorPlugin` z `Awareness` zasilanym ręcznie (A.6.1 `presence.js`) | działa bez dostawcy sieciowego Yjs |
| K9 | Wydajność | Chromium: `applyUpdate` + pierwsze narysowanie notatki 1 000 / 5 000 / 20 000 słów (p95); Core: wczytanie pokoju, scalenie 1 000 porcji, materializacja 1 MiB | potwierdza J23 albo zmienia próg "notatki typowej" |
| K10 | GC | Yjs `gc: true`, `yrs` domyślnie; scalanie stanów po GC z obu stron | zbieżność |
| K11 | Paczka | esbuild: jeden plik, rozmiar (min + gzip), jedna kopia `yjs`, działanie przez service worker i `import()` | rozmiar do przyjęcia w precache (J12) |
| K12 | Light DOM i przeglądarki | edytor w kontenerze panelu addonu: zaznaczenie, IME (kompozycja polskich znaków i japońskich), wklejanie, w Chromium, WebKit i Firefox (Playwright) | potwierdza J19; problemy kompozycji z `y-prosemirror` zapisane jako ryzyko |

## C. Kryteria etapu w Playwright

1. **Wynik konwertera w edytorze bez strat**: każdy plik korpusu wczytany przez pokój do prawdziwego
   `tf-rich-editor`; po związaniu dokument Yjs bez żadnej porcji (K4), liczba węzłów ProseMirror równa liczbie z
   konwertera, materializacja równa wejściu w postaci kanonicznej. (Bezstratność markdownu w obie strony sprawdza
   `corpus_round_trip` w cargo - A.5.)
2. **Dwie osoby na żywo (jeden węzeł)**: użytkownicy A i B (dwa konteksty) piszą jednocześnie w jednym akapicie po
   200 znaków; oba edytory zbiegają się do identycznej treści; zmiana drugiej osoby widoczna p95 < 200 ms; kursor i
   nazwa drugiej osoby widoczne; czytelnik (udostępnienie `read`) nie może pisać; cofnięcie u A cofa tylko zmiany A;
   cofnięcie udostępnienia przy otwartej notatce zamyka edycję u B; zerwanie połączenia u B przy niewysłanych
   zmianach -> "Offline", powrót -> zmiany scalone.
3. **Migracja na dwóch węzłach nie dubluje treści**: test integracyjny Rust z A.3.2 na prawdziwej ścieżce
   replikacji (Playwright nie ma dziś stanowiska dwóch węzłów; jeśli P9 je zbuduje, ten sam scenariusz przez UI).
4. **Zapis**: "Zapisano" p95 < 600 ms od ostatniego znaku; przeładowanie po "Zapisano" pokazuje treść; zamknięcie
   karty 100 ms po pisaniu - materializacja i FTS znajdują nowe słowa po zwolnieniu pokoju.
5. **Dyktowanie nie koliduje z pisaniem**: sztuczny mikrofon Chromium (`--use-file-for-fake-audio-capture`) z
   nagraniem; w trakcie transkrypcji użytkownik pisze w tym samym i w innym akapicie; tekst dyktowany ląduje w
   kotwicy, wpisany tekst nienaruszony; dwie wypowiedzi w odwrotnej kolejności odpowiedzi nie wstawiają się dwa razy.
6. **Formatowanie i struktura**: pasek (nagłówek, listy, B/I/U, rozmiar, link), tabela (wstawienie siatką, `Tab`,
   wiersz i kolumna dodane i usunięte), obraz wklejony i po przeładowaniu widoczny; materializacja zawiera tabelę GFM
   i `att:`; drugi użytkownik bez prawa do notatki nie odczyta załącznika.
7. **Obrazy zewnętrzne**: notatka z `![](https://zewnetrzny.example/x.png)` - zero żądań do tego hosta z edytora,
   trybu czytania, wyników i przypisów; nagłówek CSP z `img-src`; "Załaduj" pokazuje obraz przez Core.
8. **Budżety** (trzy przebiegi, release-fast, maszyna referencyjna): znak w edytorze < 16 ms (Event Timing),
   `open_from_list` i `switch_tab` p95 ≤ 20 ms dla notatki typowej (J23), przełączenie notatki z pamięci < 50 ms,
   `fts_search` bez regresji względem N3a.
9. **Regresje**: zestawy N3 (`notes-workspace`, `notes-folders-trash`, `notes-wikilinks-fts`) na nowym edytorze,
   zmiana nazwy tagu przepisuje treść przez `Replace`, `addon-ordering` 5/5, `addon-action-budget`; zero tekstu
   notatki w konsoli i logu serwera (jak N0), także w logach pokoju (długości, identyfikatory, czasy).

## D. Decyzje właściciela

| # | Sprawa | Warianty | Rekomendacja |
|---|---|---|---|
| D1 | Gdzie leżą bajty załączników (J3) | a) replikowana tabela `attachment_chunks` w bazie addonu (kawałki 256 KiB adresowane treścią, `INSERT OR IGNORE`, limit np. 20 MiB na plik); b) magazyn plików per węzeł (`document.rs`) i dociąganie przez mesh na żądanie (dopisane w N4b); c) tylko per węzeł - na innych węzłach obraz niedostępny | a: działa offline i na każdym węźle bez nowego mechanizmu mesh, nagrobek usuwa wszędzie; koszt to wzrost rejestru (P1 i limit pliku) |
| D2 | Pierwsza porcja przy różnej treści na węzłach w chwili migracji (J22) | a) identyfikator klienta z (id notatki, skrót tytułu i markdownu): ta sama treść = jedna porcja; różna = dwa teksty widoczne obok siebie, nigdy uszkodzenie; detektor w logu + procedura wydania "przed aktualizacją opróżnij kolejkę synchronizacji" (zgodne z D13 N3); b) porcję buduje tylko węzeł z `content_by` (ostatni piszący), inne czekają w trybie tylko do odczytu na porcję z rejestru | a (b blokuje notatki na węzłach, których autor zniknął z mesh) |
| D3 | Materializacja i cofanie dostępu (J5, J7) | a) Core sam pisze `note_view` (zadeklarowany kształt), triggery lokalne utrzymują FTS i zegar, tick addonu indeksuje tagi i wiki-linki, zdarzenie `collab.materialized` przyspiesza rozsyłkę; cofnięcie z innego węzła przez `collab_revoke` z ticku (opóźnienie ≤ 2 s ticku); b) wg planu: Core wywołuje addon z danymi materializacji (nowy eksport, podbicie `ADDON_WIRE_REV`), addon pisze wszystko, Core pyta addon o dostęp po każdym zapisie replikowanym | a: poprawność nie zależy od kodu addonu ani paliwa na telefonie, bez podbicia rewizji ABI |
| D4 | Konwerter w WASM w przeglądarce w N4 (J10) | a) nie: tryb źródła i wklejony markdown idą przez Core (`ApplyMarkdown`), HTML przez schemat ProseMirror; crate zostaje zgodny z WASM; b) tak, druga ścieżka budowania i rozmiar paczki | a |
| D5 | `note_versions` (J16) | a) w migracji N8 razem z historią w UI; b) w `007`, Core zapisuje wersje automatyczne od N4 bez UI | a (zasada "tylko używane" z N3 D2); jeśli zależy nam na historii zebranej przed N8 - b |
| D6 | Nowa zależność `pulldown-cmark` 0.13.6 (MIT) w konwerterze | a) tak, plus własne rozszerzenia w linii; b) własny parser CommonMark + GFM | a (zgodność z CommonMark bez utrzymywania własnego parsera bloków) |
| D7 | Co znaczy "markdown w obie strony bez strat" | a) postać kanoniczna: plik kanoniczny wraca bajt w bajt, każdy inny raz normalizowany (np. `*` -> `-` w listach), nieznana składnia jako blok surowy wraca bez zmian; istniejące notatki normalizują się przy pierwszej materializacji (oryginał zostaje w `notes.content` do usunięcia kolumny); b) zachowanie oryginalnych bajtów każdej notatki (wymaga przechowywania źródłowych znaczników w dokumencie - schemat rośnie, edytor ich nie pokazuje) | a |

Przyjęte domyślnie (bez osobnego pytania): J1 transport `CollabCbor`/`CollabEnvelope`; J8 tryb `Replace`; J9
`create_row`; J11 jedna paczka edytora; J12 precache + naprawa `node_modules`; J13 obrazy zewnętrzne przez Core;
J14 dyktowanie w edytorze przez Core; J17 osadzenia i wzmianki jako atomy; J18 przeciąganie poza N4; J19 light DOM;
J20 tytuł w dokumencie; J23 poprzeczka N3a dla notatki typowej; J25 odmowa w trybie z węzłem nadrzędnym.

## E. Ryzyka

- **E1 Biblioteki niesprawdzone w naszym kodzie** (§13): kodowanie, usuwanie węzłów przez `y-prosemirror`, kontrola
  identyfikatora klienta - P0 przed jakimkolwiek kodem produktu; porażka K1 blokuje etap.
- **E2 Budżet otwarcia**: zapas N3a to 0,2-0,6 ms, a otwarcie dochodzi do wczytania pokoju i ramki `Hello`; długie
  notatki nie zmieszczą się w 20 ms (K9). Obrona: scalony stan, dokument w pamięci karty przy przełączaniu, pomiar
  osobno dla notatek długich.
- **E3 Uszkodzenie dokumentu przez kolizję (klient, zegar)**: pierwsza porcja (D2) i ponowne użycie identyfikatora po
  zerwaniu połączenia (`prior_client_id` tylko dla tego samego użytkownika i dokumentu, nigdy dla dwóch kart
  naraz - karta dostaje nowy identyfikator, gdy poprzedni ma żywy uchwyt).
- **E4 Wzrost rejestru i bazy**: porcje bez kompaktowania (§5.2) + załączniki (D1 a); pomiar po P9 (rozmiar
  `note_updates` i rejestru po godzinie pisania dwóch osób).
- **E5 Przejście kolumn `notes.title/content`**: po `007` są zamrożone; węzeł N3 w mesh pisałby je dalej (D13 N3:
  aktualizacja wszystkich węzłów razem). Usunięcie kolumn w późniejszej migracji.
- **E6 Triggery przeniesione na `note_view`**: błąd w nich zatrzymuje materializację; testy P6 na wszystkich czterech
  ścieżkach zapisu.
- **E7 Klucz obcy porcji przy replikacji**: pierwsze FK addonu do `notes` na ścieżce odtwarzania; test w P6.
- **E8 Cofnięcie dostępu z innego węzła** działa z opóźnieniem ticku (D3 a), poza opóźnieniem synchronizacji już
  opisanym w §10.
- **E9 IME i telefony**: kompozycja w ProseMirror + `y-prosemirror` w WebKit (iOS) i WebView Androida (K12);
  natywne odpowiedniki w TentaEngine później (§4.7).
- **E10 Utrzymanie paczki edytora**: ręcznie przebudowywany plik w repo; właściciel aktualizacji i test P9 przy
  każdej zmianie wersji.
- **E11 Duże przebudowy addonu**: `ui_workspace.rs` (3 574 linii) i usunięcie `ui_dictate.rs` w jednym pakiecie P7;
  i18n w `bundle_hash` wymusza ponowne zatwierdzenie addonu po aktualizacji (jak N2, N3).
- **E12 Stary wycofany binarny Core**: `007` usuwa triggery FTS z `notes`; po wycofaniu do N3 wyszukiwanie słów nie
  widzi zmian do ponownej aktualizacji.

## F. Zasady współedycji (dla P4, P6, P7, P8)

- **Z1** Każdy zapis treści przechodzi przez Core (`collab_apply` albo pokój); addon nie pisze `note_updates`,
  `note_view`, `attachments`, `attachment_chunks` - autoryzator to egzekwuje.
- **Z2** Identyfikatory klientów nadaje wyłącznie Core; porcja ze wstawieniem spod innego identyfikatora niż
  identyfikator uchwytu jest odrzucana.
- **Z3** Pierwsza porcja to czysta funkcja (id notatki, tytuł, markdown); kolejność wstawiania kluczy posortowana;
  zmiana konwertera lub `yrs`, która zmienia jej bajty, wymaga nowej etykiety (`init.v2`) i decyzji.
- **Z4** Materializacja i wszystko, co z niej wynika, jest lokalne dla węzła i nigdy nie jest replikowane.
- **Z5** Ramki ≤ 256 KiB, większe jako `Part`; żadne miejsce nie odrzuca dużej porcji tylko z powodu rozmiaru
  ramki.
- **Z6** Logi pokoju, materializatora i dyktowania: długości, czasy, identyfikatory; nigdy tekst.

## P1 - wynik

Opis z A.0 (J15) zgadzał się z kodem: paczka liczona tylko operacjami (`build_push_payload_for_target(.., 128)`
w `pipeline.rs:869` i `:4281`), `MAX_MSG_BYTES` 16 MiB, `PushState.target_cache` jako `HashMap` bez usuwania.

- `src/mesh/iroh_manager.rs`: `MAX_MSG_BYTES` jest `pub(crate)`, obok niego
  `MAX_SYNC_PUSH_BATCH_BYTES = MAX_MSG_BYTES / 2` (8 MiB) - zapas na pola operacji i podpisaną kopertę UFP/2.
- `src/sync/runtime.rs`, `build_push_payload_for_target`: paczka kończy się, gdy następna operacja przekroczyłaby
  8 MiB zakodowanych bajtów (liczone z polami paczki), zawsze co najmniej jedna operacja. Reszta zostaje w outboxie
  nieoznaczona jako dostarczona; ACK budzi następny push. Wywołania w `pipeline.rs` bez zmian - limit bajtów jest
  wewnątrz runtime, liczba 128 pozostaje oknem kandydatów.
- Odrzucenie przy przechwyceniu: wszystkie lokalne zapisy do ledgera (SQL, core, KV, blob) idą przez
  `append_local_operation`, które przed nadaniem pozycji w łańcuchu odrzuca operację większą niż 8 MiB
  (`SyncLedgerError::OperationTooLarge`, ostrzeżenie w logu z addonem, typem zasobu i rozmiarem). Rozmiar liczony bez
  alokacji (`ledger::encoded_len`) plus stały zapas 4 KiB na podpis i hashe. Zapis SQL addonu jest sprawdzany już
  przed commitem (`insert_capture` → `ensure_sql_capture_fits`): addon dostaje błąd `too_large_to_sync`
  (`StorageSqlError::TooLargeToSync`, `AbiError::Operation`), wiersz nie powstaje lokalnie. Zapisy core/KV z takim
  błędem pozostają z widocznym statusem błędu przechwycenia, bez blokowania kolejki.
- Kesz celów: `TargetCache` z twardym limitem `TARGET_CACHE_MAX_ENTRIES` (8192). Przy pełnym keszu najpierw usuwane
  są wpisy tej samej organizacji z nieaktualną epoką uprawnień, potem dowolne wpisy (chybienie kosztuje jedno
  zapytanie).
- Testy (`sync::runtime::tests`): `push_batch_byte_cap_keeps_queue_moving_past_large_operation` (operacja 9 MiB
  odrzucona; 7 MiB + 3 x 1,5 MiB schodzą w paczkach ≤ 8 MiB aż do pustego outboxu),
  `push_target_cache_stays_bounded` (100 000 wpisów, rozmiar ≤ limit; zmiana epoki czyści stare wpisy organizacji).

## P0 - wynik

Sondy: `tests/probes/collab-n4/` (poza produktem, nie do scalania). `rust/` - crate z własnym `[workspace]` na
`yrs =0.28.2` (manifest ignorowany przez `.gitignore` sondy, bo `check-cargo-workspace.py` widzi też pliki
nieśledzone); `js/k1.mjs` - Node (K1, K7, K10); `js/build.mjs` - esbuild (K11); `js/browser.mjs` + `web/` - strona
statyczna z własnym serwerem Node, Playwright z `tests/e2e` (K3, K4, K8, K9, K11, K12). Wersje: yjs 13.6.33,
y-prosemirror 1.3.7, y-protocols 1.0.7, lib0 0.2.121, prosemirror-model/state/view 1.25.13/1.4.4/1.44.3,
prosemirror-tables 1.8.5, esbuild 0.28.2; Node 26.13, rustc 1.100.1, Playwright 1.61.1 (Chromium 1228, WebKit 26.5;
Firefox niezainstalowany - nie badany). Maszyna: Apple M1, 16 GB. Uruchomienie: `cd tests/probes/collab-n4 &&
npm ci && CARGO_TARGET_DIR=target cargo build --release -j 2 --manifest-path rust/Cargo.toml && node js/k1.mjs &&
node js/build.mjs && node js/browser.mjs chromium webkit`.

| # | Werdykt | Wynik |
|---|---|---|
| K1 | działa (z warunkiem) | 17/17 sprawdzeń: porcja yrs w Yjs i odwrotnie (także przez `updateYFragment`), JSON ProseMirror równy oczekiwanemu, wymiana wektorów stanu i różnic w obie strony, `merge_updates_v1` = `Y.mergeUpdates` bajt w bajt, 53-bitowy `client_id` bez obcięcia. **Warunek**: `yrs` domyślnie liczy pozycje w bajtach UTF-8 (`Options.offset_kind = Bytes`). Przy polskich znakach znaki formatowania przesunęły się, a Yjs rzucił `Unexpected case` w GC przy następnej różnicy. Każdy `Doc` w Core i konwerterze musi mieć `OffsetKind::Utf16` |
| K2 | obejście | Bajty są powtarzalne między procesami (20/20) tylko gdy: atrybuty elementów wstawiane pojedynczo `insert_attribute` w kolejności kluczy (nigdy `XmlElementPrelim.attributes` - to `HashMap<_, String>`, więc też gubi typ liczbowy), tekst wstawiany bez formatowania, a znaki nakładane `format` z jednym kluczem na wywołanie w kolejności (klucz, początek), oraz brak wartości `Any::Map` z 2+ kluczami. `Any::Map` to `HashMap`: link `{href, title}` dał 2 różne wyniki bajtowe na 12 procesów (struktura identyczna). `insert_with_attributes` z wieloma kluczami: 12 różnych wyników na 12 |
| K3 | obejście (twarde) | y-prosemirror przy otwarciu usuwa z dokumentu Yjs nieznany element (porcja 13 B, pochodzenie `y-sync$`, rozsyłana do wszystkich). Nieznany znak formatowania usuwa CAŁY `XmlText` akapitu, także zwykły tekst obok. Nieznany atrybut znika przy pierwszej edycji tego węzła. Usuwanie jest zapisywane, nie lokalne |
| K4 | działa | Otwarcie dokumentu z konwertera: 0 porcji, z wartościami domyślnymi i bez (Chromium, WebKit). Różnica dopiero przy edycji: komórka bez `colspan`/`rowspan` dopisuje je przy pierwszym znaku (65 B zamiast 20 B). Atrybuty o wartości `null` y-prosemirror pomija |
| K5 | działa | `Update::decode_v1` + `insertions(true)` + `delete_set()`: porcja 64 KiB, średnio 0,16-0,17 ms, p99 0,18 ms (także najgorszy przypadek: każdy znak osobnym blokiem). Wstawienie spod obcego klienta wykrywane (także w porcji scalonej z dwóch klientów) |
| K6 | działa | Oczekujące leżą w `txn.store().pending_update()` (jedna scalona `Update` + `missing`), usunięcia nieznanych struktur w `pending_ds()`. Rozmiar przez `encode_v1().len()`: 0,41 ms przy 0,5 MiB, 0,76 ms przy 1 MiB; po dostarczeniu brakującej porcji pending znika, dokument równy piszącemu. Limit 1 MiB wykonalny; taniej liczyć sumę bajtów porcji przyjętych, gdy `pending_update()` jest niepuste |
| K7 | działa | Znak = atrybut formatowania `XmlText`: klucz to nazwa znaku, wartość to obiekt `mark.attrs` (`{}` dla znaków bez atrybutów, link `{href, title}`). Znak nienakładający się (domyślne `excludes`) ma klucz bez sufiksu. Znak z `excludes: ''` dostaje klucz `nazwa--<6 B sha256 złożonych XOR, base64>` z `lib0 encodeAny(mark.toJSON())`; odczyt obcina sufiks wyrażeniem regularnym. `ychange` tylko dla migawek. Dialekt N4 nie ma znaków nakładających się, więc `ydoc.rs` nie potrzebuje skrótu |
| K8 | działa | `yCursorPlugin` z `Awareness` zasilanym ręcznie (pozycje względne zakodowane binarnie `Y.encodeRelativePosition`, tożsamość dokładana po drugiej stronie, `states` + `meta` + zdarzenie `change` z pochodzeniem `remote`): kursor z nazwą i zaznaczenie widoczne, równoległe pisanie zbieżne, bez `y-websocket`. Uwaga: `Awareness` co 3 s usuwa stany zdalne z `meta.lastUpdated` starszym niż 30 s, więc `presence.js` odświeża `meta` przy każdej ramce `Presence` |
| K9 | działa, zmienia próg | Szczegóły niżej. Dokument mocno edytowany (5 000 słów) kosztuje na zimno ok. 2,7 ms w Core i 7,5-9 ms `applyUpdate` + 4,7 ms montowania w przeglądarce. To nie mieści się w zapasie 0,2-0,6 ms budżetu `open_from_list` 20 ms |
| K10 | działa | Yjs `gc: true` i yrs domyślnie: po 10 strukturach GC z każdej strony wymiana pełnych stanów zbieżna; dokument `gc: false` zbieżny; stan zakodowany przez yrs po scaleniu czytany przez Yjs; porcja spóźniona po GC stosuje się identycznie w obu |
| K11 | działa | Paczka w kształcie A.6.1: 389 068 B min, 121 607 B gzip, 105 772 B brotli. Jedna kopia `yjs` i `lib0`, brak `eval` / `new Function`. `import()` 17-51 ms. Service worker z precache serwuje paczkę (Chromium także offline; WebKit bez trybu offline, bo Playwright WebKit zgłasza błąd wewnętrzny przy `reload` offline). npm 11 domyślnie nie uruchamia `postinstall` esbuild - binarka i tak działa |
| K12 | działa w light DOM; shadow DOM blokuje | Light DOM (Chromium, WebKit): klik, polskie znaki z klawiatury, zaznaczenie Shift+strzałki zgodne z DOM, zastąpienie zaznaczenia, wklejenie HTML (znaki ze schematu, `<script>` odrzucony), zmiana zdalna przy fokusie. IME (tylko Chromium przez CDP `Input.imeSetComposition`): kompozycja japońska ze zmianą zdalną w innym akapicie w trakcie, martwy klawisz `ź` - jedno wstawienie, bez zdublowanej kany. Shadow DOM: każda zmiana zdalna przy edytorze z fokusem rzuca `this.prosemirrorView._root.createRange is not a function` (oba silniki), a widok rozjeżdża się z Yjs. IME w WebKit i Firefox niesprawdzalne w Playwright |

K9 w liczbach (p95). Core (release, `apply_update` stanu w pustym `Doc`): dokument zbudowany konwerterem 1 000 /
5 000 / 20 000 słów - 0,03 / 0,11 / 0,41 ms; ten sam rozmiar pisany słowo po słowie przez dwóch klientów z
poprawkami (stan 23 / 120 / 512 KB) - 0,48 / 2,77 / 12,9 ms; scalenie 1 000 porcji `merge_updates_v1` 3,9 ms, ich
kolejne zastosowanie 1,4 ms; materializacja (przejście drzewa i złożenie tekstu, bez konwertera) 1,5 MB w 0,88 ms.
Przeglądarka (Chromium / WebKit, zegar WebKit z rozdzielczością 1 ms), `applyUpdate` + montowanie `EditorView`:
konwerter 5 000 słów 0,7 + 5,0 / 1 + 2 ms; pisany 1 000 słów 1,9 + 1,5 / 2 + 2 ms; pisany 5 000 słów 7,5 + 4,7 / 9 +
2 ms; pisany 20 000 słów 31 + 24 / 49 + 7 ms. Pierwsze narysowanie to następna klatka po montowaniu (16,6 ms przy
60 Hz).

Blokujące: brak dla wyboru bibliotek (K1 przechodzi). Blokujący jest wyłącznie wariant shadow DOM edytora - J19
(light DOM) staje się wymaganiem, nie preferencją.

Skutki dla dalszych pakietów:
- **P2, P4a, P4b**: każdy `yrs::Doc` (pokój, konwerter, `apply_markdown`, wypełnienie porcji) tworzony z
  `offset_kind: OffsetKind::Utf16`; jedna funkcja fabryczna, test na tekście z polskimi znakami. Atrybuty jako `Any`
  (liczby jako liczby: `level`, `colspan`), wstawiane pojedynczo w kolejności kluczy; tekst bez formatowania, potem
  `format` po jednym kluczu; atrybuty o wartości `null` pomijane (także w obiektach znaków: link bez tytułu = `{href}`).
- **A.3.2 i Z3 (zmiana planu)**: wiersz porcji początkowej dostaje `id = hex(sha256("tentaflow.notes.init.v1" 0x1f
  note_id 0x1f sha256(title 0x1f md)))` zamiast `sha256(data)`: link z tytułem (`Any::Map` z dwoma kluczami) daje
  różne bajty przy tej samej strukturze, więc identyfikator z bajtów zdublowałby wiersz. Ten sam `client_id` i zegary
  sprawiają, że druga kopia jest w Yjs brakiem operacji, ale `INSERT OR IGNORE` musi trafić w ten sam klucz.
  `init_update_is_byte_identical` porównuje bajty tylko dla korpusu bez map wielokluczowych; dla reszty porównuje
  zdekodowaną strukturę i wektor stanu.
- **P2, P8a, C.1 (K3)**: schemat ProseMirror wyłącznie z `richdoc-schema.js` (jedno źródło) i C.1 obowiązkowe w CI.
  Dodatkowo klient przed związaniem `ySyncPlugin` sprawdza, czy dokument zawiera tylko znane mu typy węzłów, znaki i
  atrybuty (porównanie z `meta.schema`); przy nieznanych otwiera tylko do odczytu i prosi o przeładowanie. Bez tego
  karta ze starą paczką z precache usunęłaby wszystkim nowy typ węzła już przy otwarciu. Core odrzuca `Join` uchwytu
  `Write`, gdy wersja schematu klienta jest niższa niż `meta.schema` dokumentu (nowe pole ramki `Join` w P3).
- **P2 (K4)**: konwerter zapisuje wszystkie atrybuty z wartością domyślną różną od `null` (`colspan`, `rowspan`,
  `level`, `order`, `checked`, `language`), inaczej pierwsza edycja komórki dopisuje je jako szum w porcjach.
- **P4a (K5, K6)**: kontrola klienta przez `insertions(true)` mieści się w budżecie; limit oczekujących liczony sumą
  bajtów porcji przyjętych przy niepustym `pending_update()`, po przekroczeniu pokój odtwarzany z magazynu + `Resync`.
- **P8a (K8)**: `presence.js` ustawia `states`, `meta {clock, lastUpdated}` i emituje `change` z `remote`;
  `awareness.destroy()` przy zamknięciu uchwytu (Awareness trzyma `setInterval`). Kolor w formacie `#rrggbb`
  (y-prosemirror odrzuca inne).
- **J23 i E2 (K9, zmiana progu)**: `collab_open` nie może czekać na wczytanie pokoju ani na narysowanie edytora w
  budżecie akcji 20 ms. Propozycja: akcja `open_note` kończy się po założeniu uchwytu (pokój w pamięci: koszt
  pomijalny; pokój zimny: wczytanie w tle, `Hello` wychodzi po nim - komponent toleruje obie kolejności, co plan już
  zakłada); osobny budżet "treść widoczna" p95 ≤ 50 ms dla notatki do 5 000 słów, mierzony od kliknięcia do klatki z
  treścią. Notatka typowa w tym rozumieniu = do 5 000 słów; 20 000 słów mocno edytowanych (ok. 60 ms) mierzone osobno.
  Scalony stan zapisywany co 5 s nie skraca `applyUpdate`, bo liczba struktur zostaje; skraca je tylko przebudowa
  dokumentu (porcja z nowym klientem i usunięciem starej treści), czego N4 nie robi.
- **P8a (K11)**: 0,5 MB z J12 zastąpić zmierzonymi 0,38 MB min / 0,12 MB gzip; `scripts/vendor-editor/` w
  `package.json` zatwierdza skrypt `esbuild` albo dokumentuje, że brak `postinstall` jest nieszkodliwy.
- **P8b, P9 (K12)**: `tf-rich-editor` w light DOM to wymaganie (shadow DOM łamie y-prosemirror 1.3.7 przy zmianach
  zdalnych). IME w WebKit (iOS) i Firefox pozostaje ryzykiem E9 do ręcznego sprawdzenia; Firefox do doinstalowania w
  Playwright przed P9. Przy aktualizacji y-prosemirror sprawdzić ponownie `_root.createRange`.
- **CLAUDE.md (P10)**: pułapki `OffsetKind::Utf16`, `Any::Map` jako `HashMap` (determinizm porcji początkowej),
  usuwanie nieznanych węzłów/znaków przez y-prosemirror, light DOM edytora.

## D - odpowiedzi właściciela (2026-12-12)

- **D1 załączniki:** właściciel rozstrzyga ogólnie dla addonów: pliki addonu muszą umieć i **synchronizować się między węzłami**, i być **dociągane przez mesh na żądanie** - oba tryby mają działać. Skutek: magazyn plików addonu w Core dostaje dwa tryby deklarowane przez addon (replikowany przez rejestr synchronizacji, kawałki adresowane treścią; na żądanie - plik zostaje na węźle źródłowym, inny węzeł pobiera go przez mesh i trzyma w keszu). Notatki: obrazy i załączniki w trybie replikowanym do limitu rozmiaru, większe w trybie na żądanie. Projekt w osobnym pakiecie P4d (przed P4c).
- **D2:** wariant a (identyfikator klienta z id notatki i skrótu treści; detektor w logu; krok wydania "opróżnij kolejkę synchronizacji"). Z P0 K2: id wiersza pierwszej porcji = `sha256(init.v1 ‖ note_id ‖ sha256(title ‖ md))`, nie skrót bajtów.
- **D3:** wariant b, jak w planie: Core wywołuje addon z danymi materializacji (nowy eksport addonu), addon pisze widok i indeksy, Core pyta addon o dostęp po zapisie replikowanym. `ADDON_WIRE_REV` zostaje 2 (rewizja jeszcze nie wydana, zmiany wchodzą do niej); Core sprawdza obecność eksportu.
- **D4-D7 i J18:** przyjęte rekomendacje (bez WASM konwertera w N4; `note_versions` w N8; `pulldown-cmark` 0.13.6; postać kanoniczna; przeciąganie poza N4).

## P3 - wynik

Kontrakt ze spec, wiążący dla P4a, P4b, P4c, P7 i P8a. Typy: `tentaflow-sdk-spec/src/protocol/collab.rs` (eksport z
korzenia crate'a), numery w `wire-numbers.lock` (87 nowych wierszy), pełny opis w `docs/ADDON_BINARY_PROTOCOL_v1.md`
§20 i `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md` ("Eksporty addonu"). `ADDON_WIRE_REV` zostaje 2: nowe funkcje
hosta i komponent idą addon -> Core, a nowe eksporty to nowe typy wysyłane przez Core tylko do addonu, który je
eksportuje (żaden istniejący element nie zmienił kodowania) - reguła z `lib.rs` nie wymusza podbicia.

**Enumy** (`wire_enum!`): `CollabAccess` read=0, write=1; `CollabApplyMode` create=0, append=1, replace=2;
`CollabApplyStatus` applied=0, stale=1, unchanged=2; `CollabCloseReason` revoked=0, expired=1, not_found=2,
too_large=3, invalid=4, remote_storage=5, **outdated=6** (nowe, K3).

**`CollabFrame`** - jedna unia `{0: d, 1..n}`, oba kierunki; Core odrzuca od przeglądarki warianty C->P
(`CollabFrame::from_client()`):

| d | Wariant | Kierunek | Pola |
|---|---|---|---|
| 0 | Join | P->C | 1 handle u64, 2 state_vector bstr, 3? prior_client_id u64, **4 schema u32** |
| 1 | Update | P->C | 1 handle, 2 seq u64, 3 data bstr |
| 2 | Presence | P->C | 1 handle, 2 clock u32, 3? anchor bstr, 4? head bstr |
| 3 | Leave | P->C | 1 handle |
| 4 | Flush | P->C | 1 handle |
| 5 | ApplyMarkdown | P->C | 1 handle, 2 text, 3 base_sha256 bstr(32) |
| 6 | Transcribe | P->C | 1 handle, 2 upload_ref, 3 seq u64, 4 final bool |
| 7 | Part | oba | 1 msg u32, 2 index u16, 3 total u16, 4 data bstr |
| 8 | Hello | C->P | 1 handle, 2 doc_id, 3 access, 4 client_id u64, 5 state_vector, 6? state |
| 9 | RemoteUpdate | C->P | 1 handle, 2 data bstr |
| 10 | Saved | C->P | 1 handle, 2 upto_seq u64 |
| 11 | PeerPresence | C->P | 1 handle, 2 client_id, 3 user_id, 4 name, 5 tone u8, 6 clock u32, 7? anchor, 8? head |
| 12 | PresenceGone | C->P | 1 handle, 2 client_ids [u64] (≤ 1024) |
| 13 | Transcript | C->P | 1 handle, 2 seq u64, 3 text, 4 final bool |
| 14 | Closed | C->P | 1 handle, 2 reason CollabCloseReason |
| 15 | Resync | C->P | 1 handle |

Różnice wobec A.4.2: wariant Core->P `Update` nazywa się `RemoteUpdate` (nazwy w unii są unikalne); obecność Core->P
to `PeerPresence` z jednym uczestnikiem na ramkę zamiast tablicy struktur (bez zagnieżdżonej struktury w unii);
`Join.schema` (K3): Core zamyka uchwyt `Write` z `schema` niższym niż `meta.schema` dokumentu ramką
`Closed{outdated}`. Dekoder `Part` odrzuca `total < 2`, `index >= total` i puste `data`. Stałe:
`COLLAB_FRAME_MAX_BYTES` 256 KiB, `COLLAB_PART_DATA_MAX_BYTES`, `COLLAB_PART_PENDING_MAX_BYTES` 8 MiB (na
połączenie - `Part` nie ma uchwytu), `CollabFrame::split_into_parts(encoded, msg)`. Uchwyty i identyfikatory klientów
mają być < 2^53 (Number w JS).

**Funkcje hosta** (uprawnienie `collab`): `collab_open_v1` `CollabOpenInput {0 doc_id, 1 access, 2? create_row
SqlStatement {0 query, 1 params}}` -> `CollabOpenOutput {0 handle u64, 1 client_id u64}`; `collab_apply_v1`
`CollabApplyInput {0 doc_id, 1 content CollabContent, 2 mode, 3? base_sha256 bstr(32), 4? create_row}` ->
`CollabApplyOutput {0 status, 1 content_sha256 bstr(32)}`; `collab_revoke_v1` `CollabRevokeInput {0 doc_id, 1?
user_id}` -> `CollabRevokeOutput {0 closed u32}`. `CollabContent` = unia `Markdown` d=0 `{1 text}`, `Update` d=1
`{1 data bstr}`. Skróty SHA-256 są 32-bajtowym bstr (`Hash32`), nie hex: addon trzymający hex w `note_view`
dekoduje go przed `Replace`.

**Eksporty (D3 b)** - dwa, Core sprawdza obecność obu u addonu z `[[collab_store]]` (stałe
`COLLAB_MATERIALIZE_EXPORT`, `COLLAB_ACCESS_EXPORT`):
- `on_collab_materialize(in_ptr, in_len) -> i32`, wejście `CollabMaterializeInput {0 store, 1 docs
  [CollabMaterialized {0 doc_id, 1 title, 2 markdown, 3 state_vector bstr, 4 content_sha256 bstr(32), 5 word_count
  u32, 6 schema u32, 7 materialized_ms i64}]}`; `0` = zapisane, inny kod = Core powtórzy. Zastępuje zdarzenie
  `collab.materialized` z A.4.3 (P4b, P7: addon pisze `note_view` i indeksy tutaj).
- `on_collab_access(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`, wejście `CollabAccessInput {0 store, 1
  queries [{0 doc_id, 1 user_id}]}`, odpowiedź `CollabAccessOutput {0 answers [{0 doc_id, 1 user_id, 2? access}]}`;
  brak `access` albo pary = brak dostępu (fail closed), `3` = za mały bufor jak w `on_request`.

**`RichEditor` 0x0613** (`specialized/text_io.rs`): 0 doc_path StatePath, 1? read_only BindRef, 2? placeholder
BindRef, 3 toolbar bool (domyślnie true), 4? mode_path StatePath, 5? status_path StatePath, 6 dictation bool
(domyślnie false), 7? link_action_id tstr, 8? link_collection_id tstr, 9? link_title_field tstr. Nazwy z sufiksami
`_action_id` / `_collection_id` sprawiają, że walker rejestruje akcję i sprawdza istnienie kolekcji (walker uznaje
teraz każde pole `*collection_id`). Wiązania Rust (`components_g.rs`) i C# (`Components.g.cs`) wygenerowane.

**Transport i przeglądarka**: `MessageBody::CollabCbor` i `CollabEnvelope` (bstr) dopisane na końcu, nazwy w
`dispatch/mod.rs`. `tentaflow-protocol-wasm/src/collab.rs`: `decodeCollabFrame(bytes)` -> `{kind, pola camelCase}`
(`stateVector`, `priorClientId`, `final`, ...; enumy jako nazwy, bstr jako `Uint8Array`), `encodeCollabFrame(frame,
msg)` -> tablica ciał `CollabCbor` (odrzuca ramki Core, dzieli na `Part`). Oba sterowane `CollabFrame::META`.

**SDK Rust**: `collab_open`, `collab_apply`, `collab_revoke` (bez ponawiania), `read_collab_materialize`,
`read_collab_access`, `write_collab_access`. SDK C#: tylko wygenerowany komponent (kompilacja i test złotego
wektora).

**Testy**: złote wektory `rich_editor_component`, `collab_open_input`, `collab_apply_input`,
`collab_materialize_input`, `collab_access_input`, `collab_access_output`, `collab_frame_{join,hello,closed}` (Rust,
C# `RichEditorComponentMatchesRust`, JS `ui-golden-vectors.test.js`); `wire_numbers_are_append_only`;
`reader_refuses_malformed_collab_frames`. Wyniki: `tentaflow-sdk-spec` 713 testów, `tentaflow-codec-core`,
`tentaflow-addon-sdk`, `tentaflow-protocol` (message_body) zielone, `dotnet test` 100/100, JS złote wektory 8/8 na
świeżo zbudowanym wasm (w scratch), budżet wasm 1351 KB / 374 KB gzip.

**Do wiedzy dalszych pakietów**:
- `www/js/protocol/wasm_glue*` w repo są z poprzedniego builda: nowe testy JS przejdą po najbliższym buildzie
  `tentaflow-core` (build.rs generuje glue).
- `renderer-field-keys-parity.test.js` będzie czerwony, dopóki P8a nie doda renderera 0x0613 z
  `assertOnlyKnownFields(component.fields, ..., 'RichEditor')` i kluczami 0-9; tag dopisać też w
  `component-registry-completeness.test.js`.
- `tentaflow-core` nie był kompilowany w P3 (trwał cudzy build); zmiana tam to dwa ramiona w `dispatch/mod.rs`.

## P2 - wynik

Nowy crate `tentaflow-richdoc` (członek workspace; zależności `yrs = "=0.28.2"` i `pulldown-cmark 0.13.6`
w root `[workspace.dependencies]`, dziecko `workspace = true`). Biblioteka bez `std::fs` i wątków;
`cargo check --target wasm32-unknown-unknown` przechodzi.

**API** (`src/lib.rs`):
- `parse(&str) -> Doc`, `serialize(&Doc) -> String` - dialekt notatek (wiki-linki i `![[...]]`, `#tag`,
  `@wzmianka`, `==wyróżnienie==`, `[tekst]{size=… color=…}`, `<u>`, `<br>` w komórkach i nagłówkach,
  alerty GFM jako callout, `![alt](att:id "tytuł"){width=N}`, przypisy, tabele, listy zadań).
- `new_ydoc(Option<u64>)` (zawsze `OffsetKind::Utf16`), `to_ydoc(txn, title, &Doc)`,
  `from_ydoc(txn) -> Result<(String, Doc)>`, `schema_version(txn)`; korzenie `meta`/`title`/`body`.
- `initial_update(note_id, title, md) -> InitialUpdate { client_id, row_id, data }`, `init_client_id`
  (wzór z A.3.2: `1 + (u64_be(sha256(...))[0..8] & (2^53-2))`, `row_id` = hex skrótu).
- `apply_markdown(txn, MarkdownEdit::{Append, Replace})`, `set_title(txn, title)` - diff Myersa na blokach
  (pary tego samego kształtu aktualizowane w miejscu, rekurencyjnie) i na znakach/atomach w linii.
- `schema_spec()` / `schema_js()` - jedna definicja węzłów i marków; `schema_js()` daje deterministyczny moduł ES
  (`RICHDOC_NODES`, `RICHDOC_MARKS`, `RICHDOC_SIZES`, `RICHDOC_COLORS`, `RICHDOC_CALLOUT_KINDS`,
  `RICHDOC_SCHEMA_VERSION`).
- `plain_text(&Doc)`, `word_count(&Doc)`.

**Determinizm (P0)**: atrybuty wstawiane pojedynczo w porządku kluczy, marki przez `format` po jednym kluczu,
domyślne nie-null zapisywane zawsze, nulle pomijane (także w obiektach marków), marki jak y-prosemirror
(nazwa -> attrs lub `{}`). Jedyna mapa z 2+ kluczami to `link {href, title}` przy linku z tytułem - golden
takiej notatki porównuje strukturę i wektor stanu, nie bajty.

**Pliki**: `tentaflow-richdoc/src/{lib,model,schema,text,ydoc,diff}.rs`,
`src/markdown/{mod,parse,inline,serialize,syntax}.rs`, `tests/richdoc.rs`,
`tests/corpus/canonical/01-05*.md`, `tests/corpus/normalize/01-02*.md`, `tests/golden/{polish,blocks,table,link-title}.bin`
+ `ids.txt` (regeneracja: `RICHDOC_WRITE_GOLDEN=1`).

**Testy** (`cargo test -p tentaflow-richdoc`: 6/6): `corpus_round_trip` (pliki kanoniczne bajt w bajt, pozostałe
normalizowane raz i stabilne, round trip przez Yjs dla całego korpusu), `serialization_is_a_fixpoint` (minimalne
przypadki znalezione generatorem losowym: idempotencja, zachowany tekst i rodzaj atomów), `golden_initial_update`,
`replace_without_concurrency_yields_the_new_document`, `diff_preserves_concurrent_edit`,
`append_keeps_concurrent_edit_and_title_diff`. Clippy na crate bez ostrzeżeń, `cargo tree -d` bez nowych
duplikatów (podbite `smallvec` 1.16.6 i `arc-swap` 1.9.1, wymagane przez yrs - jedna wersja w lockfile).
Dodatkowo sprawdzone jednorazowo (bez zostawiania testu): aktualizacje korpusu i goldeny otwarte w y-prosemirror
ze schematem z `schema_js()` przechodzą `node.check()`, a `updateYFragment` bez zmian nic nie zapisuje.

**Odstępstwa i ograniczenia**:
- `Replace` liczy diff względem żywego dokumentu, nie `parse(base)`; zgodność bazy sprawdza Core (`base_sha256`).
- Miękkie złamanie wiersza zostaje jako `"\n"` w tekście; atomy (wiki-link, tag, wzmianka, przypis, embed) nie
  niosą marków; komórka tabeli to dokładnie jeden akapit (kilka akapitów z Yjs łączone `HardBreak`);
  puste akapity giną w markdown; nagłówki 4+, inline HTML poza `<u>`/`<br>`, mieszane listy zadań i definicje
  linków to bloki `raw_block` (bajt w bajt).
- **Idempotencja**: `serialize(parse(serialize(doc))) == serialize(doc)` dla każdego dokumentu. Dwie warstwy:
  (1) emiter sprawdza każdy ogranicznik `**`/`*`/`~~` regułami flankowania CommonMark (także zamykający i otwierający
  w jednym ciągu oraz otwierający, który mógłby zamknąć zewnętrzny mark tego samego znaku), a `==` regułą przebiegu
  wyróżnień parsera; mark, którego parser by nie odczytał, jest zdejmowany z modelu (zostaje treść, nie literalne
  gwiazdki), a blok renderowany ponownie; (2) `serialize` czyta wynik z powrotem i renderuje do punktu stałego
  (limit 8 rund). Poprawione przy okazji błędy treści: `<.@n>` czytane jako autolink e-mail, `**!**[[X]]` jako
  osadzenie, `[[X]]()` jako link, `&#32;@jan` gubiło wzmiankę, `\` przed przeniesioną spacją, `===` w
  wyróżnieniu, puste linie i twarde złamania na brzegach akapitu, białe znaki na brzegach nagłówków i komórek.
  Pomiar (generator usunięty): 120 000 losowych, celowo złośliwych dokumentów - 0 niestabilnych; 30 000 akapitów -
  0 zmian tekstu; bez drugiej rundy 0,7% złośliwych wymagałoby normalizacji, 20 000 realistycznych akapitów
  (słowa z markami) - 0, czyli koszt zwykłego zapisu to jeden dodatkowy parse.
- Usunięte nieużywane `approx` z root `[workspace.dependencies]` (żaden `Cargo.toml` go nie używał);
  `scripts/check-cargo-workspace.py` przechodzi.

**Podpięcie dla P8a** (nie zrobione tutaj, bo walidator odrzuca nieużywany wpis katalogu):
- root `Cargo.toml` `[workspace.dependencies]`: `tentaflow-richdoc = {path = "tentaflow-richdoc"}`;
- `tentaflow-core/Cargo.toml` `[build-dependencies]`: `tentaflow-richdoc = { workspace = true }`;
- `tentaflow-core/build.rs`: `write_if_changed(&wwwroot.join("js/generated/richdoc-schema.js"), tentaflow_richdoc::schema_js());`

## P4d - projekt magazynu plików addonów

Odpowiedź na D1 (właściciel, ogólnie dla addonów): plik addonu ma umieć i synchronizować się między węzłami, i
być dociągany przez mesh na żądanie; oba tryby muszą działać. Ten projekt jest ogólny (nie dla Notatek): Core daje
magazyn plików z dwoma trybami, addon je deklaruje. Rozpoznanie kodu (HEAD + zmiany robocze), na którym stoi:

- `src/addon/host_functions/document.rs` (magazyn dokumentów, J3): per instancja i węzeł, `documents.db` +
  `<addon_data_dir>/documents/`, wysyłka kawałkami do pliku `partial`, skrót strumieniowy, limity
  (`MAX_TOTAL_CHUNKS`, `document_storage_mb`). Zostaje bez zmian jako magazyn roboczy (ingest, nagrania
  mikrofonu); nowy magazyn bierze z niego wzorzec wysyłki, nie kod przechowywania.
- `src/dispatch/addon_document_upload.rs`: wysyłka z panelu (org z sesji, otwarty panel addonu, org instancji,
  bramka `audio.capture` po zaufanym `source`). Nowy magazyn używa tego samego kanału.
- **Replikacja plików przez rejestr już istnieje**: `src/sync/blob_capture.rs` + `sync/runtime.rs`
  `append_blob_operations` / `apply_blob_chunk_operation` / `apply_blob_manifest_operation`: kawałki 1 MiB
  (`BLOB_SYNC_CHUNK_SIZE`) jako operacje `resource_type = "core.blob"`, `table_name = "blob_store_chunks"` z
  `chunk_sha256`, potem operacja manifestu `blob_store`; odbiorca składa w `<data>/sync/blob-chunks/` i po
  sprawdzeniu skrótu przenosi do `<data>/blobs/aa/bb/<sha>.bin`; kolejność inboxa: kawałki przed manifestem
  (`inbox_apply_priority`). Cel wyliczany z polityki `core.blob` albo z celów instancji (`addon-package:`).
  Brak usuwania i GC (`FileBlobStore::gc` to nadal szkic). Operacja 1 MiB mieści się z zapasem w limitach P1
  (operacja 8 MiB, paczka 8 MiB).
- Cele operacji SQL addonu: `list_sync_targets_for_resource(org, addon_id, resource_type = nazwa tabeli,
  resource_id)` - polityka synchronizacji + `can_node_receive_sync_resource` + bramka środowiska
  (`queue_targets_for_resource`).
- Mesh: komendy `MeshCommandType` (CBOR na `ALPN_MESH`, `MAX_MSG_BYTES` 16 MiB) z klasyfikacją
  `mesh/command_policy.rs` (`Peer` / `Operator` / `ActorAsserted`, bez gałęzi domyślnej); `SessionAssertion`
  (`code_studio/assertion.rs`: Ed25519, `aud` = węzeł docelowy, `iss` = uwierzytelniony peer połączenia, `exp`
  ≤ 120 s, `jti` jednorazowe w `session_assertion_jti`, `args_digest` wiąże bajty żądania, rozdział domen przez
  pole `workspace`, wzór `APP_ROUTE_SCOPE` w `dispatch/app_route.rs`); wzór "otwórz, potem czytaj"
  (`CodeStudioStreamOpen` + `CodeStudioStreamPull`). `ALPN_ARTIFACT` to wyłącznie PCHANIE pliku ZIP przez nadawcę
  (modele, nagrania `recording|<ref>|<ext>` w `mesh_artifact.rs`), a `MESH_MSG_FRAME_PROXY_*` to jednorazowy odbiór
  klatki bez tożsamości użytkownika - żaden z nich nie pasuje do pobrania przez czytelnika z kontrolą jego dostępu.

### P4d.1 Model i deklaracja

Plik = wiersz metadanych w tabeli addonu (replikowany zwykłą ścieżką SQL) + bajty adresowane treścią na dysku
węzła. Tryb jest cechą pliku, ustaloną przy zatwierdzeniu i niezmienną (zmiana trybu = nowy plik):

- **replikowany** (`FileMode::Replicated` = 0): bajty idą rejestrem synchronizacji do każdego węzła, który według
  polityki dostaje wiersz metadanych;
- **na żądanie** (`FileMode::OnDemand` = 1): bajty zostają na węźle źródłowym; inny węzeł pobiera je przez mesh,
  gdy czytelnik je otworzy, sprawdza sha256 i trzyma w keszu z usuwaniem.

Manifest addonu (parsowanie i walidacja w `src/addon/lifecycle.rs`, wzór `[[local_table]]` i `[[collab_store]]`):

```toml
[[file_store]]
name = "attachments"              # nazwa magazynu w funkcjach hosta
table = "attachments"             # tabela metadanych, pisze ją wyłącznie Core
scope_column = "note_id"          # klucz zakresu, o który Core pyta addon (eksport on_file_access)
mode = "auto"                     # "replicated" | "on_demand" | "auto"
replicate_max_bytes = 16777216    # dla "auto": do tylu bajtów replikowany, powyżej na żądanie
max_file_bytes = 536870912        # limit jednego pliku w tym magazynie
mime_allow = ["image/*", "application/pdf", "*/*"]   # opcjonalnie; brak = wszystko
```

Twarde limity Core (stałe w `src/addon/files/mod.rs`): `FILE_REPLICATE_MAX_BYTES` 64 MiB (64 operacje po 1 MiB -
deklaracja powyżej odrzucona przy włączeniu), `FILE_MAX_BYTES` 4 GiB, `FILE_STORES_PER_ADDON` 8. Zapis z
nadpisaniem trybu (`mode` w `file_commit_v1`) jest dozwolony tylko w granicach deklaracji: `Replicated` tylko dla
pliku ≤ `replicate_max_bytes`, `OnDemand` zawsze. Nowe uprawnienia manifestu: `file.read`, `file.write`. Addon z
`[[file_store]]` musi eksportować `on_file_access`; Core sprawdza obecność przy włączeniu (jak eksporty collab z P3).
Instancja z węzłem nadrzędnym SQL (`central_storage_target`, J25) dostaje odmowę `file_store_remote_storage`
(rozpisanie razem z N4b).

### P4d.2 Gdzie leżą bajty i stan lokalny

`<addon_data_dir(org, instancja)>/files/`, katalog per instancja (izolacja jak `documents/`, uninstall kasuje
całość):

- `blobs/aa/bb/<sha>.bin` - bajty pełne i sprawdzone (pochodzenie: zapis lokalny, rejestr albo pobranie przez mesh);
- `staging/<staged_ref>.partial` - wysyłka w toku (TTL 1 h, sprzątanie jak `purge_orphan_partials`);
- `incoming/<sha>/<idx>.part` - kawałki z rejestru przed manifestem; `fetch/<sha>.tmp` - pobranie przez mesh;
- `files.db` (Core, NIEreplikowana, wzór `documents.db`): `local_blobs(sha PK, size, origin INTEGER (0 lokalny, 1
  rejestr, 2 kesz), last_access_ms, created_ms)`, `staged(staged_ref PK, user_id, connection_id, store, sha, size,
  mime, expires_ms)`, `fetch_state(sha PK, status, attempts, next_try_ms, last_error_code, bytes_done)`.

Deduplikacja tylko w obrębie instancji: dwa wiersze z tym samym sha256 to jeden plik na dysku. Nigdy między
instancjami ani organizacjami - inaczej skrót pliku byłby wyrocznią "czy ktoś inny ma ten plik".

### P4d.3 Metadane (tabela replikowana, kształt wymagany)

Core sprawdza kształt przy włączeniu addonu (nazwy, typy, klucz główny) i odmawia włączenia przy niezgodności.
Wymagane kolumny (addon może dodać własne z wartością domyślną, Core ich nie pisze):

```sql
CREATE TABLE attachments (
  id             TEXT PRIMARY KEY,   -- hex(sha256("tentaflow.file.v1" 0x1f store 0x1f scope_id 0x1f sha256))
  note_id        TEXT NOT NULL,      -- kolumna z scope_column (Notatki: REFERENCES notes(id))
  sha256         TEXT NOT NULL,      -- hex, 64 znaki
  size           INTEGER NOT NULL,
  mime           TEXT NOT NULL,
  name           TEXT NOT NULL DEFAULT '',
  mode           INTEGER NOT NULL CHECK (mode IN (0, 1)),
  origin_node_id TEXT NOT NULL,      -- węzeł, który przyjął bajty jako pierwszy (podpowiedź, nie jedyne źródło)
  author_user_id TEXT NOT NULL,
  created_at     INTEGER NOT NULL,
  deleted_at     INTEGER             -- nagrobek; NULL = żywy
);
CREATE INDEX ix_attachments_scope ON attachments(note_id);
CREATE INDEX ix_attachments_sha ON attachments(sha256);
```

- Pisze wyłącznie Core: `INSERT OR IGNORE` przy zatwierdzeniu, `UPDATE ... SET deleted_at` przy usunięciu, przez
  `exec_for_addon` (przechwycone, replikowane, `actor_user_id` = autor). Autoryzator odrzuca zapisy addonu do tabel
  z `[[file_store]]` na wszystkich czterech ścieżkach (reguła J21 rozszerzona o te tabele). Addon CZYTA tabelę
  zwykłym SQL (lista załączników notatki, łączenia z ACL).
- `id` zależy od (magazyn, zakres, treść): ten sam obraz w dwóch notatkach to dwa wiersze (ACL po notatce), ten
  sam obraz wstawiony w tę samą notatkę na dwóch węzłach naraz zbiega się do jednego wiersza. Wtedy
  `origin_node_id` może się różnić między replikami (wygrywa pierwszy zastosowany `INSERT OR IGNORE`) - obie
  wartości wskazują węzeł, który ma bajty, więc to dopuszczalne; nikt nie traktuje tej kolumny jako jedynego
  źródła (P4d.5).
- Dla Notatek ta tabela zastępuje szkic `attachments` z A.3.1 (P6), a `attachment_chunks` i
  `attachment_chunks_table` / `attachments_table` w `[[collab_store]]` znikają; `[[collab_store]]` dostaje
  `file_store = "attachments"`.
- Kto ma bajty: węzeł źródłowy (`origin_node_id`); dla trybu replikowanego każdy węzeł, któremu polityka daje ten
  wiersz (te same cele, P4d.4); dodatkowo każdy węzeł, który plik ma w keszu - tego nie zapisujemy w tabeli
  replikowanej (zbyt dużo zapisów), węzeł pytany odpowiada `not_held` i pytający idzie dalej. Żywotność węzła z
  rejestru peerów (`peer_persisted.last_seen_ms`, połączenie iroh), tak jak `MeshNodeList`.

### P4d.4 Tryb replikowany (P4d-1)

Uogólnienie istniejącej ścieżki `core.blob`, bez nowego mechanizmu:

- Przy zatwierdzeniu pliku `Replicated` Core w jednej sekwencji: zapis bajtów do `blobs/`, wiersz metadanych
  (`exec_for_addon`), potem operacje rejestru: N kawałków 1 MiB (`table_name = "__tentaflow_file_chunk"`) i
  manifest (`"__tentaflow_file_manifest"`), oba z `addon_id` = instancja, `resource_type` = tabela metadanych,
  `resource_id` = `id` pliku. Dzięki temu cele wylicza ta sama polityka co dla wiersza metadanych
  (`queue_targets_for_resource`): bajty dostaje dokładnie ten węzeł, który dostaje wiersz. Pola kawałka jak w
  `build_blob_chunk_operation` (`sha256`, `chunk_index`, `chunk_size`, `chunk_sha256`, `bytes`) + `store`.
- `append_blob_operations` dostaje parametr celu (org, addon, typ zasobu, id) i katalog docelowy; `core.blob` i
  `addon-package:` zachowują obecne zachowanie (jedna funkcja, nie kopia - zasada 4).
- Odbiorca: `apply_blob_operation` rozpoznaje operację pliku addonu po `table_name`; kawałek -> `incoming/`,
  sprawdzenie `chunk_sha256`; manifest -> złożenie, sprawdzenie rozmiaru i sha256, atomowe `rename` do `blobs/`,
  wpis `local_blobs(origin = 1)`. Brak kawałka = `Pending` (jak dziś). `inbox_apply_priority`: kawałki, manifest,
  potem SQL - wiersz metadanych może jednak dotrzeć przed bajtami (inna partycja, inne paczki); wtedy plik ma
  stan `fetching` aż do manifestu (P4d.7). `is_addon_sql_operation` jest już fałszywe dla tych operacji (brak pola
  `sql`), więc retencja SQL ich nie dotyka.
- Odbiorca nie ufa ścieżce z operacji (pole `file_path` z `BlobWriteCapture` nie jest używane po stronie odbiorcy -
  jak dziś) i liczy katalog z (org, instancja) operacji po walidacji `validate_addon_id`.
- `ensure_large_blob_allowed` (presja dysku) przed przechwyceniem; operacja ponad limit nie powstaje, bo plik
  replikowany ma ≤ 64 MiB, a kawałek 1 MiB - `OperationTooLarge` z P1 jest tu nieosiągalne i test to pilnuje.
- `SCHEMA_VERSION` 34 -> 35: węzeł N3 potraktowałby operację kawałka addonu jak zapis SQL bez pola `sql` i
  zostawił trwały konflikt w inboxie. Jedno podbicie na etap N4 (jeśli P4a/P4b podbija wcześniej, P4d-1 je
  współdzieli).

### P4d.5 Tryb na żądanie: ścieżka pobrania przez mesh (P4d-2)

Bez nowego ALPN i bez nowego transportu: dwie komendy mesh dopisane NA KOŃCU `MeshCommandType`, wzór
`CodeStudioStreamOpen` / `CodeStudioStreamPull`:

| Komenda | Klasa (`command_policy.rs`) | Treść | Wynik |
|---|---|---|---|
| `AddonFileOpen { assertion, request_cbor }` | `ActorAsserted` | `request_cbor` = `FileFetchOpen {0 org_id, 1 instance_id, 2 store, 3 file_id, 4 sha256 bstr(32)}` (CBOR z kluczami liczbowymi, typ w `tentaflow-sdk-spec/src/protocol/file_store.rs`), związany `args_digest` | `AddonFileOpenResult { session_id: bstr(16), size: u64, error: Option<ProtocolError> }` |
| `AddonFileRange { session_id, offset, len }` | `Peer` (sesja związana z węzłem, który ją otworzył) | `len` ≤ 4 MiB | `AddonFileRangeResult { bytes, error }` |

- Asercję wybija węzeł pytający (A) dla użytkownika, który czyta (`assertion::issue`, `workspace` =
  `ADDON_FILE_SCOPE` = `"addon-file"` - rozdział domen jak `APP_ROUTE_SCOPE`, `aud` = węzeł B, `caps` puste:
  uprawnienie rozstrzyga addon, nie RBAC przestrzeni Code Studio). Odpowiedź 4 MiB + koperta mieści się w
  `MAX_MSG_BYTES` 16 MiB.
- Pytający: kolejka pobrań poza ścieżką akcji (`spawn`), jeden lot na (instancja, sha), do 4 zakresów w locie,
  zapis do `fetch/<sha>.tmp`, na końcu sha256 całości - zgodny: `rename` do `blobs/` (`origin = 2`, kesz), niezgodny:
  plik usunięty, ten węzeł pominięty, następny. Kolejność źródeł: `origin_node_id` z wiersza, potem dla pliku
  replikowanego inne żywe węzły, którym polityka daje ten zasób (`list_sync_targets_for_resource` z perspektywy
  wiersza); tylko węzły zaufane i osiągalne. Wznowienie po zerwaniu od `bytes_done` (zakresy idempotentne).
- Stan pobrania w `fetch_state`; po sukcesie zdarzenie `file.available {store, file_ids}` do `on_event` addonu
  (podpowiedź do odświeżenia panelu; poprawność od niego nie zależy, przeglądarka i tak ponawia odczyt).
- Ta sama ścieżka naprawia plik replikowany, którego bajtów węzeł nie ma: węzeł przyjęty przez baseline (migawka
  niesie wiersze, nie kawałki), kawałki skompaktowane (Q1) albo manifest jeszcze w drodze dłużej niż 30 s przy
  otwartym czytelniku. Dla trybu replikowanego Core dociąga brakujące pliki także w tle (bez czytelnika), w
  limicie 2 równoległych pobrań na węzeł.

### P4d.6 Autoryzacja (dwie strony, Core wybija uprawnienie)

Zasada: nikt nie pobiera bajtów po samym skrócie. Klucz dostępu to zawsze (org, instancja, magazyn, `file_id`) +
zgodność `sha256` z wierszem + decyzja addonu dla konkretnego użytkownika na KAŻDYM węźle, który serwuje lub
podaje bajty dalej.

- **Węzeł pytający (A), przeglądarka**: addon w wywołaniu UI ze stemplem woła `file_grant_v1` dla pliku, który ten
  użytkownik może czytać według jego własnego ACL. Core sprawdza wiersz (żywy, ta instancja, ten magazyn) i wybija
  uprawnienie: losowe 128 bitów, w pamięci, związane z (połączenie, użytkownik z kontekstu, org, instancja,
  magazyn, `file_id`, sha256), ważne 10 min (Q3). Nigdy dla innego użytkownika niż ten z kontekstu, nigdy z ticku,
  tła ani instancji usługowej. Przeglądarka czyta bajty tylko z tym uprawnieniem i tylko na tym połączeniu.
- **Węzeł pytający (A), addon**: `file_read_v1` w kontekście użytkownika - Core przed odczytem woła `on_file_access`
  na A (addon nie może sam sobie "przeczytać" pliku spoza zakresu użytkownika kontekstu); kontekst bez użytkownika
  (tick, zadanie tła instancji) czyta tylko pliki, które są już lokalnie, i nie uruchamia pobrania przez mesh.
- **Węzeł serwujący (B)**, przy `AddonFileOpen`: (1) asercja weryfikuje się (`assertion::verify`: podpis, `iss` =
  peer połączenia, `aud` = B, `workspace` = `addon-file`, `exp`, `jti` jednorazowe, `args_digest`); (2) org z
  żądania = `asercja.org`, instancja należy do tej org na B; (3) wiersz metadanych istnieje na B, żywy, `sha256`
  zgodny, B ma bajty; (4) węzeł A może dostać ten zasób według polityki B (`can_node_receive_sync_resource(A, org,
  instancja, tabela, file_id)`) - węzeł spoza polityki nie dostanie bajtów, nawet znając id; (5) addon na B
  odpowiada w `on_file_access` dostępem dla (`scope_id` z wiersza B, `asercja.sub`). Dopiero wtedy sesja: 128 bitów,
  związana z (A, plik, użytkownik), TTL 10 min, limit 8 sesji na węzeł pytający i 64 łącznie, `AddonFileRange` z
  innego węzła niż A = `NotFound`. Każda odmowa ma tę samą odpowiedź `NotFound` (bez rozróżnienia "nie ma" i "nie
  wolno"). Audyt każdego wyniku (`RiskClass::B`, identyfikatory i rozmiary, nigdy nazwy plików).
- **Eksport `on_file_access`** (nowy, wzór `on_collab_access` z P3, ten sam kształt): wejście `FileAccessInput {0
  store, 1 queries [{0 scope_id, 1 user_id}]}`, wyjście `FileAccessOutput {0 answers [{0 scope_id, 1 user_id, 2?
  access FileAccess (read=0)}]}`; brak odpowiedzi = brak dostępu, `3` = za mały bufor. Notatki implementują go tą
  samą funkcją ACL co `on_collab_access`. Nowy eksport + nowe funkcje hosta to dodatki: `ADDON_WIRE_REV` zostaje 2
  (ta sama reguła co w P3).

### P4d.7 Funkcje hosta (CBOR, klucze liczbowe, typy w `tentaflow-sdk-spec/src/protocol/file_store.rs`)

Enumy (`wire_enum!`, numery w `wire-numbers.lock`): `FileMode` replicated=0, on_demand=1; `FileAvailability`
local=0, fetching=1, remote=2 (źródło osiągalne, brak lokalnie), offline=3, deleted=4, not_found=5;
`FileAccess` read=0.

| Funkcja | Wejście | Wyjście | Zasady |
|---|---|---|---|
| `file_put_v1` | `{0 store, 1 upload_id, 2 seq u32, 3 total u32, 4 mime}` + bajty osobnym ptr/len (jak `document_put_v1`) | `{0? staged_ref}` (po ostatnim kawałku) | `file.write`; bajty wytworzone przez addon (eksport, miniatura); limity jak niżej |
| `file_commit_v1` | `{0 store, 1 staged_ref, 2 scope_id, 3 name, 4? mode FileMode}` | `{0 file_id, 1 sha256 bstr(32), 2 size u64, 3 mode, 4 availability}` | `file.write`; `staged_ref` tej instancji i (jeśli z przeglądarki) użytkownika kontekstu; zakres wybiera addon po własnej kontroli ACL; idempotentne po `id` |
| `file_read_v1` | `{0 store, 1 file_id, 2 offset u64, 3 max_len u32}` | `{0 availability, 1 size u64}` + bajty w buforze wyjścia (zwrot `3` przy za małym, jak `on_request`) | `file.read`; nigdy nie blokuje: brak lokalnie = start pobrania w tle i `fetching`/`offline` |
| `file_stat_v1` | `{0 store, 1 file_ids [tstr] (≤ 256)}` | `{0 entries [{0 file_id, 1 availability, 2? holder_node_id, 3? holder_last_seen_ms i64, 4? bytes_done u64}]}` | `file.read`; tani odczyt dla stanu UI |
| `file_grant_v1` | `{0 store, 1 file_id}` | `{0 grant tstr, 1 expires_ms i64}` | `file.read`; tylko wywołanie UI ze stemplem (P4d.6) |
| `file_delete_v1` | `{0 store, 1 target (unia: File{1 file_id} / Scope{1 scope_id})}` | `{0 deleted u32}` | `file.write`; nagrobek (P4d.8) |

Przeglądarka (dashboard, binarny WS, nigdy REST): `AddonDocumentUploadChunkRequest` dostaje pole `file_store:
Option<String>` (`#[serde(default)]`, na końcu) - wysyłka trafia do `staging/` i ostatni kawałek zwraca `doc_ref` =
`staged_ref` (bramki z `addon_document_upload.rs` bez zmian, plus `file.write` i `mime_allow`); nowe warianty na
końcu `AddonDocumentPayload`: `FileReadRequest { grant, offset, len ≤ 512 KiB }` -> `FileReadResponse {
availability, size, bytes }` (512 KiB, bo ramka WS ma 1 MiB - jak wysyłka). Klient JS (uogólnienie
`project-attachment-worker.js`, `blob:` dla obrazów) jest w P8b; P4c łączy to z uchwytem współedycji
(`att:<id>`).

### P4d.8 Nagrobki, GC, limity, offline, mobile

- **Usunięcie**: `file_delete_v1` -> `UPDATE ... SET deleted_at` (replikowane, oba tryby). Wiersz zostaje jako
  nagrobek (mały), bajty nie są dalej serwowane ani podawane (`deleted`). Notatki: zadanie czyszczenia kosza woła
  `file_delete_v1(Scope{note_id})` przy `purged_at`; trigger `notes_collab_purged` z A.3.1 nie dotyka już
  załączników (autoryzator by go odrzucił). Przywrócenie notatki z kosza nie wymaga niczego - kosz nie usuwa plików.
- **GC bajtów** (`gc.rs`, na każdym węźle osobno): zaczep po zapisie lokalnym i po `apply_replicated_write` na
  tabeli magazynu oznacza sha do sprawdzenia; sprzątanie co 10 min usuwa `blobs/<sha>`, gdy żaden ŻYWY wiersz
  żadnego magazynu tej instancji nie wskazuje sha od ≥ 10 min (otwarte odczyty). Plus: `staging/` po TTL,
  `incoming/` bez manifestu po 7 dniach, `fetch/*.tmp` bez aktywnego lotu.
- **Kesz trybu na żądanie**: budżet na węzeł (ustawienie `addon_files_cache_mb`, domyślnie 2048 na desktopie, 512 na
  iOS/Android); usuwanie LRU po `last_access_ms` tylko wpisów `origin = 2`. Bajty lokalne (`origin = 0`) i
  replikowane (`origin = 1`) żywego pliku nigdy nie są usuwane przez kesz.
- **Rejestr**: kawałki replikowane zostają w rejestrze jak każdy INSERT (retencja ich nie kompaktuje) - plik
  replikowany zajmuje miejsce dwa razy na każdym węźle. Decyzja Q1.
- **Limity**: na plik - `max_file_bytes` magazynu (≤ 4 GiB) i `replicate_max_bytes` (≤ 64 MiB); kawałek wysyłki
  ≤ 8 MiB jak `document_put_v1`; na instancję - `file_storage_mb` (ustawienie administratora, domyślnie 10 240)
  liczone sumą `size` żywych wierszy wszystkich magazynów instancji: tabela jest replikowana, więc każdy węzeł liczy
  ten sam limit dla całej organizacji; przekroczenie = `QuotaExceeded` przy zatwierdzeniu (zapis już przyjętego
  pliku z innego węzła nie jest odrzucany - limit działa przy zapisie, nie przy replice). Częstość: 64 zatwierdzeń /
  min na (instancja, użytkownik).
- **Offline**: `file_stat_v1` / `FileReadResponse` zwraca `offline` z `holder_node_id` i `holder_last_seen_ms`, gdy
  żaden znany posiadacz nie jest osiągalny; UI pokazuje "Plik jest na węźle X (niedostępny od ...)" z akcją
  "Spróbuj ponownie" (nowy `file_read`). `remote` = posiadacz osiągalny, bajtów jeszcze nie ma; `fetching` z
  postępem. Plik replikowany jest `fetching`, dopóki manifest nie dotrze; po 30 s z otwartym czytelnikiem
  przechodzi na pobranie przez mesh (P4d.5).
- **Węzły mobilne**: jako czytelnik działają jak desktop (mniejszy kesz). Jako źródło serwują tylko na
  pierwszym planie (iOS zawiesza proces), więc plik na żądanie wgrany z telefonu jest dla innych zwykle `offline` -
  decyzja Q4. Wywołanie `on_file_access` na wasmi mieści się w paliwie jak każdy eksport; serwowanie zakresów nie
  wywołuje addonu (tylko otwarcie sesji).

### P4d.9 Notatki

`[[file_store]] name = "attachments"`, `table = "attachments"`, `scope_column = "note_id"`, `mode = "auto"`,
`replicate_max_bytes` = **16 MiB** (zdjęcie z telefonu 3-8 MiB, zrzut ekranu < 2 MiB - prawie wszystkie obrazy
replikowane i dostępne offline; 16 operacji rejestru na plik), `max_file_bytes` = **512 MiB** (większe PDF,
nagrania, archiwa - na żądanie), `mime_allow` = `*/*` (obraz tylko dla `image/*` decyduje edytor). Obraz w
dokumencie to `att:<file_id>`; P4c rozwiązuje go przez uchwyt współedycji (dokument = zakres) zamiast
`file_grant_v1`.

### P4d.10 Testy (zasada 10: bezpieczeństwo, integralność danych, kontrakt binarny)

P4d-1:
- `addon_cannot_write_file_store_table` - cztery ścieżki zapisu (rozszerzenie testu `__tentaflow_*` / J21).
- `staged_ref_bound_to_instance_and_user` - cudzy `staged_ref` (inna instancja, inny użytkownik) odrzucony przy
  zatwierdzeniu.
- `file_grant_only_from_stamped_ui_call_and_bound_to_connection` - grant spoza wywołania UI odrzucony; odczyt
  grantem z innego połączenia odrzucony.
- `replicated_file_reaches_target_and_verifies` - dwa węzły przez prawdziwy rejestr: kawałki i manifest w
  odwróconej kolejności, wiersz metadanych przed bajtami -> plik złożony, sha zgodny; kawałek z błędnym
  `chunk_sha256` odrzucony bez zapisu.
- `replicated_file_never_exceeds_operation_limit` - deklaracja `replicate_max_bytes` > 64 MiB odrzucona przy
  włączeniu, plik ponad próg w trybie `auto` dostaje `OnDemand` (brak `OperationTooLarge`).
- `tombstone_gc_keeps_shared_sha` - nagrobek zreplikowany usuwa bajty na obu węzłach, sha wskazywany przez inny
  żywy wiersz zostaje.
- złote wektory nowych typów (`file_commit_input`, `file_read_output`, `file_access_input`/`output`,
  `file_fetch_open`) w Rust, C#, JS; `wire_numbers_are_append_only`.

P4d-2:
- `file_open_refused_without_addon_access` - asercja poprawna, addon na węźle serwującym odmawia -> `NotFound`;
  ten sam wynik dla nieznanego `file_id`, niezgodnego sha, nagrobka i węzła spoza polityki zasobu.
- `file_range_session_bound_to_peer` - sesja otwarta przez A, zakres od C -> `NotFound`.
- `assertion_scope_is_addon_file_only` - asercja `app-route` lub Code Studio odrzucona przez `AddonFileOpen` (i
  odwrotnie).
- `fetch_with_wrong_bytes_is_not_cached` - posiadacz zwraca zmienione bajty -> brak wpisu w keszu, następny
  posiadacz, wynik zgodny.
- `cache_eviction_never_drops_local_or_replicated` - budżet przekroczony, usuwane wyłącznie wpisy `origin = 2`.

### P4d.11 Pytania do właściciela

| # | Sprawa | Rekomendacja |
|---|---|---|
| Q1 | Plik replikowany leży dwa razy na każdym węźle (plik + kawałki w rejestrze, INSERT-y nie są kompaktowane) | Kompaktować operacje kawałków (treść usunięta, pozycja w łańcuchu zostaje - mechanizm retencji UPDATE-ów): od razu po nagrobku, a dla żywego pliku po potwierdzeniu przez wszystkie cele i 24 h. Spóźniony węzeł (także po baseline) dociąga bajty ścieżką naprawy przez mesh (P4d.5). Robione w P4d-2, razem z naprawą |
| Q2 | Progi Notatek i limit instancji | 16 MiB replikowane, do 512 MiB na żądanie, 10 GiB na instancję (ustawienie administratora) |
| Q3 | Opóźnienie cofnięcia dostępu do bajtów | Grant przeglądarki i sesja mesh żyją 10 min; cofnięcie udostępnienia notatki zamyka też granty tej notatki na węźle, który zauważył zmianę (`collab_revoke` / `watch_members` woła to samo czyszczenie). Krótszy TTL tylko kosztem ponownych wywołań addonu |
| Q4 | Plik na żądanie wgrany z telefonu jest dla innych zwykle offline (iOS serwuje tylko na pierwszym planie) | Na węźle iOS/Android `auto` traktuje pliki do twardego limitu 64 MiB jako replikowane (próg magazynu podniesiony do 64 MiB tylko tam), a większe odrzuca czytelnym błędem "za duży do wysłania z telefonu"; telefon nie jest jedynym źródłem dużych plików |

## P4d - odpowiedzi właściciela (2026-12-12)

- Q1: kompaktowanie kawałków w rejestrze (po usunięciu od razu; żywe pliki po potwierdzeniu przez wszystkie cele + 24 h; późniejsze węzły dociągają przez mesh) - w P4d-2.
- Q2: Notatki - replikacja do 16 MiB, na żądanie do 512 MiB, limit 10 GiB na instancję (zmienialny przez admina); uprawnienia odczytu 10 min, cofnięcie udostępnienia czyści uprawnienia notatki od razu.
- Q3 (telefony): na iOS i Androidzie replikacja do 64 MiB, większe odrzucane z komunikatem.
- Q4: `SCHEMA_VERSION` 34 -> 35 przyjęte (wszystkie węzły aktualizowane razem).

## P6 - wynik

Migracja `tentaflow-core/addons/notes/migrations/007_collab.sql`, manifest (wersja 0.5.0, `[[local_table]]
note_view`; 12 tabel lokalnych), czytelnicy w `feed.rs`, `index.rs`, `fts.rs`, `wikilinks.rs`. Bez
`note_versions` (D5), bez `attachment_chunks` (D1). `[[collab_store]]` / `[[file_store]]` w manifeście nie
dopisane: obecny Core ich nie parsuje (P4a, P4d); dopisuje je pakiet, który wprowadza parser.

**Tabele**
- `note_updates(id PK, note_id REFERENCES notes(id), kind 0/1/2, data BLOB, author_user_id, node_id, created_at)`
  + indeks po `note_id`. Klucz obcy natychmiastowy (nie DEFERRABLE): porcja przed wierszem notatki kończy się
  błędem FK w instrukcji, który `map_replicated_sqlite_error` zamienia na `OrderingGap` (czeka). Przy kluczu
  odroczonym błąd przyszedłby z COMMIT, a commit ścieżki replikowanej mapuje `map_sqlite_error` -> `SqlConstraint`
  (konflikt terminalny).
- `attachments` w kształcie **P4d.3**, nie listy z §5.1 / polecenia (id, note_id, doc_ref, ...): `id, note_id
  REFERENCES notes(id), sha256, size, mime, name, mode 0/1, origin_node_id, author_user_id, created_at,
  deleted_at` + własne kolumny addonu `width`, `height`; indeksy `ix_attachments_scope`, `ix_attachments_sha`.
  Powód: P4d.3 mówi wprost, że ta tabela zastępuje szkic A.3.1 i że Core sprawdza kształt przy włączeniu, a tabeli
  replikowanej nie przebudujemy tanio. Do potwierdzenia przez PM; powrót do wersji z `doc_ref` to zmiana tylko
  w `007` i teście Core.
- `note_view(note_id PK, title, content, content_state BLOB, content_sha256 BLOB(32), word_count,
  schema_version, materialized_ms, feed_seq)` + indeks po `feed_seq`. `content_sha256` jako 32 bajty (jak
  `Hash32` w P3), więc `Replace` nie wymaga dekodowania hex. `content_state IS NULL` = tekst jeszcze z `notes`.
- Wypełnienie: `note_view` z `notes` (bez nagrobków) przed triggerami, `ORDER BY id`, `feed_seq = 0`. Zegar,
  znaczniki i indeks FTS (z tabelami cieni) bajt w bajt bez zmian - nic nie jest wysyłane ponownie ani
  indeksowane od nowa.

**Triggery**
- FTS przeniesiony z `notes` na `note_view` (`notes_fts_ai/au` usunięte): `note_view_fts_ai/au` (wiersz tylko dla
  żywej notatki), `notes_fts_trash` (kosz/przywrócenie/czyszczenie przebudowuje wiersz z `note_view`),
  `notes_fts_view_ai` (wiersz notatki wstawiony nad zachowanym widokiem - `accept_remote` - odzyskuje wiersz FTS
  także przy niezmienionym tekście).
- Zegar: `note_view_feed_ai/au` podbijają `note_feed_clock` i `note_view.feed_seq` (lokalne -> lokalne). Zapis do
  `note_view` nie dotyka `notes.feed_seq`, więc instrukcja lokalna nie odpala zapisu do tabeli replikowanej
  (sprawdzone na klasyfikacji Core: test `every_write_statement_respects_the_local_table_split` obejmuje
  `index::view_stmt`). Czytelnicy biorą zmianę jako `MAX(n.feed_seq, v.feed_seq)`.
- `notes_view_legacy_ai/au`: zapis `notes.title/content` (dzisiejsze ścieżki zapisu do czasu P7, wiersz notatki
  z replikacji przed materializacją, `create_row`) odświeża `note_view` tylko gdy `content_state IS NULL`; po
  materializacji dokument jest jedynym źródłem tekstu. Czyta zapisany wiersz, nie `new.*`, bo trigger czyszczenia
  mógł zadziałać wcześniej w tej samej instrukcji. P7 może go zostawić (szkic przed pierwszą porcją) albo usunąć
  w kolejnej migracji razem z kolumnami `notes.title/content`.
- Czyszczenie: `notes_collab_purged` usuwa `note_updates` i `note_view`; `note_updates_purged` usuwa porcję
  spóźnioną po nagrobku; `note_view_purged` usuwa materializację, która dotarła po nagrobku. Załączniki dostają
  nagrobek, nie DELETE (`note_purges_attachments`, `attachments_purged`): `deleted_at = MIN(deleted_at,
  najwcześniejszy purged_at żądań)`, niezależnie od kolejności żądań. DELETE zostawiłby spóźniony replikowany
  `UPDATE attachments SET deleted_at` (P4d usuwa plik przez UPDATE) jako `OrderingGap` na zawsze.
- **Pułapka SQLite** (znaleziona w próbie): w triggerach odpalonych przez `DO UPDATE` upsertu SQLite wymusza
  ABORT i ignoruje ich własne `INSERT OR IGNORE`. Upsert materializacji na istniejącym widoku kończył się
  `UNIQUE constraint failed: note_fts_keys.note_id`. Triggery 007 używają `INSERT ... WHERE NOT EXISTS`.
  Dotyczy każdego przyszłego triggera na tabeli pisanej upsertem.

**Czytelnicy**: `feed.rs` (`row_cols` z `note_view`, `reader_stmt` After/Own i `fanout_stmt` przez
`n.id IN (SELECT ... notes ... UNION SELECT ... note_view ...)` - oba zegary przez własne indeksy; paczka
rozsyłki filtruje po `MAX` <= znacznik indeksu, więc nie wyprzedza indeksowania), `index.rs` (`pending_stmt`
z tekstem z `note_view`, porządek po `MAX`), `fts.rs` (`rank_stmt` tytuł z widoku, `bodies_stmt` z
`note_view`), `wikilinks.rs` (tytuły kandydatów i linków przychodzących z widoku). Pozostałe pliki z A.1
(`db.rs`, `blocks.rs`, `search.rs`, `ui_*`, `tags.rs`, `analysis.rs`) czytają jeszcze `notes` - P7.

**Eksporty addonu**: `on_collab_materialize` dodany (`lib.rs` -> `index::store_materialized`): sprawdza
`store == "notes"` (`index::COLLAB_STORE`), zapisuje wszystkie dokumenty partii jedną transakcją przez
`index::view_stmt` (upsert z `WHERE excluded.materialized_ms >= note_view.materialized_ms`, idempotentny), błąd
-> kod 1 (Core powtarza). Tagi, wiki-linki i normę tytułu liczy następny tick (widok podbił zegar); aliasy
dawnych tytułów (J20) i `send_own` po materializacji to P7. `on_collab_access` NIE dodany - zostaje dla P7, bo
wymaga decyzji (dostęp do notatki w koszu, koszt `resolve_user_ctx` per użytkownik w partii). Bez niego Core
odmówi włączenia addonu z `[[collab_store]]` (P3), więc P7 dodaje oba razem z sekcją manifestu.

**Rozjazdy plan / kod**
- A.3.1 "note_view_title_norms: zastępuje trigger normy tytułu z 006" - w 006 nie ma takiego triggera; normę
  liczy addon (`index.rs`), bo SQL nie umie złożyć tytułu. Bez zmian: tick indeksuje po zegarze widoku.
- J21 / Z1 ("addon nie pisze `note_view`") jest nieaktualne przy D3 b: autoryzator P4a ma odrzucać zapisy addonu
  do `note_updates` i `attachments`, ale NIE do `note_view`; zapisy z triggerów (`notes_view_legacy_*`) nie są
  własnymi zapisami instrukcji.
- **Do P4b / właściciela `storage_sql_exec.rs`**: `accept_remote` INSERT-u do `notes` dla notatki z porcjami
  kończy się `FOREIGN KEY constraint failed` (`delete_existing_primary_key` usuwa rodzica). Sprawdzone w sqlite3 na
  prawdziwych migracjach; `PRAGMA defer_foreign_keys = ON` w transakcji `accept_remote` (przed DELETE) to naprawia
  - DELETE + INSERT tego samego klucza przechodzą, widok i FTS zostają. Nie zmieniałem Core (poza zakresem).
  Test Core sprawdza `accept_remote` na notatce bez porcji.

**Testy** (zasada 10, po jednym przypadku):
- addon `migration_tests::migration_007_fills_note_view_without_moving_the_clock` (prawdziwe migracje,
  `testdb.rs`): widok wypełniony dla wszystkich poza nagrobkiem, FTS/zegar/znaczniki bez zmian, potem zmiana
  widoku przepisuje FTS, podbija zegar i trafia do `pending_stmt`;
  `every_write_statement_respects_the_local_table_split` rozszerzony o `view_stmt` i 12 tabel lokalnych;
  `feed::fan_out_batches_stop_at_the_index_mark` i `index::batches_walk_the_clock` przepisane na dwa zegary.
- Core `tentaflow-core/tests/notes_collab_write_paths.rs` (prawdziwe migracje przez `apply_migrations`, tabele
  lokalne z `manifest.toml`): `exec_for_addon` (notatka -> widok i FTS, przechwycone tylko `notes`;
  materializacja lokalna nieprzechwycona, FTS z nowego tekstu, `v.feed_seq > n.feed_seq`, stary zapis
  `notes.content` nie nadpisuje materializacji), `transaction_for_addon` (lokalna + replikowana, kosz zdejmuje
  FTS), `apply_replicated_write` (przywrócenie odbudowuje FTS z widoku; porcja przed notatką -> `OrderingGap`,
  po notatce przechodzi; czyszczenie usuwa porcje i widok, nagrobek załącznika, porcja spóźniona nie zostaje),
  `accept_remote` (wiersz notatki podmieniony, FTS wraca z widoku).

## P4a - wynik

**Zrobione** (A.4 bez materializacji, załączników i dyktowania):
- `tentaflow-core/src/collab/`: `mod.rs` (`CollabService` globalny: pokoje po (org, addon, doc), rejestr uchwytów,
  połączenia collab, ticker 1 s), `room.rs` (Doc Yjs UTF-16, uczestnicy, bufory per autor, porcje czekające na
  poprzedników, obecność; operacje pod blokadą zwracają `Effects`, I/O po jej zwolnieniu), `store.rs` (odczyt
  stan + porcje po `upto_rowid`, zapis partii przez `transaction_for_collab`, `__tentaflow_collab_state`,
  rejestr `__tentaflow_collab_clients`), `handles.rs` (uchwyty, outbox 256 ramek / 4 MiB z dzieleniem na `Part`,
  przepełnienie = `Resync` uchwytów połączenia), `validate.rs` (id klienta przez `insertions(true)`, limity,
  składanie `Part`), `presence.rs` (TTL 30 s, `PresenceGone`).
- Host functions `collab_open_v1` / `collab_apply_v1` / `collab_revoke_v1` (`addon/host_functions/collab.rs`,
  rejestracja wspólna wasmtime/wasmi), audyt z id i rodzajem odmowy, bez treści.
- `dispatch/collab.rs` + `ws_binary.rs`: `CollabCbor` omija dispatcher (bez slotu, bez odpowiedzi transportowej),
  outbox połączenia drenowany jako `CollabEnvelope`, `drop_connection` przy zamknięciu gniazda.
- `[[collab_store]]` w manifeście (`lifecycle.rs::parse_collab_store`, kontrola schematu po migracjach),
  uprawnienie `collab`, reguła J21 w `storage_sql_exec.rs` (`CollabTableBlocked`; dopuszczone: ścieżka Core,
  replikowany INSERT, triggery addonu). `tentaflow-richdoc` jako zależność i build-dependency, `build.rs`
  generuje `www/js/generated/richdoc-schema.js`. Dokumentacja: `ADDON_HOST_FUNCTIONS.md` §6c.

**Semantyka** (do P4b/P6/P7):
- Zapis: partia per autor 300 ms po pierwszej zmianie albo 64 KiB, od razu przy `Leave`/`Flush`/rozłączeniu/
  zwolnieniu pokoju; jedna partia autora w locie, `Saved{upto_seq}` po commicie. Wiersz: `id` = hex SHA-256 porcji
  (scalonej `merge_updates_v1`), `kind` 1 edytor / 2 zapis bez klienta, `INSERT OR IGNORE`, aktor = autor.
  Błąd przejściowy = ponowienie po 1 s; trwały (brak rodzica, za duże do replikacji) = `Closed{not_found}`
  uchwytów autora.
- Porcja z brakującymi poprzednikami jest stosowana i rozsyłana, ale zapisywana dopiero po integracji; powyżej
  1 MiB takich porcji pokój jest odbudowywany z magazynu i wszyscy dostają `Resync`.
- Stan `__tentaflow_collab_state` zapisywany co 5 s pracy i przy zwolnieniu, tylko gdy nie ma niezapisanych ani
  czekających porcji. Porcje innych zapisujących (replikacja) pokój doczytuje co 5 s (`rowid > upto_rowid`) i
  rozsyła - do czasu haków P4b to jest jedyna ścieżka "na żywo" dla porcji z innych węzłów.
- `collab_open_v1` tylko z `Action`/`PanelOpen` niezastąpionego wywołania i połączenia tego samego użytkownika.
  `Join.prior_client_id` przyjmowany tylko, gdy rejestr pokazuje tego samego użytkownika i dokument (max 4 id).
  Uchwyt `write` ze `schema` < `meta.schema` dokumentu = `Closed{outdated}`.
- `ApplyMarkdown` = `Replace` z `kind` 1 poza pętlą odczytu; `stale` = `Resync` do uchwytu. `Transcribe` =
  ProtocolError (P4c).
- Limity: 256 pokojów / instancję, 64 uchwyty / pokój, 32 / połączenie, porcja 4 MiB, markdown 1 MiB, pozycja
  obecności 1 KiB, doc_id 256 B; zwolnienie pokoju 5 min bez uczestników.

**Rozjazdy plan / kod i luki**
- Nowy klucz manifestu `doc_column` (szkic planu go nie miał): Core musi znać kolumnę id dokumentu w
  `updates_table`. Dopuszczony jeden wpis na addon.
- `addons/notes/manifest.toml` (na prośbę koordynatora, po P6): dodane `[[collab_store]] name = "notes",
  parent_table = "notes", updates_table = "note_updates", doc_column = "note_id", attachments_table =
  "attachments"` oraz `[[permission]] id = "collab"`. Kod addonu nie pisze `note_updates` / `attachments`
  bezpośrednio, tylko triggerami (`note_purges_*`), które J21 dopuszcza.
- J21 w tym kodzie = tylko `updates_table` + `attachments_table`. `note_view` (`[[local_table]]`) NIE jest
  blokowane: przy D3 b pisze go addon w `on_collab_materialize` (Z1 "addon nie pisze `note_view`" nieaktualne).
- `CollabApplyInput` nie ma tytułu, więc `create` nie ustawia tytułu (J20). Propozycja: pole append-only
  `5?: title tstr` (P3).
- Kontrola obecności eksportów `on_collab_materialize` / `on_collab_access` (D3, opisana w
  `ADDON_HOST_FUNCTIONS.md`) nie jest jeszcze wpięta w `check_wire_rev` - zostaje dla P4b razem z wywołaniami.
  Stan dziś: Notatki deklarują `[[collab_store]]`, mają `on_collab_materialize`, nie mają `on_collab_access`
  (P7) i włączają się normalnie, bo P4a niczego nie sprawdza. **P4b nie może wpiąć tej kontroli przed P7**,
  inaczej Core odmówi włączenia Notatek.
- Brak haka zamknięcia w `bootstrap.rs`: twarde wyjście procesu może zgubić do 300 ms edycji (zwykłe
  rozłączenie i zwolnienie pokoju zapisują od razu).
- Rejestr `__tentaflow_collab_clients` nie jest przycinany.
- `storage_sql.rs` zmieniony poza listą plików: tabele `__tentaflow_collab_{tables,state,clients}` w bootstrapie
  bazy addonu i `set_collab_tables`.
- Znalezisko P6 (FK przy `accept_remote` INSERT-u `notes` z porcjami) nie jest ruszane w P4a.

**Testy** (zasada 10): `collab::validate` (obce id klienta, składanie `Part` z budżetem), `collab::tests`
(uchwyt `read` nie pisze, uchwyt tylko na połączeniu tego samego użytkownika, revoke zamyka uchwyty użytkownika
i jego dalsze porcje nie trafiają do dokumentu, zbieżność 3 autorów w 6 permutacjach z duplikatami i porcjami
przed poprzednikami - pokój i świeży odczyt magazynu równe referencji, zamknięcie pokoju przed upływem 300 ms
zachowuje tekst i nic nie jest zapisywane per znak, `replace` na nieaktualnej bazie nic nie zapisuje),
`storage_sql_exec::collab_tables_are_written_by_core_only` (J21 na wszystkich ścieżkach).

## P5 - wynik

- Nagłówek CSP HTML dashboardu (`src/api/dashboard/server.rs`, `make_response_with_origin`):
  `frame-ancestors 'none'; base-uri 'self'; object-src 'none'; img-src 'self' data: blob:`. Żaden plik
  `www/*.html` produktu nie ma meta CSP (jedyna jest w `test-fixtures/addon-ui-mock`), więc nic tam nie
  zmieniano. Strona `/oauth/addon/callback` ma własne, ostrzejsze CSP (`default-src 'none'`), bez zmian.
- Przegląd użyć obrazów w `www/`: wszystkie adresy wystawiane przez Core są względne i same-origin
  (`/frames/...` kamer, ML Studio i nagrań, eksporty, `/__project_attachment/...` przez service worker,
  `/tentaflow.png`, `/img/icons.svg`); `data:` potrzebne dla podglądów base64 (ML Studio, `tf-mime-output`)
  i ikon SVG w CSS; `blob:` dla zrzutów Meeting Live, załączników Projektów, eksportu struktury
  organizacyjnej i iframe `tf-addon-ui-frame` (dokument `blob:` dziedziczy CSP rodzica). Transport
  (`/wt/api`, `/ws/api`) zawsze na `location.origin`, więc dashboard nie pobiera obrazów z innego węzła.
  Czcionki Google to `font-src`/`style-src`, poza zakresem `img-src`.
- `data-markdown-renderer.js`: obraz `http(s)` z innego originu nie staje się `<img>` - rysowana jest
  zaślepka `.tf-markdown__image-external` z nazwą hosta i tekstem alternatywnym (klucz
  `sdk_runtime.markdown_external_image` w pięciu językach, styl w `controls.css`). Przycisk "Załaduj"
  przez Core należy do P4c/P8b. Obraz z własnego originu renderuje się jak dotąd.
- `tf-avatar.js`: `src` przez przypisanie właściwości zamiast `innerHTML`.
- Pozostałe renderery SDK z adresem podanym przez addon (`specialized-content-renderer`, `Image` w
  `data-specialised-renderer`, ikona `asset`, awatary list, `tf-canvas`) nie dostały zaślepek: obcy adres
  blokuje CSP (brak żądania sieciowego), ale w konsoli pojawia się naruszenie i obraz jest pusty. Notatki
  przechodzą na `RichEditor` z własną zaślepką (P8b).
- Weryfikacja: build `release-fast` (binarka 12:05, EXIT 0, `-j 4`, po zakończeniu buildów innych
  agentów). Test `tests/e2e/dashboard-csp-img-src.spec.js` (projekt `dashboard-csp-img-src`) 1/1:
  nagłówek z `img-src`, renderer Markdown bez `<img>` i bez żądania do obcego hosta, surowy `<img>` z
  obcym adresem zablokowany przez CSP (`securitypolicyviolation` `img-src`, żądanie bez odpowiedzi z
  błędem `csp`). Test jednostkowy `data-markdown-renderer.test.js` 22/22 (przypadek obrazu
  zewnętrznego zamiast dawnego ładowania). Przegląd w przeglądarce (Playwright, świeży węzeł,
  zalogowany admin, 38 ekranów: dashboard, apps-home, chat, services, hub, catalog, prompts, flows,
  scheduler, analytics, benchmark-studio, tentanas, tentaquant, ml-studio, robots, maps, skills,
  agents, code-studio, projekty, mesh, clusters, tentabus, users, access-keys, roles-catalog,
  org-structure, rules, settings, audit, events, legal, addons, my-accounts, profile, meeting,
  translate, profiling-sessions): 0 naruszeń CSP poza celową sondą, żądania obrazów tylko do
  własnego originu. Ograniczenie: świeży węzeł nie ma kamer, zbiorów ML ani załączników, więc
  ekrany z takimi obrazami sprawdzono przeglądem kodu, nie w przeglądarce. Po przebiegach brak
  procesów `tentaflow` uruchomionych przez P5.

Wyniki: `tentaflow-addon-notes` 180/180, clippy addonu bez ostrzeżeń; `tentaflow-core --test
notes_collab_write_paths` 1/1 (build Core w tym przebiegu kompilował się mimo równoległych zmian innych pakietów).

## P8a - wynik

**Paczka** (`scripts/vendor-editor/`): `package.json` z dokładnymi wersjami z P0 (yjs 13.6.33, y-prosemirror 1.3.7,
y-protocols 1.0.7, lib0 0.2.121, prosemirror-* jak w P0, esbuild 0.28.2), `package-lock.json` (lokalny `.gitignore`
odwraca globalne ignorowanie lockfile'ów i ignoruje `node_modules/`), `entry.mjs`, `build.mjs`. Uruchomienie:
`npm ci --ignore-scripts && node build.mjs`; `node build.mjs --check` przebudowuje w pamięci i odrzuca różnicę z
zatwierdzonymi plikami. Build odmawia, gdy pakiet pochodzi z więcej niż jednego katalogu (jedna kopia `yjs`/`lib0`),
gdy brak `yjs` albo gdy pojawi się `eval`/`new Function`. Brak `postinstall` esbuild jest nieszkodliwy (binarka z
opcjonalnego `@esbuild/<platforma>`) - opisane w nagłówku. Wynik w `www/js/vendor/editor/`: `editor-vendor.js`
384 967 B min / 120 659 B gzip (bez jawnych eksportów `lib0/encoding|decoding` z sondy), `LICENSES.txt` (17 pakietów,
wszystkie MIT), `VERSIONS.json`. Dwa przebiegi dają te same bajty. Pliki są zatwierdzane jak reszta `www/js/vendor`
i trafiają do precache przez manifest zasobów (sprawdzone w wygenerowanym `asset-manifest.js`).

**build.rs** (`collect_wwwroot_files`): katalog `node_modules` jest pomijany. Równoległy build innego pakietu
skompilował już tę zmianę: manifest ma 837 wpisów, żadnego z `node_modules` (wcześniej 3352 pliki happy-dom).

**Klient współedycji** (`www/js/lib/collab/`):
- `collab-client.js` - `CollabClient` (kodek i transport wstrzykiwane): składanie `Part` po `msg` w kolejności
  indeksów, limit 8 MiB oczekujących bajtów na połączenie; zły indeks/`total`, puste dane albo przekroczenie limitu
  porzucają wiadomość i każda zajęta sesja dostaje syntetyczny `resync` (`Part` nie ma uchwytu). Ramki uchwytu,
  którego nikt jeszcze nie zajął, są buforowane od `Hello` (do 256 ramek, przy przepełnieniu najpierw znikają
  `remote_update`, bo pokrywa je różnica po `Join`); uchwyt niezajęty przez 2 min dostaje `Leave`. Zerwanie albo
  wymiana połączenia kończy wszystkie uchwyty. `startCollabClient(wasm, client)` uruchamia jeden klient strony
  (dekoder/enkoder z wasm, koperta `META_HEARTBEAT`) - wywoływany w `modules/addon-app.js` przy podpięciu klienta
  sesji panelu, więc `Hello` sprzed potwierdzenia akcji nie ginie; pierwszy `Hello` rozpoczyna ładowanie paczki.
- `doc-store.js` - `DocStore`/`DocEntry` po (addon, `note_id`), tylko w pamięci karty. Po `Hello`: stan z ramki
  stosowany z pochodzeniem zdalnym, `ydoc.clientID` = id z Core, `Join{state_vector, schema:
  RICHDOC_SCHEMA_VERSION, prior_client_id}` (`prior` = poprzednie id, gdy zostały niepotwierdzone zmiany), potem
  niepotwierdzone porcje scalone (`Y.mergeUpdates`) w jednej ramce `Update` z ostatnim `seq` - wyłącznie własne
  porcje, więc nigdy wstawienia spod cudzego klienta. `Resync` robi to samo bez `prior`. `Saved{upto_seq}` usuwa
  porcje; stan `connecting / saving / saved / offline / closed / outdated`. Gotowość (montowanie edytora) =
  lokalny wektor stanu ≥ wektor z `Hello`. Zwolnienie przez edytor: po 2 s bez ponownego użycia `Flush`, a `Leave`
  dopiero po `Saved` wszystkiego; niewysłane zmiany offline zostają, `beforeunload` ostrzega. `Mod+S` = `Flush`.
- `presence.js` - `PresenceBridge` z P0 K8: stany zdalne w `awareness.states`, `meta.lastUpdated` odświeżane przy
  każdej ramce, zdarzenia `change`/`update` z `remote`, kolor `#rrggbb` z tonu, `removeAwarenessStates` dla
  `PresenceGone` i zerwania. Kursor lokalny wysyłany jako binarne pozycje względne (co najwyżej co 50 ms; odświeżenie
  awareness co 15 s idzie tą samą drogą). `rekey()` przenosi stan lokalny na nowe id klienta po ponownym połączeniu
  (inaczej wtyczka kursorów narysowałaby własny kursor jako cudzy). `destroy()` zatrzymuje interwał Awareness.

**Edytor**: `www/js/lib/editor/schema.js` (z listy P8b, potrzebny już tu do wyświetlenia treści) buduje schemat
wyłącznie z `generated/richdoc-schema.js` i dodaje `toDOM`/`parseDOM`; węzeł bez mapowania DOM wywraca budowę.
Linki tylko `http(s)`/`mailto`/względne, obrazy jako zaślepka z `data-src` (ładowanie: P4c/P8b).
`documentFitsSchema` sprawdza `meta.schema`, węzły, atrybuty, znaki (z sufiksem skrótu) i ich atrybuty; przy
niezgodności y-prosemirror NIE jest wiązany (także `yXmlFragmentToProseMirrorRootNode` usuwa nieznane węzły z
dokumentu), pokazywany jest czysty tekst i komunikat z przyciskiem przeładowania; to samo przy `Closed{outdated}`.
`components/tf-rich-editor.js` (light DOM): tytuł jako jednowierszowy ProseMirror związany ręcznie z `Y.Text
title` (diff prefiks/sufiks, mapowanie zaznaczenia przez deltę, własny `Y.UndoManager`, Enter przechodzi do treści,
wklejanie bez nowych linii), treść `ySyncPlugin` + `yCursorPlugin` + `yUndoPlugin` + `baseKeymap`, placeholder,
klik w wiki-link (czytanie: klik, edycja: Mod+klik) -> `link_action_id` z `{title}`. Style w `controls.css`
(w tym wymagane reguły `prosemirror.css` i kursory `ProseMirror-yjs-cursor`), 4 klucze i18n `sdk_runtime.rich_editor_*`
w pięciu językach.

**Renderer 0x0613** (`sdk-runtime/specialized-rich-editor-renderer.js`, rejestracja w `bootstrap.js`): klucze 0-9
przez `assertOnlyKnownFields`; `doc_path` -> `{note_id, handle}` (subskrypcja, nowy uchwyt otwiera od nowa);
`read_only` i `mode_path = "reading"` -> tylko odczyt; `status_path` dostaje stan zapisu przez lokalny `SetState`
(`mode_path`/`status_path` muszą być `__ui`). `toolbar`, `dictation`, `link_collection_id`, `link_title_field` są
walidowane i przekazane jako atrybuty elementu dla P8b/P8c (pasek, podpowiedzi `[[`, dyktowanie, tryb źródła nie
są w P8a). `renderer-field-keys-parity.test.js` zielony, tag dopisany w `component-registry-completeness.test.js`.

**Pomiary** (Chromium 1228 z Playwright, strona z prawdziwym `tf-rich-editor`, `DocStore`, `CollabClient` i paczką,
transport podstawiony): notatka 5 000 słów pisana słowo po słowie przez dwóch klientów z poprawkami i pogrubieniami
(stan 114 KB, `Hello` ze stanem), 25 otwarć po rozgrzaniu: od `setDocument` do następnej klatki p50 14,9 ms, p95
18,0 ms (montowanie p95 15,2 ms); pierwsze otwarcie w karcie 50-70 ms (zimny JIT, paczka już wczytana). Otwarcie nie
wysyła żadnej porcji (0 we wszystkich przebiegach). Złote dokumenty P2 (`polish`, `blocks`, `table`, `link-title`)
przechodzą `documentFitsSchema` i otwierają się z `ySyncPlugin` bez żadnej porcji (sprawdzone jednorazowo w
happy-dom, test usunięty). Czas od kliknięcia obejmuje jeszcze akcję addonu i `Hello` - do potwierdzenia w P9.

**Testy** (zasada 10): `www/js/lib/collab/collab-client.test.js` (dopisany do skryptu `npm test`), 3/3: `Part`
składany w jedną ramkę przed zajęciem uchwytu, otwarcie wysyła tylko `Join`, zepsuta wiadomość `Part` -> ponowny
`Join` i zwolniony budżet; `Resync` -> `Join` + jedna porcja z wyłącznie niepotwierdzonymi zmianami (zapisane nie
wracają); ponowne połączenie -> nowy uchwyt, `Join{prior_client_id}` ze starym id, zmiany offline wysłane spod
starego id, kolejne spod nowego. Zestaw `npm test` w `www`: 681/682 - jedyny błąd to
`modules/tentanas/format.test.js` (kody odmów TentaNas bez tłumaczeń), niezwiązany z P8a.

**Poza zakresem / ryzyka**: Firefox i IME w WebKit niesprawdzane (P9); `prior_client_id` niesie jedno poprzednie id
(przy dwóch zerwaniach z niezapisanymi zmianami pod dwoma id Core odrzuci starsze); pliki `*.test.js` z `www`
trafiają do manifestu jak dotychczas (także nowy test).

## P7 - wynik

**Edytor** (`ui_workspace.rs`): slot edytora zawiera `RichEditor` 0x0613 (`note-editor`), `doc_path = ed.doc`
= `{note_id, handle}` z `collab_open_v1` w tej samej wiadomości co fragment, `mode_path = __ui.ed_mode` (domyślnie
`visual`, utrwalany), `status_path = __ui.ed_status`, `link_action_id = open_link`, podpowiedzi `[[` z kolekcji
`notes` (pole `title`), `dictation` tylko przy notatce zapisywalnej i aliasie `notes-stt` podpiętym do żywego celu.
Uchwyt `Write` dostaje właściciel i udział `write`, gdy notatka nie jest w koszu; w pozostałych przypadkach `Read`
plus `read_only`. Szkic otwiera pokój z `create_row` (wiersz `notes` wstawia Core z pierwszą zmianą); szkic jest
zużyty, gdy wiersz istnieje (`drafts::is_open_stmt` z `NOT EXISTS`), więc `close_stmt` zniknął. Usunięte: pola
tekstowe tytułu/treści, zapis z debounce, konflikt i jego trzy akcje, kopia, liczniki, znaczek "zapisano", `Mod+S`,
`flush_edits` (także przed przełączaniem kart), `TabRecord.stamps/stash/editor`, pola dyktowania w sesji,
`ui_dictate.rs`, możliwości `debounce`/`flush_debounce` i uprawnienia `document.read/write` w manifeście (dyktowanie
robi Core, P4c). Kontrolki udostępnienia/przypięcia/kosza szkicu pojawiają się dopiero po ponownym otwarciu (addon
nie wie o pierwszej zmianie w pokoju).

**Wiki-link z edytora** (`open_link`, `{title}`): addon nie może dopisać karty (`__ui` pisze tylko przeglądarka,
brak `Command` dodającej kartę), więc akcja rozwiązuje tytuł dla czytelnika (`wikilinks::resolve`) i pokazuje na
pasku stanu przycisk "Otwórz" (ta sama sekwencja karty co lista) albo "Utwórz „…”" (`create_from_link`). Jedno
kliknięcie więcej niż w specyfikacji A.6.2; bezpośrednie otwarcie wymaga lokalnej akcji przeglądarki w P8b.

**Zapisy przez `collab_apply_v1`**: tworzenie (UI z tytułem z wiki-linku, `create_note` z narzędzi i bloków) =
`Create` z `create_row` i `title`, wiersz z pustymi `title/content` (Core nie robi backfillu), potem tymczasowy
widok (`provisional_view_stmt`, tylko gdy `content_state IS NULL`) i indeks. `append_note` = `Append` (bez pętli
konfliktów; limit 256 KiB liczony od tekstu widoku). Zmiana nazwy/usunięcie tagu: tagi jawne LWW jak dotąd, `#tag`
w treści przez `Replace` z `base_sha256` widoku; `Stale` lub brak skrótu = ponowny odczyt, najwyżej 3 razy, potem
notatka pominięta (log). `Field::Title/Content`, `NoteEdit`, `save_note`, `find_conflict`, `save_stmts`,
`commit_dictated_content`, `origin`, `title_ms/content_ms` w `NoteDetail`/`WriteTarget` usunięte.

**Odczyty z `note_view`**: `get_note`, `write_target` (z `content_sha256`), powiązania, graf, metadane i LIKE
wyszukiwania, analiza (`analyze_note`, debounce kolejki), skan tagów. Nowa kolumna `note_view.edited_ms` (007):
`created_at` najnowszej zmiany dokumentu; czas zmiany notatki = `MAX(n.updated_at, v.edited_ms/1000)` w liście,
grafie, wyszukiwaniu i debounce analizy (edycja w pokoju nie rusza `notes.updated_at`). `edited_ms` czytany osobnym
zapytaniem: zapis do tabeli lokalnej czytający `note_updates` Core odrzuca jako mieszany.

**`on_collab_materialize`** dopisuje w tej samej transakcji alias dawnego tytułu, gdy inne notatki linkują stary
(J20), i wpis do `analysis_queue` przy zmianie tekstu (nie przy pierwszej materializacji notatki sprzed N4, żeby
upgrade nie analizował wszystkiego od nowa); po zapisie `index::run_batch` + `feed::fan_out`.

**`on_collab_access`** (`access.rs`): jedno `directory_users()` + jedno zapytanie na 200 par (`WITH q(...) VALUES`,
grupy przez `json_each`), bez N+1. Właściciel lub udział `write` = `Write`, w koszu `Read`; udział `read` = `Read`;
nieaktywny/nieznany użytkownik, nagrobek, brak notatki, błąd = brak odpowiedzi (fail closed). Decyzja: notatka w
koszu jest tylko do odczytu dla każdego, kto mógł ją czytać, także właściciela. Addon sam odwołuje uchwyty:
przeniesienie do kosza, usunięcie trwałe, opróżnienie kosza, retencja (`collab_revoke(note, None)`), zapis
udostępnień (porównanie dostępu wszystkich aktywnych przed/po, odwołanie przy spadku) i kurczenie członkostwa w
`feed::watch_members` (odwołanie tam, gdzie nie ma już `Write`).

**i18n**: usunięte klucze konfliktu, kopii, licznika, "zapisano", placeholdera tytułu i całe `notes.dictation.*`;
dodane `notes.workspace.link_open/link_found/link_missing`; pięć języków, 280 kluczy, parytet.
`DESCRIPTION.md` opisuje edytor, dyktowanie przez Core, kosz tylko do odczytu i dopisywanie przez dokument.

**Testy** (zasada 10): nowe `access::access_follows_the_acl_and_the_trash_is_read_only` (odmowa nie-czytelnikowi,
udział cofnięty, kosz `Read` dla właściciela i pisarza, nagrobek/brak = nic), `access::a_lowered_access_is_revoked`,
`index::materialization_keeps_linked_titles_and_queues_edits`, `ui_workspace::a_read_only_note_gets_a_read_only_editor`;
przepisane: zbieżność LWW (props/pin/folder), test tagów (skan widoku + props), tworzenie w `blocks`, klasyfikacja
lokalne/replikowane (z `provisional_view_stmt` i `enqueue_stmt`), szkice; usunięte testy zapisu z konfliktem,
`a_held_save_keeps_the_base_of_its_editor`, test flush przed przełączeniem. `cargo test -p tentaflow-addon-notes`
169/169, clippy (wasm32-wasip1 lib i natywne testy) bez ostrzeżeń w addonie.

**Do przekazania**: CLAUDE.md nadal opisuje `flush_debounce` i test `every_editor_switch_starts_with_the_flush`
(P10). Backfill P4b zapisuje `created_at` aktualizacji początkowej w sekundach (`notes.created_at`), edytor w ms -
nieszkodliwe dla `edited_ms` (MAX), ale niespójne. `on_collab_materialize` działa na każdym węźle, więc alias i
`analysis_queue` (tabele replikowane) zapisuje każdy węzeł z tym samym kluczem (`INSERT OR IGNORE`/`REPLACE`) -
idempotentne, ale generuje operacje w Ledgerze. Test integracyjny Core `tests/notes_collab_write_paths.rs` ma własną
kopię SQL widoku bez `edited_ms` (działa dzięki DEFAULT 0).

## P8b - wynik

**Zrobione** (`www/js/lib/editor/*`, `tf-rich-editor.js`, `css/controls.css`, i18n):
- `commands.js` - polecenia na schemacie z `richdoc-schema.js`: znaczniki B/I/U, przekreślenie, wyróżnienie, kod,
  rozmiar (S/M/L/XL, M = brak znacznika), kolor, link (`http`/`https`/`mailto`, inne odrzucane), typ bloku (tekst,
  H1-H3, cytat, kod), listy punktowana/numerowana/zadań, wcięcia, linia, blok wyróżniony, twarde łamanie.
- `toolbar.js` - jeden rząd przyklejony nad tekstem (tylko `tf-button`/`tf-menu`/`tf-modal`/`tf-input`): cofnij/ponów
  (stan z `yUndoPluginKey`), styl akapitu, rozmiar, B/I/U, listy, link w `tf-modal`, tabela (siatka 8x8 myszą i
  strzałkami poza tabelą, menu operacji w tabeli), „Więcej” (przekreślenie, wyróżnienie, kod, link do notatki, blok
  wyróżniony, linia, wcięcia, kolory). Pływający pasek zaznaczenia (B/I/link/rozmiar). Stan przycisków przez
  `aria-pressed` (rozszerzenie `tf-button`), bez przebudowy DOM przy każdym klawiszu.
- `slash-menu.js` + `suggest.js` - menu `/` (fold, bez spacji w zapytaniu, wiersz „brak pasujących”); wspólny
  typeahead trzyma fokus w edytorze, aktywny wiersz przez atrybut `active` (rozszerzenie `tf-menu-item`).
- `input-rules.js` - `#`-`###`, `>`, `-`/`*`/`+`, `1.`, `[ ]`/`[x]`, `` ``` ``, `---`, `**`/`*`/`_`/`` ` ``/`~~`/`==`,
  tagi i wzmianki po spacji (składnia jak `richdoc/markdown/syntax.rs`), `[[...]]`.
- `wikilinks.js` - `[[` podpowiada do 8 tytułów z kolekcji (`link_collection_id`/`link_title_field`, bez bieżącej
  notatki) plus „Link do „…””, gdy brak dokładnego trafienia. Kolekcja czytana leniwie przy wpisaniu, bez Core.
- `tables.js` - wstawianie z wierszem nagłówka, Tab/Shift-Tab (Tab w ostatniej komórce dodaje wiersz), dodawanie i
  usuwanie wierszy/kolumn (nagłówek chroniony), wyrównanie kolumny, usunięcie tabeli. Enter w komórce = twarde
  łamanie, więc komórka zawsze ma jeden akapit.
- `paste.js` - HTML przez schemat ProseMirror (parseDOM dla wszystkich atomów w `schema.js`, kopiowanie w edytorze
  zachowuje linki do notatek, tagi, przypisy, obrazy, surowe bloki); w komórce wklejone bloki są spłaszczane do
  jednej linii z twardymi łamaniami (także `<p>` z HTML); znaczniki zdejmowane z atomów inline po każdej zmianie.
- `node-views.js` - obraz jako atom: zewnętrzny `http(s)` pokazuje placeholder z P5 (`markdown_external_image` +
  host + alt), bez pobierania; zadanie z `tf-checkbox` (zmiana tylko w trybie edycji).
- `keymap.js` - skróty z §9 NOTATKI_PLAN (Mod-z/Shift-z/y, Mod-b/i/u, Mod-s = flush, Tab, Shift-Enter, Mod-Enter).
- Tryby: `visual` i `reading` w samym edytorze (status: liczba słów + `tf-segmented` Wizualny/Czytanie); tryb pisany
  lokalnie do `mode_path` (`__ui.ed_mode`) przez `runLocal`, bez akcji addonu. P7 nie dodaje własnego przełącznika.
- 63 klucze `sdk_runtime.rich_editor_*` w pięciu językach (parytet, liczba słów przez `{count|…}`).
- Każdy klawisz działa lokalnie (bez rund do addonu i Core); liczba słów odświeżana z opóźnieniem.

**Pliki spoza listy** (konieczne): `sdk-runtime/specialized-rich-editor-renderer.js` (przekazuje toolbar, tryb,
kolekcję i pole tytułu), `components/tf-menu.js` (atrybut `active`), `components/tf-button.js` (`aria-pressed`),
`index.html` (22 ikony w sprite: undo, redo, heading, bold, …, arrow-down/right), `www/package.json` (glob testów).

**Test** (zasada 10): `js/lib/editor/schema.test.js` - specyfikacje węzłów/znaczników/atrybutów/domyślnych równe
`richdoc-schema.js`, przykład pokrywający cały schemat wraca równy przez DOMSerializer/DOMParser i przez
y-prosemirror (`documentFitsSchema` ok), konstrukcja poleceń/tabel/reguł nie rzuca. Sprawdzone, że zepsuty parseDOM
łapie. Jednorazowo (nie zostawione): złote dokumenty P2 otwarte z pełnym zestawem wtyczek wysyłają 0 aktualizacji
(`fixTables` nic nie zapisuje), reguły/slash/wikilinki/Tab/wklejanie w komórce działają w happy-dom.
`npm test`: 676/684; 8 porażek istniało przed P8b (aria w `tf-button` w testach rendererów, `MutationObserver` w
feedback-overlay, kody TentaNas w `format.test.js`).

**Brak ścieżki w Core (do decyzji, D4)**:
- tryb źródła: `ApplyMarkdown` przyjmuje tylko pełne `Replace` z `base_sha256`, ale nie ma ramki zwracającej
  przeglądarce kanoniczny markdown dokumentu i jego sha - bez niej edytor nie pokaże źródła ani nie zbuduje bazy.
  Przełącznik ma dziś tylko Wizualny/Czytanie.
- wklejanie markdownu: brak trybu „wstaw w miejscu kursora” (albo ramki markdown → fragment). Do tego czasu
  `text/plain` wkleja się jako tekst, a reguły wejściowe działają przy pisaniu.

**Po P4c**: wysyłanie obrazu (przycisk, wklejenie, upuszczenie), odczyt załączników `att:` w `ImageView` (punkt
rozszerzenia: `node-views.js`), „Załaduj”/„Zapisz w notatce” dla obrazów zewnętrznych, dyktowanie (P8c, atrybut
`dictation` już przekazywany), tryb źródła i wklejanie markdownu po dodaniu ramek Core, uchwyty przeciągania
wierszy/kolumn (N8).

## P4b - wynik

**Materializacja** (`src/collab/materialize.rs`): dokument -> `CollabMaterialized` (tytuł, markdown kanoniczny,
wektor stanu, SHA-256 markdownu, liczba słów, `meta.schema`) -> eksport `on_collab_materialize` (D3 b). Debounce per
dokument: 2 s po ostatniej zmianie otwartego pokoju (`Effects.materialize` z `client_update`, `apply_written`,
`catch_up`), 1 s po porcji z rejestru bez pokoju, od razu przy zwolnieniu pokoju i po backfillu; dokument zmieniany
bez przerwy najpóźniej co 10 s. Jedno wywołanie eksportu naraz na instancję addonu, do 32 dokumentów i 4 MiB
markdownu na wywołanie; ten sam (skrót, tytuł) nie jest wysyłany drugi raz (pamięć 8192 dokumentów); kod != 0 lub
błąd = ponowienie po 5 s; addon wyłączony nie jest bootowany. Źródło: pokój w pamięci, a bez niego `store::load`
(dokument bez porcji pomijany). Logi: id, liczby, bajty, czasy.

**Zaczepy** (`src/collab/hooks.rs`): `apply_replicated_write` po commicie i oddaniu połączenia (rows > 0, addon z
tabelami `[[collab_store]]`) woła `after_replicated_write`: replikowany INSERT porcji -> `doc_id` z parametru
`doc_column` -> otwarty pokój czyta nowe wiersze od razu (`CollabService::feed`, bez danych własnych wierszy, po id),
bez pokoju -> materializacja. Odpytywanie co 5 s z P4a usunięte (`CATCH_UP_INTERVAL`, `Due.catch_up`); pokój czyta
też po każdej własnej partii i zapisie bez klienta (tani odczyt `rowid, id`, przesuwa `upto_rowid` i czyści
`own_rows`). Pokój w trakcie ładowania dostaje ponowny odczyt po 1 s. Każdy replikowany zapis addonu z otwartymi
pokojami planuje (300 ms, jedno w locie na instancję) `on_collab_access` dla par (dokument, użytkownik) wszystkich
uchwytów, do 256 par na wywołanie; brak pary = `Closed{revoked}`, `read` przy uchwycie `Write` zamyka uchwyt zapisu,
błąd wywołania = fail closed (wszystkie pary zapytania). Most do eksportów: trait `AddonExports`
(`collab_store`, `materialize`, `access`), implementacja `src/addon/collab_exports.rs` (wywołanie systemowe na
workerze puli, paliwo, deadline 10 s, bufor odpowiedzi rośnie przy kodzie 3 jak `on_request`, worker po błędzie
odrzucany), instalowana w `background::set_manager`. Deklaracje `[[collab_store]]` rejestruje `start_addon`
(`hooks::register_store`), w razie braku czytane raz z manifestu.

**Pierwsza porcja** (`store::backfill_initial`, `spawn_backfill` ze `start_addon`): wiersze `parent_table` z
niepustym `title` lub `content`, bez `purged_at`, **bez żadnej porcji** (plan: bez porcji `kind = 0`), paczki po 64
po `id`; `tentaflow_richdoc::initial_update` (id klienta i id wiersza z P2/D2), `INSERT OR IGNORE` przez
`transaction_for_collab` (przechwycony, aktor = `owner_user_id` albo `system`), `node_id = ''` jako parametr,
`created_at` rodzica. Detektor: po backfillu log z liczbą i id (do 16) dokumentów z więcej niż jedną porcją
`kind = 0`, oraz ostrzeżenie przy każdym replikowanym INSERT-cie z `kind = 0`, gdy dokument ma ich więcej. Rozjazd z
planem (świadomy): warunek "bez żadnej porcji" + "niepusta treść" zamiast "bez porcji `kind = 0`" - dokument
utworzony przez pokój albo `collab_apply` nie ma `kind = 0`, a jego wiersz rodzica nie niesie treści; warunek z planu
dopisałby mu drugą treść. P7 wstawia nowe notatki z pustym `title/content`, więc węzeł, do którego wiersz notatki
dotarł przed porcjami, nie buduje fałszywej porcji początkowej. `created_at` porcji `kind = 0` jest w jednostkach
rodzica (sekundy w Notatkach), porcje edytora w ms (uwaga P7, nieszkodliwe).

**Kontrola eksportów**: `boot_instance` po `check_wire_rev` odmawia modułu z `[[collab_store]]` bez
`on_collab_materialize(i32,i32)->i32` lub `on_collab_access(5 x i32)->i32` - włączenie (`verify_wire_rev`) i każdy
start. Stan Notatek na koniec P4b: `addons/notes/src/lib.rs` eksportuje oba (P7, `access.rs`), więc kontrola nie
blokuje addonu; pełny build z kompilacją addonu nie był uruchomiony w P4b (w trakcie pracy addon P7 się nie
kompilował - build.rs Core padał na `blocks.rs`/`tags.rs`), testy Core szły z `TENTAFLOW_FAST_BUILD=1`.

**Poprawki z wcześniejszych pakietów**
- (a) `accept_remote` INSERT-u: `PRAGMA defer_foreign_keys = ON` w transakcji przed DELETE (`storage_sql_exec.rs`);
  przypadek dopisany do `collab_view_and_tables_hold_on_every_write_path` (notatka z porcją, podmiana wiersza,
  porcja zostaje).
- (b) `CollabApplyInput` `5?: title tstr` (`tentaflow-sdk-spec/src/protocol/collab.rs`; pola struktur-map nie są w
  `wire-numbers.lock`, który przypina tylko enumy i unie). Złoty wektor `collab_apply_input` z tytułem
  wygenerowany `TENTAFLOW_PRINT_DOTNET_GOLDEN=1` i podmieniony w `vectors.txt`. SDK Rust `collab_apply(..,
  title: Option<&str>)` (P7 już tak woła). Core: `Create` buduje dokument z tytułem, `Append`/`Replace` ustawiają go
  `set_title` w tej samej porcji (także przy `Update` od addonu, pod id klienta wywołania); sama zmiana tytułu przy
  `Replace` to `applied`, nie `unchanged`; limit tytułu 4 KiB. Dokumentacja: `ADDON_BINARY_PROTOCOL_v1.md` §20.3,
  `ADDON_HOST_FUNCTIONS.md`.
- (c) `CoreNode::shutdown` na początku (przed zatrzymaniem addonów, limit 10 s): `collab::global().shutdown()` -
  zwolnienie wszystkich pokojów (zapis partii autorów i stanu scalonego) i `materialize::run_all_now()`.
  Twarde zabicie procesu nadal może zgubić do 300 ms edycji i ostatnią materializację (widok dogoni przy następnej
  zmianie dokumentu).
- (d) Przycinanie `__tentaflow_collab_clients` (`store::prune_clients`, z ticku pokojów co 10 min, do 32 dokumentów
  na magazyn): usuwany wpis bez żywego uchwytu, starszy niż 7 dni, gdy porcje dokumentu mają już struktury pod tym
  id (unikalność pilnuje wtedy wektor stanu przy wydawaniu id), albo starszy niż 30 dni w ogóle (id, które nic nie
  zapisało; jedyny skutek to brak przejęcia `prior_client_id` przez kartę wracającą po miesiącu).

**Testy** (zasada 10, `tests/notes_collab_write_paths.rs`, prawdziwe migracje Notatek, dwie bazy jako dwa węzły,
porcje przenoszone przez `apply_replicated_write` z `__tentaflow_sync_captures`): `migration_007_on_two_nodes_yields_one_init`
(te same wiersze `kind = 0` i bajty na obu, kopia z drugiego węzła = 0 wierszy, ponowny backfill = 0, widok bez
zdublowanego tekstu), `divergent_init_never_corrupts` (dwie porcje `kind = 0`, oba teksty, ten sam markdown na obu
węzłach), `materialization_follows_a_batch_delivered_only_through_the_ledger` (zapis bez klienta na A, porcja na B
tylko przez rejestr planuje materializację, widok B z dopisanym akapitem), przypadek FK w istniejącym teście.
Wyniki: integracyjny 4/4, `tentaflow-sdk-spec` 708 + 5, testy `collab::` w lib 9/9. Clippy
(`-p tentaflow-core --lib --tests`) bez ostrzeżeń w plikach P4b; build clippy przerywają 3 istniejące wcześniej
błędy spoza pakietu (`services/runtime/executor.rs:3579` never_loop, `vision/generated/depth_anything.rs:245`
eq_op, `api/openai/types.rs:1189` approx_constant).

**Pliki**: nowe `src/collab/{hooks,materialize}.rs`, `src/addon/collab_exports.rs`; zmienione `src/collab/{mod,
room,store,validate,tests}.rs`, `src/addon/{mod,background,storage_sql_exec}.rs`, `src/addon/host_functions/collab.rs`,
`src/bootstrap.rs`, `tests/notes_collab_write_paths.rs`, `tentaflow-sdk-spec/{src/protocol/collab.rs,
tests/dotnet_golden.rs}`, `TentaFlow.Sdk.Tests/golden/vectors.txt`, `addon-sdk/sdk/src/lib.rs`,
`docs/ADDON_BINARY_PROTOCOL_v1.md`, `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md`.

## P4d-1 - wynik

Magazyn plików addonów w trybie replikowanym, zgodnie z P4d.1-P4d.10 dla P4d-1. Tryb na żądanie (pobieranie przez
mesh, `FileFetchOpen`, sesje zakresów), kesz z usuwaniem LRU, `offline` i kompaktowanie rejestru to P4d-2: metadane
mają już `mode` i `origin_node_id`, a `local_blobs.origin` rezerwuje miejsce na kesz.

**Specyfikacja** (`tentaflow-sdk-spec/src/protocol/file_store.rs`): typy z P4d.7, `FileMode`, `FileAvailability`,
`FileAccess`, unia `FileDeleteTarget`, `FileAccessInput/Output`, `FileFetchOpen`; numery dopisane do
`wire-numbers.lock`; złote wektory `file_commit_input`, `file_read_output`, `file_access_input`,
`file_access_output`, `file_fetch_open` w `vectors.txt`. `ADDON_WIRE_REV` bez zmian (tylko dodatki).
`SCHEMA_VERSION` 34 -> 35 (`envelope.rs`, uzasadnienie przy stałej; CLAUDE.md).

**Core** (`src/addon/files/{mod,store,replicate,gc,access}.rs`):
- `[[file_store]]` (`lifecycle.rs::parse_file_stores`): do 8 magazynów, wymaga `[storage] sql`, `file.read` i
  `file.write`, `replicate_max_bytes` <= 64 MiB (więcej = odmowa przy włączeniu), `max_file_bytes` <= 4 GiB, magazyn
  `replicated` nie może mieć `max_file_bytes` > progu. Po migracjach `verify_file_store_schema` sprawdza kształt
  tabeli z P4d.3 (typy, `id` jedynym PK, `deleted_at` nullable, dodatkowe kolumny nullable albo z domyślną).
  Deklaracje zapisane w `__tentaflow_file_stores` bazy addonu (pula je buforuje, jak tabele lokalne).
  `[[collab_store]]`: `attachments_table` zastąpione `file_store = "<nazwa>"`. Brak eksportu `on_file_access` =
  odmowa startu instancji (`check_file_exports`).
- J21: zapis addonu do tabeli magazynu na każdej ścieżce = `file_table_blocked`; replikowany INSERT i UPDATE
  (nagrobek, ponowne dodanie) przechodzą, DELETE nie. Core pisze przez `transaction_for_collab` (przechwytywane,
  aktor = użytkownik).
- Bajty: `<katalog addonu>/files/{blobs/aa/bb/<sha>.bin, staging, incoming/<sha>, files.db}`; id pliku
  `sha256("tentaflow.file.v1" 1f magazyn 1f zakres 1f sha)`. Wysyłka strumieniowo liczy SHA-256, kawałek <= 8 MiB,
  <= 8 niedokończonych na instancję, TTL 1 h; `staged_ref` z przeglądarki związany z użytkownikiem.
- Replikacja: `sync/runtime.rs` - `append_blob_operations` dostał `BlobRoute` (`Core` bez zmian zachowania,
  `AddonFile`); operacje `__tentaflow_file_chunk` / `__tentaflow_file_manifest` instancji addonu, `resource_type` =
  tabela, `resource_id` = id pliku, więc cele i backfill po nadaniu uprawnień są te same co wiersza. Odbiorca: kawałki
  w `incoming/`, manifest składa i weryfikuje rozmiar + SHA-256, plik > 64 MiB odrzucony, indeks `local_blobs`
  aktualizowany pod blokadą instancji.
- Limity: tryb z P4d.8 (telefon: wszystko do 64 MiB replikowane, większe `file_too_large_on_phone`, w przeglądarce
  komunikat "file too large to send from a phone"); limit instancji z ustawienia `addon_file_storage_mb:<addon_id>`
  (domyślnie 10 240 MB, liczony z żywych wierszy); 64 zatwierdzenia/min na (instancja, użytkownik);
  `ensure_large_blob_allowed` przed replikacją.
- GC co 10 min (`gc::spawn_sweeper` z `bootstrap.rs`): blob tylko z nagrobkami po 10 min, bez wiersza po 7 dniach,
  `staging` po TTL, `incoming` bez manifestu po 7 dniach.
- Uprawnienia odczytu: 128 bitów, w pamięci, związane z (połączenie, użytkownik, org, instancja, magazyn, plik,
  sha), 10 min; tylko z akcji UI / otwarcia panelu ze stemplem. `file_delete_v1` i `collab_revoke_v1` dokumentu
  (przez `collab_store.file_store`) cofają je od razu.

**Funkcje hosta** (`host_functions/files.rs`, rejestracja wspólna wasmtime/wasmi): `file_put_v1`, `file_commit_v1`,
`file_read_v1` (8 argumentów: bajty i `FileReadOutput` w osobnych buforach), `file_stat_v1`, `file_grant_v1`,
`file_delete_v1`. `file_read_v1` z użytkownikiem woła `on_file_access` (jak w P4d.6), bez użytkownika czyta to, co
lokalne; nigdy nie czeka (brak bajtów: `fetching` dla replikowanego, `remote` dla na żądanie). SDK Rust: `file_*`,
`read_file_access`, `write_file_access`.

**Przeglądarka**: `AddonDocumentUploadChunkRequest.file_store` (bramki dokumentów + `file.write` + `mime_allow`,
ostatni kawałek zwraca `staged_ref`), `AddonDocumentPayload::FileReadRequest/FileReadResponse` (512 KiB,
`dispatch/addon_files.rs`, każda odmowa = `NotFound`); `requests.js` / `codec.js`
(`addonDocumentFileReadRequest`, `fileStore` w wysyłce). Osobnego klienta w `www/js/lib/` nie dodano - nie ma
jeszcze wywołującego (klient z `blob:` to P8b/P4c).

**Notatki**: `[[file_store]] attachments` (auto, 16 MiB / 512 MiB, `*/*`), `[[permission]] file.read/file.write`,
`collab_store.file_store = "attachments"`, eksport `on_file_access` z tą samą listą dostępu co `on_collab_access`
(kto czyta notatkę, czyta jej załączniki). UI bez zmian.

**Rozbieżności z planem**:
- P4d.8 mówi, że wyzwalacz czyszczenia notatki nie dotyka już załączników, a kosz woła `file_delete_v1(Scope)`.
  Zostawiłem wyzwalacze z P6 (`note_purges_attachments`, `attachments_purged`): J21, jak dla współedycji, nie
  odrzuca zapisów wyzwalaczy, nagrobek replikuje się z czyszczeniem, a GC usuwa bajty. Skutek: uprawnienia odczytu
  takiego pliku nie są cofane od razu, ale odczyt zwraca `deleted` bez bajtów.
- `file_stat_v1` nie pyta `on_file_access` (P4d.7 wymaga tylko `file.read`).

**Testy** (zasada 10): `addon_cannot_write_file_store_table` (exec, transakcja, replikowany DELETE odrzucone;
replikowany INSERT i nagrobek przechodzą), `staged_ref_bound_and_tombstone_gc_keeps_shared_sha` (cudzy użytkownik
i cudza instancja = `NotFound`; sha wskazywany przez żywy wiersz innego zakresu zostaje, po nagrobku i karencji
znika), `grant_is_bound_to_connection_user_and_scope` (inne połączenie/użytkownik/nieznany grant nic nie czytają,
cofnięcie zakresu działa od razu), `replicated_file_reaches_target_and_verifies` (dwa runtime'y przez prawdziwy
rejestr: manifest przed kawałkami = oczekuje, kawałek z niezgodnymi bajtami odrzucony bez zapisu, plik złożony i
zaindeksowany), `replicated_file_never_exceeds_operation_limit` (deklaracja > 64 MiB odrzucona, `auto` > progu =
`OnDemand`, telefon), złote wektory (spec 708 + golden). Nie ma osobnego testu "grant tylko z wywołania UI" na
poziomie funkcji hosta - warunek jest ten sam co w `collab_open_v1`.

**Wyniki**: testy P4d-1 6/6, `addon::bundled` zielone, integracyjny `notes_collab_write_paths` 4/4 (implementacja
testowa `AddonExports` dostała `file_access`), `tentaflow-protocol` lib 51/51 (doctesty `types.rs` padają już
wcześniej, plik nietknięty). Clippy (`-p tentaflow-core -p tentaflow-protocol --lib --tests`) bez ostrzeżeń w
plikach P4d-1; build clippy przerywają te same 3 istniejące błędy co w P4b. Pełny `./scripts/build.sh build -p
tentaflow-core -j 4` bez `TENTAFLOW_FAST_BUILD`: OK, addon Notatek skompilowany i przyjęty.

**Pliki**: nowe `src/addon/files/{mod,store,replicate,gc,access}.rs`, `src/addon/host_functions/files.rs`,
`src/dispatch/addon_files.rs`, `tentaflow-sdk-spec/src/protocol/file_store.rs`; zmienione `src/addon/{mod,lifecycle,
storage_sql,storage_sql_exec,collab_exports,background}.rs`, `src/addon/host_functions/{mod,collab}.rs`,
`src/collab/{mod,hooks,tests}.rs`, `src/sync/runtime.rs`, `src/dispatch/{mod,addon_document_upload}.rs`,
`src/bootstrap.rs`, `tests/notes_collab_write_paths.rs`, `tentaflow-protocol/src/{message_body,envelope,lib}.rs`,
`tentaflow-sdk-spec/{src/lib.rs,src/protocol/mod.rs,src/protocol/ui/schema/{data,data_unions}.rs,wire-numbers.lock,
tests/dotnet_golden.rs}`, `TentaFlow.Sdk.Tests/golden/vectors.txt`, `addon-sdk/sdk/src/lib.rs`,
`addons/notes/{manifest.toml,src/{lib,access,index}.rs}`, `www/js/protocol/{requests,codec}.js`,
`docs/ADDON_BINARY_PROTOCOL_v1.md` §21, `tentaflow-core/docs/ADDON_HOST_FUNCTIONS.md` §6d, `CLAUDE.md`.

## P4d-2 - wynik

**Zrobione.**
- Pobieranie przez mesh: nowe komendy `MeshCommandType::AddonFileOpen {assertion, request_cbor}` (polityka
  `ActorAsserted`) i `AddonFileRange {session_id, offset, len}` (polityka `Peer`, sesja związana z węzłem, który ją
  otworzył), odpowiedzi `AddonFileOpenResult` / `AddonFileRangeResult`, zakres do 4 MiB
  (`ADDON_FILE_RANGE_MAX_BYTES`). `request_cbor` to przypięty w P4d-1 `FileFetchOpen`, związany z asercją przez
  `args_digest`. Komendy dopisane na końcu enuma (tagi po nazwie), bez podbicia `SCHEMA_VERSION`.
- Posiadacz (`addon/files/serve.rs`): asercja (zakres `addon-file`, organizacja), zainstalowana instancja, żywy
  wiersz z tym samym sha256 i bajty na węźle, `can_node_receive_sync_resource` dla pytającego węzła, potem
  `on_file_access` dla użytkownika asercji. Każda odmowa = ten sam `NotFound` + wpis audytu. Sesja: 128 bitów,
  10 min, 8 na węzeł i 64 razem; każdy zakres ponownie sprawdza żywy wiersz (nagrobek zamyka sesję).
- Pobierający (`addon/files/fetch.rs`): jeden lot na (organizacja, instancja, sha), do 4 lotów na węzeł, 4 zakresy
  w locie, plik tymczasowy `files/fetch/<sha>.tmp` (wznowienie od jego długości), sha256 całego pliku sprawdzane
  przed instalacją do `blobs/`; niezgodny plik jest usuwany, a pytany jest następny posiadacz. Kolejność
  posiadaczy: `origin_node_id`, potem węzły z polityki dla zasobu - tylko zaufane i połączone. Ponowienie po 5 s.
- `auto`/`on_demand`: odczyt z użytkownikiem (`file_read_v1`, `AddonFileReadRequest`) uruchamia pobieranie i
  od razu zwraca `fetching` z postępem; `file_stat_v1` i odczyt bez użytkownika tylko obserwują.
- Offline: brak zaufanego, połączonego posiadacza = `offline` z `holder_node_id` i `holder_last_seen_ms`
  (`FileStatEntry` miało te pola od P4d-1; `AddonFileReadResponse` dostało `holder_node_id`,
  `holder_last_seen_ms`, `bytes_done` z `#[serde(default)]`). Nigdy pusty odczyt ani błąd.
- Kesz (`addon/files/cache.rs`): `local_blobs.origin` = 2 (Cache) dla bajtów `on_demand`, `record_blob` zachowuje
  niższy origin. Przed instalacją i w przeglądzie GC `make_room` usuwa najdawniej czytane wpisy kesza, aż bajty
  instancji zmieszczą się w limicie; Local (0) i Replicated (1) nigdy. Odczyt odświeża `last_access_ms` (najwyżej
  raz na minutę). GC usuwa też porzucone pliki `fetch/*.tmp` po 1 h.
- Naprawa: plik replikowany bez bajtów po 30 s od `created_at` (brakujący lub uszkodzony kawałek, kawałki
  skompaktowane, węzeł z baseline) jest pobierany przez mesh przy odczycie; zapisany jako origin 1.
- Kompaktowanie: kandydat retencji `b'f'` w Fjall (`add/remove_file_compaction_candidate`), wypełniany przy
  indeksowaniu autora dla operacji pliku addonu. `compact_file_operations` w `run_retention`: nagrobek pliku
  (albo brak wiersza/magazynu) = od razu, żywy plik = po potwierdzeniu przez wszystkie cele
  (`settled_everywhere`, wydzielone z kompaktowania nadpisanych operacji) i `compaction_age_ms` (24 h). Pozycje
  łańcucha zostają, pierwsza pozycja (podłoga) zostaje w całości.
- Dokumentacja: `ADDON_HOST_FUNCTIONS.md` §6d, `ADDON_BINARY_PROTOCOL_v1.md` §21, `CLAUDE.md` (sekcja Addons).

**Rozbieżności z planem.**
- Brak zdarzenia `file.available` do `on_event`: szyna zdarzeń addonów rozgłasza po typie zdarzenia, więc
  ujawniłaby identyfikatory plików innym addonom; poprawność od zdarzenia nie zależy (UI odpytuje `file_stat_v1`).
- Brak naprawy w tle bez czytelnika: otwarcie u posiadacza wymaga użytkownika dla `on_file_access`, więc naprawa
  i pobieranie startują od odczytu z użytkownikiem.
- Stan pobierania w pamięci zamiast tabeli `fetch_state`; po restarcie wznowienie od długości pliku `.tmp`.
- Naprawione bajty replikowane mają origin 1, nie 2 - kesz ich nie usunie.
- Budżet kesza = limit instancji (`addon_file_storage_mb`, domyślnie 10 GiB), na telefonie najwyżej 512 MiB,
  zamiast osobnego `addon_files_cache_mb`.
- Kawałki `core.blob` nie są kompaktowane: dla nich nie ma ścieżki naprawy.
- Sprawdzenie per zakres zastępuje sprawdzenie sha256 całego pliku przed jakimkolwiek użyciem bajtów; kawałki
  replikowane dalej sprawdzają `chunk_sha256`.
- `ADDON_WIRE_REV` bez zmian (Core nie wysyła addonowi nowych kluczy), spec i `wire-numbers.lock` bez zmian, złote
  wektory bez regeneracji.

**Testy** (zasada 10): `file_open_refused_without_addon_access` (zakres trasy aplikacji, węzeł spoza polityki,
inny sha, nieznane id, odmowa addonu, poprawne otwarcie i zakres, zakres z innego węzła, nagrobek zamyka zakres i
otwarcie), `mesh_fetch_round_trip` (prawdziwe `open_session`/`range` przez granicę zakresu, postęp, bajty),
`fetch_with_wrong_bytes_is_not_cached` (zły posiadacz: brak blobu, `.tmp` i wiersza indeksu; potem dobry: blob
poprawny, origin 2), `cache_eviction_never_drops_local_or_replicated`,
`addon_file_chunks_compact_after_tombstone_and_settlement` (dwa runtime'y: młody żywy plik zostaje, nagrobek
kompaktuje od razu, po 24 h żywy plik kompaktowany u nadawcy i odbiorcy, podłoga cała, łańcuch bez zmian).

## P4c - wynik

**Zrobione.**
- Załączniki i obrazy przez magazyn plików addonu. `AddonDocumentUploadChunkRequest.collab_handle`
  (`#[serde(default)]`, `requests.js`/`codec.js`: `collabHandle`) kieruje wysyłkę na uchwyt współedycji: uchwyt musi
  należeć do tego połączenia, użytkownika sesji, addonu i organizacji (zastępuje sprawdzenie panelu), jest `Write`,
  addon ma `file.write`; ostatni kawałek zatwierdza plik w `[[file_store]]` deklaracji z zakresem = `doc_id` i zwraca
  `doc_ref` = `file_id` (klient wstawia `image{src: att:<id>}`). Ramki `ReadAttachment` (16) -> `Attachment` (17):
  uchwyt `Read`/`Write`, `file.read`, żywy wiersz z `scope_id` = dokument uchwytu; grant związany z połączeniem i
  użytkownikiem. Utrata dostępu przy ponownym sprawdzeniu cofa granty plików dokumentu (`revoke_scope`).
- Obrazy zewnętrzne (J13): `FetchImage` (18) -> `FetchedImage` (19). `reader::fetch_public_image` używa tego samego
  `fetch_with_redirects` co czytnik stron (przypięty DNS, walidacja każdego przekierowania, limit bajtów, nowy
  `BodyTooLarge`), bramka typów obrazów bez SVG, limit 3 MiB. Wczytanie zwraca bajty tylko połączeniu, które pytało;
  zapis (uchwyt `Write` + `file.write`) zapisuje załącznik i zwraca `file_id`. Błędy jako `CollabTaskError`.
- Dyktowanie w Core (A.6.5, J14): `Transcribe` (6) -> `Transcript` (13, nowy klucz 5 `error`). `collab/tasks.rs`:
  zawsze usuwa nagranie (`take_audio_capture`: znacznik `audio_capture`, ten sam wysyłający), potem uchwyt `Write`,
  `audio.capture` + `stt` dla (addon, użytkownik), `stt_alias` z `[[collab_store]]` (walidowany przy instalacji:
  alias z metodą `stt`, zadeklarowane oba uprawnienia), limit (częściowe co najmniej 1,5 s na uchwyt, 40/min na
  organizację, addon i użytkownika), transkrypcja przez routerowy `route_audio_transcription_for_user` z
  pochodzeniem addonu (koszt jak `stt.rs`), wiersz audytu `collab.transcribe` dla każdego wyniku. Notatki:
  `stt_alias = "notes-stt"`.
- Tryb źródła: `GetSource` (20) -> `Source` (21, markdown kanoniczny + sha256); `InsertMarkdown` (22) wstawia bloki
  fragmentu przed blokiem wskazanym pozycją względną (`tentaflow-richdoc`: `MarkdownEdit::Insert`, `body_index`).
- Pierwsza edycja: po zapisie pierwszej porcji nowego dokumentu Core woła `on_event` addonu-właściciela z
  `collab.created` (`CollabCreatedEvent {0: store, 1: doc_id}`, `source_user` = autor); SDK `collab_created`.
  Notatki wysyłają autorowi `StatePatch` `ed.created.<id>`, a kontrolki szkicu (udostępnianie, przypięcie, kosz)
  pokazują się dopiero po nim.
- `created_at` porcji w ms od końca do końca: backfill z rodzica mnoży sekundy przez 1000, komentarz migracji 007.
- Jeden węzeł: `CollabMaterialized.authored_here` (klucz 8) = węzeł zapisał najnowszy wiersz porcji
  (`created_at DESC, id DESC`); Notatki robią aliasy i kolejkę analizy tylko dla takich dokumentów.
- Spec: `CollabTaskError`, warianty 16-22, `wire-numbers.lock` dopisany, złoty wektor `collab_materialize_input`
  zregenerowany; codec wasm sterowany META bez zmian. Dokumentacja: `ADDON_BINARY_PROTOCOL_v1.md` §20.2-20.3,
  `ADDON_HOST_FUNCTIONS.md` (eksporty, `[[collab_store]]`).

**Rozbieżności z planem.**
- `collab.created` idzie wprost do `on_event` właściciela, nie przez szynę zdarzeń (szyna rozsyłałaby id innym
  addonom).
- `ADDON_WIRE_REV` bez podbicia: rewizja 2 nie jest wydana (D3), nowy klucz 8 mieści się w niej.
- Limit obrazu zewnętrznego 3 MiB (musi zmieścić się w kolejce 4 MiB połączenia); zapis nie zwraca bajtów.
- Odmowa uprawnień przy dyktowaniu też usuwa nagranie (żadne nagranie nie zostaje po żądaniu).
- Błąd DNS przy `FetchImage` daje `private_address` (strażnik SSRF nie odróżnia nierozwiązywalnego adresu).
- Dokumenty po migracji, których najnowszym wierszem jest backfill (węzeł pusty), mają `authored_here = false`
  na węzłach z sync i nie trafiają ponownie do kolejki analizy, dopóki ktoś ich nie edytuje.
- Hipotezy częściowe: przeglądarka sama wysyła rosnący bufor; Core tylko ogranicza częstość. UI przeglądarki
  (wysyłka, przyciski) poza zakresem.

**Testy** (zasada 10): `collab::tests::attachment_read_needs_a_handle_on_its_note`,
`collab::tests::external_images_from_private_addresses_are_refused`,
`collab::tests::transcription_needs_audio_capture_and_stt`. Przebiegi: `tentaflow-core --lib -- collab addon::files
addon::bundled web_research::reader` 30 ok (2 ignorowane w szybkim buildzie), `--test notes_collab_write_paths` 4 ok,
`tentaflow-sdk-spec` 708 + 6 ok (golden, `wire_numbers_are_append_only`), `tentaflow-addon-notes` 169 ok bez
ostrzeżeń. Pełny `./scripts/build.sh build -p tentaflow-core -j 4` (bez
`TENTAFLOW_FAST_BUILD`, z addonami WASM) zakończony kodem 0.

### Poprawki po review

Wszystkie 16 uwag potwierdzone w kodzie i poprawione; żadnej nie odrzucono.

1. Nagranie dyktowania nie trafia do trwałego magazynu ani do `core.blob`: części trzyma pamięć `collab::tasks`
   (powiązane z uchwytem), STT dostaje audio przez ulotne `frame_blobs()`, a ref jest usuwany po dispatchu
   niezależnie od wyniku (`route_audio_transcription_for_user(.., ephemeral_audio)`).
2. Grant załącznika niesie `collab_handle`; zamknięcie uchwytu (Leave, rozłączenie, odebranie dostępu) najpierw
   oznacza go zamkniętym, potem `revoke_handle` unieważnia jego granty.
3. Zadania sprawdzają `is_closed()` po pracy blokującej: grant wybity po zamknięciu jest cofany, załącznik
   zatwierdzony po zamknięciu dostaje tombstone, odpowiedź nie jest wysyłana. Pierwszy zapis markdown odmawia
   zamkniętego uchwytu pod blokadą pierwszego zapisu.
4. Limity zadań przed `spawn_blocking`: 32 globalnie, 4 na użytkownika; brak miejsca = natychmiastowa odmowa
   (`RateLimited` lub `Resync`), bez kolejki.
5. Nagranie najwyżej 25 MiB (`AudioInline`), 4 na uchwyt, 256 MiB łącznie; uprawnienia i limit częstości są
   sprawdzane przed odczytem, odrzucone nagranie jest usuwane nieczytane.
6. Upload nagrania wymaga uchwytu Write, `stt_alias`, `audio.capture` i `stt`; nagranie jest powiązane z uchwytem
   i upload id, ma TTL 120 s, znika przy zamknięciu uchwytu, a każde porzucenie jest audytowane.
7. Upload dokumentu jest wiązany z uploaderem i źródłem przy pierwszej części; obcy uploader nie może kontynuować
   ani zastąpić istniejącego dokumentu (`Permission` → `PolicyDenied`).
8. Jedna ścieżka pierwszego zapisu (`persist_first_write`, mutex pokoju): markdown, załącznik i porcja edycji
   tworzą wiersz nadrzędny raz, `collab.created` wychodzi dokładnie raz.
9. Każde `Transcribe` sprawdza powiązanie aliasu STT (`stt_bound`: aktywny alias z celem); nieaktywny = `Denied`.
10. Kolejka analizy Notatek ma `owner_node` i `version`; węzeł bierze tylko swoje wiersze (oraz `''`), ponowne
    zgłoszenie tej samej wersji nie resetuje wiersza.
11. `CollabMaterialized.edited` (klucz 10) mówi, czy najnowszy wiersz to prawdziwa edycja, nie backfill; po migracji
    pierwsza realna edycja trafia do analizy.
12. Autor i wersja (klucze 8, 9) pochodzą z tego samego odczytu w jednej transakcji co treść; deduplikacja
    materializacji po (sha, tytuł, wersja), więc skutki uboczne nowej wersji nie giną.
13. `is_public_ip` uzupełniony o brakujące zakresy IPv4 (m.in. 100.64/10, 198.18/15, dokumentacyjne, ≥224) i IPv6
    (NAT64, 6to4 i mapowane oceniane po IPv4, ULA, link-local, site-local, dokumentacyjne, multicast); test dostał
    `100.64.0.1`.
14. Obraz zewnętrzny: sygnatura z bajtów musi zgadzać się z Content-Type, wymiary z nagłówka najwyżej 16384 na bok
    i 64 Mpx; inaczej `NotImage`.
15. Polski komentarz w `addon_document_upload.rs` przepisany po angielsku.
16. Test `a_read_only_note_gets_a_read_only_editor` usunięty; odmowę zapisu przez uchwyt Read pokrywa test Core
    `a_read_handle_cannot_write`.

**Rozbieżności.**
- `GetSource`, `ApplyMarkdown` i `InsertMarkdown` nie mają pola błędu: przy braku miejsca w puli odpowiadają `Resync`.
- Usunięto AVIF z dopuszczalnych obrazów: crate `image` w buildzie nie ma dekodera AVIF, więc sygnatury i wymiarów
  nie da się sprawdzić.
- Wiersze kolejki z `owner_node = ''` (sprzątanie po purge, wiersze sprzed migracji) przetwarza dowolny węzeł.
- Zapis markdown, który przeszedł kontrolę uchwytu tuż przed jego zamknięciem, zostaje zapisany - jak `Update`
  przyjęty przed odebraniem dostępu.
- Podczas partycji sieci dwa węzły mogą przeanalizować tę samą wersję; po synchronizacji klucz `note_id` zbiega
  do jednego właściciela.
- `CollabFrame::Attachment` dostał klucz 5 `error` (`wire-numbers.lock`), `CollabMaterialized` klucze 9 i 10;
  złoty wektor zregenerowany, `ADDON_WIRE_REV` bez zmian (rewizja 2 niewydana).

**Testy po review.** Nowy test kontraktu `addon::host_functions::document::tests::host_upload_is_bound_to_its_uploader`;
`attachment_read_needs_a_handle_on_its_note` sprawdza też unieważnienie grantu po zamknięciu uchwytu,
`transcription_needs_audio_capture_and_stt` odmowy przy uploadzie, cofniętym uprawnieniu i niepowiązanym aliasie.
Przebiegi: `tentaflow-core --lib -- collab addon::files addon::bundled web_research::reader` 30 ok (2 ignorowane),
cztery testy wymagane 4 ok, `--test notes_collab_write_paths` 4 ok, `tentaflow-sdk-spec` 708 + 6 ok,
`tentaflow-addon-notes` 168 ok bez ostrzeżeń (jeden test usunięty, pkt 16). Pełny
`./scripts/build.sh build -p tentaflow-core -j 4` bez `TENTAFLOW_FAST_BUILD` (z addonem WASM `notes`) zakończony kodem 0.

### Poprawki po drugim review

Wszystkie uwagi A-P potwierdzone w kodzie i poprawione; żadnej nie odrzucono.

- **A.** `commit_attachment` zatwierdza plik z `CommitGuard`: stan uchwytu jest sprawdzany pod blokadą instancji
  przed zapisem metadanych i po nim. Jeśli uchwyt zamknął się w trakcie, tombstone dostaje wyłącznie wiersz
  zapisany przez ten commit (`wrote`); deduplikacja do istniejącego pliku i plik zapisany później zostają.
- **B.** Nagrania wygasają w okresowym `maintain` (`sweep_recordings`) i w `take_recording`; audyt porzucenia
  zawsze poza mutexem.
- **C.** Jedna ścieżka porzucenia `discard` (audyt `discarded` z powodem `expired`, `refused`, `not_transcribed`,
  `handle_closed`); `Transcribe` odrzucone z braku miejsca w puli zużywa i audytuje nagranie, błędna kontynuacja
  także.
- **D.** `is_closed()` sprawdzane ponownie pod mutexem nagrań i pod mutexem limitów.
- **E.** Kolejka analizy ma kolumnę `job` (tożsamość przebiegu); zakończenie, błąd i odroczenie działają tylko na
  wierszu z tym samym `job`, więc starszy worker nie usunie nowszego zadania.
- **F.** Wiersz `owner_node = ''` jest wykonywany przez dowolny węzeł tylko dla usuniętej lub nieistniejącej
  notatki (idempotentne sprzątanie). Migracja 007 nadaje żywym wierszom sprzed migracji deterministycznego
  właściciela ze stempli zapisu notatki (`content_by`, `title_by`, `props_by`, `folder_by`).
- **G.** `authored_here` wybiera właściciela, tożsamość wersji to `c:<sha256 scalonej treści>:<skrót tytułu>`.
  Klucz 9 `CollabMaterialized.version` wycofany (wpis w lock zostaje), deduplikacja materializacji po
  (sha256, tytuł, `authored_here`, `edited`).
- **H.** `ensure_schema` tworzy korzeń `body` przed rozwiązaniem pozycji; test regresji
  `insert_into_an_empty_draft_lands`.
- **I.** Wiersz rodzica szkicu i metadane pierwszego załącznika w jednej transakcji (`CommitGuard.create_row`);
  `collab.created` dopiero po udanym zapisie.
- **J.** `Handle` ma bramkę: zamknięcie i publikacja odpowiedzi zadania wzajemnie się wykluczają
  (`while_open`), odpowiedź idzie przed `Closed` albo wcale. `dispatch/addon_files.rs` sprawdza grant ponownie
  przed oddaniem bajtów.
- **K.** Dyktowanie ustawia `exact_model` (`CallProvenance`, `FlowRequestMeta`, oba `ExecutionContext`);
  `execute_stt` odmawia przy `UnknownModel`, `CapabilityUnsupported`, `NoLiveInstance` i pustej liście kandydatów
  zamiast przejść na lokalny STT.
- **L.** Odpowiedź "zajęte" i każda odpowiedź zadania idą przez `push_to`, które obsługuje `OutboxPush::Overflow`
  (reset paneli połączenia).
- **M.** Polski komentarz w `addon_document_upload.rs` przetłumaczony.
- **N.** `InsertMarkdown.dictated` (klucz 5) i `CollabCreatedEvent.dictated` (klucz 2); Notatki ustawiają
  `origin = 'dictated'` (`db::mark_dictated`) przy `collab.created` z tą flagą.
- **O.** Nowa ramka `Written` (d=23, `{1 handle, 2 seq, 3? error}`) i `CollabTaskError::Stale` (7); `ApplyMarkdown`
  i `InsertMarkdown` niosą `seq` (klucz 4). Odmowa pisze `stale`, `rate_limited`, `denied`, `too_large` albo
  `failed`. `doc-tasks.js` czeka na `Written` z tym samym `seq`; heurystyka 15 s usunięta.
- **P.** `RichEditor.link_target_path` (klucz 10) i handler `item_click`; renderer rozwiązuje tytuł w kolekcji
  linków lokalnie, zapisuje id pod ścieżką i uruchamia handler; Notatki deklarują `open_note_handler`.
  Kierunek addon -> Core, więc bez podbicia `ADDON_WIRE_REV` (zgodnie z regułą przy stałej).

**Rozbieżności.**
- F: żywy wiersz sprzed migracji, którego notatka nie ma żadnego stempla zapisu, zostaje bez właściciela; analiza
  ruszy przy następnej edycji.
- A/I: jeśli uchwyt zamknie się po commicie, który zapisał też wiersz rodzica, rodzic zostaje i `collab.created`
  jest wysyłane (notatka istnieje, cofany jest tylko załącznik).
- K: STT przekazany przez mesh na inny węzeł wykonuje się tam bez `exact_model`.
- O: `GetSource` przy braku miejsca nadal odpowiada `Resync`. Ramka zapisu z uchwytu Read zamyka go
  (`Closed{invalid}`), bez `Written{denied}`.
- N: przeglądarkowy interfejs dyktowania jeszcze nie istnieje; flaga jest dostępna w `insertMarkdown(.., dictated)`.
- P: tytuł pasujący do kilku notatek albo do żadnej idzie dalej do `link_action_id` (rozstrzyga addon).

**Testy po drugim review.** Nowy test regresji `collab::tests::insert_into_an_empty_draft_lands` (pkt H); test kolejki
Notatek `failing_note_backs_off_and_an_edit_resets_it` i test zadań należnych przepisane na `job`/`owner_node`
(wiersze cudzego węzła i bez właściciela nie są należne dla żywej notatki); test indeksu sprawdza, że inna scalona
treść resetuje próby. Test przeglądarki `note-media.test.js` sprawdza ramki `apply_markdown`/`insert_markdown` z
`seq`/`dictated` i parowanie `Written` po `seq`; `ui-golden-vectors.test.js` sprawdza pole 10 RichEditor.
Złote wektory `rich_editor_component` i `collab_materialize_input` zregenerowane (`TENTAFLOW_PRINT_DOTNET_GOLDEN=1`),
`components_g.rs` i `Components.g.cs` przez `gen-rust.sh`/`gen-csharp.sh`. Przebiegi: `tentaflow-core --lib --
collab addon::files addon::bundled web_research::reader` 31 ok (2 ignorowane), `--test notes_collab_write_paths`
4 ok, `tentaflow-sdk-spec` 708 + 6 ok, `tentaflow-addon-notes` 168 ok, `www` 686 / 678 ok / 8 tych samych wcześniej
istniejących błędów. Pełny `./scripts/build.sh build -p tentaflow-core -j 4` bez `TENTAFLOW_FAST_BUILD` kod 0.

### Poprawki po trzecim review

Uwagi 1-9 oraz niedomknięte A, I, J, K, N potwierdzone i poprawione; żadnej nie odrzucono.

- **1. XSS przez href.** `schema.js::safeHref` parsuje adres przez `new URL(href, 'https://note.invalid/')` i
  przepuszcza tylko `http:`, `https:`, `mailto:`; znaki sterujące, białe i niewidoczne w dowolnym miejscu =
  brak `href`. Używa go `toDOM`, `parseDOM` (wklejenie, zmiana zdalna) i `normalizeHref` (wpisany link).
- **2. Tekst trybu źródła.** Szkic źródła (`sourceDraft {text, base, state, outcome}`) żyje w `DocEntry`, nie w
  widoku: liczy się do `holdsUnsaved()` (beforeunload, `release`). Uchwyt zostaje otwarty, dopóki szkic nie jest
  zapisany (`written`) albo porzucony; odmowa pokazuje komunikat z akcjami "Przywróć" i "Odrzuć".
- **3. Wklejony markdown.** Zaznaczenie jest zapamiętane jako pozycje względne Yjs i usuwane dopiero po `written`;
  odmowa zostawia notatkę bez zmian. Rozmiar wklejenia liczony w bajtach UTF-8.
- **4. Zapis zreplikowany zamyka szkic.** `recheck_access` pomija właściciela szkicu (`draft_owner` pokoju do
  `mark_created`); test `an_access_recheck_keeps_the_owners_draft`.
- **5. Załącznik usuniętej notatki.** Trigger `attachments_purged_revive` przywraca `deleted_at` (najwcześniejsze
  `purged_at`) po spóźnionym UPDATE; test `a_purged_notes_attachment_is_never_revived` w obu kolejnościach.
- **6. Starsza analiza.** `Run` (notatka, `job`, tytuł, treść) jest przekazywany do publikacji: pierwsze polecenie
  każdej transakcji to `analysis_publish` z CHECK, który zawodzi, gdy job albo treść się zmieniły; wektory są
  wstawiane po transakcji encji i po `is_current()`. Test `a_superseded_run_publishes_nothing`.
- **7. Limit obrazu.** `EDITOR_IMAGE_MAX_BYTES` (64 MiB) w `images.js`, wspólny z `note-media.js`; `insertFiles`
  (przycisk, wklejenie, upuszczenie) odrzuca większy plik przed wysyłką z błędem `over_limit` (i18n w 5 językach).
- **8. Klucz 9 `CollabMaterialized`.** Test `collab_materialized_never_reuses_key_9` dekoduje klucze mapy.
- **9. Upload obrazu.** `addon_document_upload.rs` z uchwytem collab nie pyta już puli instancji
  (`instance_org_id` brał pierwszą bezczynną instancję, więc przy pustej puli upload zawsze padał): org pochodzi z
  klucza pokoju uchwytu (zgodny z sesją), a wiersz `addons` musi być włączony. Bez uchwytu - jak dotąd.
- **A/I.** `CommitGuard.hold` zwraca dzierżawę bramki uchwytu (`hold_open`), trzymaną przez zapis metadanych i
  odczyt zwrotny: uchwyt nie zamknie się w trakcie, więc nie ma kompensacji ani pustej notatki z
  `collab.created`. `wrote` tylko dla wiersza zapisanego przez ten commit. Zreplikowany zapis tabel magazynu plików
  bierze tę samą blokadę instancji.
- **J.** Odpowiedź "zajęte" idzie przez `while_open`.
- **K.** `AudioOperation::STT.exact_model` (`#[serde(default)]`) niesie wymóg przez mesh; węzeł zdalny odmawia
  (`SttServiceUnavailable`) zamiast przejść na inny STT.
- **N.** Nowe zdarzenie `collab.dictated` (`CollabDictatedEvent {0 store, 1 doc_id}`) po każdym zapisie dyktowania,
  także w istniejącej notatce; `CollabCreatedEvent.dictated` usunięte (niewydane). `markdown_write` mapuje
  `Refused` na `denied`.

**Rozbieżności.**
- 3: zaznaczenie usuwa klient po potwierdzeniu, nie jedna transakcja Core; inni widzą przez chwilę dwie zmiany.
- 4: z rechecku wyłączony jest tylko właściciel szkicu.
- 6: wstawienie wektorów jest chronione sprawdzeniem `is_current()` tuż przed nim, nie transakcją.
- 7: limit klienta 64 MiB; `max_file_bytes` serwera (512 MiB) bez zmian.
- 9: weryfikacja end-to-end w Playwright nie wykonana (wymaga osobnego builda binarki `tentaflow`); ścieżka
  sprawdzona kompilacją i testami jednostkowymi.

**Testy po trzecim review.** Nowe: `schema.test.js` (wrogie href przez `toDOM`/`parseDOM`/`setLink`),
`note-media.test.js` (odrzucony szkic źródła przeżywa zamknięcie notatki do odrzucenia przez użytkownika),
`an_access_recheck_keeps_the_owners_draft`, `a_purged_notes_attachment_is_never_revived`,
`a_superseded_run_publishes_nothing`, `collab_materialized_never_reuses_key_9`. Przebiegi: `tentaflow-core --lib --
collab addon::files addon::bundled web_research::reader` 32 ok (2 ignorowane), `--test notes_collab_write_paths` 4 ok, `tentaflow-sdk-spec` 709 + 6 ok,
`tentaflow-addon-notes` 170 ok, `check` protokołu, `tentaflow-client-native` i `tentaflow-teams-bot` kod 0, `www` 688 / 680 ok /
8 tych samych wcześniej istniejących błędów. Pełny `./scripts/build.sh build -p tentaflow-core -j 4` bez
`TENTAFLOW_FAST_BUILD` kod 0 (addon Notatki skompilowany do WASM).

### Poprawki po czwartym review

Wszystkie uwagi 1-11 potwierdzone w kodzie i poprawione; żadnej nie odrzucono. Każda poprawka jest sprawdzona na
ścieżce, którą biegnie w produkcji: SQL addonu przez `transaction_for_addon` / `exec_for_addon`, logika edytora przez
prawdziwe Yjs + y-prosemirror, logika magazynu przez `DocStore`.

- **1. Publikacja analizy.** Strażnik pisze wyłącznie lokalną tabelę: `INSERT OR REPLACE INTO analysis_publish
  (note_id, job, feed_seq)`, a wyzwalacz `analysis_publish_guard` (BEFORE INSERT, `RAISE(ABORT)`) czyta tabele
  replikowane, więc host nie widzi zapisu mieszanego. Wersję tekstu wyznacza zegar zmian `note_view.feed_seq`, nie
  kopia treści; transakcja zostaje `BEGIN IMMEDIATE`. Test `analysis_publish_guard_holds_on_the_real_transaction_path`.
- **2. Tryb źródła po odmowie.** Szkic odrzucony zachowuje swój `base`; wejście i wyjście z widoku go nie
  publikuje (edytor jest wtedy tylko do odczytu na świeżym źródle). Dopiero "Przywróć" czyta źródło i przenosi
  szkic na nowy hash (`restoreSourceDraft`). Szkic w trakcie edycji przy ponownym wejściu też zachowuje swój hash.
- **3. Wklejenie z zaznaczeniem.** `InsertMarkdown.remove` (klucz 6, `Option<bstr>`, wpis w lock): aktualizacja Yjs
  z samym zbiorem usunięć elementów zaznaczenia, liczona w przeglądarce na kopii dokumentu (`selectionDeletion`:
  ProseMirror usuwa zaznaczenie, y-prosemirror różnicuje to z kopią). Core usuwa dokładnie te elementy i wstawia
  tekst w jednym zapisie; aktualizacja z nowymi elementami = `denied`, z elementami spoza stanu pokoju = `stale`.
  Przełączenie notatki przed odpowiedzią niczego już nie pomija.
- **4. Wyłączenie i odinstalowanie addonu.** `CollabService::close_addon` zamyka każdy uchwyt addonu
  (`Closed{revoked}`, granty i nagrania razem z uchwytem) w `apply_enabled(false)` i `unregister_addon_runtime`;
  odczyt pliku i upload z uchwytem sprawdzają `addons.is_enabled`. Test `disabling_the_addon_closes_its_handles`.
- **5. Edycja w trakcie zapisu.** Wybrany wariant blokady: dopóki szkic się zapisuje, edytor źródła jest tylko do
  odczytu; po odpowiedzi widok czyta notatkę ponownie.
- **6. Zwolnienie właściciela szkicu.** Wiąże się z potwierdzonym brakiem wiersza rodzica (`store::parent_exists`)
  pod blokadą pierwszego zapisu, w `open` i w `recheck_access`; rodzic, który przyszedł inną drogą, kończy szkic
  (`mark_created`) i właściciel przechodzi kontrolę jak inni. Test rozszerzony o ten przypadek.
- **7. Sprzątanie usuniętej notatki.** `cleanup_deleted_note` publikuje przez `Run` (feed_seq NULL: wyzwalacz
  wymaga, by notatka była usunięta, i tego samego joba); przywrócona w trakcie notatka niczego nie traci. Każdy
  upsert wektora sprawdza aktualność przebiegu tuż przed sobą.
- **8. "Zapisz w notatce".** Przycisk wiąże się z elementem Yjs obrazu (mapowanie y-prosemirror); po zapisie
  zmienia tylko ten element, a gdy został usunięty albo zmieniony - nic.
- **9. Pisanie bez połączenia.** `DocEntry.editable` (uchwyt Write, nie zamknięty) oddzielony od `writable`
  (gotowość transportu); edycje offline czekają w `pending` i idą przy ponownym Join. Komunikat offline jest
  osiągalny.
- **10. Stan "niezapisane".** `computeStatus` zwraca `unsaved` dla szkicu źródła w edycji albo odrzuconego (pasek
  stanu "Niezapisany tekst źródła"); komunikat offline ma wariant dla szkicu źródła (`rich_editor_offline_source`),
  oba w pięciu językach.
- **11.** Polskie komentarze w `addon_document_upload.rs` przetłumaczone; opis `commit_attachment` w `tasks.rs`
  zaktualizowany.

**Rozbieżności.**
- 3: łączenie bloków, które ProseMirror robi przy usuwaniu zaznaczenia przez kilka akapitów, nie jest wysyłane
  (idą tylko usunięcia); końce zaznaczenia zostają osobnymi akapitami.
- 5: wybrano dopuszczoną blokadę edytora zamiast osobnych generacji szkicu.
- 6: klucz wiersza rodzica to `id` (ta sama konwencja co backfill sklepu).
- 7: upsert wektora nie jest transakcyjny z wersją; sprawdzenie stoi przed każdym upsertem osobno.

**Testy po czwartym review.** Rust: `analysis_publish_guard_holds_on_the_real_transaction_path` (prawdziwe migracje
Notatek, `transaction_for_addon`), `disabling_the_addon_closes_its_handles` (`AddonManager::apply_enabled`),
`a_paste_replaces_only_the_selected_items` (zapis Core z `remove` przy współbieżnym wstawieniu),
`an_access_recheck_keeps_the_owners_draft` rozszerzony o rodzica z replikacji; test Notatek
`a_superseded_run_publishes_nothing` usunięty (sprawdzał surowe `conn.execute`). Przeglądarka:
`collab-binding.test.js` (prawdziwe Yjs + y-prosemirror: usunięcia zaznaczenia przy cudzym wstawieniu, zapis obrazu
tylko w jego elemencie), `note-media.test.js` (odrzucony szkic: brak ponownej publikacji, przywrócenie na nowy hash,
status `unsaved`; pisanie offline i wysłanie po ponownym Join; ramka `remove`; zapis obrazu przez mapowanie
y-prosemirror).

Dodatkowo (wykryte w E2E): zatrzymanie węzła zwalnia pokoje ramką `Closed{expired}`, a przeglądarka traktowała
ją jak zamknięcie końcowe - edytor przechodził w tylko-do-odczytu przed utratą gniazda. `DocEntry` traktuje teraz
`expired` jak utratę połączenia (bez `closedReason`, zmiany czekają w `pending`); opisane w
`ADDON_BINARY_PROTOCOL_v1.md`, test offline w `note-media.test.js` dostarcza tę ramkę (bez poprawki pada).

Wyniki: lib (collab, addon::files, addon::bundled, web_research) 34 ok / 2 ignored; `notes_collab_write_paths` 5 ok;
sdk-spec 709 + 6 ok (golden bez zmian - żaden wektor nie zawiera `InsertMarkdown`); addon notes 169 ok; www 691 testów,
683 ok, 8 niepowodzeń tych samych co w bazie (action-link-fab, action-menu, feedback-overlay, icon, molecule-page,
molecule-shell, specialized-content renderers, test kodów odmów w lokalach). Pełny `build -p tentaflow-core -j 4`
(bez FAST) oraz `build -p tentaflow -j 4` - exit 0. E2E (Playwright, prawdziwa binarka, front z dysku): wklejenie
PNG do notatki, obraz widoczny po przeładowaniu; po zatrzymaniu węzła edytor pozostaje edytowalny, tekst wpisany
offline trafia do Core po restarcie (`saved`) i jest widoczny po przeładowaniu razem z obrazem. Uwaga: platformowa
nakładka `conn-overlay` przechwytuje kliknięcia przy utracie połączenia, więc pisanie offline działa tylko w edytorze,
który miał fokus - to zachowanie platformy, poza zakresem P4c. Skrypt E2E usunięty.

### Poprawki po piątym review

1. Wklejenie na zaznaczenie wielu akapitów (`paste.js`): zbiór usunięć liczony wprost z drzewa Yjs, nie z
   różnicy po `deleteSelection` (ProseMirror łączył bloki, a diff tworzył ogon bloku końcowego w bloku
   początkowym - tego wstawienia Core nie przyjmuje, więc ogon ginął). Usuwane są znaki zaznaczonych
   przebiegów `Y.XmlText`, węzły leżące w całości w zaznaczeniu oraz element, którego cała treść jest
   zaznaczona, gdy zaznaczenie wychodzi poza niego. Decyzja: nikt nie łączy bloków (ani przeglądarka, ani
   Core) - bloki zaznaczone częściowo zachowują resztę treści jako osobne bloki, a wklejone bloki trafiają
   między nie (`at` = blok po bloku początkowym). Opisane w `ADDON_BINARY_PROTOCOL_v1.md`. Rozbieżność
   z życzeniem recenzji: tekst dopisany przez innego użytkownika wewnątrz akapitu zaznaczonego W CAŁOŚCI
   znika razem z akapitem (usuwany jest cały element, zgodnie z regułą "w pełni pokryte bloki").
2. Ponowne zerwanie przed `Saved`: `DocEntry` trzyma wszystkie id klientów z niezapisanymi strukturami
   (`unsavedClients`, czyszczone po pełnym `Saved`); `Join` dostał pole append-only
   `prior_client_ids` (klucz 5, `Option<Array<u64>>`, najwyżej 2, nieobecne gdy puste - wektor golden
   bez zmian), Core autoryzuje każde id przez rejestr klientów, uchwyt przyjmuje łącznie 4.
3. `close_addon` najpierw oznacza addon jako zamknięty (`closed_addons`), potem czyta uczestników;
   `open()` sprawdza znacznik na wejściu i ponownie PO dodaniu uchwytu - uchwyt dodany przed znacznikiem
   jest na liście zamykanych, dodany po nim sam się zamyka (`Refused("addon_closed")`). Znacznik zdejmują
   `apply_enabled(true)` i `register_addon_runtime` (instalacja, aktualizacja). Wywołanie UI trwające
   po wyłączeniu nie otworzy już uchwytu.
4. Wynik przebiegu analizy: `RunEnd::{Done(feed_seq), Superseded, WaitingForView}`. Usunięcie z kolejki
   idzie za tym samym strażnikiem (`analysis_publish` + `DELETE` w jednej transakcji), więc tożsamość
   przebiegu to job + `feed_seq`, nie sam hash treści (A -> B -> A nie usuwa nowego joba). Przebieg
   wyprzedzony nie rusza wiersza; brak `note_view` kończy się przed wywołaniem modelu, bez zużycia próby
   (backoff jak dla błędu przejściowego).
5. `scan_merge_candidates` dostaje `Run`: po `embed_text` sprawdza aktualność przed upsertem wektora
   nazwy, propozycja scalenia i automatyczne scalenie (`perform_merge(.., Some(run))`) zapisują się za
   strażnikiem; wyprzedzony skan kończy przebieg jako `Superseded`.
6. Ponowne dołączenie z dostępem `Read` przy czekających zmianach: stan `sync_refused`. `DocEntry`
   odkłada swój Y.Doc (`syncRefused`) i zaczyna od dokumentu Core tylko do odczytu; edytor przebudowuje
   widoki na nowym dokumencie i pokazuje komunikat z akcjami "Kopiuj mój tekst" (schowek, tytuł + tekst)
   i "Odrzuć moją wersję". Strona nadal chroni niezapisane zmiany do odrzucenia. Nowe klucze i18n w 5
   lokalach: `rich_editor_sync_refused`, `_copy`, `_copied`, `_copy_failed`.

Dodatkowo z E2E poprzedniej rundy: `Closed{expired}` (zatrzymanie węzła) nie kończy edycji - zmiany
czekają jak przy utracie połączenia.

Testy (prawdziwe ścieżki): `collab-binding.test.js` - trzy akapity, zaznaczenie `cd` + środkowy + `ij`,
wklejenie przez `markdownPastePlugin`, równoległe wstawienie w zaznaczone `ij` po stronie Core
(prawdziwe Yjs + y-prosemirror) -> `ab` / `REMOTEkl`; `collab-client.test.js` (DocStore) - dwa zerwania
przed `Saved` (`prior_client_id` 202 + `prior_client_ids` [101]) oraz dołączenie z `Read`;
`collab::tests::disabling_the_addon_closes_its_handles` - po wyłączeniu `open` odmawia, po włączeniu
działa; `notes_collab_write_paths` - usunięcie z kolejki przez `transaction_for_addon` odrzucone dla
przebiegu wyprzedzonego po A -> B -> A. Wyniki: lib (collab, addon::files, addon::bundled,
web_research) 38 ok / 2 ignored; `notes_collab_write_paths` 5 ok; sdk-spec 709 + 6 ok (golden bez regeneracji: nowe
pole nieobecne przy pustej liście); addon notes 169 ok; www 693 testy, 685 ok, 8 niepowodzeń tych samych co w bazie.
Pełny `build -p tentaflow-core -j 4` (bez FAST) i `build -p tentaflow -j 4` - exit 0. E2E (Playwright, prawdziwa
binarka, front z dysku): akapity `abcd`/`efgh`/`ijkl`, zaznaczenie od `cd` do `ij`, wklejenie `- pasted` -> bloki
`ab`, `pasted`, `kl`; dwa cykle wyłączenie węzła -> pisanie offline -> restart -> `saved`, po przeładowaniu
`kl one two`. Skrypt E2E usunięty, procesy zatrzymane.

### Poprawki po szóstym review

Decyzja właściciela: tekst dopisany równolegle wewnątrz akapitu zaznaczonego w całości ZOSTAJE; usuwane są
tylko zaznaczone znaki i elementy, a akapit opróżniony (bez równoległego dopisku) nadal znika.

1. Zmiana konta: `DocStore` jest związany z sesją - `ApiBinary.onSessionChange` (wywoływane tylko przez
   `setJwt` przy logowaniu i `clearSession` przy wylogowaniu) woła `DocStore.endSession()`: wszystkie
   dokumenty, czekające zmiany, `unsavedClients`, szkice źródła i odłożone kopie `syncRefused` są niszczone
   (`DocEntry.destroy()` idempotentne, `release()` zniszczonego wpisu nic nie robi); `note-media.js` czyści
   cache blobów (revoke URL). Zwykła utrata transportu zostawia dokumenty.
2. Wklejenie: przeglądarka nazywa w zbiorze usunięć tylko znaki z zakresu, liście/atomy w całości w zakresie
   i puste bloki, które nie są wymagane (komórka, wiersz, komórka nagłówka, każde dziecko komórki, pierwszy
   akapit `list_item`/`task_item`). Zbiór jest sprawdzany na kopii Yjs przez `yXmlFragmentToProseMirrorRootNode`
   (y-prosemirror usuwa to, czego nie umie umieścić - każda taka zmiana = odrzucenie) i przy problemie
   spada do samych znaków. Core: `tentaflow_richdoc::delete_selection` w tej samej operacji `Append` - zapisuje
   rozmiar treści każdego elementu, stosuje usunięcia, a potem usuwa elementy, których treść spadła do zera
   (oprócz wymaganych, w które schodzi). Akapit, do którego ktoś dopisał równolegle, zostaje.
3. Więcej zerwań przed `Saved`, niż zmieści `Join` (własne + `prior_client_id` + 2): wykrywane przed wysłaniem,
   wpis przechodzi w `sync_refused` z powodem `reconnects` (ten sam interfejs kopiuj/odrzuć, klucz
   `rich_editor_sync_unsendable`); stała bez zmian.
4. Każde zamknięcie przez pokój (zły `Join`, złe `Update`, za długa obecność, odmowa zapisu partii) idzie przez
   `Room::close_participants_handle` (przeniesione do `room.rs`): `Closed` + `remove_handle`, więc zamknięty
   uchwyt nie zostaje uczestnikiem.
5. `Hello` po wyłączeniu: `open()` rejestruje uczestnika i kolejkuje `Hello` pod blokadą `closed_addons`;
   instalacja wczytanego dokumentu (`CollabService::install`, ładowanie w tle i zapis bez klienta) robi to samo
   i przy ustawionym znaczniku zamyka czekających zamiast ich witać. Druga kontrola po `apply` usunięta.
6. Znacznik a `is_enabled`: `AddonManager::write_enabled` zapisuje flagę i ustawia znacznik w jednej sekcji
   krytycznej per instancja (`enabled_gates`), także gdy wartość się nie zmieniła; handler przełącznika
   używa go zawsze. `register_addon_runtime` nie zdejmuje już znacznika na wejściu - na końcu udanej
   rejestracji `reconcile_collab_marker` czyta flagę pod tą samą blokadą (aktualizacja wyłączonej instancji
   zostaje zamknięta). `apply_enabled` nie dotyka znacznika.
7. Analiza: przebieg ma tożsamość od odczytu widoku (`read_note` -> `Run{job, feed_seq}`, sprzątanie = `feed_seq`
   None); porażka idzie za tym samym strażnikiem `analysis_publish` co wynik i usunięcie z kolejki, więc
   stary przebieg A -> B -> A nie zużywa prób nowego. Błąd sprzed odczytu widoku (odczyt notatki) nie
   odróżnia przebiegów - nie zużywa próby, tylko odsuwa backoffem (strażnik joba).
8. Druga odmowa nie nadpisuje odłożonej wersji: przy `syncRefused` edycja jest zablokowana (`editable`/`writable`
   false) do kopiuj/odrzuć, a `refuseSync` zachowuje pierwszą kopię.
9. `Hello(Read)` przy niezapisanym szkicu źródła: szkic przechodzi w `refused` z wynikiem `read_only`
   (klucz `rich_editor_source_read_only`), z akcjami Kopiuj i Odrzuć bez prawa zapisu (Przywróć tylko przy
   `write`).

Testy (prawdziwe ścieżki): `collab-binding.test.js` - zagnieżdżona podlista (aa + lista z podlistą, zaznaczenie
do końca `bbbb`) i zaznaczenie przecinające tabelę, przez y-prosemirror bez odrzuceń; `collab-client.test.js`
(DocStore) - zmiana użytkownika niszczy wpisy, piąte zerwanie -> `sync_refused`/`reconnects`, ponowne dołączenie
przy odmowie nie odblokowuje edycji, szkic źródła przy `Read` -> `read_only`;
`collab::tests::a_paste_replaces_only_the_selected_items` - Core: opróżnione akapity znikają, akapit z równoległym
`REMOTE` zostaje, pusty pierwszy akapit pozycji listy zostaje z podlistą (`aa / - pasted / REMOTE / - (pusty) /
  - NESTED / - cccc`); `disabling_the_addon_closes_its_handles` - `write_enabled` z tą samą wartością naprawia
znacznik; `notes_collab_write_paths` - porażka starego przebiegu przez `transaction_for_addon` odrzucona,
`attempts` nowego = 0.
Wyniki: lib collab 16, addon::files 7, addon::bundled 12, web_research 5 - ok; `notes_collab_write_paths` 5 ok;
sdk-spec 709 + 6 ok (golden bez zmian); addon notes 169 ok; www 696 testów, 688 ok, 8 niepowodzeń tych samych co
w bazie. Pełny `build -p tentaflow-core -j 4` (bez FAST) i `build -p tentaflow -j 4` - exit 0. E2E (Playwright,
prawdziwa binarka, front z dysku): `aaaa` + lista `bbbb` z podlistą `NESTED` + `cccc`, zaznaczenie od `aa|aa` do
końca `bbbb`, wklejenie `- pasted` -> `aa`, lista `pasted`, pozycja z pustym akapitem i podlistą `NESTED`, `cccc`
(zapisane: `aa / - pasted / * / - NESTED / * cccc`); niezapisany szkic admina offline, wylogowanie w tej samej
karcie -> `DocStore` bez wpisów, logowanie drugiego użytkownika -> szkicu nie ma ani w DOM, ani w bazie.
Skrypt E2E usunięty, procesy zatrzymane.

### Poprawki po siódmym review

1-2, 5. Wklejenie przeprojektowane. Przeglądarka nie liczy już zbioru usunięć (`selectionDeletion`, kopia
   dokumentu i walidacja przez y-prosemirror usunięte): `pasteSelection` wysyła dwa końce zaznaczenia jako
   pozycje względne Yjs (`absolutePositionToRelativePosition`) oraz wektor stanu, który widziała (`seen`).
   Drut: `InsertMarkdown` klucz 6 (`remove`) zarezerwowany w `wire-numbers.lock`, nowe 7 `anchor`, 8 `head`,
   9 `seen` (wszystkie trzy albo żadne); test `insert_markdown_never_reuses_key_6` jak dla klucza 9
   `CollabMaterialized`. Rozszerzenie względem review: `seen` jest potrzebne, żeby Core odróżnił treść znaną
   przeglądarce od dopisanej równolegle (inaczej test (a) nie może przejść).
   Core: `CollabService::write` liczy, zapisuje i stosuje zapis jednym `Room::write_live` pod blokadą pokoju
   (serializacja z `client_update` i `catch_up`), na żywym dokumencie; `tentaflow_richdoc::delete_range`
   usuwa tylko znaną treść między pozycjami: znaki, atomy i liście w zaznaczeniu oraz bloki/kontenery, których
   cała struktura leży w zaznaczeniu. Wymagana struktura (wiersz, komórka, akapit komórki, pierwszy akapit
   elementu listy) zostaje, częściowo zaznaczony kontener nie znika, a akapit opróżniony przez usunięcie znika
   tylko, gdy jest pusty w chwili zapisu. Usunięcie i wstawienie to jedna transakcja i jeden zapisany wiersz.
3. Tekst źródła przy rozłączeniu: `keepSourceText` zapisuje bieżącą wartość edytora do szkicu przed przejściem
   w tylko-do-odczytu, przy każdym `change` i przy wyjściu z trybu źródła - tekst lokalny jest niezależny od
   prawa do wysłania (zapis szkicu nadal tylko z `writable`).
4. Media a zmiana sesji: `ApiBinary.sessionGeneration()` (licznik zmian sesji). `note-media.js` przekazuje
   `ended` do ładowania: sprawdzane po każdym `await`, `readAddonFile({aborted})` przed każdym kawałkiem,
   spóźniony URL blob jest odwoływany. Wysyłanie obrazu w edytorze ma `aborted` dla każdego kawałka i
   odrzuca kolejne pliki z kolejki; odmowa `aborted` nie pokazuje komunikatu. Dyktowanie
   (`specialized-audio-capture-renderer.js`): po zmianie sesji mikrofon stop, zakolejkowane wypowiedzi nie
   wychodzą, trwające wysyłanie przerywa się przed kolejnym kawałkiem, wynik i błędy zakończonej sesji nie
   trafiają do panelu.
6. Dokument ponad 8 MiB: odpowiedź na `Join` jest dzielona (`collab/split.rs`, czytnik formatu lib0 v1) na
   samodzielne aktualizacje po najwyżej 1 MiB (ciągi struktur jednego klienta, zbiór usunięć w ostatniej) i
   wysyłana jedną partią `CollabOutbox::push_batch` (całość albo nic). Partia większa niż zwykłe limity
   kolejki jest liczona osobno (do `OUTBOX_SYNC_MAX_BYTES`, dwie synchronizacje naraz): E2E pokazało, że
   liczona razem z resztą przepełniała kolejkę przy każdej następnej ramce (obecność, `Saved`) i pętla
   `Resync` -> `Join` -> 9 MB powtarzała się co ~66 ms. Różnica ponad `SYNC_MAX_BYTES` (64 MiB) albo struktura
   większa niż budżet zamyka uchwyt `Closed{too_large}`. Przeglądarka: zgubiona wiadomość `Part` trzy razy z
   rzędu bez żadnej aktualizacji = koniec ponawiania (`closedReason = too_large`, `Leave`).
7. Analiza: `read_note(note_id, job)` czyta jednym zapytaniem tekst, `feed_seq`, stan usunięcia i liczniki
   `attempts`/`failures` wiersza kolejki (`None` = wiersz należy już do nowszego przebiegu). `failure_stmt`
   zapisuje porażkę tylko przy tych samych licznikach (oraz za strażnikiem `analysis_publish`). Odroczenie bez
   odczytu widoku (`deferral_stmt`) nie zapisuje `attempts`, tylko `failures + 1` z bazy i backoff. Zapytanie
   kolejki zwraca tylko `note_id, job, failures`.
8. Każda odmowa `InsertMarkdown` po rozpoznaniu uchwytu to `Written{seq, error}` (za duża pozycja lub `seen` -
   `too_large`, niepełne pola - `failed`); ramka zapisu przez uchwyt `Read` nadal go zamyka.
9. `addon-files.js` bez `doc_ref`. Nowy komponent `tf-grid-picker` (`www/js/components/tf-grid-picker.js`,
   style w `controls.css`, eksport w `components/index.js`): siatka rozmiaru z klawiaturą i zdarzeniami
   `size-change`/`pick`; pasek narzędzi edytora go używa, ręczny `div[role=slider]` i jego CSS usunięte.
Drobne: audyt w `install()` poza sekcją `closed_addons` (ramki dostarczane pod blokadą, reszta efektów po niej);
`open()` po dodaniu uczestnika sprawdza, czy połączenie nadal istnieje, i wycofuje go po `drop_connection`.

Testy (prawdziwe ścieżki, yrs + pozycje jak z y-prosemirror): `a_paste_deletes_only_what_the_selection_held` -
(a) pusty środkowy akapit dostaje `REMOTE` przed zapisem i zostaje (`aa / - pasted / REMOTE / cc`), (e) kilka
akapitów z częściowymi końcami (`aa / - pasted / dd`), (d) podlista (`aa / - pasted / * / - NESTED / * cccc`),
(c) tabela `[c1 | pusta]` zachowuje obie komórki (`| 1 |  |`); (b) `an_update_arriving_during_a_paste_lands_after_it`
- `catch_up` z innego wątku czeka na blokadę pokoju podczas obliczania wklejenia i ląduje po nim
(`bbREMOTE`); `a_document_over_the_part_budget_syncs_in_pieces` - 18 zapisów po 500 KB, `Join` przez prawdziwy
`on_frame`, zapis innego autora zaraz po nim (ramka za synchronizacją), odbiór przez `PartAssembler`
(8 MiB): bez `Resync`/`Closed`, dokument odtworzony identycznie. JS: `collab-binding.test.js`
(pozycje wysyłane przez wklejenie wskazują znaki w przebiegach tekstu), `collab-client.test.js` (powtarzana
utrata `Part` kończy się zamkniętym uchwytem), test jednostkowy `failing_note_backs_off_and_an_edit_resets_it`
(odroczenie nie zapisuje `attempts`, porażka z nieaktualnymi licznikami nic nie zmienia),
`notes_collab_write_paths` (porażka starego przebiegu odrzucona).
Wyniki: lib collab 17, addon::files 7, addon::bundled 12, web_research 5 - ok; `notes_collab_write_paths` 5 ok;
sdk-spec 710 + 6 ok (golden bez zmian - wektorów `InsertMarkdown` nie ma); richdoc 6 ok; addon notes 169 ok; www 695
testów, 687 ok, 8 niepowodzeń tych samych co w bazie (695 zamiast 696: dwa testy zbioru usunięć zastąpione jednym).
Pełne `build -p tentaflow-core -j 4` i `build -p tentaflow -j 4` - exit 0. E2E (Playwright, prawdziwa binarka,
front z dysku): `aaaa / bbbb / | c1 | | / | d | e |`, zaznaczenie od `aa|aa` do `c|1`, wklejenie `- pasted` ->
`aa`, lista `pasted`, tabela 2 x 2 z komórkami `1`, pusta, `d`, `e`; tryb źródła, dopisany tekst i natychmiastowe
zabicie węzła (SIGKILL) -> szkic zawiera tekst także po wyjściu z trybu źródła; notatka 9,0 MB z dziesięciu zapisów
po 900 KB otwiera się po przeładowaniu strony (`ready`, `saved`, treść do `END9`). Pierwszy przebieg tego E2E
wykrył pętlę przepełnienia kolejki opisaną w punkcie 6 - po poprawce przechodzi. Poza zakresem: addon notes nie
zapisuje materializacji tak dużej notatki (`sql: AbiError(21)` = PayloadTooLarge), a Core ponawia ją co ~10 s
bez końca. Skrypt E2E usunięty, procesy zatrzymane.

### Poprawki po ósmym review

Decyzja właściciela (duże notatki): limit notatki `COLLAB_NOTE_MAX_BYTES` = 20 000 000 bajtów
zmaterializowanego markdownu (`tentaflow-sdk-spec/src/protocol/collab.rs`). Limity na tej samej ścieżce
podniesione: `SqlCombined` hosta i `MAX_OUT_CAP_SQL` SDK = 24 MiB (zapytanie, wynik, transakcja), budżet części
Core `COLLAB_CORE_PART_PENDING_MAX_BYTES` = notatka + 4 MiB, wiersze zapisu Core po `ROW_MAX_BYTES` 4 MiB (operacja
ledgera ma 8 MiB, a base64 dokłada ~1/3). Pomiar jest tani i dokładny: `Gauge` w pokoju szacuje górną granicę
(16 B na bajt aktualizacji + 1 KiB na aktualizację) i dopiero gdy szacunek może przekroczyć limit, liczy
markdown dokumentu (`NoteSize::of`). Odmowa ma typ: zapis markdown / Transcript / wklejenie -> `NoteFull`
(`CollabTaskError::NoteFull = 9`, ABI `PayloadTooLarge`), aktualizacja klienta -> nowa ramka
`Refused{handle, seq, error}` (32) i uchwyt odrzucający kolejne aktualizacje aż do ponownego `Join`; stan
`DocState{full, unindexed}` (33) z histerezą 64 KiB. Edytor pokazuje "Notatka osiągnęła maksymalny rozmiar"
(`rich_editor_note_full*`, `rich_editor_source_note_full`, `rich_editor_unindexed`, pięć języków).
Materializacja: notatka ponad limit nie jest przekazywana, porażka ma backoff wykładniczy do 15 min, po
3 porażkach `DocState.unindexed` (widoczny komunikat), sukces go zdejmuje.

1. Synchronizacja w kawałkach: `RemoteUpdate` ma `batch` (3) i `left` (4); `split::pieces` tnie odpowiedź na
   `Join` i zapis Core na samodzielne aktualizacje, wysyłane jedną partią. `DocStore.remoteUpdate` zbiera
   kawałki partii i stosuje je w jednej `Y.transact`, więc y-prosemirror widzi tylko wynik; przerwana partia
   jest porzucana i kończy się ponownym `Join` (także przy zamontowanym edytorze). Test
   `collab-binding.test.js` "a sync in pieces reaches a mounted editor as one transaction and sends nothing back":
   cytat klienta 1 w pierwszym kawałku, akapit `REMOTE` klienta 2 w drugim - bez poprawki edytor wysyłał
   usunięcie cytatu (sprawdzone), po poprawce nic nie wysyła, cytat zawiera `REMOTE`, dokumenty równe.
2. Kolejność zapisu: bufory per autor zastąpione kolejką pokoju (`Queued{author, handle, seq, data}`).
   `persist_queue` zapisuje przebiegi w kolejności (z zachowaniem autorstwa); zapis własny Core (markdown,
   Transcript, przywrócenie) najpierw zapisuje całą kolejkę, a gdy się nie da - `Busy`, bez potwierdzenia.
   Trwała odmowa zapisu zamyka autorów odrzuconych przebiegów (`not_found`) i porzuca ich dalsze aktualizacje.
   Test `a_write_stores_the_held_batch_before_its_own_row`.
3. Puste kontenery `block+` (blockquote, callout, footnote_definition) po wklejeniu dostają pusty akapit;
   wynik jest sprawdzany `tentaflow_richdoc::check_schema` przed zapisem. Przypadek (f) testu wklejenia.
4. Usuwanie zaznaczenia jest liniowe: snapshoty z pustym `IdSet` (bez dzielenia po całym zbiorze usunięć),
   budżet pracy `MAX_DELETE_WORK` (4M kroków, przekroczenie = `stale`). Wklejenie liczone na snapshotcie poza
   blokadą pokoju; pod blokadą tylko zastosowanie. Test `an_update_arriving_during_a_paste_merges_with_it`.
5. Klient: jedna niedokończona wiadomość `Part` (`partial`), porzucana przy resecie, innej ramce, braku
   pierwszej części, luce, TTL 60 s i przekroczeniu budżetu; warunek zamknięcia `>= LOST_REJOINS_MAX`.
6. Struktura tekstu ponad budżet jest cięta na granicy znaków (zegary UTF-16, origin poprzedniego kawałka),
   tablice Any/JSON między elementami, duży zbiór usunięć osobno. Testy `an_oversized_struct_and_delete_set_rebuild_in_any_order`
   i notatka z akapitem 4,5 mln znaków `ż` (wiersze <= 4 MiB, kawałki <= `SYNC_PIECE_BYTES`).
7. `Source` ma `batch` (4) i `left` (5), tekst idzie kawałkami w budżecie odbiorcy; rodzaj partii (`OutboxKind`)
   jest jawny, niezależny od rozmiaru. Reguła P8e w §20: `VersionState`/`Preview` tak samo, nigdy jedna ramka
   ponad 8 MiB.
8. Reguła 5: `persist_first_write` usunięte (zapis przez kolejkę). Reguła 9: bundle edytora eksportuje tylko
   używane reguły inputrules (`scripts/vendor-editor/inputrules.mjs`), build sprawdza brak U+2014. Reguła 10:
   test konstruktora w `schema.test.js` usunięty.
Drobne: `seen` z przyszłości (większe niż wektor stanu pokoju) = `Invalid`, granica zaufania opisana w §20;
kolejka egzekwuje sumę bajtów partii masowych (`OUTBOX_BULK_MAX_BYTES`, dwie synchronizacje 64 MiB), dokumentacja
mówi to samo; `tf-grid-picker` z semantyką siatki i poprawnym ArrowLeft przy 1 kolumnie.

Znalezione przez E2E z notatką 20 MB:
- `tf-code-editor` w trybie źródła rysował wszystkie wiersze (host rośnie do wysokości treści) - 41 s zamrożenia;
  teraz renderuje tylko część widoczną w oknie (39 ms).
- yrs `insert_at` przechodzi gałąź od początku, więc wstawianie bloków po kolei jest O(n²) (280 tys. akapitów nie
  kończyło się). `tentaflow_richdoc::Order::LastFirst` wstawia od końca pod tym samym indeksem; `initial_update`
  zostaje przy `Forward` (deterministyczne bajty, golden bez zmian).
- Addon notes: `markup::parse` dekodował tekst znak po znaku; dla 20 MB to więcej niż paliwo wywołania (1G), więc
  tick indeksu, panel kontekstu (spis treści) i `on_panel_open` z zapamiętaną kartą kończyły się pułapką paliwa.
  Teraz skacze bajtowo do następnego znaku `` ` `` / `[` / `#` (wszystkie ASCII, więc lądowanie na granicy znaku).
  Analiza dzieli tylko prefiks, z którego może powstać `MAX_CHUNKS_PER_NOTE` fragmentów. Indeks i rozesłanie po
  materializacji ponad 1 MiB idą do ticka (eksport ma 10 s), paliwo ticka 1G.
- Worker dobudowany, gdy wszystkie były wypożyczone, dostawał nieznaną tożsamość tła i każde wywołanie
  systemowe kończyło się `AbiError(1)` na zawsze. Org i tożsamość tła są teraz zapamiętane per addon przy starcie
  (`AddonManager::starters`), nie czytane z pustej puli.

Odrzucone: brak - wszystkie punkty potwierdzone i poprawione. Rozszerzenie względem review: pkt 2 obejmuje także
zwykłe aktualizacje klientów (kolejka pokoju), pkt 4 przenosi obliczenie wklejenia poza blokadę.

Testy: lib core `collab`/`abi_helpers`/`addon::tests` 46 ok (w tym nowe `a_write_stores_the_held_batch_before_its_own_row`,
`a_note_cannot_grow_past_its_limit`, `an_update_arriving_during_a_paste_merges_with_it`, przypadek (f) cytatu,
`an_oversized_struct_and_delete_set_rebuild_in_any_order`); `notes_collab_write_paths` 5 ok; richdoc 6 ok (golden
`initial_update` bez zmian); sdk-spec 710 + 6 ok; addon notes 169 ok; www 696 testów, 688 ok, 8 niepowodzeń tych
samych co w bazie. Pełne buildy `-p tentaflow --profile release-fast -j 4`, `-p tentaflow-core -j 4` i `-p tentaflow -j 4` - exit 0.
E2E (Playwright, binarka release-fast, front z dysku, świeża baza): notatka 19 997 996 bajtów zapisana przez tryb
źródła (zapis 10 s), edytor wizualny pokazuje koniec, edycja na końcu zapisana, po przeładowaniu treść kończy się
`edycja`, tryb źródła ma 19 998 003 znaków; źródło ponad limit - "Notatka osiągnęła maksymalny rozmiar, więc tekstu
źródłowego nie zapisano" z akcjami; 2500 znaków wpisanych ponad limit - "... ostatnich zmian nie zapisano"; FTS
znajduje `KONIECNOTATKI` z końca notatki (materializacja i indeks działają, 0 błędów ticka). Cytat 1,5 mln znaków
(struktura tekstu ponad 1 MiB) synchronizowany w kawałkach do świeżej karty: ten sam cytat, `po cytacie`, źródło
identyczne. Skrypty E2E usunięte, procesy zatrzymane.

### Poprawki po dziewiątym review

1. Wklejenie nad całym zaznaczonym akapitem (decyzja właściciela: tekst innego autora zostaje). Pokój ma
   licznik `revision` podnoszony przy każdej zmianie dokumentu, także przy samym usuwaniu, które nie zmienia
   state vector. `write_locked` liczy zapis na snapshocie, zapisuje kolejkę pokoju i zatwierdza tylko przez
   `Room::begin_commit(Some(revision))`; gdy dokument się zmienił, liczy od nowa na żywym dokumencie z tym
   samym `seen`. Ostatnia z `WRITE_ATTEMPTS` (4) prób zamraża pokój przed obliczeniem
   (`begin_commit(None)`): aktualizacje klientów czekają w `deferred` i są stosowane w kolejności po
   `end_commit`, `catch_up` nie czyta wierszy. Test `an_update_arriving_during_a_paste_merges_with_it`
   (akapit `bbbb` zaznaczony w całości, `REMOTE` dopisany po snapshocie): stary zapis nie przechodzi bramki,
   powtórzony zostawia `aa / - pasted / REMOTE / cc`.
2. `Written` nie zależy od niezapisanych edycji: `begin_commit` odmawia, gdy pokój ma aktualizacje `held`
   (brak poprzednika), kolejkę albo trwający zapis partii; po próbach zapis kończy się `Busy`. Przebiegi
   kolejki są zapisywane w kolejności zastosowania, więc każdy zapisany prefiks jest przyczynowo domknięty,
   a zapis Core rusza dopiero po zapisaniu całej kolejki. Jedna transakcja dla wszystkich przebiegów nie jest
   potrzebna: zależność biegnie tylko wstecz, a przebieg odrzucony trwale zamyka swojego autora.
3. `split::pieces` dla aktualizacji z samymi usunięciami: zbiory usunięć, które nie mieszczą się w ostatnim
   kawałku, idą jako osobne kawałki `[0] + set`, żaden nie ginie. Test
   `an_update_that_only_deletes_keeps_every_deletion` (20 000 usunięć, zbiór ponad budżet kawałka).
4. `DocStore` sprawdza partię: każdy kawałek musi mieć ten sam `batch` i `left` o jeden mniejsze niż
   poprzedni; luka odrzuca całą partię (aktualizacje: ponowny `Join` liczony jako strata; źródło: odpowiedź
   `resync`). Złożone źródło jest porównywane z `sha256` od Core (`crypto.subtle`), niezgodne daje `resync`.
   Test `a batch with a piece missing is dropped whole; a source batch must match its hash` na prawdziwym
   `DocStore`.
5. Rozmiar i schemat liczone na końcowym wyniku: zatwierdzenie wymaga dokumentu o tej samej `revision`, na
   której `compute_write` zmierzył rozmiar i sprawdził schemat, więc `end_commit` zapisuje rozmiar żywego
   dokumentu, a nie kopii sprzed równoległego zapisu.
6. Usuwanie zaznaczenia jest liniowe. Blok zaznaczony w całości, bez treści, której przeglądarka nie widziała
   (`unseen_content`), idzie od razu z całą zawartością, bez czyszczenia tekstów. Dzieci są przechodzone
   do przodu, a usunięcia odkładane i wykonywane jednym `remove_range` na ciąg sąsiadów, więc yrs dopisuje je
   na końcu zbioru usunięć zamiast przesuwać go przy każdym. Sąsiednie zakresy tekstu są łączone. Budżet liczy
   rzeczywistą pracę: przejście do indeksu przy każdym `remove_range` oraz wyszukanie podziału snapshotu
   (jedno wyszukanie na klienta, faktyczny podział tylko za pierwszym razem; yrs nie udostępnia podziału
   poza `diff_range`). Pomiar (release, 100 000 akapitów zaznaczonych w całości): przed 3,7 s (2,9 s samego
   `remove_range` przez wstawki w środek zbioru usunięć), po 58 ms; 50 000 vs 100 000 skalowało się x4, teraz
   liniowo.
7. Tożsamość startującego jest częścią generacji puli (`PoolGeneration{number, starter}`): odczyt
   `pool_starter` zwraca generację i starter razem, worker jest budowany z tą generacją
   (`build_ready_instance(..., generation)`), a `end_pool_generation` usuwa startera przy każdym rozebraniu
   puli. Stop zawsze kończy generację; zachowane instancje serwisowe przechodzą do nowej i dają jej startera.
8. Trwały znacznik materializacji: `__tentaflow_collab_pending(doc_id, seq)` zapisywany w transakcji wierszy
   aktualizacji (zapis Core, backfill, zastosowanie replikacji), `seq` rośnie z każdym zapisem. Materializator
   czyta znacznik przed dokumentem i usuwa go warunkowo (`WHERE seq = ?`) po zapisaniu widoku, pominięciu
   niezmienionego, dokumencie ponad limit lub bez wierszy; start instancji planuje wszystkie pozostałe.
9. `run_all_now` przy zamknięciu: każdy dokument najwyżej raz, pomija dokumenty w przerwie backoffu; reszta
   zostaje ze znacznikiem na następny start.
10. `web_research/reader.rs`: klient z przypiętym adresem ma `.no_proxy()`. Ten sam wzorzec jest w
    `web_research/search.rs` (poza zakresem tego pakietu, do poprawki przez właściciela modułu).
11. `cut_struct` przechodzi znaki strumieniowo (`char_indices` / czytnik), bez wektora trójek.
12. Odrzucone ze sprawdzeniem zakresu: `AddonDocumentPayload` (`UploadChunk*`, `FileRead*`,
    `AddonFileAvailability`) używają tylko `dispatch/addon_document_upload.rs`, `dispatch/addon_files.rs` i
    protokół; przeglądarka dekoduje je ogólnym schematem. To ruch dashboard - Core w `MessageBody`, który
    według CLAUDE.md jest tagowany nazwami wariantów z założenia; reguła 4 HANDOFF dotyczy formatów addonów
    i SDK, a żaden addon ani SDK tych typów nie widzi.
13. `tf-code-editor`: segmenty zawiniętej linii (`_segments`: granice i kolumna początku) są pamiętane per
    indeks linii i ważne dla tego samego tekstu, szerokości i tabulacji; `_prefixCol` czyta kolumnę z pamięci
    zamiast rozwijać prefiks linii dla każdego widocznego segmentu.
14. `CollabClient`: niedokończona wiadomość `Part` ma własny timer `PART_TTL_MS` (strata zgłaszana także bez
    następnej ramki), czyszczony przy zakończeniu i rozłączeniu. `DocStore` zeruje licznik strat tylko po
    całej aktualizacji lub całej partii, a przy utracie połączenia czyści bufory partii.

Testy: lib core `collab`/`abi_helpers`/`addon::tests`/`storage_sql` 79 ok, po zmianie richdoc `collab` 22 ok;
`notes_collab_write_paths` 5 ok; richdoc 6 ok; sdk-spec 710 + 6 ok; www 697 testów, 689 ok, 8 niepowodzeń tych
samych co w bazie. Buildy `-p tentaflow --profile release-fast -j 4`, `-p tentaflow-core -j 4` i `-p tentaflow -j 4` - exit 0.
E2E (Playwright, binarka release-fast, front z dysku, świeża baza): karta A przestaje odbierać ramki, karta B
dopisuje `REMOTE` do akapitu `bbbb`, A zaznacza od środka pierwszego do środka trzeciego akapitu i wkleja
`- wklejone`; obie karty pokazują `aa / wklejone / REMOTE / cc`, źródło `aa\n\n- wklejone\n\nREMOTE\n\ncc\n`.
Źródło 2 692 903 znaków czytane w kawałkach w świeżej karcie jest identyczne z kartą autora, 0 ostrzeżeń o
skrócie. Awaria: `kill -9` zaraz po zapisaniu edycji - znacznik w `__tentaflow_collab_pending`, widok bez
słowa; po starcie log "materializations left pending resumed", widok zawiera słowo, znacznik usunięty (4 s).
Punkt 5 nie ma osobnego E2E: wyścigu między snapshotem a zatwierdzeniem nie da się wywołać z przeglądarki
deterministycznie; bramka jest ta sama co w pkt 1 i pokrywa ją test jednostkowy.

### Poprawki po dziesiątym review

1. Porcja współbieżna z wklejeniem, które usuwa cały jej akapit (decyzja PM: bez poprawki). Porcja B czeka w
   `deferred` w trakcie zatwierdzania wklejenia A i powstała bez wiedzy o nim, więc jest rzeczywiście
   współbieżna: to ten sam przypadek co aktualizacja 1 ms po zatwierdzeniu i co dwie przeglądarki na zwykłym
   y-prosemirror (usunięty rodzic Yjs zabiera współbieżne wstawki). Decyzja właściciela (opróżniony akapit
   znika tylko, gdy jest pusty w chwili zapisu) jest spełniona. Dopisane do §20: przyjęta semantyka CRDT,
   treść współbieżna z usunięciem rodzica ginie. Tani sposób zachowania (nie wdrożony): po `end_commit`
   Core sprawdza, czy zastosowana porcja z `deferred` wstawiła struktury do rodzica z bieżącego zbioru usunięć
   zatwierdzonego zapisu (porównanie identyfikatorów rodziców z zakresem usunięć, bez przechodzenia
   dokumentu), i dla takich wstawek robi zwykły zapis wyrównawczy bez klienta: tekst sierot jako nowy akapit w
   miejscu usuniętego bloku. To nowa operacja, nie zmiana CRDT, więc zbiega się tak samo na każdym węźle.
2. Kolejka pokoju jest zapisywana jedną transakcją (`persist_queue` -> `store::persist(runs)`), w kolejności
   zastosowania, z autorem każdego wiersza (`CollabStatement.actor`, przechwycenie z aktorem wiersza zamiast
   aktora transakcji). Punkt 2 dziewiątego review był błędny: porcja wstrzymana i zwolniona przez nadejście
   poprzednika trafia do kolejki PRZED nim, więc zależność biegnie także do przodu. `finish_batch` zna tylko
   "cała partia albo nic": `Saved` po zatwierdzeniu transakcji, przejściowy błąd wraca na początek kolejki,
   trwała odmowa zamyka uchwyty autorów partii, usuwa ich dalsze porcje i odbudowuje pokój z bazy
   (`Effects.reload`: `unload` + `Resync` uczestników + ponowne wczytanie).
3. Stara notatka otwarta przed backfillem: `store::load` najpierw wywołuje `ensure_initial`, które dla wiersza
   rodzica z tekstem i bez żadnej aktualizacji zapisuje ten sam wiersz początkowy co backfill (wspólne
   `legacy_select` / `read_legacy` / `write_initial`, deterministyczne id, `INSERT OR IGNORE`), więc pokój i
   zapis bez klienta startują ze starego tekstu, a obie ścieżki nigdy nie zapiszą go dwa razy. Bez znacznika
   materializacji: tekst pochodzi z widoku. Test `a_legacy_note_edited_before_the_backfill_keeps_its_text`
   (edycja przed backfillem, backfill zapisuje 0, źródło `Stary tekst / Nowy akapit`).
4. Udostępnianie: gdy migawka dostępu sprzed albo po zapisie udziałów się nie powiedzie, `action_share_save`
   zamyka wszystkie uchwyty notatki (`access::revoke_all`), zamiast tylko logować; zamknięcie uchwytu zabiera
   jego granty plików. Wyścig odczytu dostępu z rejestracją uchwytu: `open_stored` po `collab_open` czyta
   dostęp jeszcze raz (`access::current`, ta sama reguła co odpowiedź dla Core); dostęp niższy niż ten, z
   którym otwarto, zamyka uchwyty użytkownika i otwiera ponownie z bieżącym (najwyżej 2 próby), brak dostępu
   daje `not_found`. Zmiana udziałów zatwierdzona przed drugim odczytem jest w nim widoczna, a zatwierdzona
   po nim znajduje już zarejestrowany uchwyt. `revoke_shrunk` przy nieudanym odczycie dostępu też zamyka
   uchwyty zamiast wychodzić.
5. Pula workerów: `acquire_instance` czyta generację PRZED modułem, manifestem i uprawnieniami, a po
   zbudowaniu workera sprawdza ją ponownie; niezgodność upuszcza workera (z licznika puli) i buduje od nowa
   (`GENERATION_RACE_RETRIES` = 3). `update_instance` kończy generację drugi raz po zmianie bazy
   (`seal_runtime_swap`: najpierw generacja, potem usunięcie modułu z pamięci podręcznej), a
   `get_or_compile_module` zapisuje moduł do pamięci podręcznej tylko, gdy generacja z początku kompilacji
   jest nadal bieżąca - stary moduł skompilowany w oknie aktualizacji nie przetrwa jej. Bez `addon_op_lock`
   na ścieżce wywołań (celowo bez blokady, patrz komentarz pola). Pokrywa też punkt 7.
6. Partie ramek: `RemoteUpdate` i `Source` mają nowe pole `total` (klucze 5 i 6, dopisane do
   `wire-numbers.lock`; `ADDON_WIRE_REV` bez zmian, kanał nie był wydany, wektory golden go nie obejmują).
   `collectPiece` wymaga, by pierwszy kawałek miał `left = total - 1`, i pamięta id porzuconej partii do jej
   kawałka z `left = 0`, więc ciąg `left = 3, 1, 0` nie stosuje ostatniego kawałka jako nowej partii, a
   partia bez pierwszego kawałka jest stratą. Przerwanie partii inną ramką liczy się jako strata
   (`rejoinAfterLoss`). §20 opisuje `total`. Test JS rozszerzony o oba przypadki.
7. Punkt 14: niepełna partia nie zeruje licznika strat (pomijane kawałki porzuconej partii nic nie liczą).

Testy: lib core `collab`/`abi_helpers`/`addon::tests`/`storage_sql` 80 ok (z nowym testem starej notatki);
`notes_collab_write_paths` 5 ok; addon notes 169 ok; sdk-spec 710 + 6 ok; www 697 testów, 689 ok, 8 niepowodzeń
tych samych co w bazie. Build `-p tentaflow --profile release-fast -j 4` - exit 0. E2E (Playwright, binarka
release-fast): wiersz starej notatki (`title`/`content`, bez `note_updates`) wstawiony po zakończeniu backfillu
startowego, otwarty w edytorze - edytor pokazuje stary tekst, dopisek zapisany; wiersze `kind` 0 i 1, po
restarcie (backfill znów biegnie) jeden wiersz początkowy, widok `Stary tekst sprzed N4\n\nDopisane po otwarciu`.

Do P10 (nie poprawiane teraz):
- Usunięcie jednego znaku między ciągami backticków w bloku kodu może rozdmuchać markdown ponad 20 MB bez
  pomiaru (`serialize.rs:241`).
- Trwała odmowa eksportu ponawia się co 15 min bez końca; po ograniczonej liczbie prób zostawić `unindexed`
  i wznowić przy zmianie dokumentu.
- `deferred` nie ma limitu bajtów, a jego opróżnianie - limitu czasu.
- `doc-tasks.js:36`: po rozłączeniu zgłaszane jest `unsent`, choć zapis mógł trafić do SQLite, więc ponowienie
  może zdublować wklejenie. Oddzielić wynik "nieznany" i uczynić zapis idempotentnym.
- Jedna strata liczona kilka razy (`collab-client.js:137`, `doc-store.js:186`): odrzuconą wiadomość/partię
  zapamiętywać także przy przerwaniu, tak by jej dalsze kawałki nie liczyły kolejnych strat.
- Po nieudanej odbudowie (`room.rs`, ścieżka trwałej odmowy w `finish_batch`) niezależne porcje czekające w
  `recheck` przepadają razem z porcjami autora odmowy; odzyskiwać te, które integrują się bez odrzuconej treści,
  także gdy ponowne wczytanie się nie udało.
- Test ponowienia zapisu z prawdziwym zegarem Tokio (dziś testy ponowień działają bez runtime i wywołują
  ścieżkę ręcznie).
- Ograniczyć mnożenie się ponowień zapisu przy długiej awarii magazynu (każdy nieudany zapis planuje własne
  ponowienie; kilka źródeł zapisu jednego pokoju daje kilka łańcuchów).
- Diagnostyka: odróżniać anulowane otwarcie panelu (wywołanie spoza UI, `NotUiCall`, np. ostrzeżenie
  `collab open: Operation`) od rzeczywistego błędu magazynu.
- Replikowany `INSERT OR IGNORE` porcji (odtwarzanie zapisu innego węzła) nie ma `skip_check`: wiersz o tym
  samym id, ale innym dokumencie lub bajtach, przechodzi po cichu. Sprawdzać go tak jak zapis lokalny.
- `prior_client_id` nie sprawdza wyłączności aktywnego uchwytu: id przejmowane z rejestru (ten sam
  użytkownik i dokument) może być jednocześnie id innego otwartego uchwytu tego użytkownika.
- Osobna kolejka dla finałów dyktowania (opóźnienia przy długim dyktowaniu): dziś częściowa hipoteza
  i finał jednego uchwytu czekają na siebie w tej samej kolejce zadań (P8c).
- CLAUDE.md, niezmiennik Z7 (P8e-C): `note_updates` wolno zagęszczać wyłącznie przez scalenie BEZ GC
  i z jawną listą id scalanych wierszy - wersje historii odtwarzają stan ze wszystkich porcji, a GC
  zabrałby usunięte elementy, do których odwołują się migawki.

BEZPIECZEŃSTWO - obowiązkowe w P10 (decyzja PM po dwunastym review: problem architektury `AddonManager`,
nie współedycji; w tej rundzie `AddonManager` nie jest zmieniany):
- Wyścigi gorącej aktualizacji runtime addonu (punkty 3 i 4 dwunastego review), także przy uzgadnianiu
  instancji z mesh (reconcile): worker, moduł albo rejestracja starej wersji może obsłużyć wywołanie po
  aktualizacji.
- Ticki wypożyczone w trakcie aktualizacji: tick, który pobrał workera przed zmianą generacji, kończy pracę
  na starym kodzie.
- Generacja czytana przed blokadą: odczyt generacji i decyzja na jej podstawie nie są jedną sekcją
  krytyczną z pulą.
- `Resync` do niepotwierdzonych uchwytów: ramki pokoju nie mogą trafić do uchwytu w `pending`.
- Łańcuch audytu: `AddonManager::log_audit` (`addon/mod.rs` ok. 5353, po każdym `call_tool_inner`, także
  akcjach UI) wstawia `tool.call` bez `hash`/`prev_hash`, więc `verify_chain` zgłasza te wiersze jako
  naruszone (390 na bazie p9c), a kliknięcie płaci synchroniczny zapis. Przepiąć na `addon_audit_outbox`
  z `risk_class` i org, jak `alias.get`/`collab.open` w P9.
- Przejściowy błąd przy ponownym sprawdzeniu dostępu (`collab/hooks.rs` `recheck_access`, notatki
  `access.rs` `on_collab_access`): jeden błąd odczytu katalogu w paczce do 256 par zamyka dziś wszystkie
  edytory paczki (odpowiedź bez par = odmowa, zasada fail-closed). Odróżnić błąd od jawnej odmowy
  (osobny wynik w odpowiedzi eksportu), przy błędzie wstrzymać uchwyty tymczasowo (bez treści i zapisu),
  ponowić w mniejszych paczkach, a zamknąć dopiero przy jawnej odmowie albo po krótkim terminie.
- Utracony `Hello` po `Reset` (przepełnienie kolejki połączenia zastępuje go `Resync`): karta czeka na
  `Hello` i pomija `Resync` (`doc-store.js`, `awaitingHello`; `handles.rs` `CollabOutbox::reset`), więc
  zostaje offline do ponownego połączenia. Po `Reset` `Resync` powinien wywołać `Join` z generacją 0 (Core
  odpowie nowym `Hello`) zamiast być pomijany.

### Poprawki po jedenastym review

1. `store::read_after`: identyfikatory i dane czytane w jednej transakcji odczytu, a odczyt danych filtruje
   po `rowid`, `id` i `doc_id` - wiersz innego dokumentu albo podmieniony między zapytaniami nie trafi do
   pokoju.
2. Generacje puli (zmiana strukturalna). Każdy worker niesie generację, z której go zbudowano; generacja jest
   sprawdzana przy KAŻDYM pobraniu (`acquire_instance`, `take_idle_instance` - przestarzałe wyjmowane
   `extract_if`, ścieżka zdarzeń, tick) i przy KAŻDYM zwrocie (`pool_return`: wraca do puli tylko worker
   bieżącej generacji, w tym zwroty z `handle_event` i ticku). Pamięć podręczna modułów jest kluczowana
   generacją (`(generation, module)`; zapis tylko, gdy generacja z początku kompilacji jest nadal bieżąca).
   `advance_generation` (zastępuje `seal_runtime_swap`, który usunięto) kończy generację, zabiera bezczynnych
   workerów starej generacji z puli (z anulowaniem usług i wypisaniem z szyny zdarzeń) i usuwa moduł;
   wołany przy aktualizacji i wyrejestrowaniu runtime. `start_addon` buduje workera z generacją odczytaną
   przed kompilacją i odmawia, gdy w międzyczasie się zmieniła. Zatrzymanie (bez zmiany kodu) przenosi
   wpis modułu na nową generację. Test `a_worker_returned_during_an_update_never_serves_the_next_call`.
3. Uchwyt rejestrowany jako nieaktywny (`RoomInner.pending`, `Handle.active`): bez `Hello`, treści, rozsyłki
   i obsługi ramek, dopóki Core nie potwierdzi bieżącego dostępu (`hooks::confirm_handle` przez
   `on_collab_access`, świeży odczyt katalogu po rejestracji). Dostęp co najmniej taki, z jakim otwarto,
   aktywuje uchwyt i dopiero wtedy idzie `Hello`; niższy albo brak odpowiedzi zamyka go `Closed{revoked}`
   bez żadnej treści. Właściciel szkicu bez wiersza rodzica nie jest pytany. W addonie usunięto
   `open_stored`, `OPEN_ACCESS_ATTEMPTS` i `access::current` (potwierdzenie robi Core). Test
   `a_handle_gets_the_document_only_after_its_access_is_confirmed`.
4. `watch_members`: najpierw zamknięcie uchwytów, potem migawka członków. `revoke_shrunk` zwraca `Result`;
   gdy nie da się odczytać listy notatek, zamyka uchwyty użytkownika na wszystkich żywych notatkach innych
   właścicieli (`revoke_foreign`), a gdy i to się nie uda - przebieg kończy się błędem bez zapisu migawki,
   więc następny przebieg widzi zmianę ponownie. Błąd `query_reader` (lista dla przeglądarki) nie blokuje
   już odbioru dostępu ani migawki; zapisany wiersz utraty resetuje listę przy następnym doganianiu.
   Odświeżenie członkostwa przy otwarciu daje punkt 3 (odpowiedź `answer` czyta katalog na nowo).
5. Trwała odmowa partii: dokument jest usuwany z pamięci od razu, pod blokadą pokoju (`invalidate`,
   wspólne z `unload`), więc `maintain`/`release` nie zapisze migawki z odrzuconą treścią, a zapis bez
   klienta nie zacznie (`begin_commit` wymaga dokumentu). Porcje innych autorów z kolejki trafiają do
   `recheck`: nie są zapisywane ani potwierdzane, dopóki dokument odbudowany z bazy nie pokaże, że integrują
   się bez odrzuconej treści (`recheck_queue`, próba na kopii); zależna porcja odpada z dalszymi porcjami
   autora i zamyka jego uchwyt `Closed{not_found}`, reszta wraca do kolejki. Kontrola kolizji client id przy
   instalacji bierze wektor stanu sprzed tych porcji. Test `a_refused_batch_confirms_nothing_built_on_it`.
6. `ApplyMarkdown` równy bieżącemu, niezapisanemu tekstowi: `Prepared::Unchanged` niesie rewizję, a
   `write_locked` odpowiada dopiero po zapisaniu kolejki (`persist_queue`) i gdy `begin_commit` potwierdzi
   tę samą rewizję bez wstrzymanych porcji; inaczej liczy od nowa (ostatnia próba jak dotąd: `Busy`).

§20 i `ADDON_HOST_FUNCTIONS.md` opisują potwierdzenie uchwytu, odbudowę po trwałej odmowie i warunek
`unchanged`.

Testy: lib core `collab`/`abi_helpers`/`addon::tests`/`storage_sql` 83 ok (nowe: generacje puli, potwierdzenie
uchwytu, odrzucona partia); `notes_collab_write_paths` 5 ok; addon notes 169 ok. Build `-p tentaflow --profile
release-fast -j 4` - exit 0. E2E punktu 6 (Playwright, binarka release-fast): jedno naciśnięcie klawisza i od
razu `ApplyMarkdown` z dokładnie bieżącym tekstem pokoju - odpowiedź `written` po 1 ms, w chwili odpowiedzi
wiersz porcji jest już w bazie (2 -> 3), SIGKILL zaraz po odpowiedzi (przed 300 ms partii), po restarcie
edytor pokazuje wpisany znak. E2E punktu 2 (aktualizacja addonu w trakcie pracy) nie był wykonany: stanowisko
E2E nie ma ścieżki podmiany paczki addonu na żywym węźle; pokrywa go test jednostkowy na prawdziwej puli.

### Poprawki po dwunastym review

Zakres (decyzja PM): punkty 1, 2, 5 i 6. Punkty 3 i 4 (wyścigi gorącej aktualizacji runtime addonu) są na
liście "Do P10" w części "BEZPIECZEŃSTWO - obowiązkowe w P10"; `AddonManager` nie był zmieniany.

1. Odrzucona treść zostawała u innych uczestników (Yjs nie cofa usunięcia, a `Resync` + `Hello` scalały
   odbudowany stan ze starym Y.Doc). Nowa ramka `Reset` (`CollabFrame` 34, `{1: handle}`, dopisana do
   `wire-numbers.lock` i §20): po trwałej odmowie partii Core wysyła ją każdemu uczestnikowi, także
   autorowi odrzuconej porcji (jego uchwyt nie jest już zamykany; wyjątek: odrzucony pierwszy zapis szkicu
   nadal kończy szkic). Przeglądarka po `Reset` wyrzuca Y.Doc i buduje nowy z następnego `Hello`; `Resync`
   do tego czasu jest pomijany. Własne niezapisane zmiany karty nie są scalane: trafiają do `syncRefused` z
   powodem `reset` (kopiuj albo odrzuć, komunikat `rich_editor_store_refused` w pięciu językach). Test JS na
   prawdziwym Yjs: A usuwa akapit, B go widzi, odmowa, po `Reset` + `Hello` obie karty są równe bazie, a
   zmiana A jest odłożona.
2. Odbudowa pokoju: kolizja identyfikatora klienta jest sprawdzana tylko dla uchwytu, którego porcji pokój
   jeszcze nie zapisał (`Handle.stored`, ustawiane przy `Saved`), więc uczestnik z wcześniej zapisaną edycją
   nie dostaje `Closed{invalid}`. `recheck_queue` sprawdza pozostałe porcje razem (`integrating`: najpierw
   wszystkie naraz, potem rundami), więc porcja zależna od późniejszej porcji tej samej kolejki przechodzi;
   odpadają wszystkie porcje autora, którego porcja się nie integruje.
5. Notatki: `revoke_user` zwraca błąd `collab_revoke`, `revoke_lowered`, `revoke_shrunk` i `revoke_foreign`
   go przekazują, więc `watch_members_inner` nie zapisuje migawki, gdy uchwyt mógł zostać otwarty; przy
   zapisie udziałów błąd zamyka wszystkie uchwyty notatki. Core co 60 s pyta addon o dostęp do wszystkich
   otwartych uchwytów (`hooks::recheck_open_handles` w istniejącym ticku konserwacji, przez
   `schedule_access_check`), więc grupa nadana i cofnięta między dwiema migawkami nie zostaje niewidoczna.
6. `Closed` przed `Hello`: `collab-client` zachowuje `closed` także dla uchwytu jeszcze nieprzejętego, a
   `DocEntry` przyjmuje go dla `claimedHandle` przed pierwszym `Hello`; edytor wychodzi z `connecting` i
   pokazuje odmowę. Core zamyka uchwyt niepotwierdzony w 15 s (`CONFIRM_DEADLINE`,
   `Room::close_unconfirmed` w ticku), także gdy addon nie ma eksportów; uchwyt nie zostaje w `pending`.

Testy: lib core `collab` 25 ok (test odrzuconej partii przepisany: `Reset` do wszystkich, uczestnik z zapisaną
edycją bez `Closed`, porcja zależna od późniejszej przechodzi); `notes_collab_write_paths` 5 ok; addon notes
169 ok; sdk-spec 710 + 6 ok; www 699 testów, 691 ok, 8 niepowodzeń tych samych co w bazie (nowe testy: reset na
prawdziwym Yjs, `Closed` przed `Hello`). Build `-p tentaflow --profile release-fast -j 4` - exit 0. E2E punktu 1
(Playwright, binarka release-fast, dwie karty): wyzwalacz SQLite odrzuca wiersze `note_updates`, A usuwa cały
tekst, B widzi usunięcie, odmowa partii (`sql_constraint`) - obie karty znów pokazują tekst z bazy, A ma
komunikat `rich_editor_store_refused` z kopiowaniem i odrzuceniem, B ma stan `saved`.

### Poprawki po trzynastym review

Jedna zmiana strukturalna zamiast trzech łatek: generacja odbudowy pokoju (`epoch`).

1. Core trzyma generację odbudowy w `RoomInner.epoch` i podnosi ją przy każdej trwałej odmowie partii
   (`finish_batch`, `Effects.epoch`). `persist_queue` zapisuje ją przed ponownym odczytem pokoju w nowej
   węzłowej tabeli Core `__tentaflow_collab_epochs (doc_id, epoch)` (`store::save_epoch`, nigdy w dół);
   `store::load` ją czyta, a `install` bierze większą z pamięci i bazy, więc generacja przeżywa zwolnienie
   pokoju i restart.
2. Format: `Hello` klucz 7 `epoch`, `Join` klucz 6 (5 był zajęty przez `prior_client_ids`), `Update` klucz 4;
   pola wymagane, dopisane do `wire-numbers.lock` i tabeli §20, wektory golden `collab_frame_join` /
   `collab_frame_hello` odświeżone przez `TENTAFLOW_PRINT_DOTNET_GOLDEN=1`.
3. Core na `Join` z inną generacją odpowiada nowym `Hello` (bez różnicy), a `Update` z inną generacją
   pomija (także porcję odłożoną na czas zapisu bez klienta - `Deferred` niesie generację).
4. Przeglądarka: każdy `Hello` z generacją inną niż kopia karty wyrzuca Y.Doc (niezapisane zmiany do
   `syncRefused`, powód `reset`), niezależnie od tego, czy `Reset` dotarł (blokery 1 i 2). `Reset` jest
   obsługiwany przed naprawą zgubionej porcji; po nim karta pomija wszystko poza `Hello` i `Closed` i nic
   nie wysyła do `Hello`. `collab-client` przy ramce przerywającej komunikat `Part` najpierw ją kieruje,
   potem zgłasza stratę, więc `Reset` jest usłyszany przed sztucznym `Resync{lost}` (który po nim jest
   pomijany).
5. Bloker 3: `computeStatus` stawia `sync_refused` przed `closed`/`outdated`, więc kopiowanie i odrzucenie
   zostają po zamknięciu uchwytu; edycja nadal wyłączona przez `closedReason`.
6. Bloker 4: `Room::join` pod blokadą pokoju sprawdza, że uchwyt jest otwartym uczestnikiem, a obsługa
   `Join` w `mod.rs` wysyła odpowiedź przez `h.while_open`, więc cofnięcie dostępu w trakcie nie wysyła
   treści.
7. Bloker 5: `claim()` odtwarza bufor do `Closed` włącznie, a `DocEntry.hello` przyjmuje tylko `Hello`
   bieżącego `claimedHandle`.
8. Lista "Do P10" (BEZPIECZEŃSTWO): przejściowy błąd przy ponownym sprawdzeniu dostępu zamyka wszystkie
   edytory paczki 256 par.
9. Nieudany zapis generacji jest fail-closed bez nowej pętli: pokój ma flagę `epoch_unsaved` i nie jest
   zwalniany w ticku bezczynności, dopóki `store_epoch` nie zapisze generacji; zapis jest ponawiany przy
   każdej próbie zwolnienia, przed odbudową (`reload`) i po wczytaniu. Gdy pokój musi zniknąć mimo to
   (`release`, zamknięcie węzła), uchwyty dostają `Closed{expired}`, a generacja trafia do mapy procesu
   `unsaved_epochs`; następny odczyt pokoju zaczyna od max(baza, pamięć) + 1. Wyłączenie addonu zamyka
   uchwyty (`Closed{revoked}`), a pokój zostaje przypięty w pamięci. Ograniczenie: restart procesu po tym,
   jak zawiodły wszystkie próby zapisu, łącznie z ostatnią przy zamknięciu, gubi tę generację.

Testy: lib core `collab` 25 ok (test odrzuconej partii rozszerzony: generacja podniesiona, `install` jej nie
cofa, `Join` ze starą generacją dostaje `Hello` bez różnicy, `Update` ze starą generacją pominięty);
`notes_collab_write_paths` 5 ok; sdk-spec 710 + 6 ok; www 699 testów, 691 ok, 8 niepowodzeń tych samych co w
bazie. Testy JS na prawdziwym Yjs (`collab-binding.test.js`): `Reset` w środku wsadu i komunikatu `Part` (nic
nie wysłane przed `Hello`), stara różnica po `Reset` pominięta, karta bez `Reset` odbudowana po `Hello` nowej
generacji, odłożona wersja po `Closed`, `Closed` + spóźniony `Hello` w buforze. Build `-p tentaflow --profile
release-fast -j 4` - exit 0. E2E (Playwright, binarka release-fast, dwie karty): karta B gubi `Reset`, `Hello`
i `Resync` (przechwycone w `route`), A usuwa tekst, odmowa partii (`sql_constraint`); B nadal pokazuje
usunięcie z generacją 0, po ponownym połączeniu (`reconnectNow`) pokazuje tekst z bazy, generacja 1, stan
`saved`; A ma `sync_refused`.

### Poprawki po czternastym review

Punkty 3-5 trzynastego review recenzent uznał za naprawione. W tej rundzie:

1. Różnica `Join` liczona pod blokadą, a wysyłana poza nią, mogła trafić do dokumentu odbudowanego w
   międzyczasie. `RemoteUpdate` (klucz 6, każda porcja wsadu) i `Source` (klucz 7) niosą generację, z której
   je odczytano (`Join` czyta ją razem z różnicą, `Snapshot.epoch` dla źródła); dopisane do
   `wire-numbers.lock` i §20. Karta odrzuca `RemoteUpdate` i `Source` innej generacji niż jej kopia.
   `Preview`, `VersionState` i `Written` są odpowiedziami na prośby z `seq` (po `Reset` nieoczekiwane) i nie
   zmieniają dokumentu, więc zostały bez generacji.
2. Zabity proces mógł rozesłać zmianę, której nie zapisał. Przy pierwszym wczytaniu pokoju instancji proces
   zapisuje w jej bazie znacznik `__tentaflow_collab_running` (`store::arm_running`; gdy się nie da, pokój
   się nie wczytuje), a uporządkowane zamknięcie (`shutdown`) usuwa go tylko, gdy zapisało wszystkie pokoje
   i generacje instancji. Znacznik zastany przy starcie = przerwany proces: każdy dokument wczytany w nowym
   procesie dostaje raz (zbiór `bumped`) generację +1, leniwie przy wczytaniu, bez skanu notatek. Po
   uporządkowanym restarcie generacje się nie zmieniają. Odwrotny kierunek znacznika (zapisany przy starcie,
   usuwany przy zamknięciu) zamiast "znacznik czystego zamknięcia" sprawia, że nowa baza nie wygląda na po
   awarii. Test `a_document_comes_back_at_a_new_generation_after_a_crash`.
3. Zwolnienie pokoju (`retire`, wspólne dla `release` i bezczynności) działa pod `first_write_lock`, gdzie
   `open` rejestruje uchwyt: ostatnia partia, zapis generacji (albo zapamiętanie w `unsaved_epochs`), a
   dopiero potem flaga `retired` i usunięcie z mapy pod blokadą mapy. `open` na pokoju zwolnionym w trakcie
   bierze następny pokój tego klucza.
4. Bezczynny pokój bez dokumentu (nieudane wczytanie albo odbudowa) jest zwalniany, gdy nie ma uczestników,
   uchwytów w `pending`, wstrzymanych ani niezapisanych porcji i nie trwa wczytanie. Przypinanie pokoju z
   niezapisaną generacją (punkt 9 trzynastej rundy) zastąpiła mapa procesu `unsaved_epochs`
   (max(baza, pamięć) + 1 przy następnym wczytaniu) razem ze znacznikiem z punktu 2: instancja z
   niezapisaną generacją nie usuwa znacznika, więc po restarcie generacja i tak rośnie. Pokój nie zajmuje
   już miejsca w limicie 256 pokojów instancji.
5. "Do P10": utracony `Hello` po `Reset` przy przepełnieniu kolejki.

Testy: lib core `collab` 26 ok; `notes_collab_write_paths` 5 ok; sdk-spec 710 + 6 ok; www 699 testów, 691 ok,
8 niepowodzeń tych samych co w bazie (nowy przypadek na prawdziwym Yjs: różnica sprzed odbudowy dostarczona
po nowym `Hello` nie jest stosowana).

### Poprawki po piętnastym review

Punkt 4 czternastego review recenzent uznał za naprawiony. W tej rundzie:

1. i 2. Leniwe podnoszenie generacji per dokument (zbiór `bumped`) i mapa `unsaved_epochs` usunięte. Instancja
   ma trwały licznik awarii `crash_gen` w lokalnej, niereplikowanej tabeli `__tentaflow_collab_crashes`:
   `store::arm_running` w jednej transakcji `synchronous=FULL` zastaje znacznik `__tentaflow_collab_running`,
   zwiększa wtedy `crash_gen`, zapisuje znacznik i zwraca licznik, zanim jakikolwiek pokój instancji zostanie
   aktywowany; błąd zapisu = odmowa wczytania, żaden pokój nie jest aktywowany. Generacja na drucie to jedna
   liczba u64 `(crash_gen << 32) | (doc_epoch & 0xFFFF_FFFF)` (`RoomInner::wire_epoch`), w istniejących polach
   bez nowych kluczy, opisana w §20. Dzięki temu dokument, którego proces po awarii nie otworzył, i tak ma
   nową generację w każdym następnym procesie, a kolejne awarie podnoszą ją dalej. Generacja dokumentu
   podniesiona po trwałej odmowie jest zapisywana przed `install`, czyli przed każdym `Hello`, który ją
   niesie; gdy zapis się nie uda, pokój nie jest aktywowany, a uchwyty dostają `Closed{expired}`. Bezczynny
   pokój z niezapisaną generacją nie jest zwalniany (zostaje w pamięci, ponowienie przy następnym przeglądzie).
3. Zamknięcie: `shutdown` wywołuje dla każdej instancji `stop_instance`, które pod blokadą mapy pokojów
   oznacza instancję jako zatrzymywaną (nowe pokoje, `open`, `Join`, `Update` i zapis bez klienta są
   odrzucane), potem zwalnia jej pokoje pod `first_write_lock` (trwające operacje kończą się wcześniej) i usuwa
   znacznik tylko, gdy żaden pokój nie zostawił porcji w kolejce, w `held` ani w `recheck` ani niezapisanej
   generacji (`Room::has_unsaved_pieces`); pusta kolejka przy niepustym `held` nie jest już sukcesem.
4. `write()` po wzięciu `first_write_lock` sprawdza `is_retired()` i bierze następny pokój klucza, jak `open`.
5. `doc-store.js` `sourcePiece`: po asynchronicznym SHA-256 generacja i uchwyt są sprawdzane ponownie; tekst
   ze starej generacji daje zadaniu `resync`.
6. "Do P10": odzyskiwanie niezależnych porcji z `recheck` po nieudanej odbudowie.

Testy: lib core `collab` 25 ok (nowy `every_document_comes_back_at_a_new_generation_after_a_crash` zastąpił
poprzedni test awarii: awaria -> otwarty tylko dokument B (generacja 2^32) -> uporządkowane zatrzymanie
(znacznik usunięty) -> A w nowym procesie ma 2^32 -> dwie kolejne awarie z rzędu dają 2*2^32 i 3*2^32);
`notes_collab_write_paths` 5 ok; sdk-spec 710 + 6 ok; www 699 testów, 691 ok, 8 niepowodzeń tych samych co w
bazie. Build `-p tentaflow --profile release-fast -j 4` - exit 0. E2E (Playwright, binarka release-fast):
karty A i B na notatce 1, A usuwa tekst, `kill -9` po 12 ms (wiersze 1 -> 1), B przechodzi offline; drugi
proces otwiera tylko notatkę 2 (generacja 2^32) i zatrzymuje się SIGTERM (znacznik 0, `crash_gen` 1); w
trzecim procesie B wraca online, dostaje `Hello` z generacją 2^32, odbudowuje się z tekstem z bazy (stan
`saved`), usunięcie nie trafia do bazy.

### Poprawki po szesnastym review

`crash_gen`, `write()` i `sourcePiece` recenzent uznał za naprawione. W tej rundzie:

1. Porcje `held` ponad 1 MiB: `unload()` czyścił je i wysyłał `Resync` bez podniesienia generacji, więc
   inne karty zostawały z treścią, której nie ma w bazie. Teraz każde porzucenie rozesłanych porcji idzie
   jedną ścieżką `rebuild` (ta sama co trwała odmowa partii): generacja +1 (zapisana przed `Hello`), `Reset`
   do wszystkich uczestników. `invalidate` nie ma już wariantu z `Resync`. Przegląd miejsc, które usuwają
   porcje: `take_batch` i opróżnianie `held` do kolejki tylko je przenoszą; trwała odmowa przenosi kolejkę do
   `recheck` (już przez `rebuild`); `recheck_queue` odrzuca porcje autorów, których treść się nie integruje,
   zawsze na nowej generacji po `Reset`; zwolnienie z `force` zostawia niezapisane porcje jako
   `has_unsaved_pieces`, więc znacznik zostaje i następny proces liczy awarię.
2. Wyścig wczytania w tle i `write()`: wczytanie bierze token (`load_token`, podnoszony przy każdym porzuceniu
   dokumentu) przed odczytem bazy. Instalacja działa pod `first_write_lock` (zapis generacji, sprawdzenie i
   `install`, więc `finish_batch` nie wchodzi pomiędzy), odrzuca odczyt z nieaktualnym tokenem i czyta
   jeszcze raz (`write()` wtedy ponawia), nie instaluje przy `epoch_unsaved`, a efekty wykonuje po zwolnieniu
   blokad.
3. `Update` po sprawdzeniu `stopping`: `retire` pod blokadą pokoju ustawia `sealed` przed ostatnim zapisem
   (cofane, gdy zwolnienie bez `force` się nie odbywa), a `client_update` pod tą samą blokadą odrzuca
   aktualizację pokoju `sealed` oraz uchwytu zamkniętego albo niebędącego uczestnikiem.
4. Koder `tentaflow-protocol-wasm` (`js_uint`) przyjmuje BigInt w zakresie u64; test na prawdziwym kodeku
   (generacja 2^53 + 5 kodowana jako CBOR u64, 7 i 7n dają te same bajty, 2^64 i -1n odrzucone, `Join` z
   BigInt dekoduje się do tego samego BigInt).
5. Przepełnienie: `crash_gen` i generacja dokumentu mają limit 2^32 - 1. Wyczerpany `crash_gen` =
   `Refused("crash_gen_exhausted")` przy wczytaniu; wyczerpana generacja dokumentu zamyka uchwyty
   (`Closed{expired}`), pokój nie wczytuje się ponownie i liczy się jako niezapisany.
6. "Do P10": rozróżnianie w diagnostyce anulowanego otwarcia panelu i błędu magazynu.

Testy: lib core `collab` 25 ok (test odmowy partii rozszerzony: instalacja przy niezapisanej generacji
odrzucona, odczyt z nieaktualnym tokenem `Stale`, porcje `held` ponad budżet dają `Reset` i generację 2);
`notes_collab_write_paths` 5 ok; sdk-spec 710 + 6 ok; `tentaflow-protocol-wasm` 7 ok; www 700 testów, 692 ok,
8 niepowodzeń tych samych co w bazie (nowy test BigInt na prawdziwym kodeku). Build `-p tentaflow --profile
release-fast -j 4` - exit 0. E2E punktu 1 pominięte: przekroczenie budżetu `held` wymaga porcji z
brakującym poprzednikiem ponad 1 MiB, których edytor w przeglądarce nie wytwarza; pokrywa to test na
prawdziwym yrs.

### Poprawki po siedemnastym review

Punkty 3 i 4 szesnastego review recenzent uznał za naprawione. W tej rundzie:

1. Odbudowa po przekroczeniu budżetu `held` przy przejściowym błędzie zapisu wcześniejszej kolejki wczytywała
   dokument bez tej kolejki (potem zapis ponowiony, `own_rows`, `Saved`, `feed` przesuwał `upto_rowid`, a
   snapshot utrwalał brak treści). Teraz `finish_rebuild` pod `first_write_lock` najpierw zapisuje kolejkę;
   dopiero po pełnym zapisie podnosi `load_token` (wcześniejsze odczyty są nieaktualne) i wczytuje dokument.
   Przy błędzie ponawia po `RETRY_DELAY`. `Room::install` przy niepustej kolejce i braku dokumentu zwraca
   `Waiting` (nic nie instaluje; `write()` odpowiada `Busy`). Test
   `a_rebuild_reads_the_document_only_after_the_queue_is_stored` z wstrzykniętym przejściowym błędem zapisu
   (`store::failing_persists`, tylko w testach).
2. `retire()` bez `force`: bezczynność sprawdzana ponownie pod `first_write_lock` (uczestnicy, uchwyty w
   `pending`, trwające wczytanie); gdy cokolwiek zostało niezapisane (`!written`), `sealed` jest cofane, a
   pokój zostaje i ponawia przy następnym przeglądzie. Wyczerpany pokój nie jest zwalniany w ogóle (także
   `maintain` go nie zgłasza), więc odmowa trwa do zamknięcia procesu, a znacznik zostaje i następny proces
   ma nowy `crash_gen`. `has_unsaved_pieces` nie liczy już `recheck`: te porcje istnieją tylko po `Reset` do
   generacji zapisanej przed `Hello`, więc ich porzucenie niczego nie przywraca kartom.

Testy: lib core `collab` 26 ok (nowy test odbudowy z przejściowym błędem zapisu kolejki; bez poprawki
dokument byłby wczytany bez zakolejkowanej porcji); `notes_collab_write_paths` 5 ok; www kodek + collab 29 ok.
Build `-p tentaflow --profile release-fast -j 4` - exit 0.

### Poprawki po osiemnastym review

Punkty 2 i 3 siedemnastego review oraz zmianę `recheck` recenzent uznał za poprawne. W tej rundzie:

1. Dwa niezależne ponowienia po przejściowym błędzie (`finish_rebuild` i zwykły `flush`) pozwalały
   zainstalować odczyt sprzed zapisu kolejki, gdy zapisał ją zwykły `flush` (bez podniesienia tokenu), a
   `feed()` pomijał potem te wiersze. Teraz `finish_batch` przy każdym udanym zapisie, gdy pokój nie ma
   dokumentu, podnosi `load_token` pod blokadą pokoju (i nie dopisuje wtedy `own_rows`), więc każdy
   wcześniejszy odczyt jest `Stale`, niezależnie od tego, która ścieżka zapisała kolejkę. Odbudowa ma jedną
   ścieżkę ponowień: `persist_queue` po przejściowym błędzie wraca do `finish_rebuild`, gdy pokój nie ma
   dokumentu (inaczej do `flush`); `finish_rebuild` nie planuje już własnego ponowienia, a `loads_after_save`
   usunięte. Test `a_rebuild_reads_the_document_only_after_the_queue_is_stored` przeplata teraz odczyt, zwykły
   `flush` i instalację tego odczytu.
2. Lokalna porcja wstrzymana w `held`, bo wiersz z replikacji przyszedł przed swoim poprzednikiem, czekała na
   kolejną porcję klienta. Wspólna funkcja `release_held` przenosi `held` do kolejki i planuje zapis po każdej
   integracji, po której dokumentowi niczego nie brakuje: w `client_update_now` i w `catch_up`. Test
   `a_held_update_is_queued_when_a_stored_row_fills_the_gap`.
3. "Do P10": ograniczenie mnożenia ponowień przy długiej awarii magazynu.

Testy: lib core `collab` 27 ok; `notes_collab_write_paths` 5 ok. Build `-p tentaflow --profile release-fast
-j 4` - exit 0.

### Poprawki po dziewiętnastym review

Oba punkty osiemnastego review recenzent potwierdził. W tej rundzie:

1. Id wiersza porcji było `sha256(bajty)` w zakresie globalnym: identyczne bajty dwóch dokumentów (np.
   zaimportowane usunięcie pierwszego znaku) dawały ten sam klucz, drugi `INSERT OR IGNORE` nic nie zmieniał,
   a Core i tak wysyłał `Saved`. Teraz `store::row_id(doc_id, data)` = `hex(sha256("tentaflow.collab.update.v1"
   0x1f doc_id 0x1f bajty))` na każdej ścieżce zapisu (partia pokoju, zapis bez klienta, `own_rows`); id
   porcji początkowej (`initial_update`, backfill i `ensure_initial`) już zawierało id notatki. Gdy INSERT nic
   nie zmienił, `transaction_for_collab` w tej samej transakcji sprawdza (`CollabStatement::skip_check`), że
   wiersz o tym id ma ten sam dokument i te same bajty; inaczej zapis jest odmową (`InvalidParams`), bez
   `Saved`. Wzór nie żyje w SQL ani w addonie; w migracji 007 poprawiony tylko opis id (zmiana w miejscu,
   migracja niewydana). Test `identical_updates_of_two_documents_are_both_stored` (dwa dokumenty, te same
   bajty, oba zapisane; wiersz z cudzym dokumentem pod tym id = odmowa).
2. Odczyt widział wiersz B bez poprzednika A, który replikacja zapisała w trakcie wczytywania, a jednorazowy
   `feed()` trafił na niewczytany pokój. Teraz po każdej udanej instalacji pokój od razu czyta wiersze po swoim
   odczycie (`feed`). Test `rows_stored_during_a_load_reach_the_installed_document`.
3. Po `Reset` dokumentu większego niż stan w `Hello` karta dostawała własne struktury przez `RemoteUpdate`,
   Yjs losował nowe id klienta i następna edycja była `ForeignClient`. Teraz `DocStore`: `editable` i
   `writable` wymagają `ready` (cały stan Core zastosowany, także po ostatniej porcji wsadu), a po każdym
   zastosowaniu zdalnego stanu przywracane jest id wydane przez Core (`keepClientId`; jego zegar idzie dalej
   po zwróconych strukturach, więc żadna para (klient, zegar) się nie powtarza). Core niczego nie zmienia:
   to id jest w `allowed_clients` uchwytu. Edycje odłożone do gotowości wychodzą w `checkReady`. Test na
   prawdziwym Yjs `a note past the Hello limit rebuilt after a Reset keeps the client id Core issued` (bez
   poprawki: losowe id); test `collab-client` z odrzuconą wersją czeka teraz na stan Core przed edycją.
4. "Do P10": test ponowienia z prawdziwym zegarem Tokio.

Testy: lib core `collab` 29 ok i `addon::storage_sql_exec` 26 ok; `notes_collab_write_paths` 5 ok; addon
notes 169 ok; www 701 testów, 693 ok, 8 niepowodzeń tych samych co w bazie. Build `-p tentaflow --profile
release-fast -j 4` - exit 0. E2E (Playwright, binarka release-fast): notatka ok. 300 KB, karta B dopisuje
tekst (zapisany), odmowa partii karty A (wyzwalacz `RAISE`) daje `Reset`; B odbudowana z generacją 1 ma
`ydoc.clientID` równe id od Core, kolejna edycja B zapisana (wiersze 2 -> 3), uchwyt otwarty.

### Poprawki po dwudziestym review

Punkty 1 i 2 dziewiętnastego review recenzent potwierdził. W tej rundzie:

1. (P0) Para (klient, zegar) mogła się powtórzyć po `NoteFull` albo `Reset`: nowa kopia karty zostawała przy
   starym id i starym `target`, a `ready` mogło ustawić zdalne usunięcie przed odpowiedzią na `Join`; Core brał
   taką edycję za duplikat i gubił ją mimo `Saved`. Teraz po każdej odbudowie kopii Core wydaje uchwytowi NOWY
   id klienta: `invalidate` (każdy `Reset`) i odmowa `note_full` oznaczają uchwyt (`Handle::mark_needs_client`),
   instalacja dokumentu przed powitaniem wydaje oznaczonym nowe id (spoza wczytanego wektora stanu,
   `register_client`, `Handle::renew_client`), a `Join` oznaczonego uchwytu przy wczytanym dokumencie dostaje
   nowe id i `Hello` zamiast różnicy (obecność pod starym id znika u innych). Uchwyt przyjmuje dalej kilka
   ostatnich id (porcje już w drodze), ale karta pisze wyłącznie pod id z ostatniego `Hello`. Nieudana
   rejestracja id zamyka uchwyt (`Closed{expired}`), nigdy nie wita go starym. Klient: usunięte
   `keepClientId`, `target` i `checkReady`; nowa kopia nie ma id Core aż do `Hello`; po `note_full` karta
   wysyła `Join` i do `Hello` niczego nie przyjmuje. `ready` jest liczone od nowa przy każdym `Hello` przed
   `join()`/`resend()`: `Hello` z pełnym stanem daje je od razu, bez stanu dopiero cała odpowiedź na `Join`.
   Odpowiedź jest oznaczona na drucie: `RemoteUpdate.sync` (klucz 7, bool, dopisany do `wire-numbers.lock` i
   §20), na każdej porcji odpowiedzi; inne aktualizacje mają `false`. Testy JS na prawdziwym Yjs (oba
   scenariusze recenzenta: `Reset` z odpowiedzią w porcjach i usunięciem innej karty przed nią, `note_full`
   z pełnym stanem przed `Hello`): żadna wysłana para nie jest już w Core, edycja idzie pod nowym id, kopia
   równa Core; mutacje (gotowość z dowolnej aktualizacji, brak czekania na `Hello`) je łamią. Testy Rust:
   `Hello` po odbudowie i po `note_full` niesie inne id niż przy otwarciu.
2. (P1) Rozjazd kopii przy migracji: pierwsza porcja węzła A docierała do B przed jego backfillem, `NOT EXISTS`
   wykluczał notatkę i tekst B nigdy nie wchodził do CRDT. Teraz backfill i `ensure_initial` biorą każdy wiersz
   rodzica z tekstem (nowe notatki mają pusty tekst rodzica) i pomijają tylko te, których WŁASNA pierwsza
   porcja (id z tekstu tego węzła, `tentaflow_richdoc::initial_row_id`, bez budowania porcji) już jest. Test
   `a_peers_first_update_does_not_hide_this_nodes_legacy_text` (porcja innego węzła przed backfillem, potem
   oba teksty w dokumencie).
3. Bajty pierwszej porcji z linkiem z tytułem zależały od kolejności `HashMap`. `ydoc::map` losuje teraz mapę
   do skutku, aż jej kolejność iteracji (= kolejność kodowania yrs) jest kolejnością kluczy; plik golden
   `link-title.bin` przepisany, test golden porównuje bajty także dla niego i dwa kolejne budowania.
4. "Do P10": replikowany `INSERT OR IGNORE` bez `skip_check`; `prior_client_id` bez sprawdzenia wyłączności
   aktywnego uchwytu.

Testy: lib core `collab` 30 ok; `notes_collab_write_paths` 5 ok; `tentaflow-sdk-spec` 710 + 6 ok;
`tentaflow-protocol-wasm` 7 ok; `tentaflow-richdoc` 6 ok; www 702 testów, 694 ok, 8 niepowodzeń tych samych co
w bazie. Build `-p tentaflow --profile release-fast -j 4` - exit 0. E2E (Playwright, binarka release-fast):
karta B zapisuje tekst, odmowa partii karty A (wyzwalacz `RAISE`) daje `Reset`; B po odbudowie (generacja 1)
ma nowe id klienta (inne niż przed `Reset`, równe `ydoc.clientID`), jej edycja jest zapisana, `note_view`
nie zawiera odrzuconego tekstu, a po przeładowaniu karta pokazuje dokładnie treść z bazy.

### Poprawki po dwudziestym pierwszym review

Recenzent przyjął `sync` (klucz 7), przeliczanie `ready`, usunięcie `keepClientId` i gotowość od razu po
`Hello` z pełnym stanem. W tej rundzie:

1. (P0) Spóźniona instalacja zużywała odnowienie id: serwis wywoływał `renew_client` przed `room.install`, a
   instalacja `Skipped`/`Stale`/`Refused` nikogo nie witała, więc karta zostawała w `awaitingHello`. Teraz
   serwis tylko wydaje i rejestruje id (`fresh_client_id`, mapa uchwyt -> id), a uchwyt przejmuje je w
   `Room::install` (pętla powitań) albo `Room::join` (gałąź `Hello`), pod tym samym zamkiem pokoju, który
   przygotowuje `Hello`. Instalacja, która nie wita, nie zmienia żadnego uchwytu. Test w
   `a_refused_batch_confirms_nothing_built_on_it`: po `Refused` i `Stale` z tą samą mapą wszystkie pięć
   uchwytów nadal czeka na id, a `Done` wita je nowymi id.
2. (P1) `ensure_initial` pisał pierwszą porcję bez znacznika materializacji: przy zmaterializowanym A lokalna
   porcja B nie trafiała do widoku i FTS (także po awarii). Teraz każda ścieżka (backfill i `ensure_initial`)
   zapisuje znacznik oczekującej materializacji w tej samej transakcji co porcję (`write_initial` bez
   parametru), a `LoadedDoc.initial_written` sprawia, że instalacja pokoju planuje materializację.
3. (P1) Wejście skrótów było niejednoznaczne (`("A", "B\u001fC")` i `("A\u001fB", "C")` dawały to samo id).
   Nowe `tentaflow_richdoc::fields_digest`: SHA-256 po polach, każde jako długość u64 BE + bajty. Używają go
   id pierwszej porcji i id klienta (etykieta, id notatki, tytuł, markdown), `store::row_id` i
   `files::file_id`; separator 0x1f nie występuje już w żadnym wzorze id. Wektory golden przepisane,
   ADDON_HOST_FUNCTIONS i §20 zaktualizowane; migracja 007 bez zmian (nie liczy id).
4. (P1) Pętla losowania mapy usunięta. `initial_update` koduje przez `SortedEncoder`: `Encoder` delegujący do
   `EncoderV1`, który sam pisze `Any` (`write_any`) i JSON atrybutów formatowania (`write_json`) z kluczami
   map w kolejności. Test golden buduje każdą notatkę 100 razy (te same bajty, id, id klienta, równe
   plikowi golden); test JS dekoduje `link-title.bin` w Yjs do tego samego tytułu i delty z linkiem.

Testy: `collab::` 30, `addon::files` 7, `notes_collab_write_paths` 5, `tentaflow-richdoc` 6 (z golden),
www collab (collab-client, note-media, collab-binding) 19 - wszystkie zielone. Addon notes bez zmian w `db.rs`.
Build `release-fast` (`-j 4`) zakończony kodem 0, bez nowych ostrzeżeń w zakresie pakietu.

### Poprawki po dwudziestym drugim review

Recenzent przyjął punkty 1, 3 i 4 rundy 21. W tej rundzie:

1. (P1) Wiersz B zapisany przez backfill albo replikę w trakcie ładowania pokoju, obok zmaterializowanego A:
   odczyt pokoju widział już B (`initial_written=false`), a `feed` nie znajdował nic nowego, więc widok i FTS
   zostawały na A. `hooks::rows_arrived` zawsze planuje materializację (`materialize::schedule`, to samo
   grupowanie i opóźnienie), niezależnie od tego, czy pokój istnieje i co zwróci `feed`. Test
   `rows_arriving_during_a_load_schedule_the_view`.
2. `.gitignore` (`*.bin`) ukrywał pliki golden `tentaflow-richdoc`. Dodany wyjątek
   `!tentaflow-richdoc/tests/golden/*.bin` po regule `*.bin`; `git check-ignore` i `git status` pokazują
   wszystkie cztery pliki `.bin` jako widoczne (nieśledzone, bez commita).

Testy: `collab::` 31, `notes_collab_write_paths` 5 - zielone. Build `release-fast` (`-j 4`) zakończony kodem 0.

## P8b (dokończenie) - wynik

### Zrobione

1. **Obrazy - wstawianie.** Wklejenie, upuszczenie, przycisk paska narzędzi (`tf-file-input` w wariancie ikony,
   nowa publiczna metoda `open()`) i pozycja menu `/` wysyłają plik kawałkami po 512 KiB przez
   `AddonDocumentUploadChunkRequest` z `collabHandle` notatki; ostatni kawałek daje `file_id` i do dokumentu trafia
   `image{src: "att:<file_id>", alt: <nazwa pliku bez rozszerzenia>}`. Postęp to dekoracja (widget z `tf-progress-bar`)
   w miejscu wstawienia. Kotwica to pozycja względna Yjs na indeksie bloku najwyższego poziomu w `body`, bo
   y-prosemirror podmienia cały dokument PM przy zdalnej zmianie. Błędy (`rate_limited`, `too_large`, `denied`,
   `failed`, plik nie-rastrowy) trafiają do `tf-toast`.
2. **Obrazy `att:`.** Widok węzła wysyła `ReadAttachment`, z `Attachment.grant` czyta bajty przez
   `AddonFileReadRequest` (512 KiB na odczyt, `Fetching` ponawiane z backoffem do 120 s) i tworzy `blob:` URL.
   Pamięć podręczna per karta z licznikiem użyć; URL jest odwoływany 30 s po zwolnieniu ostatniego użycia.
3. **Obrazy zewnętrzne `http(s)`.** Edytor nigdy nie ładuje obcego hosta: zastępnik z hostem i opisem, przyciski
   "Załaduj" (`FetchImage{save:false}`, bajty tylko do tej karty, `blob:`) i "Zapisz w notatce"
   (`FetchImage{save:true}` → `src` zamieniany na `att:<file_id>`, ukryty w trybie tylko do odczytu). Odmowy
   (`denied`, `private_address`, `not_image`, `too_large`, `rate_limited`, `not_found`, `failed`) mają własne teksty.
   `data-markdown-renderer.js` używa wspólnego `foreignImageHost` z `lib/external-image.js`.
4. **Tryb źródła.** Trzeci tryb `source` w `tf-rich-editor`: `GetSource` → `tf-code-editor` (markdown) na kopii
   lokalnej; wyjście z trybu (także zniszczenie widoku) wysyła `ApplyMarkdown{base_sha256}`. Gdy w notatce są inni
   uczestnicy, edytor jest tylko do odczytu z podpowiedzią. `Resync` po zapisie = nieaktualna baza: komunikat z
   akcją "Przywróć mój tekst", która wraca do trybu źródła ze świeżą bazą i wstawia tekst użytkownika do edytora
   (nic nie jest nadpisywane bez ponownego wyjścia z trybu).
5. **Wklejony markdown** (tekst bez `text/html`, rozpoznany po składni blokowej, do 1 MiB, poza kodem i komórką
   tabeli) idzie do Core jako `InsertMarkdown{at}` w miejscu kursora; HTML dalej przez `DOMParser` schematu.
7. **Wspólny klient plików** `www/js/lib/addon-files.js` (`uploadAddonFile`, `readAddonFile`, `AddonFileError`,
   `uploadErrorReason`) - używany przez edytor, `specialized-audio-capture-renderer.js` i
   `form-file-color-renderer.js` (ich własne pętle uploadu usunięte). Zadania dokumentu w
   `lib/collab/doc-tasks.js`, media notatki w `lib/collab/note-media.js`; `DocEntry` dostał `request()` z
   dopasowaniem odpowiedzi, limitem czasu i odrzuceniem przy utracie połączenia/uchwytu (usunięte nieużywane `send()`).

Nowe teksty: 27 kluczy `sdk_runtime.rich_editor_*` we wszystkich pięciu lokalizacjach (zbiory kluczy identyczne).

### Rozbieżności z planem

- **Pkt 6 (lokalne otwieranie wiki-linku)** zrobiony w drugim review P4c (pkt P): pole
  `RichEditor.link_target_path` i handler `item_click`. Pierwotna diagnoza: wymagał zmiany po stronie Rust/specyfikacji:
  `link_action_id` jest akcją backendu, lokalne handlery nie przyjmują wartości zdarzenia, `__item` istnieje tylko w
  szablonach, a sekwencję otwarcia karty (`open_note_handler`) zna tylko addon. Propozycja: addon deklaruje na
  `note-editor` lokalny handler otwarcia (nowe pole spec) z parametrem `note_id`, a renderer rozwiązuje tytuł linku
  z kolekcji linków lokalnie i uruchamia ten handler bez rundy do addonu.
- **`project-attachment-worker.js` nie uogólniony.** Obrazy idą przez `blob:` z bajtów w pamięci; worker zostaje
  przy pobieraniach z zakresami bajtów w Projektach.
- **`md-lite.js`** w ogóle nie renderuje obrazów (escapuje), więc nie było czego zmieniać. Pozostałe renderery
  obrazów SDK (Image, galeria, awatary) nie pokazują treści notatki i zostają przy CSP z P5.
- **Potwierdzenie zapisu** (zmienione w drugim review P4c, pkt O): Core odpowiada na każdy zapis ramką `Written`
  z tym samym `seq`; heurystyka 15 s usunięta. Wynik: `written`, `stale`, odmowa (`rate_limited`, `denied`,
  `too_large`, `failed`), `unsent` (nie wysłano) albo `no_answer` (brak odpowiedzi w 60 s); tryb źródła pokazuje
  dla każdego wyniku innego niż `written` komunikat z akcją przywrócenia tekstu.
- **Tylko rastry.** Klient zamienia na `blob:` wyłącznie PNG/JPEG/GIF/WebP/AVIF/BMP; SVG (i każdy inny typ) jest
  odmawiany, bo `blob:` w naszym originie mógłby wykonać skrypt.

### Testy

- Nowy `www/js/lib/collab/note-media.test.js` (prawdziwe `CollabClient` + `DocStore` + Yjs, ramki przechodzą przez
  koder wasm): (1) obraz z obcego hosta nie wysyła żadnego żądania, "Załaduj"/"Zapisz" wysyłają poprawne
  `fetch_image`, `att:` czytany przez grant, SVG nie jest wyświetlany; (2) `get_source`/`apply_markdown`/
  `insert_markdown` mają poprawny kształt, a `Resync` daje `stale`.
- Integracja `tf-rich-editor` (wklejenie markdownu, upload 2 kawałków z `collabHandle`, tryb źródła z zapisem,
  nieaktualną bazą i przywróceniem) sprawdzona jednorazowym testem dymnym, usuniętym przed zakończeniem (reguła 10).
- Pełny zestaw `www` (`npm test`): przed 684 testy / 676 ok / 8 błędów, po 686 / 678 / 8 - te same 8 wcześniej
  istniejących błędów (renderery action-link-fab, action-menu, feedback-overlay, icon, molecule-page,
  molecule-shell, specialized-content oraz test kodów odmów TentaNas). Cargo nie uruchamiane (zgodnie z zadaniem).

## Przegląd wizualny po P8b - wynik

Pierwsze uruchomienie edytora w prawdziwej przeglądarce. Binarka `target_shared/debug/tentaflow` (build debug, `www`
osadzone w binarce, bez `TENTAFLOW_WWW_DIR` i bez `TENTAFLOW_FAST_BUILD`), uruchomiona przez `tests/e2e/helpers/spawn.js`
(własny katalog domowy pod `.runtime/e2e-home/`, jak każdy test E2E), logowanie `helpers/auth.js`, instalacja Notatek
`helpers/addon-setup.js` z uprawnieniami `collab`, `file.read`, `file.write` (nowy `bundle_hash` nie wymagał osobnej
akceptacji na świeżym węźle). Chromium 1228 i WebKit 2311 z Playwright, okno 1440x900 oraz 390x844. Mockupy
`mockups/notatki-20261202/` z `file://`. Dashboard i mockupy mają tylko motyw ciemny (`color-scheme: dark`, brak
motywu jasnego w `www/css`), więc porównanie jest tylko w ciemnym. Skrypty i zrzuty poza repozytorium (katalog roboczy
sesji, `visual-n4/`).

### N01 - obszar roboczy

- Zgodne: jeden wiersz paska nad treścią (cofnij/ponów, styl akapitu, rozmiar, B/I/U, listy, link, obraz, tabela,
  "więcej"), separatory grup, tytuł nad paskiem.
- Poprawione: typografia treści według mockupu (15 px / 1,7, odstęp 12 px między blokami, nagłówki H1-H3 22/18/15 px
  z odstępem 30/28/22 px nad i 8 px pod), tytuł 28 px / 800, kolumna treści do 760 px wyśrodkowana (tytuł, treść,
  komunikat, źródło), znaczniki list były poza kolumną (brak wcięcia `ul/ol`), wyróżnienie w kolorze ostrzeżenia,
  kod i blok kodu w stylu mockupu. Reset marginesów był przez `:is()` i wygrywał z regułą odstępów - teraz `:where()`.
- Poprawione: pasek stanu przyklejony do dołu przewijanego panelu, z obramowaniem; przełącznik trybu jako
  `tf-segmented size="md"` z ikonami (edit / code / eye) zamiast wersalików bez ikon.
- Poprawione: stan zapisu w pasku stanu (`Łączenie… / Zapisywanie… / Zapisano / Offline / Offline - zmiany czekają w
  tej karcie`) - wcześniej `status_path` trafiał do `__ui.ed_status`, którego nikt nie pokazywał, więc użytkownik nie
  widział stanu zapisu wcale. Przy braku połączenia u osoby z prawem zapisu pokazuje się komunikat nad treścią. 6 nowych
  kluczy `sdk_runtime.rich_editor_*` w pięciu językach (zbiory kluczy identyczne).

### N02 - edytor

- Zgodne: pasek kontekstowy zaznaczenia (B, I, link, rozmiar), menu `/` z ikonami, podpowiedzi `[[` z tytułami z
  kolekcji i pozycją "Link do „…”", zaślepka obrazu zewnętrznego z hostem, opisem i przyciskami "Załaduj" / "Zapisz w
  notatce" (w trybie czytania tylko "Załaduj"), tryb źródła w `tf-code-editor` z kanonicznym markdownem z Core,
  tryb czytania z podkreślonymi wiki-linkami, wklejony markdown (z tabelą GFM i obrazem) wstawiony przez Core.
- Poprawione: tabela w ramce z zaokrągleniem, komórki 8x12 px, nagłówek 12 px / 700 na ciemniejszym tle, linie tylko
  między komórkami (jak mockup).
- Poprawione: menu `/` i `[[` otwierało się ok. 230 px w lewo od kursora - `tf-menu` z kotwicą zawsze wyrównywał
  panel do prawej krawędzi kotwicy. `tf-menu` honoruje teraz `placement="*-start"` także z kotwicą (żadne istniejące
  menu z kotwicą go nie ustawia), a menu podpowiedzi edytora go używa.
- Poprawione: skróty w pozycjach menu (`#`, `##`, `[ ]`, `Tab`…) stały tuż za etykietą bez stylu - klasa
  `tf-menu-item-shortcut` nie miała żadnej reguły. Teraz klawisz przy prawej krawędzi, jak w mockupie.
- Poprawione: wiki-link jako znacznik z tłem w kolorze akcentu (mockup), zwykły link w kolorze `info` z podkreśleniem.

### N08 - współedycja

- Zgodne: dwa konteksty (admin i drugi użytkownik z prawem edycji), zmiany na żywo w obie strony, kursor i nazwa
  drugiej osoby w jej kolorze, czytelnik (`read`) nie może pisać, zmiany offline scalone po powrocie.
- Poprawione: flaga nazwy przy kursorze rosła z rozmiarem nagłówka i zasłaniała wiersz wyżej - teraz stałe 10 px /
  800, ciemny tekst na kolorze osoby. Kursor zdalny na końcu bloku dodawał pusty wiersz pod nagłówkiem: globalne
  `img { display: block }` ze `style.css` łapało `img.ProseMirror-separator` (reguła z `prosemirror.css` dopisana).

### N09 - stany

- Pusty start: pokazuje `tf-empty-state` "Brak otwartej notatki" (to szkielet addonu z N3, nie edytor).
- Offline: po odcięciu sieci karty edytor po ok. 42 s (limit heartbeat transportu) przechodzi w `offline`, po powrocie
  w `saved` w ok. 1 s; zmiany wpisane przed wykryciem odcięcia dochodzą do drugiej osoby.

### Konsola i obce hosty

- Edytor, tryb czytania, źródło i zaślepka obrazu `https://zewnetrzny.example/x.png`: zero żądań do tego hosta.
- Jedyne obce żądania na każdej stronie to Google Fonts (`fonts.googleapis.com`, `fonts.gstatic.com`) z `index.html`
  dashboardu - poza edytorem, patrz (b).
- Konsola: tylko błąd rejestracji service workera (certyfikat testowy, znany szum E2E) oraz błędy WebSocket w czasie
  zamierzonego odcięcia sieci. WebKit: te same przepływy bez błędów strony.

### (b) Do decyzji / poza zakresem edytora

1. **Wysyłka obrazu nie działa w prawdziwym węźle** (przycisk paska, a więc i wklejenie/upuszczenie):
   `AddonDocumentUploadChunkRequest` z `collabHandle` kończy się `BadRequest: addon '<id>' has no running instance`,
   powtarzalnie. `dispatch/addon_document_upload.rs` po sprawdzeniu uchwytu wymaga `instance_org_id(addon_id)`, a ta
   czyta `first()` z puli bezczynnych instancji (`addon/mod.rs`): pula jest pusta albo jedyna instancja ma
   `org_id = None`. Testy jednostkowe P8b tego nie złapały (transport podstawiony). Zmiana w Core.
2. **Globalna nakładka połączenia blokuje pisanie offline**: `conn-overlay` dashboardu ("Twoja przeglądarka jest
   offline") przykrywa cały ekran i przechwytuje kliknięcia i klawisze, więc scenariusz N09 "pisz dalej, zmiany czekają
   w tej karcie" jest niewykonalny; komunikat edytora o offline jest pod nakładką. Decyzja: nakładka nie modalna na
   ekranach, które działają offline (Notatki), albo zgoda ekranu na pracę bez połączenia.
3. **Układ obszaru roboczego (addon N3, Rust)**: górny panel `ws-center-split` jest pusty, ale ma `min-height: 200px`
   (pas ok. 200 px nad notatką), `ws-stage-col` ma `min-height: 80vh`, przez co przewija się zewnętrzny panel podziału
   zamiast `tf-inspector__body` - przyklejony pasek narzędzi i pasek stanu nie zostają na miejscu przy dłuższej
   notatce. Panel kontekstu pokazuje "Brak otwartej notatki" przy otwartej notatce, nagłówek notatki to wiersz
   przycisków Udostępnij/Przypnij/Kosz nad tytułem zamiast wiersza meta z mockupu (autor, stan zapisu, odbiorcy,
   projekt, folder, tagi), w lewym górnym rogu panelu wisi mały kwadrat. Na 390 px układ nie jest telefonowy (N10).
4. **Elementy mockupu spoza N4**: stopka menu `/` i `[[` z podpowiedzią klawiszy, ścieżka folderu w podpowiedzi
   `[[`, uchwyty dodawania wierszy/kolumn przy tabeli, uchwyt szerokości i podpis obrazu, karta postępu wysyłki z
   procentem i liczbą kawałków (dziś pasek postępu), podział źródło / podgląd w trybie źródła, w pasku stanu czas
   czytania, wersja i stan indeksu, panel historii wersji N08 (N4b), przycisk dyktowania (P8c).
5. Google Fonts w `index.html` dashboardu to żądanie do obcego hosta na każdym ekranie (poza N4, ale sprzeczne z
   regułą "zero obcych hostów", jeśli ma obejmować cały dashboard).

### Pliki

`www/css/controls.css` (sekcja `tf-rich-editor`, `tf-menu-item-shortcut`), `www/js/components/tf-rich-editor.js`
(stan zapisu, komunikat offline, przełącznik trybu), `www/js/components/tf-menu.js` (`placement="*-start"` z kotwicą),
`www/js/lib/editor/suggest.js`, `www/i18n/{pl,en,de,es,fr}.json`. Bez zmian w Rust, Core i protokole. `npm test` w
`www`: 686 / 678 / 8, te same 8 wcześniejszych błędów.

## Decyzje właściciela po przeglądzie wizualnym (2026-12-13)

- Nakładka offline dashboardu nie blokuje ekranu: zamiast pełnoekranowej nakładki wąski pasek u góry, w całym
  dashboardzie; edytor Notatek pozwala pisać dalej (N09, C.2).
- Układ obszaru roboczego Notatek wg N01/N02/N10 to osobny pakiet **P8d** w N4, przed P9 (pusty pas nad notatką,
  przewijanie i przyklejone paski, panel kontekstu, wiersz meta zamiast przycisków nad tytułem, lista bez nachodzenia
  wpisów, układ telefonowy).
- Czcionki dashboardu hostowane lokalnie w `www/` - zero żądań do Google Fonts.
- Wszystkie elementy mockupów spoza pierwotnego planu wchodzą do N4 (pakiet **P8e**): stopka menu z podpowiedzią
  klawiszy, uchwyty wierszy i kolumn tabeli, szerokość i podpis obrazu, karta postępu wysyłki, podział źródło /
  podgląd, czas czytania i wersja w pasku stanu, historia wersji (N08).
- Każdy pakiet z UI kończy się sprawdzeniem w prawdziwej przeglądarce (zrzuty Playwright obok mockupów).

## P8d / P8e - projekt pakietów (2026-12-13)

Projekt przygotował planer na podstawie kodu, mockupów N01/N02/N08/N09/N10 i zrzutów z przeglądu wizualnego.

### Ustalenia z kodu
- Pusty pas nad notatką: `ui_workspace.rs` `center_fragment()` - pionowy `Split` `ws-center-split` (slot `ws-status`
  nad `ws-stage`, `min_primary 200`); `full_height_column()` daje `min_height: 80vh` każdej kolumnie, więc przewija
  się zewnętrzny podział, nie edytor; edytor siedzi w `Inspector` z nagłówkiem "Notatka".
- Panel kontekstu "Brak otwartej notatki": szkic dostaje `send_ctx_placeholder()`, a po `collab.created` idzie tylko
  `StatePatch` bez przerysowania panelu (hipoteza do potwierdzenia).
- Wiersz meta: tytuł rysuje `tf-rich-editor` (Yjs), więc addon potrzebuje slotów w `RichEditor`. Projektu w danych
  notatki nie ma (N7).
- Lista: `row_height_px: 64` przy trzech wierszach treści; podgląd to surowy markdown.
- Nakładka offline: `www/js/modules/connection-overlay.js` (`dim: app-blurred` na `#app-root`).
- Google Fonts w 7 plikach `www/`; `JetBrains Mono` nieładowana; CSP bez `font-src`.
- Obraz: `width` i `title` już są w schemacie, konwerterze i markdownie (`![alt](att:id "tytuł"){width=480}`).
- `prosemirror-tables` 1.8.5 ma komendy (w tym `moveTableRow`/`moveTableColumn`, `CellSelection`), ale bez
  uchwytów wizualnych - rysujemy je sami. Uwaga z A.6.3 o odłożeniu przeciągania do N8 odpada.
- Historia: `note_updates` trzyma każdą paczkę (autor, węzeł, `created_at` ms) bez kompaktowania; scalony stan
  `__tentaflow_collab_state` jest po GC i nie służy historii.

### P8s - wspólny krok specyfikacji (przed P8d i P8e, programista-rust)
- `RichEditor` (0x0613): `11 aside_slot` (prawo od tytułu: przypięcie), `12 meta_slot` (wiersz meta pod tytułem),
  `13 version_path` (`__ui`: wybrana wersja do porównania).
- `DocHistory` (0x0614, katalog §8): `0 doc_path`, `1 version_path`.
- `ResponsiveRule`: `10 hidden_unless: StatePath` (N10: jedna strefa naraz poniżej progu).
- `CollabFrame` 24-31: `ListVersions{1 handle, 2 seq}`, `GetVersion{1, 2, 3 version_id}`, `MarkVersion{1, 2, 3 name}`,
  `RestoreVersion{1, 2, 3 version_id}`, `PreviewMarkdown{1, 2, 3 text}`; Core -> przeglądarka:
  `Versions{1 handle, 2 seq (0 = samoistne), 3 head u32, 4? entries}`, `VersionState{1, 2, 3? state, 4? error}`,
  `Preview{1, 2, 3? state, 4 block_lines [u32], 5? error}`; wynik Mark/Restore przez `Written{seq, error}`.
- `VersionEntry{1 id, 2 number, 3 kind, 4? name, 5 created_ms, 6 authors [{1 user_id, 2 name, 3 tone}], 7 ins, 8 del,
  9? restored_from}`; `VersionKind` Session=0 / Restore=1 / Write=2; `CollabTaskError.NotReady=8`.
- Bez podbicia `ADDON_WIRE_REV` (ramki Core <-> przeglądarka, pola addon -> Core), `SCHEMA_VERSION` bez zmian.
- Akceptacja: `wire_numbers_are_append_only`, złote wektory Rust/C#/JS, `renderer-field-keys-parity.test.js`.

### P8d - układ obszaru, pasek offline, czcionki
| Element | Mockup | Rozwiązanie |
|---|---|---|
| Brak pasa nad notatką | N01 | bez `ws-center-split`; status addonu jako wiersz tylko z treścią; kolumny `height: Full` bez `80vh`; `Box` zamiast `Inspector` |
| Przewija się tylko edytor | N02 obraz | `tf-rich-editor` jest kontenerem przewijania (tytuł, sloty, pasek przyklejony, treść), pasek stanu poza przewijaniem; `min-height: 0` w rendererach `Split`/`Box` |
| Panel kontekstu | N01 `.nt-ctx` | `Tabs` (`__ui.ctx_tab`): Powiązania / Spis treści / Info (+ Historia w P8e); szkic: panel "Nowa notatka", po `collab.created` przerysowanie |
| Wiersz meta | N01, SPEC pkt 32 | `meta_slot`: autor, stan zapisu z `__ui.ed_status`, odbiorcy + Udostępnij, folder, tagi, menu (kosz, przenieś); `aside_slot`: przypięcie; projekt w N7 |
| Lista | N01 | wiersz ok. 76 px, podgląd 2 wiersze bez znaczników markdown |
| Telefon | N10 | poniżej 720 px jedna strefa (`hidden_unless`), dolny pasek trybów, "wróć", pasek narzędzi nad klawiaturą (`visualViewport`) |
| Pasek offline | N09 | stały pasek u góry (`role=status`, bez blokady): przyczyna, odliczanie, "Połącz teraz", "Przeładuj"; karty modułów (Code Studio, TentaNas) zostają |
| Czcionki | SPEC | `www/fonts/{manrope,jetbrains-mono}/` woff2 + OFL, `@font-face` z `unicode-range`, `font-display: swap`; usunąć Google Fonts z 7 miejsc; CSP `font-src 'self' data:` |

Ścieżki bez wspólnych plików: P8d-R (addon `ui_workspace.rs`, `ui_links.rs`, `ui.rs`, `ui_share.rs`, i18n addonu),
P8d-F (edytor: `tf-rich-editor.js`, `specialized-rich-editor-renderer.js`, `layout-containers-renderers.js`,
`controls.css`, `addon-app.css`), P8d-D (dashboard: `connection-overlay.*`, HTML-e, `www/fonts`, `style.css`, CSP w
`server.rs`, klucze `connection.*`). Ryzyka: sloty addonu w light DOM edytora (host poza drzewem ProseMirror);
pasek offline nie blokuje innych ekranów - sprawdzić, że akcje bez połączenia nie giną po cichu (Flow Builder,
Projekty, Ustawienia). Akceptacja: zrzuty Chromium/WebKit 1440x900 i 390x844 obok N01/N09/N10; po przewinięciu
3000 px paski stoją, zewnętrzny `scrollTop = 0`; pisanie offline działa; zero żądań do Google Fonts.

### P8e - elementy mockupów spoza pierwotnego planu
| Element | Mockup | Rozwiązanie |
|---|---|---|
| Stopka menu `/` i `[[` | N02 menu | stopka `tf-menu` z `kbd`, tekst z i18n |
| Uchwyty tabeli | N02 tabela | `lib/editor/table-handles.js`: nakładka poza dokumentem, paski kolumn/wierszy, "+", `tf-menu` (wstaw, usuń, wyrównanie), przeciąganie `moveTableRow/Column`; wiersz nagłówka nie przenoszony; bez szerokości kolumn |
| Szerokość i podpis obrazu | N02 obraz | uchwyty, "600 px", jedna zmiana przy `pointerup` (120-760, krok 10); podpis = atrybut `title` |
| Karta postępu wysyłki | N02 obraz | nazwa, procent, "kawałek 4 z 7" (formy mnogie), anulowanie `AbortSignal`; TTL niezatwierdzonych kawałków w Core |
| Źródło / podgląd | N02 zrodlo | powyżej 900 px dwie kolumny; podgląd z Core (`PreviewMarkdown`, debounce 400 ms, limit częstości), `block_lines` do podświetlenia i synchronizacji przewijania |
| Czas czytania i wersja | N01/N02 | "306 słów · 2 min czytania · Wersja 8" (słowa / 200, formy mnogie; wersja = `Versions.head`); stan indeksu w N5 |
| Historia wersji | N08 | niżej |

Historia wersji (decyzja właściciela: migawka Yjs):
- Wersja = migawka Yjs `(state_vector, delete_set)` w replikowanej tabeli `note_versions` (pisze tylko Core,
  `[[collab_store]] versions_table`, J21): `id = hex(sha256(note_id 0x1f snapshot))`, `note_id`, `kind`, `snapshot`,
  `authors`, `ins_chars`, `del_chars`, `restored_from`, `name`/`name_ms`/`name_by` (LWW), `node_id`, `created_at` ms;
  `INSERT OR IGNORE`, purge tym samym triggerem co `note_updates`. Tabela w migracji 007 (niewydana).
- Powstaje przy zamknięciu ostatniego uchwytu pokoju albo po 10 min bez zmian, tylko gdy wektor stanu się zmienił;
  `collab_apply` bez otwartego pokoju = `kind=2`. Numer liczony przy odczycie po `(created_at, id)`.
- Podgląd: Core buduje dokument `skip_gc: true` ze wszystkich porcji `note_updates`, `encode_state_from_snapshot_v1`,
  odsyła `VersionState` (Part > 256 KiB, limit 8 MiB); brak porcji = `NotReady`; wejście do 32 MiB, 4 ostatnie
  rekonstrukcje w pamięci. Przeglądarka: porównanie bloków (LCS) i słów, "Obok siebie" / "W tekście".
- Przywrócenie: wersja -> richdoc -> markdown -> `apply_markdown(Replace)` na żywym dokumencie (równoległe zmiany
  zostają), porcja `kind=2`, wiersz `kind=1` z `restored_from`, `Versions` do wszystkich uchwytów.
- Oznaczenie: ten sam wektor = zmiana nazwy (LWW), inaczej nowa wersja z nazwą.
- Dostęp (decyzja właściciela): lista, podgląd, oznaczanie i przywracanie tylko z uchwytem `Write`; `Read` widzi
  tylko `head`.
- Niezmiennik Z7 (do CLAUDE.md w P10): kompaktowanie `note_updates` tylko scalaniem bez GC i po jawnej liście id.
- Pierwszy krok P8e-C: sonda `encode_state_from_snapshot_v1` na porcjach z Yjs i yrs po GC; porażka = wariant markdown.
- Kolor autora na poziomie wersji; przypisanie każdego fragmentu w N8.

Ścieżki: P8e-C (Core `src/collab/versions.rs`, `room/mod/store/tasks.rs`, `lifecycle.rs`, 007, manifest, korpus
richdoc z podpisem), P8e-R (addon: zakładka Historia, `version_path`), P8e-F (frontend: `tf-menu`, `suggest.js`,
`table-handles.js`, `node-views.js`, `images.js`, `schema.js` figcaption, `addon-files.js`, podział źródła, pasek
stanu), P8e-H (frontend: `specialized-doc-history-renderer.js`, `version-diff.js`, `doc-tasks.js`, widok porównania).
Testy (zasada 10): `corpus_round_trip`/`ydoc_round_trip` z podpisem, `a_version_restores_past_text`,
`history_needs_a_write_handle`, złote wektory nowych ramek.

### Kolejność
1. P8s.
2. Równolegle: P8d-R, P8d-D, P8e-C.
3. Ścieżka edytora jednym agentem frontendowym po kolei: P8d-F -> P8c -> P8e-F -> P8e-H.
4. P8e-R po P8d-R.
5. `www/i18n/*.json` edytuje naraz tylko jeden agent.
6. P9 po P8c/P8d/P8e (dochodzą: pisanie offline z paskiem, brak obcych czcionek, uchwyty tabeli, szerokość i
   podpis, historia z odmową dla czytelnika, zrzuty N01/N02/N08/N09/N10); P10 na końcu.

Decyzje właściciela (2026-12-13): wersja = migawka Yjs; historia tylko dla edytorów; podpis obrazu = atrybut
`title`; `note_versions` w migracji 007. Przyjęte domyślnie: pasek offline zastępuje tylko nakładkę platformy,
projekt w wierszu meta w N7, `JetBrains Mono` lokalnie, stan indeksu w N5.

## P8s - wynik

### Zrobione
- `CollabFrame` 24-31 (numery były wolne): przeglądarka -> Core `ListVersions` 24, `GetVersion` 25, `MarkVersion` 26,
  `RestoreVersion` 27, `PreviewMarkdown` 28 (wszystkie w `from_client`); Core -> przeglądarka `Versions` 29
  (`entries` jak `list_or_empty`: pusta lista = brak klucza, najwyżej `COLLAB_VERSIONS_MAX` = 4096), `VersionState` 30,
  `Preview` 31 (`block_lines` najwyżej `COLLAB_PREVIEW_BLOCKS_MAX` = 65536). Wynik Mark/Restore przez `Written`.
- `VersionEntry{1..9}` i `VersionAuthor{1 user_id, 2 name, 3 tone}` jako struktury `#[cbor(map)]` z kluczami od 1;
  `VersionKind` session=0 / restore=1 / write=2; `CollabTaskError::NotReady` = 8. Wpisy dopisane na końcu
  `wire-numbers.lock` (wydrukowane przez `TENTAFLOW_PRINT_WIRE_NUMBERS=1`).
- `RichEditor` 11 `aside_slot`, 12 `meta_slot`, 13 `version_path`; nowy `DocHistory` 0x0614 (`0 doc_path`,
  `1 version_path`, oba wymagane) w `text_io.rs`; `ResponsiveRule` 10 `hidden_unless: Option<StatePath>`.
  `data.rs` z `gen_schema.py` (+ rustfmt), `components_g.rs` z `gen-rust.sh`, `Components.g.cs` z `gen-csharp.sh`.
- Wasm: `ui_plan.rs` rozwiązuje `Inline<X>` także z nowego rejestru `ALL_MESSAGE_STRUCTS` (`data_unions.rs`);
  `collab.rs` rzutuje zagnieżdżoną strukturę na obiekt z polami camelCase (`entries[i].createdMs`,
  `authors[j].userId`). Projekcja nowego komponentu i pól jest generyczna z `ALL_COMPONENTS`/`ALL_INLINE_STRUCTS`.
- Core: bez zmian w kodzie. Nowe ramki klienta przechodzą `decode_client_frame` i trafiają w istniejące ramię
  `_ => Err(Refusal::Malformed)` w `CollabService::on_frame`, czyli `ProtocolError::bad_request("collab frame
  refused: malformed")` z `dispatch/collab.rs`; ramki Core -> przeglądarka odrzuca już `from_client`.
- Przeglądarka: `RE_FIELD_KEYS` przyjmuje 11-13, `RESPONSIVE_RULE_KEYS` przyjmuje 10 (klucze przyjęte, zachowanie w
  P8d/P8e), test parytetu ma zbiór `UNRENDERED` z `DocHistory` (błąd, gdy renderer się pojawi), test kompletności
  i `sdk-showcase` `RENDERER_NOT_IMPLEMENTED` znają 0x0614.
- Dokumentacja: `ADDON_BINARY_PROTOCOL_v1.md` §20.1/§20.2 (wiersze 24-31, enumy, struktury, opis historii i
  odmowy), `ADDON_UI_COMPONENT_CATALOG_v1.md` §8 (pola 11-13 `RichEditor`, sekcja `0x0614 DocHistory`) oraz opis
  `ResponsiveRule` przy `BoxStyle` (wcześniej nieudokumentowany).
- `ADDON_WIRE_REV` zostaje 2: `CollabFrame`, `VersionEntry`, `VersionKind` i `NotReady` jadą tylko przeglądarka <->
  Core (`CollabTaskError` nie występuje w żadnej odpowiedzi funkcji hosta ani eksporcie addonu), a pola komponentów i
  `ResponsiveRule` to dodatki w kierunku addon -> Core, których stary addon nie wysyła; reguła z `lib.rs` nie wymaga
  podbicia. `SCHEMA_VERSION` zostaje 35: kształt `MessageBody` (`CollabCbor`/`CollabEnvelope` jako bstr) się nie
  zmienił, a ramki nie idą przez mesh.

### Rozbieżności
- `requests.js`/`codec.js`: bez wpisów. Ramki pokoju nie idą przez `requests.js`; `encodeCollabFrame` buduje każdą
  ramkę klienta z `CollabFrame::META` (`{kind: 'get_version', handle, seq, versionId}`), więc nowa ramka nie wymaga
  zmiany JS ani wasm po stronie kodowania.
- `VersionEntry`/`VersionAuthor` nie trafiły do `ALL_INLINE_STRUCTS` (generator dodałby je do SDK addonów, a
  `VersionKind` nie jest enumem katalogu), tylko do nowego `ALL_MESSAGE_STRUCTS` z ręcznym `InlineMeta` obok typu;
  testy rejestru (gramatyka, rozwiązywanie nazw, unikalność nazw i kluczy) obejmują oba rejestry.
- Limity `COLLAB_VERSIONS_MAX` i `COLLAB_PREVIEW_BLOCKS_MAX` to decyzja P8s (plan ich nie podawał); P8e-C może
  wymagać stronicowania, jeśli historia notatki przekroczy 4096 wersji.
- `DocHistory.version_path` jest wymagane (w `RichEditor` opcjonalne).
- Poprawiony zastany błąd testu C#: `RichEditorComponentMatchesRust` nie ustawiał `LinkTargetPath`, więc nie zgadzał
  się z wektorem `rich_editor_component`.

### Testy
- `cargo test -p tentaflow-sdk-spec`: 709 + 6 ok (w tym `wire_numbers_are_append_only`, rejestry, złote wektory).
  Nowe wektory (wydrukowane przez `TENTAFLOW_PRINT_DOTNET_GOLDEN=1`, dopisane; istniejące bez zmian):
  `rich_editor_history_component`, `doc_history_component`, `collab_frame_get_version`, `collab_frame_versions`
  (zagnieżdżone `VersionEntry` z autorem, nazwą i `restored_from`), `collab_frame_preview`.
- `dotnet test TentaFlow.Sdk.Tests`: 101 ok (nowy `RichEditorHistoryAndDocHistoryMatchRust`).
- `cargo test -p tentaflow-protocol-wasm --lib`: 7 ok (`every_field_wire_resolves` z nowym rejestrem).
- www: 692 testy, 684 ok, 8 niepowodzeń tych samych co w bazie; nowy test w `ui-golden-vectors.test.js` dekoduje
  `Versions`/`Preview` i koduje `GetVersion` do bajtów Rust.
- `./scripts/build.sh build -p tentaflow-core -j 4` (bez FAST): exit 0.

## P8d-F - wynik

### Zrobione
- **Przewija się tylko edytor (N02).** `tf-rich-editor` ma własny obszar przewijania `.tf-rich-editor__scroll`
  (tytuł z `aside`, wiersz `meta`, pasek narzędzi `sticky`, komunikat, treść, źródło) i pasek stanu pod nim, poza
  przewijaniem (pasek stanu nie jest już `sticky`). Element ma `flex: 1 1 auto; height: 100%; min-height: 0`, więc
  wypełnia rodzica o określonej wysokości i kurczy się w kolumnie flex. Bańka zaznaczenia oraz kotwice menu `/` i
  `[[` są w `.tf-rich-editor__page` (pozycjonowany, przewija się z tekstem), więc ich przesunięcia liczone od
  `getBoundingClientRect` hosta zostają poprawne. `Split` miał już `min-height: 0`; dopisane do `.tf-box`.
- **Sloty `aside_slot` (11) i `meta_slot` (12).** Renderer czyta oba pola (niepusty string) i woła
  `el.setSlots({ aside, meta })`; edytor ustawia `data-slot-id` na hostach `.tf-rich-editor__aside` (w wierszu
  tytułu, po prawej) i `.tf-rich-editor__meta` (pod tytułem). Ten sam mechanizm co w innych rendererach: SlotManager
  rejestruje hosty przez MutationObserver i renderuje do nich `SlotContent`. Hosty są rodzeństwem obu widoków
  ProseMirror (tytuł i treść), nie ich potomkami, i nie są czyszczone przy zmianie notatki (`destroyViews` czyści
  tylko hosty tytułu, treści i paska). Slot bez nazwy jest ukryty. `version_path` (13) jest tylko przyjmowane.
- **`ResponsiveRule.hidden_unless` (10).** W `applyResponsive` reguła z `hidden_unless` daje w tym samym
  `@container addon (max-width: N)` selektor `[data-responsive=hash]:not([data-responsive-shown~="k"])
  {display:none !important}`, gdzie `k` to miejsce reguły w kanonicznym porządku (CSS nie zależy od ścieżki, więc
  takie same układy dzielą jeden blok). Subskrypcja stanu (sprzątana z renderem, także przy rehost) utrzymuje
  `data-responsive-shown` = tokeny reguł, których wartość jest prawdziwa (brak, null, false, 0, "" ukrywają).
  Szerokość zostaje zapytaniem kontenera, stan to zwykły atrybut - zmiana strefy to jeden zapis atrybutu.
- **Telefon (N10).** Poniżej 720 px pasek narzędzi jest widoczny tylko, gdy treść ma fokus: wtedy klasa
  `tf-rich-editor--docked` przypina go `position: fixed` nad klawiaturą (`bottom` = część układu zasłonięta przez
  klawiaturę, liczona z `visualViewport`, aktualizacja raz na klatkę przy `resize`/`scroll`), przyciski 44 px, pasek
  stanu ukryty, obszar przewijania z dolnym odstępem. Fokus przeniesiony na przycisk paska lub jego `tf-menu` nie
  odpina paska; zmiana szerokości okna przez próg przy fokusie przełącza tryb (`matchMedia` `change`).

### Rozbieżności
- Kontenerem przewijania jest wewnętrzny `.tf-rich-editor__scroll`, nie sam element: pasek stanu musi być poza
  przewijaniem, a bańka i menu muszą przewijać się z tekstem.
- `i18n` bez zmian: nie było nowych tekstów.
- `addon-app.css` bez zmian: reguły obszaru roboczego (`.addon-app-shell--workspace > *`) już pozwalają kurczyć się
  dzieciom.
- `.tf-box { min-height: 0 }` dotyczy wszystkich addonów: Box w kolumnie o stałej wysokości może się teraz skurczyć
  poniżej treści (zamiast wypychać rodzica). Do obejrzenia w przeglądzie wizualnym P9.

### Testy
- `npm test` w `www`: 704 testy, 696 ok, 8 niepowodzeń - te same co w bazie (format tentanas i 7 plików rendererów).
- Nowy `js/components/tf-rich-editor.test.js` (kontrakt slotów): SlotManager wypełnia `aside` i `meta`, edytor
  montuje prawdziwe widoki na dokumencie Yjs, zdalna zmiana tytułu i treści przechodzi przez y-prosemirror, potem
  zmiana notatki (`destroyViews`): treść slotów zostaje w dokumencie, poza każdym `.ProseMirror`, sloty zarejestrowane.
  Sprawdzone, że test pada, gdy host slotu trafi do hosta tytułu.
- Pomocniczy test `hidden_unless` (atrybut po zmianie stanu, CSS, brak aktualizacji po `destroy`) usunięty.
- Playwright (Chromium, binarka `release-fast` z `TENTAFLOW_WWW_DIR` na bieżące `www`, izolowany katalog domowy,
  notatka 150 wierszy): w obecnym układzie addonu (sprzed P8d-R: `Inspector`, kolumny `80vh`) edytor nie ma
  ograniczonej wysokości, więc przewija się zewnętrzny panel `ws-stage` - to część P8d-R. Po zasymulowaniu układu
  P8d-R (pudełka między `ws-stage` a edytorem z wysokością panelu i `min-height: 0`): 1440x900 po przewinięciu
  3000 px `scrollTop` edytora = 3000, żaden przodek nie przewinięty, pasek stanu w tym samym miejscu, pasek narzędzi
  przyklejony u góry obszaru edytora; 390x844 po fokusie pasek przypięty do dołu (795-844 px), pasek stanu ukryty.
  Skrypty, zrzuty i dane tymczasowe usunięte. WebKit i porównanie z mockupami po P8d-R.

### Potrzebne od strony addonu (P8d-R)
- Łańcuch od panelu `ws-stage` do `RichEditor` bez `min_height: 80vh` i bez `Inspector`: pudełka z wysokością `Full`
  (lub `grow` w kolumnie), żeby edytor dostał określoną wysokość; inaczej przewija się panel, nie edytor.
- `RichEditor.aside_slot` (przypięcie) i `meta_slot` (wiersz meta) z treścią przez `SlotContent`; przyciski
  Udostępnij / Przypnij / Kosz nad tytułem do usunięcia z drzewa addonu.
- Jedna strefa naraz na telefonie: `ResponsiveRule { max_width: 720px, hidden_unless: __ui.<strefa> }` na każdej
  strefie, z jedną prawdziwą wartością naraz (np. osobne flagi albo ścieżki ustawiane przez dolny pasek trybów).

### Runda 2 (wymagania z P8d-R)
1. **Zwinięty panel Splitu - zrobione.** `hiddenUnlessCss` w `layout-containers-renderers.js` dla strefy z
   `hidden_unless` emituje w tym samym `@container addon (max-width: N)` trzy reguły: sama strefa `display: none`,
   `.tf-split__pane:has(> strefa)` `display: none`, a panele Splitu, który ją zawiera, `flex: 1 1 auto;
   max-height: none; min-height: 0`. Dotyczy `ws-split` (lista | główny) i `ws-work` (edytor | kontekst).
2. **`hidden: false` cofa szerszą regułę `hidden: true` - zrobione.** `hidden` nie jest już wpychane do `props`:
   reguła `hidden: true` dostaje blok `@container addon (width > Mpx) and (max-width: Npx)`, gdzie M to najbliższa
   węższa reguła z `hidden: false` (bez niej samo `max-width`). Wygrywa najwęższa pasująca reguła, bez
   `revert-layer`. Kanoniczny string (hash `data-responsive`) ma znaczniki `!1`/`!0`.
3. **Ikony `arrow_left` / `file_text` - zrobione „zwykłą drogą”.** `safeIconName` w `tf-button.js`, `tf-tabs.js`,
   `tf-choice-card.js`, `tf-chip.js` i `tf-menu.js` zamienia `_` na `-` (sprite ma identyfikatory kebab-case, nazwy
   SDK z drutu mają podkreślenia); sprite w `index.html` już miał `i-arrow-left` i `i-file-text`, więc sprite bez zmian. Nazwy z drutu, których
   sprite nadal nie ma w żadnej postaci (bez zmian): add, alarms, cameras, cancel, chevron_up, danger, delete,
   document, evidence, eye_off, face, help, locked, person, power, profiles, settings2, success, unlocked, vehicle,
   video, warning, zones.
4. **Pasek trybów z ikoną nad etykietą - NIE zrobione, wymaga addonu i spec.** `Button` w spec nie ma pola położenia
   ikony (`ws-modebar` to pięć przycisków `ghost` z ikoną w `Box`), a zrobienie tego samym CSS po `data-testid`
   addonu byłoby obejściem. Potrzebne pole spec (np. `icon_position: leading | top`) w Rust, kodeku i addonie albo
   osobny komponent paska dolnego. Dziś przy 390 px etykieta „Nowa” jest ucięta.
5. **Pasek kart przewija się poziomo - zrobione.** `controls.css`: `tf-list[horizontal]` i jego wrapper mają
   `min-width: 0`, a `.tf-cluster` z takim wrapperem ma `flex-wrap: nowrap`; ikona kontekstu zostaje w jednej linii.
6. **Stan zapisu jeden raz - zrobione.** Mockup N01 pokazuje go w wierszu meta, więc `showSaveState` ukrywa
   `.tf-rich-editor__save` tylko wtedy, gdy edytor ma `meta_slot`.

### Obserwacje z `p8dr-1440-note.png`
- **Odstęp poziomy treści i tytułu - poprawione.** Kolumna (tytuł z aside, meta, komunikat, treść, źródło) ma
  `width: min(100%, 832px)`, wyśrodkowanie i `padding-inline: 36px` (16 px poniżej 720 px), jak N01/N02. Pasek
  narzędzi ma środkowanie bezpieczne (marginesy `auto` pierwszego i ostatniego dziecka). Pasek stanu wg mockupu:
  11 px, `min-height: 28px`, tło `--tf-bg-2`, górna linia.
- **„2. 2. Testy” to treść notatki, nie błąd renderowania.** Wpisanie „2. ” wewnątrz istniejącego punktu listy
  numerowanej dawało dosłowny tekst. Nowa reguła wejścia w `lib/editor/input-rules.js`: `/^(\d+)\.\s$/` na
  początku pierwszego akapitu elementu `ordered_list` usuwa wpisany numer (Backspace cofa); stoi przed regułą
  owijania w listę. Notatka zapisana wcześniej nadal pokazuje „2. Testy”.
- **`#q3` bez wyróżnienia - błąd po stronie edytora, poprawione.** Reguła tagu działa na spacji po `#tag`; tag na
  końcu akapitu zamknięty Enterem zostawał tekstem. Nowy eksport `closeAtomAtCaret` (wspólne `atomPatterns` dla
  `#tag` i `@osoba`) zamienia token przed kursorem w atom, a Enter w `keymap.js` najpierw go zamyka, potem dzieli
  akapit/element listy. Addon nie wymaga zmian.

### Porównanie wizualne (runda 2)
- Binarka `release-fast` z P8d-R, `TENTAFLOW_WWW_DIR` na bieżące `www`, izolowany katalog domowy, notatka ponad
  1200 słów. Chromium i WebKit dają te same pomiary:
  - 1440x900: po przewinięciu o 3000 px `scrollTop` edytora = 3000, wysokość edytora 828, żaden przodek nie
    przewinięty (zewnętrzny `scrollTop` 0), pasek stanu w tym samym miejscu (y 852, 32 px), pasek narzędzi
    przyklejony z y 174 do y 56 (góra obszaru edytora).
  - 390x844: strefa edytora na całą wysokość (681 px), po 3000 px `scrollTop` = 3000, pasek stanu stały
    (y 757), zewnętrzny `scrollTop` 0; po fokusie pasek narzędzi przypięty na dole, pasek stanu ukryty. Kontekst
    („Wróć do notatki”, zakładki) i lista działają, „wróć” ma ikonę, przyciski tylko desktopowe ukryte.
- Pozostałe różnice względem N01 (1440): brak obecności (awatary współpracowników) i projektu PRJ-7 (N7); brak
  zakładki Graf w kontekście; Powiązania jako tekst bez kart z podglądem i bez wcięcia od krawędzi panelu; brak
  daty w wierszu listy; pasek narzędzi bez przycisku dyktowania i „⋯”; pasek stanu bez wersji i stanu indeksu
  (tylko liczba słów) oraz z przełącznikiem trybu z etykietami zamiast kompaktowego; panel listy bez nagłówka
  „Notatki” z przyciskami (zamiast tego „Nowa notatka”), widoki jako chipy zamiast listy z licznikami.
- Pozostałe różnice względem N10 (390): pasek trybów bez układu ikona nad etykietą („Nowa” ucięta, wymaganie 4);
  zamiast nagłówka „Spotkanie… / Zapisano 12:41” z przyciskami jest pasek kart z „wróć”; pasek narzędzi pokazuje
  się tylko przy fokusie (zgodnie z N10, ale bez przycisku zwijania „⌄”); kontekst jako pełny ekran, nie arkusz do
  połowy; panel kontekstu bez wewnętrznego odstępu poziomego; lista bez nagłówka „Wszystkie notatki 2 431” z
  szukaniem i plusem, z widokami, folderami i tagami nad listą zamiast w rozwijanym nagłówku.
- Zrzuty poza repozytorium:
  `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/`
  (`{chromium,webkit}-1440-{note,scrolled}.png`, `{chromium,webkit}-390-{editor,docked,ctx,after-back}.png`,
  `mock-n01.png`, `mock-n10.png`). Serwer, baza, konfiguracja i katalog domowy usunięte.

### Pliki poza pierwotnym zakresem (runda 2)
- `safeIconName` w pięciu komponentach (`tf-button.js`, `tf-tabs.js`, `tf-choice-card.js`, `tf-chip.js`,
  `tf-menu.js`), `lib/editor/input-rules.js`, `lib/editor/keymap.js`.

### Testy (runda 2)
- `npm test` w `www`: 704 testy, 696 ok, 8 niepowodzeń - te same co w bazie (`tentanas/format.test.js` i 7 plików
  rendererów padających na imporcie `/js/protocol/api-binary-shim.js`). Nowych testów nie dodano.

### Runda 3 (różnice N01/N10 po stronie renderera)
1. **Odstępy chipów tagów - zrobione.** `controls.css`: pozioma lista bez nawigacji (`role="list"`, bez
   `List.selected_path`) to rząd elementów: `gap: 7px` jak wiersz meta N01, pozycje bez paddingu, linii i tła
   hover. Styl kart (padding, kreska zaznaczenia) zostaje tylko dla paska kart (`role="tablist"`). Zmierzone:
   `#q3` i `#zz` z odstępem 7 px.
2. **Data w wierszu listy - renderer gotowy, potrzebny wariant spec.** `formatValue` obsługuje
   `datetime` ze stylem `compact`: dziś sama godzina (`timeStyle: short`), inaczej sama data (`dateStyle: short`),
   bez wiedzy o Notatkach. Do P8d-R: `DateTimeStyle::Compact = 4 => "compact"` w
   `tentaflow-sdk-spec/src/protocol/ui/value_format.rs`, wpis `DateTimeStyle.Compact = 4` w `wire-numbers.lock`
   (addon wysyła, Core tylko przekazuje, więc bez podbicia `ADDON_WIRE_REV`), przebudowa wasm i w addonie
   `ValueFormat::DateTime { style: DateTimeStyle::Compact }` zamiast `Date { Short }` w wierszu listy.
3. **Kompaktowy przełącznik trybu - zrobione.** `tf-segmented` ma rozmiar `xs` (20 px, tor `--tf-bg-3`, aktywna
   opcja na `--tf-bg`, 11 px), etykieta opcji jest w `.tf-seg-text`, a opcja z ikoną ma `aria-label`. Pasek stanu
   edytora jest kontenerem (`tf-rich-editor-status`): poniżej 760 px nieaktywne tryby to same ikony, poniżej
   440 px wszystkie, na telefonie cele 44x36 px (N01/N02/N10). Zmierzone przy 1440: Wizualny 79 px, Źródło i
   Czytanie po 25 px.
4. **Kontekst jako arkusz do połowy (N10) - renderer gotowy, potrzebne pole spec.** `applyResponsive` czyta klucz
   11 `sheet` (nazwa `SheetDetent`: small/medium/large/full = 25/50/75/100 `dvh`). Poniżej progu kontener jest
   arkuszem `position: fixed` u dołu z uchwytem, zaokrągleniem, cieniem, `padding-inline: var(--tf-space-md)` i
   własnym przewijaniem; jego panel Splitu nie zajmuje miejsca, drugi panel ma całą wysokość, a reguła
   `hidden_unless` nadal chowa arkusz razem z panelem. Do P8d-R: `#[n(11)] pub sheet: Option<SheetDetent>` w
   `ResponsiveRule` (`tentaflow-sdk-spec/src/protocol/ui/inline.rs`), schemat i wasm; w addonie
   `ws-ctx-frame` z `sheet: Some(SheetDetent::Medium)` przy 720 px i strefa kontekstu `{main, editor, ctx}`
   (edytor ma zostać widoczny nad arkuszem). Sprawdzone symulacją (reguła nadana w przeglądarce): edytor na
   całą wysokość, arkusz 422 px od dołu z odstępem 16 px, Chromium i WebKit.
5. **Zwijanie paska narzędzi na telefonie - zrobione.** Przyklejony pasek ma po prawej przycisk `chevron-down`
   („Schowaj klawiaturę”, nowy klucz `sdk_runtime.rich_editor_hide_keyboard` w pięciu językach) oddzielony
   linią; `mousedown` nie zabiera fokusu, klik zdejmuje fokus z treści i odpina pasek. Zmierzone: po kliknięciu
   `docked=false`, fokus na `body`.
6. **23 brakujące ikony - zrobione.** Symbole `i-add`, `i-alarms`, `i-cameras`, `i-cancel`, `i-chevron-up`,
   `i-danger`, `i-delete`, `i-document`, `i-evidence`, `i-eye-off`, `i-face`, `i-help`, `i-locked`, `i-person`,
   `i-power`, `i-profiles`, `i-settings2`, `i-success`, `i-unlocked`, `i-vehicle`, `i-video`, `i-warning`,
   `i-zones` skopiowane do sprite'u `index.html` z `img/icons.svg` (źródło nazw `IconName`). Nowy test kontraktu
   `js/components/icon-sprite.test.js`: każda nazwa z `ICON_NAMES` ma symbol `i-<nazwa>` (to dokładnie ten błąd
   dawał puste przyciski bez żadnego komunikatu).
7. **`icon_position: top` - zrobione.** Klucz 10 Buttona był już w spec (P8d-R). `action-button-renderer.js`
   przyjmuje klucz 10 (`leading`/`top`, brak = `leading`) i ustawia lub zdejmuje `icon-position` na hoście (także
   przy rehost); `tf-button` z `icon-position="top"`, ikoną i tekstem dostaje `.tf-btn-icon-top` (kolumna, ikona
   18 px, etykieta 10,5 px, min. 44 px). Test parytetu kluczy przechodzi. Sprawdzone przez nadanie atrybutu
   w przeglądarce: pięć przycisków paska trybów mieści się w 390 px w Chromium i WebKit.

### Obserwacje (runda 3)
- **Tagi w wierszu meta po ponownym otwarciu są puste (addon).** W nowej sesji `ws-meta-tags` ma 0 pozycji, choć
  notatka ma `#projekt #q3`; pojawiają się dopiero po zmianie treści (fan-out patcha). Wygląda na brak wartości
  `ed.tags.<id>` przy otwarciu notatki - do sprawdzenia w P8d-R.
- Przyciski paska trybów mają różne szerokości (Box addonu), „Nowa” dochodzi do krawędzi; równe kolumny jak N10
  wymagają `grow` na przyciskach po stronie addonu.
- Arkusz zakrywa pasek trybów; w N10 arkusz kończy się nad paskiem narzędzi z klawiaturą. Bez klawiatury
  zakrycie paska trybów jest zgodne z „Wróć do notatki” w arkuszu, ale do decyzji.
- Panel kontekstu na desktopie nadal nie ma wewnętrznego odstępu poziomego (N01: karty z marginesem) - to
  padding pudełka addonu (`ws-ctx-body`), nie renderera.
- Seed w przeglądarce potwierdził poprawki z rundy 2: „2. ” wpisane w elemencie listy numerowanej daje „Testy”,
  `#q3` zamknięte Enterem jest tagiem.

### Testy (runda 3)
- `npm test` w `www`: 706 testów, 697 ok, 9 niepowodzeń: 8 z bazy oraz `Button icon_position projects its enum
  name` w `ui-golden-vectors.test.js` (test P8d-R; wasm `wasm_glue_bg.wasm` z 14.12 nie zna jeszcze klucza 10,
  przejdzie po przebudowie wasm). Nowy test: `js/components/icon-sprite.test.js`.
- Playwright (binarka `release-fast`, `TENTAFLOW_WWW_DIR` na bieżące `www`, nowa izolowana baza z notatką 120
  akapitów), Chromium i WebKit: 1440x900 po 3000 px `scrollTop` edytora 3000, zewnętrzny 0, pasek stanu stały
  (y 856, 28 px), pasek narzędzi z y 174 do 56; 390x844 edytor 681 px, po 3000 px zewnętrzny 0, pasek stanu stały
  (y 752, 37 px). Zrzuty `r3-{chromium,webkit}-*.png` w
  `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/`.
  Serwer, baza, konfiguracja i katalog domowy usunięte.
- Pliki poza pierwotnym zakresem w tej rundzie: `www/index.html` (sprite), `tf-segmented.js`, `tf-button.js`,
  `action-button-renderer.js`, `bind-resolver.js`.

### Runda 4 (wymagania P8d-R po rundzie 3) i odbiór końcowy
1. **Arkusz kończy się nad paskiem trybów - zrobione.** Arkusz (`ResponsiveRule.sheet`) jest pozycjonowany
   względem swojego Splitu (`position: absolute`, Split `relative`, panel arkusza `static`), nie okna; wysokość to
   część Splitu (small/medium/large/full = 25/50/75/100%). Pasek trybów leży po Splicie, więc arkusz kończy się
   nad nim. Zmierzone 390x844: arkusz y 431-763, pasek trybów y 771-828, notatka nad arkuszem (Chromium i WebKit).
2. **`Sidebar` - zrobione.**
   - `InlineBadge` jest FieldMapą jak każda struktura inline z wasm (tak samo `ResponsiveRule`, `SidebarItem`);
     renderer Sidebar i Tabs czyta ją przez wspólny `parseInlineBadge` (wyeksportowany z
     `form-radio-groups-renderer.js`, który już tak czytał `InlineBadge`), bez gałęzi obiektowej i skalarnej.
     Zmiana wasm niepotrzebna. Testy Sidebar/Tabs przepisane na FieldMapę.
   - Pozycje jak N01: 13 px, ikona 15 px (z atrybutami `stroke`, wcześniej wypełnione plamy), licznik 11 px po
     prawej, aktywna pozycja na `--tf-accent-glow` z tekstem `--tf-text` (wcześniej tekst w kolorze tła),
     bez własnego tła i ramki Sidebar (powierzchnię daje panel), na telefonie wiersz 44 px.
   - `safeIconName` jest w jednym module `js/components/icon-name.js`, używanym przez `tf-button`, `tf-tabs`,
     `tf-chip`, `tf-menu`, `tf-choice-card` i Sidebar (`#i-file-text`); pięć kopii usuniętych.
3. **Zakładki kontekstu w jednym rzędzie - zrobione.** `Tabs.density = compact` miało klasę bez stylu; teraz
   zakładki underline mają 12 px i padding 8 px jak N01. Zmierzone 1440: cztery zakładki 235 px w 293 px.
4. **Regresja z rundy 1 naprawiona:** `.tf-box { min-height: 0 }` ściskało listę widoków pod sekcję folderów na
   telefonie (widać było trzy z pięciu). `min-height: 0` ma teraz tylko Box z `grow` (klasa `tf-box--grow` z
   renderera), czyli łańcuch do edytora; przewijanie edytora bez zmian.

### Odbiór końcowy P8d (Chromium i WebKit, wyniki identyczne)
- 1440x900: po 3000 px `scrollTop` edytora 3000, zewnętrzny 0, pasek narzędzi z y 174 do 56, pasek stanu stały
  (y 856, 28 px). 390x844: edytor 665 px, po 3000 px zewnętrzny 0, pasek stanu stały (y 726, 37 px).
- `npm test` w `www`: 707 testów, 699 ok, 8 niepowodzeń = baza.
- Zrzuty `f-{chromium,webkit}-{1440-note,1440-graph,390-editor,390-docked,390-ctx,390-list,390-scopes}.png` w
  `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/`.
  Serwer, baza, konfiguracja i katalog domowy usunięte.
- Zgodne z N01: nagłówek listy, widoki z licznikami, data compact w wierszach, wiersz meta z tagami, przypięcie,
  pasek narzędzi, kompaktowy przełącznik trybu, kontekst z czterema zakładkami, karty powiązań, graf sąsiedztwa.
  Zgodne z N10: nagłówek notatki, arkusz kontekstu do połowy nad paskiem trybów, pasek trybów z ikonami nad
  etykietą, przyklejony pasek narzędzi ze „Schowaj klawiaturę”, zakres list z widokami.
- Pozostałe różnice: brak obecności współpracowników i projektu PRJ-7 (N7); pasek narzędzi bez dyktowania; pasek
  stanu bez wersji i stanu indeksu; widoki N01 bez „Ostatnie” (addon ma „Moje”); w N10 przyklejony pasek narzędzi
  zastępuje pasek trybów, u nas leży na nim (pasek trybów zostaje pod spodem); sekcje Foldery/Tagi nie mają
  nagłówków w stylu N01 (overline z „...”); w nawigacji dashboardu po wejściu z listy aplikacji bywa podświetlone
  „Wszystkie aplikacje” zamiast „Notatki” (poza Notatkami, nie renderer addonu).
- Pliki poza pierwotnym zakresem w tej rundzie: `js/components/icon-name.js` (nowy), `form-radio-groups-renderer.js`
  (eksport), `layout-sidebar-tabs-renderer.js` (+ test), pięć komponentów `tf-*` (import `safeIconName`).

## P8d-R - wynik

### Zrobione
- **Bez pustego pasa nad notatką (N02).** Łańcuch `ws-stage` → `ws-stage-col` → `ws-work` (Split edytor | kontekst)
  → slot edytora → `ws-ed-zone` → `ws-ed` → `RichEditor` to wyłącznie pudełka z `height: Full` (i `grow`), bez
  `min_height: 80vh` i bez `Inspector` (nagłówek „Notatka” zniknął). Slot edytora jest bezpośrednio panelem `ws-work`;
  panele wyszukiwania i grafu stoją obok niego w `ws-stage-col`, każdy widoczny przy swojej aktywnej karcie
  (`ws-work` ma znów `data-testid="ws-note-pane"`, z którego korzystają helpery E2E). Linia statusu addonu jest
  pierwszym panelem pionowego Splitu `ws-status-split` (minimum 0, bez dzielnika) i jej slot ma widoczność
  `Conditional` na `status.on`: `show_status` podnosi flagę w `state_overlay` tej samej `SlotContent`,
  `clear_status` opuszcza ją `StatePatch`em. Zmierzone 1440x900: edytor zaczyna się w y=56 (pod paskiem kart),
  przewija się tylko `.tf-rich-editor__scroll`.
- **Panel kontekstu = zakładki (N01).** `ws-ctx-frame` (statyczny) z `Tabs` `ws-ctx-tabs` związanymi z `__ui.ctx_tab`
  (Powiązania / Spis treści / Info, domyślnie Powiązania, utrwalane); treść idzie do slotu `ws-ctx-body` jako jedna
  kolumna z trzema panelami pokazywanymi według `__ui.ctx_tab`, więc przełączenie zakładki nie wysyła nic do Core.
  Historia (P8e) to kolejna pozycja `TabItem` i kolejny panel. Spis treści bez nagłówków pokazuje „Notatka nie ma
  nagłówków.”. Domyślny podział `ws-work` 66/34 (było 72/28): trzy zakładki mieszczą się bez strzałek przewijania.
- **Szkic.** Zamiast „Brak otwartej notatki” panel pokazuje „Nowa notatka” z podpowiedzią. Hipoteza potwierdzona:
  po `collab.created` (`lib.rs` → `ui_workspace::note_created`) wychodzi tylko `StatePatch` `ed.created.<id>`, przez
  `render_to` z epoką 0 do WSZYSTKICH paneli użytkownika. Dlatego panel szkicu jest budowany od razu w dwóch
  wariantach (pusty stan „Nowa notatka” i pełny kontekst zsyntetyzowany z danych szkicu) przełączanych tą flagą;
  `SlotContent` z `render_to` trafiłby do każdej karty, także pokazującej inną notatkę.
- **Wiersz meta przez `meta_slot`, przypięcie przez `aside_slot`.** Meta: awatar i autor, stan zapisu z
  `__ui.ed_status` (connecting/saving/saved/unsaved/offline), odbiorcy + Udostępnij (właściciel) albo plakietka
  zakresu, plakietka „tylko do odczytu”, chip folderu (`ed.folder`, klik = filtr folderu), chipy tagów (klik = filtr
  tagu), menu „Więcej akcji” (Przenieś do folderu, Przenieś do kosza - oba przez okno dialogowe addonu). Tagi to
  pozioma lista nad `ed.tags.<note_id>`: fan-out feedu po przeindeksowaniu notatki wysyła jej czytelnikom jeden
  `StatePatch` z tagami zmienionych notatek (bez przerysowania), więc `#tag` dopisany w treści pojawia się w wierszu
  od razu. Okno „Przenieś do folderu” startuje od bieżącego folderu notatki (literał w menu; przeniesienie
  przerysowuje wiersz meta, więc literał jest aktualny). Aside:
  Przypnij / Odepnij. Przyciski nad tytułem usunięte. Projekt (N7) pominięty. Zapis tagów, zapis udostępniania i
  przeniesienie odświeżają wiersz (`send_meta`). Oba sloty mają widoczność `Hidden`: przy otwarciu panelu
  `addon-app.js` nie tworzy wtedy zastępczego `div.addon-slot` (pierwszy przebieg z `Custom/Always` wyrenderował meta
  i pinezkę pod całym panelem, bo hostów edytora jeszcze nie było), a SlotManager rejestruje hosty edytora, gdy się
  pojawią, i odtwarza zbuforowaną treść.
- **Lista (N01).** Wiersz 76 px: tytuł w jednej linii z plakietką przypięcia i datą ostatniej zmiany po prawej
  (`ValueFormat::Date` short; feed wysyła czasy `created_at`/`updated_at`/`trashed_at` w milisekundach), podgląd
  w 2 liniach. Podgląd jest bez
  znaczników markdown: nowa `markup::plain_text` (nagłówki, cytaty, punktory, pola zadań, płoty kodu, linie poziome,
  separatory tabel, `|`, emfaza, `` ` ``, linki, obrazy z `{…}`, wiki-linki, ucieczki, odwołania znakowe
  `&#32;`/`&amp;`…; link urwany na końcu prefiksu zostawia tekst) wołana w `db::note_preview_of_prefix` - działa też dla podglądu w grafie i zapasowego fragmentu FTS.
- **Telefon (N10).** `__ui.ph` to mapa flag stref ustawiana jednym `SetState`: lista = `{side}`, praca =
  `{main}`, edytor = `{main, editor}`, kontekst = `{main, ctx}`. Każda strefa (`ws-sidebar`, `ws-main-col`,
  `ws-ed-zone`, `ws-ctx-frame`) ma `ResponsiveRule { max_width: 720px, hidden_unless: __ui.ph.<strefa> }`; strefy
  zagnieżdżone (edytor i kontekst w `main`) wykluczają się, rodzeństwo ma zawsze dokładnie jedną flagę. Dolny pasek
  trybów `ws-modebar` (Notatki / Szukaj / Graf / Dla mnie / Nowa), „wróć do listy” w pasku kart, ikona kontekstu
  i „Wróć do notatki” w panelu kontekstu. Otwarcie notatki, nowa notatka, utworzenie z linku przełączają na edytor;
  szukaj/graf na pracę. Przyciski tylko desktopowe (panel boczny, szukaj/graf/kontekst, tryb skupienia) chowa reguła
  `hidden: true` poniżej 720 px.

### Rozbieżności
- Pionowy Split statusu (`ws-status-split`) został - `Box` nie może hostować slotu; bez treści panel statusu jest
  ukryty widocznością `Conditional`, więc nie zostaje pas ani odstęp. Pierwsza wersja z `SlotVisibility::Hidden` i
  `SlotShow`/`SlotHide` nie działała: slot `Hidden` jest w `addon-app.js` traktowany jak nakładka i rejestrowany
  przez obserwatora bez deklaracji, czyli jako widoczny.
- Pliki poza listą: `markup.rs` i `db.rs` (podgląd bez markdown) - zmiana po stronie addonu, nie da się jej zrobić
  w samych plikach UI.
- Data w wierszu to zawsze data (`15.12.2026`), a N01 pokazuje godzinę dla dzisiejszych notatek: renderer nie ma
  formatu „godzina dziś, inaczej data”. Linia właściciela z wiersza usunięta (jest w meta).
- W trybie wyszukiwania/grafu panel kontekstu jest ukryty razem z `ws-work` (dotyczy tylko notatki).
- Patch tagów idzie przy każdym fan-oucie zmienionej notatki (indeks przelicza tagi przy każdej zmianie treści), nie
  tylko gdy zbiór tagów się zmienił: jedna mała operacja `set` na notatkę, bez odczytu poprzedniego stanu.
- Pliki poza listą także w poprawkach: `feed.rs` (milisekundy, patch tagów).
- `#q3` bez podświetlenia (zrzut `p8dr-1440-note.png`) to nie reguła addonu: `markup.rs` rozpoznaje `#q3`, ale
  edytor zamienia `#tag` w atom tylko regułą wejścia na spacji (`lib/editor/input-rules.js`). `#q3` zakończone
  Enterem zostaje zwykłym tekstem, a serializer `tentaflow-richdoc` zapisuje go celowo jako `\#q3`, więc indeks go
  nie widzi. Wymaganie 7 dla P8d-F poniżej.

### Testy
- `./scripts/build.sh test -p tentaflow-addon-notes -j 4`: 170 ok (m.in. walidacja shella ze spec-walkiem,
  limity sekwencji, `every_key_the_sources_name_exists`, `every_editor_switch_starts_with_the_flush`).
- Nowe testy: `markup::tests::plain_text_keeps_only_what_a_reader_sees` (algorytm parsowania, jeden
  reprezentatywny przypadek) i `ui_workspace::tests::meta_row_parts_pass_the_fragment_check` (regresja z tego
  pakietu: `Match` w `ListAdd` menu notatki Core odrzucał jako `handler_limits`, przez co notatka się nie otwierała;
  natywny test nie może zbudować całego wiersza, bo `share_button` woła host).
- Poprawki: 171 testów ok; drugi przebieg Playwright (folder „Praca”, notatka z `#projekt ` i `#q3 ` wpisanymi ze
  spacją): wiersz meta pokazał `#q3` bez ponownego otwarcia, okno przeniesienia startowało od korzenia, po
  przeniesieniu od „Praca”, wiersz listy `Plan wdrożenia Q3 · 15.12.2026`, podgląd bez `&#32;`. Zrzut
  `p8dr2-1440-note.png` w tym samym katalogu.
- i18n: 20 nowych kluczy w pięciu językach (`notes.ctx.*`, `notes.meta.*`, `notes.phone.*`, `notes.links.draft_*`,
  `notes.links.toc_empty`), usunięte nieużywane `notes.links.toc`, `notes.links.properties`, `notes.workspace.note`.
- `release-fast` zbudowany, Playwright (Chromium, `TENTAFLOW_WWW_DIR` na bieżące `www` z P8d-F, izolowany katalog
  domowy, dwie notatki wpisane w edytorze). Zrzuty poza repozytorium:
  `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/shots/`
  (`p8dr-1440-empty.png`, `p8dr-1440-note.png`, `p8dr-1440-ctx-toc.png`, `p8dr-1440-ctx-info.png`,
  `p8dr-390-editor.png` - bieżący renderer, `p8dr-390-{editor,ctx,list}-sim.png` - z CSS symulującym wymagania 1-2
  poniżej). Tymczasowy spec, konfiguracja, baza i katalog domowy usunięte.
- Porównanie z N01 (1440x900): zgodne - tytuł, pod nim meta (autor, „Zapisano”, Udostępnij, ⋯), pinezka po prawej
  tytułu, pasek narzędzi pod meta, treść przewijana w edytorze, pasek stanu na dole, kontekst z zakładkami
  Powiązania / Spis treści / Info, wiersze listy 76 px z podglądem w 2 liniach. Różnice: brak obecności i projektu
  (N7), brak zakładki Graf w kontekście, brak daty w wierszu, stan zapisu powtórzony w pasku stanu edytora.
- Porównanie z N10 (390x844): z obecnym rendererem widać tylko pasek kart - strefa edytora ma wysokość 0, a
  przyciski telefonu i pasek trybów są ukryte (wymagania 1-2). Z symulacją: edytor na całą wysokość, pasek trybów
  na dole, „wróć” i kontekst działają, lista pełnoekranowa - układ jak N10, z różnicami z wymagań 3-5.

### Wymagania dla P8d-F (renderer)
1. **Zwinięty panel Splitu poniżej 720 px.** Globalne `@media (max-width: 720px)` układa poziomy Split w kolumnę
   z `flex: 0 0 auto` i `max-height: 45vh` dla panelu głównego - panel z edytorem ma wtedy wysokość 0 (zmierzone:
   `ws-ed-zone` h=0 przy `ws-work` h=720). Panel, którego zawartość jest ukryta (`hidden_unless`
   z pustym `data-responsive-shown`, `display: none`), powinien znikać, a widoczny brać całą wysokość
   (`flex: 1 1 auto`, bez `max-height`). Dotyczy `ws-split` (lista | główny) i `ws-work` (edytor | kontekst).
   Symulacja w teście: `.tf-split--horizontal > .tf-split__pane { flex: 1 1 auto; max-height: none }` +
   `.tf-split__pane:has(> [data-responsive-shown=""]) { display: none }`.
2. **`ResponsiveRule.hidden: false` musi cofać szerszą regułę `hidden: true`.** Dziś `hidden: false` nie generuje
   nic, więc elementy tylko telefonu (`ws-modebar`, `ws-tabbar-back`, `ws-tabbar-ctx`, `ws-ctx-phone`; reguły
   `u16::MAX → hidden: true` i `720 → hidden: false`) są niewidoczne wszędzie. Np. `display: revert-layer`
   / przywrócenie `display` kontenera w węższym `@container`.
3. **Sprite `tf-button` nie ma `i-arrow_left` ani `i-file_text`** (są w `/img/icons.svg` jako `icon-arrow-left`,
   `icon-file-text`): przyciski „wróć” są puste, a „Notatki” w pasku trybów bez ikony. Dotyczy też innych addonów
   używających tych nazw (`FileText` w wynikach wyszukiwania Notatek).
4. **Pasek trybów jak N10**: przycisk z ikoną nad etykietą (wariant `tf-button`), bo pięć etykiet w rzędzie przy
   390 px nie mieści się w całości (ostatni przycisk ucięty o kilka pikseli).
5. **Pasek kart na telefonie**: `ws-tabbar-tabs` zawija ikonę kontekstu do drugiej linii; pasek kart powinien się
   przewijać poziomo zamiast zawijać (albo addon pokaże na telefonie nagłówek N10 zamiast paska kart - do decyzji).
6. Rozważyć zdjęcie stanu zapisu z paska stanu edytora, skoro wiersz meta pokazuje `__ui.ed_status` (dziś dwa razy
   „Zapisano”).
7. **Tag kończony Enterem / wyjściem z akapitu.** Reguła `#tag` w `input-rules.js` działa tylko na spacji; `#q3` na
   końcu akapitu zostaje tekstem (`\#q3` w markdown) i nie jest tagiem dla indeksu. Do rozważenia konwersja przy
   Enter, blur i interpunkcji.
8. **Pozioma lista poza paskiem kart.** Nowa reguła `.tf-cluster:has(> .tf-list-wrapper > tf-list[horizontal])
   { flex-wrap: nowrap }` i styl kart (`border-bottom`, padding) obejmują każdą poziomą listę; addon owija listę tagów
   w osobny wiersz, żeby wiersz meta się zawijał. Chipy tagów mają przez to szerokie odstępy pozycji listy.

### Runda 3
**Spec (addon -> Core, `ADDON_WIRE_REV` bez zmian = 2):**
- `Button.icon_position` = klucz 10, `ButtonIconPosition` (`leading` = 0, `top` = 1, brak = `leading`).
- `DateTimeStyle::Compact = 4` (`compact`: dziś godzina, inaczej data).
- `ResponsiveRule.sheet` = klucz 11, istniejący `SheetDetent` (small/medium/large/full).
- Ścieżka P8s: `tokens.rs` / `value_format.rs` / `inline.rs`, `wire-numbers.lock` (dopisane `ButtonIconPosition.*`,
  `DateTimeStyle.Compact`), `gen_schema.py`, `gen-rust.sh`, `gen-csharp.sh`, wasm przebudowany buildem. Wektory
  złote `button_icon_top`, `text_datetime_compact`, `box_responsive_sheet` (Rust przez
  `TENTAFLOW_PRINT_DOTNET_GOLDEN=1`; C# `ButtonWithIconOnTopMatchesRust`, `ResponsiveSheetMatchesRust`; JS dwa testy
  w `ui-golden-vectors.test.js`). Katalog §1.3/§1.5/§6 i tabela enumów protokołu uzupełnione.
- Poza Notatkami: `icon_position: None` w literałach `Button` addonu `tentavision` (6 miejsc) - bez tego bundled
  addon się nie kompilował.

**Addon:**
- **Tagi w wierszu meta po ponownym otwarciu - naprawione.** Przyczyna: przy otwarciu meta brała `NoteDetail.tags`,
  czyli tylko tagi jawne, a fan-out wysyła wszystkie z indeksu (`#tag` z treści). Nowe `db::indexed_tags` (jedno
  zapytanie do `note_tags`) w `send_editor` i `send_meta`. Sprawdzone w nowej sesji: `#projekt #q3` od razu.
- **Pasek trybów (N10):** przyciski `icon_position: top`, każdy w komórce `grow` o szerokości bazowej 0 - pięć równych
  kolumn po 76 px przy 390 px (Chromium i WebKit), „Nowa” z odstępem od krawędzi.
- **Data w wierszu listy:** `DateTime { Compact }` (dziś `05:39`). Karty powiązań też.
- **Kontekst na telefonie jako arkusz:** `ws-ctx-frame` ma przy 720 px `hidden_unless` + `sheet: Medium`, strefa
  kontekstu to `{main, editor, ctx}` - notatka widoczna nad arkuszem.
- **Odstęp poziomy `ws-ctx-panel` na desktopie** (`padding-inline` Sm w stylu pudełka, zero poniżej 720 px, bo arkusz
  ma własny).
- **Nagłówek listy (N01):** „Notatki” + „+” (`ws-new-note`, primary) + przełącznik układu; widoki to `Sidebar`
  (`ws-views-nav`, pozycje `all/pinned/mine/shared/trash`) z licznikami `collection_count` w `InlineBadge`; nad listą
  „Wszystkie notatki 2” - tytuł zakresu (`Match` na `__ui.q.view`: widok, „Folder”, `#tag`) i licznik z tymi samymi
  warunkami co lista. Stan widoku to jedna mapa `__ui.q` (`view`, `trashed` i flaga widoku) zapisywana jednym krokiem,
  więc kroki widoków mieszczą się w limicie sekwencji (test limitu usunięty - przypadek przestał istnieć).
- **Nagłówek listy (N10):** tylko na telefonie przycisk zakresu „Wszystkie notatki” + licznik + szukaj + „+”; widoki,
  foldery i tagi w `ws-scopes` z `hidden_unless: __ui.ph_nav` (przycisk zakresu przełącza). Panel boczny na telefonie
  jest kolumną na całą szerokość.
- **Powiązania jako karty (N01):** najpierw „Linkują tutaj”, potem linki z notatki; karta = tytuł (otwiera), data
  compact i - dla linku przychodzącego - akapit z pierwszym `[[...]]` jako zwykły tekst (`wikilinks::link_snippet`,
  odczyt 4000 znaków treści w tym samym zapytaniu listy).
- **Zakładka „Graf” w kontekście:** `RelationGraph` sąsiedztwa notatki (linki w obie strony, podobne, encje; do 48
  sąsiadów) zbudowany z danych, które panel już czyta - bez dodatkowego zapytania, więc mieści się w jednej klatce.
  Klik węzła (`ctx_graph_pick`, lane `latest`) sprawdza dostęp do notatki i pokazuje pod grafem jej tytuł i
  „Otwórz notatkę”; encja czyści wybór.
- **Nagłówek edytora N10:** na telefonie zamiast paska kart: „wróć”, tytuł aktywnej notatki z kolekcji i stan zapisu,
  ikona kontekstu. Pasek kart tylko na desktopie (`ws-tabbar-strip`).
- E2E: `notes-folders-trash.spec.js` (`view`) i `addon-action-budget.spec.js` klikają pozycje `ws-views-nav`.
- i18n: `notes.ctx.graph`, `notes.list.{title,all,folder}`, `notes.phone.scopes` w pięciu językach.

**Testy:** `tentaflow-sdk-spec` 710 + golden 6 ok, `tentaflow-protocol-wasm --lib` ok, C# 103 ok,
`tentaflow-addon-notes` 170 ok, `release-fast` exit 0. `npm test`: 707 testów, 8 niepowodzeń = baza (refusal codes +
7 plików rendererów na imporcie `api-binary-shim.js`); `Button icon_position projects its enum name` i nowy test
`DateTimeStyle compact and ResponsiveRule sheet` przechodzą. Playwright (świeża baza, dwie notatki połączone
`[[...]]`) w Chromium i WebKit przy 1440 i 390; zrzuty w
`/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/p8dr3/`
(`{chromium,webkit}-1440-{list,note,graph}.png`, `{chromium,webkit}-390-{editor,ctx,list,scopes}.png`,
`chromium-{1440-plan,390-plan-ctx}.png`). Serwer, baza i katalog domowy usunięte.

**Wymagania dla P8d-F (runda 3):**
1. **Arkusz kontekstu nad paskiem trybów** (decyzja PM): dziś `position: fixed` od dołu zakrywa `ws-modebar`;
   arkusz musi kończyć się nad nim.
2. **`Sidebar` w panelu addonu:** (a) `InlineBadge` przychodzi z wasm jako lista par kluczy, nie obiekt, więc
   `badgeSource` zwraca null i liczniki widoków się nie rysują; (b) etykieta aktywnej pozycji ma kolor tła
   (`rgb(99,102,241)` na `rgb(99,102,241)`) - „Wszystkie” niewidoczne; (c) `iconSvg` nie zamienia `_` na `-`
   (`#i-file_text`), jak `safeIconName` w `tf-*`.
3. **Zakładki kontekstu:** cztery (Powiązania / Spis treści / Graf / Info) nie mieszczą się w 34-36% przy 1440 -
   „Info” za strzałką przewijania; N01 ma je w jednym rzędzie (ciaśniejsze `Underlined` + `density: compact`).

**Poprawki po rundzie 3 (addon):**
- `meta_fragment`: stan zapisu `ws-meta-save` w `desktop_group("ws-meta-save-box")` (ukryty przy 720), bo telefon
  pokazuje „Zapisano” w nagłówku edytora (`ws-phone-ed-save`). Pomiar 390 (Chromium, WebKit): widoczny tylko
  `ws-phone-ed-save`.
- Puste sekcje „Tagi” i „Foldery”: zamiast dużego `EmptyState` jeden wiersz wyciszonego tekstu (`empty_hint`,
  widoczny tylko przy `collection_count == 0`; `ws-tags-empty`, `ws-folders-empty`), jak N01. Nowy klucz
  `notes.folders.empty` w pięciu językach. Przy 1440 lista zaczyna się zaraz pod sekcjami; po dodaniu `#tag`
  podpowiedź znika.
- `tentaflow-addon-notes` 170 ok, `release-fast` exit 0; zrzuty `q-{chromium,webkit}-{1440-empty,1440-note,390-editor}.png`
  w tym samym katalogu scratchpad.

## P8e-R - wynik

### Zrobione
- **Zakładka Historia** (`ui_links.rs`): `CTX_TAB_HISTORY = "history"`, panel `ws-ctx-pane-history` z
  `DocHistory` `ws-ctx-history` (`doc_path` = `ed.doc`, ten sam `{note_id, handle}` co edytor; `version_path` =
  `__ui.ed_version.<note_id>`). Ścieżka jest per notatka, bo id wersji należy do dokumentu jednej notatki; po
  przełączeniu karty edytor nie dostaje wersji innej notatki.
- **Tylko dla piszących** (decyzja właściciela): Historia jest wtedy, gdy uchwyt pokoju edytora jest `Write`
  (`can_write && !trashed`, to samo `writable`, z którym otwierany jest pokój). Od 21 grudnia 2026
  panel ma jeden pasek `ws-ctx-tabs`. Pole `TabItem.visible_when` śledzi dostęp aktywnej części
  edytora. Przy zmianie roli SDK dodaje lub usuwa wyłącznie kartę Historia. Czytelnik z zapamiętanym
  wyborem `history` widzi Powiązania. Core sprawdza dostęp przez uchwyt.
- **`RichEditor.version_path`** (13) = ta sama ścieżka `__ui.ed_version.<note_id>`, ustawiana tylko przy
  `writable`.
- **Szerokość edytora przy zamkniętym panelu kontekstu**: obejście w addonie (`__ui.ctx_width` = 100%,
  `__ui.ctx_width_open`, strzeżone kroki otwierania/zamykania, `max_primary` 8192) zostało usunięte po poprawce
  renderera `Split` (P8d-F: panel z ukrytym sąsiadem wypełnia cały podział). Przełączniki znów są zwykłym
  `Toggle` `__ui.ctx_open`; `ui_workspace.rs` w tym miejscu jest jak przed P8e-R.
- **sdk-showcase**: 0x0614 usunięte z `RENDERER_NOT_IMPLEMENTED` (P8e-H dostarczył renderer; `KNOWN_MISSING` w
  `component-registry-completeness.test.js` już go nie ma). Próbka powstaje z generatora katalogu, bez osobnego wpisu.
- i18n: `notes.ctx.history` (Historia / History / Verlauf / Historial / Historique).

- **Osobne ciało panelu dla każdego paska kart** (błąd znaleziony w przeglądarce): oba paski miały
  `content_slot = ws-ctx-body`, a slot wiąże się z jednym hostem (pierwszym, czyli paskiem z Historią). U
  czytelnika ten pasek jest ukryty, więc panel był pusty. Teraz pasek bez Historii ma `ws-ctx-body-read`;
  `send_ctx_body` wypełnia slot paska pokazanego dla notatki i czyści drugi (`ws-ctx-none`), bo oba fragmenty mają
  te same id komponentów. Błąd panelu idzie do obu slotów (`ws-ctx-error`, `ws-ctx-error-read`), bo addon nie wie,
  który pasek jest widoczny.
- **Kolejność kart jak w N08:** Historia jest pierwsza (Historia / Powiązania / Spis treści / Graf / Info);
  domyślna karta nadal Powiązania.

### Testy i stan
- `tentaflow-addon-notes` 170 ok, `tentaflow-addon-sdk-showcase` 10 ok (końcowy kod), `release-fast` exit 0.
- Przeglądarka, port 18991, Chromium i WebKit, świeża baza, właściciel admin + czytelnik `histb` (udostępnienie
  do odczytu):
  - właściciel 1440 i 390: pasek `ws-ctx-tabs` z Historią, `ws-ctx-pane-history` widoczny po kliknięciu, panel
    `DocHistory` z renderera P8e-H („Oznacz wersję”, „Nie ma jeszcze wersji...”);
  - czytelnik przy szerokości 1440 i 390 widzi pasek bez Historii, panel Powiązań wypełniony, brak
    `ws-ctx-pane-history`;
  - szerokość edytora bez obejścia (renderer `Split` P8d-F): otwarty panel 561 px, zamknięty 876 px (= cały
    wiersz `ws-note-pane`), po ponownym otwarciu 561 px.
- Porównanie z N08: kolejność kart i nagłówek Historii („Oznacz wersję”, strzałki „wersje”) zgodne; oś wersji,
  porównanie i przywracanie to P8e-H/P8e-C (w świeżej notatce brak wersji). Na telefonie N08 pokazuje porównanie
  wersji w strefie edytora; u nas Historia jest w arkuszu kontekstu, wybór wersji trafia do edytora przez
  `version_path`.
- **Uwagi PM po odbiorze:**
  - Podwójna notatka u czytelnika (`h-webkit-1440-reader.png`: dwa wiersze, liczniki 2) to był mój układ
    testu, nie błąd kodu: przebieg WebKit użył bazy po przebiegu Chromium, więc właściciel miał dwie notatki
    „Historia testowa”, obie udostępnione (u właściciela w tym przebiegu też Wszystkie 2 / Moje 2; Chromium
    pokazywał 1). Kod: widoczność jest przez `EXISTS (SELECT 1 FROM note_shares ...)` (`db.rs`
    `acl_read_clause`, `feed.rs`), klucz `note_shares` to `(note_id, subject_type, subject_id)`, a pozycje
    kolekcji mają klucz id notatki. Sprawdzone w przeglądarce: każda przeglądarka ma teraz własną świeżą bazę, a
    notatka trafia do czytelnika dwoma udziałami (użytkownik + cała organizacja, przełącznik
    `share-org-toggle` włączony): Chromium i WebKit pokazują jeden wiersz oraz Wszystkie 1 / Udostępnione mi 1.
  - Odstęp pod kartami: wcześniej host każdego panelu zaczynał się 1 px pod paskiem kart; Historia wyglądała na
    odsuniętą tylko dzięki wewnętrznemu wcięciu przycisku „Oznacz wersję” (9 px), a etykieta „LINKUJĄ TUTAJ”
    i komunikat właściciela stały tuż pod kartami. `ws-ctx-panel` ma teraz górne wcięcie `Sm` (także w regule
    telefonu, gdzie boki zostają 0). Pomiar w Chromium i WebKit, 1440 i 390: każdy panel (Powiązania właściciela
    i czytelnika, Historia) zaczyna się 9 px pod paskiem kart.
  - Po poprawkach: `tentaflow-addon-notes` 170 ok, `release-fast` exit 0.
- **Zajawka listy z twardym złamaniem** (z kontroli na żywo): markdown zapisuje twarde złamanie jako `\` na końcu
  wiersza, a `markup::inline_text` przepuszczał samotny `\` dosłownie („Po pustym akapicie\ po dwóch
  złamaniach”). Teraz `\` kończący wiersz jest pomijany, a złamanie zostaje odstępem (wiersze `plain_text` i tak
  kończy `\n`, który `note_preview` zwija do spacji). To jedno miejsce dla zajawki listy i fragmentu w kartach
  Powiązań. Escape'y (`\*`), encje (`&#32;`, `&amp;`) i `\` w środku wiersza (dosłowny w CommonMark) były już
  obsłużone. Przypadek dopisany do istniejącego testu regresji `plain_text_keeps_only_what_a_reader_sees`;
  `tentaflow-addon-notes` 170 ok.
- Zrzuty: `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/p8dr3/`
  `h-{chromium,webkit}-{1440-owner,1440-history,1440-closed,1440-reader,390-owner,390-reader}.png`, mockup
  `mock-n08-{1440,390}.png`. Serwer zatrzymany, baza i katalog domowy usunięte.

## P8d-D - wynik

### Poprawki po odbiorze P8d-F

- **(a) Pasek narzędzi edytora przy 1440:** rząd składa grupy o najniższym priorytecie do "Więcej" (jak N02:
  najpierw listy, potem link / obraz / tabela), aż się zmieści; `ResizeObserver` na pasku, `fit()` w
  `lib/editor/toolbar.js`. Złożone grupy pojawiają się na początku menu "Więcej" (listy z zaznaczeniem aktywnej,
  link, obraz, tabela 3x3, a w tabeli jej operacje). Pomiar 1440 (Chromium i WebKit): pasek 561 px, `scrollWidth`
  561, złożone tylko listy, ikona tabeli i "..." widoczne.
- **(b) Podwójne "Zapisano" na telefonie:** wymaga zmiany w addonie. Stan zapisu w wierszu meta to
  `save_state("ws-meta-save")` w `meta_fragment` (`ui_workspace.rs`), a w nagłówku telefonu `ws-phone-ed-save`.
  Proponowana zmiana P8d-R: `ResponsiveRule::at(PHONE_MAX_PX)` z `hidden: Some(true)` na `ws-meta-save`.
  Ukrycie po stronie renderera wymagałoby selektora na id komponentu addonu w CSS dashboardu - celowo nie robione.

### Pasek połączenia (N09)

- `connection-overlay.js`: `init()` montuje pasek `.conn-bar` (`role=status`) zamiast pełnoekranowej karty z
  `app-blurred`. Pasek: ikona przyczyny (przekreślony sygnał albo host), tytuł + opis przyczyny (te same klucze
  `connection.title_*` / `desc_*`), odliczanie "próba N · kolejna za X s" (1 Hz, tylko gdy ponowienie jest
  zaplanowane), "Połącz teraz" (`ApiBinary.reconnectNow`) i "Przeładuj". Na telefonie opis znika, przyczyna jest w
  pierwszym wierszu, odliczanie i przyciski w drugim.
- Pasek nie zasłania aplikacji: jego wysokość trafia do `--tf-conn-bar-h`, a `style.css` odejmuje ją od `.app`,
  `.main` i szuflady menu na telefonie (domyślnie 0, więc bez zmian, gdy połączenie jest).
- `createConnectionOverlay()` (karty Code Studio G01 i TentaNas) bez zmian. Usunięte: `.app-blurred`, `.conn-keep`
  oraz nieużywane klucze `connection.heading_*`, `keep_*`, `log_*` (we wszystkich pięciu językach); "Połącz teraz" i
  "Przeładuj" w pięciu językach. `tests/e2e/addon-ordering.spec.js` czeka teraz na ukrycie `.conn-bar`.
- **Ryzyko "akcje bez połączenia":** w czasie zaplanowanego ponowienia `ApiBinary` odrzuca każde żądanie od razu
  (`offline: reconnect in progress`, zmierzone w przeglądarce: 1 s), w czasie próby połączenia czeka na nią albo na
  limit. Flow Builder (`_reportSaveProblem`, szkic zostaje brudny), Projekty (`showError` w kreatorze) i Ustawienia
  (toast `settings.save_error`) pokazują błąd; sprawdzone w Chromium na Ustawieniach: toast "Błąd zapisu: offline:
  reconnect in progress". Nic nie ginie po cichu. Tekst błędu transportu jest po angielsku (istniejący komunikat
  shimu, nie zmieniany).

### Czcionki

- `www/fonts/manrope/` (Manrope 4.505, Google Fonts `ofl/manrope/Manrope[wght].ttf`, commit
  `b31870aff700ab7a1d74fa0c6887d95beb9e0037`) i `www/fonts/jetbrains-mono/` (JetBrains Mono 2.304, release
  `v2.304`, `fonts/variable/JetBrainsMono[wght].ttf`), oba zmienne (`wght` 200-800 / 100-800), woff2 na podzbiór
  pisma (`fontTools.subset` 4.60.2, zakresy `unicode-range` jak w Google Fonts css2: latin, latin-ext, cyrillic,
  greek, vietnamese, dla JetBrains Mono także cyrillic-ext). Licencje OFL 1.1 z upstreamu w `<rodzina>/OFL.txt`.
  Repo nie ma wspólnego pliku wersji vendorów (tylko `js/vendor/editor/VERSIONS.json` edytora), więc wersje,
  źródła i SHA-256 plików źródłowych są w `www/fonts/VERSIONS.json`.
- `www/fonts/fonts.css`: `@font-face` z `font-display: swap` i `unicode-range`. Google Fonts usunięte z siedmiu
  miejsc: `index.html`, `translator-harness.html`, `component-demo.html`, okno eksportu PDF w
  `benchmark-studio.js`, dwa fixture'y `js/modules/__fixtures__/*-demo.html` (wszystkie linkują teraz
  `/fonts/fonts.css`) oraz opis w `design/foundations/typography.md` (sekcja o self-hostingu przepisana).
- CSP w `server.rs`: `font-src 'self' data:` dopisane do nagłówka stron HTML.

### Sprawdzenie

- `npm test`: 707 / 699 / 8 - te same 8 niepowodzeń bazy. `tf-rich-editor.test.js` przechodzi (środowisko testów
  nie ma `ResizeObserver`; pasek zostaje wtedy cały).
- Playwright (świeża baza, notatka z 40 akapitami), Chromium i WebKit, wynik identyczny: 0 żądań do
  `fonts.googleapis.com` / `fonts.gstatic.com`; `document.fonts` ma wczytane Manrope i JetBrains Mono; Chromium
  pobrało `/fonts/fonts.css`, `manrope-latin`, `manrope-latin-ext`, `jetbrains-mono-latin` (WebKit nie raportuje
  żądań obsłużonych przez service workera, czcionki wczytane). Po zatrzymaniu węzła pasek u góry: 1440 - wysokość
  41 px, `.app` od 41 px, bez rozmycia i bez karty; 390 - 62 px, `.app` 62-844. Pisanie w notatce przy pokazanym
  pasku działa (tekst w dokumencie, komunikat edytora "Brak połączenia. Pisz dalej..."), po restarcie węzła pasek
  znika, a tekst jest zapisany ("Zapisano"). Zrzuty w
  `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/`
  (`d-{chromium,webkit}-1440-{online,offline}.png`, `d-{chromium,webkit}-390-offline.png`,
  `d-chromium-settings-offline.png`).
- `./scripts/build.sh --profile release-fast -j 4`: exit 0 (pierwsza próba padła na cudzym, niedokończonym kodzie
  `collab/`, druga po zwolnieniu slotu przeszła). Nowa binarka: nagłówek strony to `frame-ancestors 'none'; base-uri
  'self'; object-src 'none'; img-src 'self' data: blob:; font-src 'self' data:`, `/fonts/...woff2` zwraca 200
  `font/woff2`. Chromium i WebKit: 0 żądań do Google Fonts, Manrope i JetBrains Mono wczytane, 0 naruszeń CSP
  (`securitypolicyviolation`). Serwer, baza i pliki stanu harnessu usunięte.

## P8c - wynik

Dyktowanie w edytorze (A.6.5, J14, makieta N03) po stronie przeglądarki, plus dwie poprawki dodatkowe:
(a) podświetlenie nawigacji dla aplikacji addonów i (b) przetłumaczony błąd offline.

### Co powstało

- `www/js/lib/editor/dictation.js` (nowy): `DictationSession` i wtyczka `dictationPlugin`.
  - Mikrofon przez `openMicSource` z `mic-capture.js`, VAD w oknach 50 ms (progi z `MIC_DEFAULTS`).
  - Każda wypowiedź to WAV 16 kHz: `uploadAddonFile` (source `audio_capture`, `collabHandle`), potem ramka
    `{kind:'transcribe', uploadRef, seq, final}` przez `entry.request` i odpowiedź `transcript`.
  - Hipoteza częściowa to rosnące nagranie wysłane ponownie co 2 s (jedna w locie, najwyżej 28 na minutę, żeby
    finały zmieściły się w limicie Core 40/min). Pokazana jest jako dekoracja przy znaczniku, nigdy jako treść
    dokumentu.
  - Znacznik wstawiania to relatywna pozycja Yjs z miejsca kursora przy starcie. Tekst trafia tam, a nie do kursora
    użytkownika, więc pisanie w trakcie dyktowania niczego nie nadpisuje.
  - Finały są wstawiane ściśle w kolejności wypowiedzi, niezależnie od kolejności odpowiedzi Core. Powtórzona
    odpowiedź jest ignorowana.
  - Komendy głosowe (koniec wypowiedzi albo cała wypowiedź) uruchamiają komendy edytora przy znaczniku:
    nowa linia, nowy akapit, nagłówek, lista, zakończ dyktowanie. Zaznaczenie użytkownika zostaje bez zmian.
  - "Cofnij zdanie" usuwa ostatnie zdanie przed znacznikiem, a gdy go tam nie ma, ostatnie jego wystąpienie
    w notatce; inaczej pokazuje toast "Tego zdania nie ma już w notatce."
  - Wstawienie przed słowem dodaje spację po tekście.
  - Komenda, której odpowiedź przyszła po "Zakończ", wykonuje się, ale nie przywraca panelu. Ten błąd znalazł
    przebieg w WebKit i jest poprawiony.
- `www/js/lib/editor/dictation-dock.js` (nowy): panel N03 zbudowany z `tf-button` i `tf-chip`.
  - Okrągły mikrofon z pierścieniem poziomu, stan i czas, przebieg na canvasie, akcje "Cofnij zdanie" / "Pauza"
    (albo "Wznów") / "Zakończ" (oraz Esc).
  - Wiersz "Powiedz" z komendami; rozpoznana komenda się podświetla.
  - Pigułka "Nagranie nie jest zapisywane". Makieta pisze "Transkrypcja lokalna", ale alias `notes-stt` może
    wskazywać dostawcę zdalnego, więc obietnica "lokalnie" byłaby nieprawdziwa. Pigułkę "Polski" pominąłem, bo
    Core nie przekazuje języka (patrz niżej).
  - Stan "Brak dostępu do mikrofonu" ma przyciski "Zamknij" i "Spróbuj ponownie".
- `toolbar.js`: grupa mikrofonu przed "więcej", widoczna tylko gdy renderer ustawił atrybut `dictation`
  (addon: `writable && stt_bound`) i notatka jest edytowalna; w trakcie sesji ma czerwoną kropkę i
  `aria-pressed`.
- `tf-rich-editor.js`: sesja na kliknięcie mikrofonu.
  - Sesja kończy się przy przejściu do trybu czytania lub źródła, przy notatce tylko do odczytu i przy odebraniu
    atrybutu. Zmiana notatki lub teardown ją porzucają (`dispose`).
  - Esc kończy sesję, o ile wcześniej nie przejęło go menu.
  - Błędy z Core (`denied`, `rate_limited`, `failed`, `not_found`, oraz `unsent`, gdy nie ma połączenia) idą do
    toastów i każdy jest zgłaszany raz na sesję.
- `controls.css`: panel, znacznik z hipotezą (szara kursywa) i mrugającą karetką, wygaszane podświetlenie
  wstawionego zdania, kropka mikrofonu i `prefers-reduced-motion`.
  - Wąski obszar (kontener panelu ≤ 700 px): akcje tylko ikonami.
  - Telefon: nieprzezroczysty pasek nad zadokowanym paskiem narzędzi i klawiaturą.
- `index.html`: symbol `i-mic-off`. i18n: 29 kluczy `sdk_runtime.rich_editor_dictation_*` w 5 językach;
  parytet kluczy sprawdzony, bez pauzy.
- Test (reguła 10): `js/lib/editor/dictation.test.js`, jeden przypadek C.5 - odpowiedzi w odwrotnej kolejności
  i powtórzone wstawiają się raz, w kolejności wypowiedzi.

### (a) i (b)

- (a) `Router.highlightNav(id, params)` to jedna reguła podświetlenia, której używają `navigate` oraz
  `App.highlightCurrentAppItem`. `addon-app` podświetla wpis `addon-app:<addonId>`, a gdy go nie ma, nie zmienia
  niczego (wcześniej wygrywało "Wszystkie aplikacje"). Usunięte zostały ręczne ustawienia `active` w `openApp`
  i po `Router.init`.
  - Chromium i WebKit: po otwarciu Notatek aktywne jest "Notatki"; po przeładowaniu na
    `#/addon-app?addonId=...` nadal "Notatki"; na `#/apps-home` - "Wszystkie aplikacje".
- (b) Odrzucenie żądania bez połączenia (`api-binary-shim.js`, kod `Disconnected`) ma tekst
  `connection.request_offline` w 5 językach. To jedno miejsce, z którego ten błąd trafia do wszystkich ekranów.
  - Chromium: toast Ustawień to "Błąd zapisu: brak połączenia z węzłem, spróbuj ponownie po jego powrocie".
  - Przy okazji: stos toastów (`compat.css`) chował się pod paskiem offline z P8d-D; teraz zaczyna się pod nim
    (`--tf-conn-bar-h`).

### Sprawdzenie

- `npm test`: 708 / 700 / 8 - te same 8 niepowodzeń bazy plus nowy test.
- Prawdziwe E2E dyktowania na tym Macu: wdrożony silnik `mlx-whisper` (embedded) z modelem
  `mlx-community/whisper-large-v3-turbo-4bit` z lokalnego cache HF, alias `notes-stt` podpięty, addon z
  uprawnieniami `stt` i `audio.capture`.
  - Przeglądarka testowa nie może tu przechwycić mikrofonu: `getUserMedia` wisi w Chromium headless i headed, także
    z fałszywym urządzeniem (TCC macOS). Dlatego podmienione jest tylko źródło dźwięku: strumień odtwarzający
    nagranie mowy po polsku (`say -v Zosia`, 18 s, trzy wypowiedzi z pauzami). Wszystko dalej jest prawdziwe:
    worklet, VAD, WAV, upload, Transcribe, STT w Core, wstawienie.
  - Wynik w Chromium i WebKit, 1440 i 390: stany Słucha → Rozpoznaje → Komenda; hipoteza przy znaczniku; dwa finały
    wstawione w kolejności; "Nowy akapit" rozpoznany jako komenda (dwa akapity, bez pustego); po "Zakończ" panel
    znika, gdy przyjdzie ostatnia odpowiedź.
  - Pierwsza odpowiedź przyszła po ok. 10 s (ładowanie modelu), kolejne po kilka sekund.
- C.5 w przeglądarce: w trakcie rozpoznawania użytkownik dopisał "Uwaga " na początku linii; wynik to
  `<p>Uwaga Wstęp: The meeting will be in the morning.</p><p>You need to prepare for the next year.</p>`.
  Nic nie zostało nadpisane ani zdublowane.
- Stan bez mikrofonu: Chromium 1440, WebKit 1440 i 390. "Spróbuj ponownie" pyta ponownie, "Zamknij" chowa panel.
- Zrzuty w `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/`:
  `p8c-{chromium,webkit}-{1440,390}-{listening,hypo,before-stop,after}.png`,
  `p8c-{chromium,webkit}-1440-denied.png`, `p8c-webkit-390-denied.png`, makieta `mock-n03-{1440,390}.png`.
- Bez buildu: zmiany są tylko w `www/`, a harness serwował front z dysku (`TENTAFLOW_WWW_DIR`). Binarka osadza
  `www/`, więc następny build Core je zabierze. Środowisko testowe (serwer, baza, link do modelu) usunięte.

### Do decyzji (strona Core, poza moim zakresem)

- **Język transkrypcji.** `collab_exports.rs::transcribe` wysyła `language: None`. MLX Whisper na polskim nagraniu
  zwraca angielskie tłumaczenie ("Spotkanie zespołu odbędzie się w czwartek" → "The meeting will be in the
  morning"). Propozycja: Core bierze język z locale użytkownika (albo pole `language` w ramce `Transcribe`)
  i ustawia zadanie na transkrypcję. Po tej zmianie warto dodać pigułkę języka z N03.
- **`collab.dictated` / origin `dictated`.** Wstawienie jest zwykłą lokalną zmianą Yjs przy znaczniku, nie
  `InsertMarkdown dictated` (to wstawia tylko przed blokami najwyższego poziomu, więc nie trafiłoby w środek
  akapitu). Propozycja: Core emituje `collab.dictated` przy udanym finalnym `Transcript`.
- **Przepustowość.** Odpowiedzi idą jedna po drugiej (częściowa i finalna jednego uchwytu czekają na siebie).
  Przy długim dyktowaniu finały mogą się spóźniać o kilka sekund. Rozważyć osobną kolejkę dla `final=true`.
- Nadal otwarte z P8d-F (b): podwójne "Zapisano" na telefonie wymaga zmiany w addonie (`ws-meta-save` ukryte
  poniżej `PHONE_MAX_PX`), zgłoszone wcześniej.

## P8e-F - wynik

Zakres: stopka podpowiedzi w menu `/` i `[[`, uchwyty tabeli, szerokość i podpis obrazu, karta wysyłania,
podział źródło/podgląd, pasek stanu. Zmiany tylko w `tentaflow-core/www/` (bez Core, bez addonów).

### Pliki

- `js/components/tf-menu.js` - slot `footer` (wiersz podpowiedzi, ukryty, gdy pusty).
- `js/lib/editor/suggest.js`, `slash-menu.js`, `wikilinks.js` - stopka `↑↓ wybierz · Enter wstaw · Esc zamknij`
  z `<kbd>`, teksty z i18n.
- `js/lib/editor/table-handles.js` (nowy) - nakładka poza dokumentem: paski kolumn i wierszy, przyciski "+",
  menu (wstaw lewo/prawo/powyżej/poniżej, wyrównanie kolumny z zaznaczeniem bieżącego, usuń kolumnę/wiersz/tabelę),
  przeciąganie przez `moveTableRow`/`moveTableColumn` ze wskaźnikiem upuszczenia, Alt+strzałka na pasku.
  Wiersz nagłówka nie jest przenoszony (pasek stały, upuszczenie nad nim zatrzymuje się na indeksie 1,
  "wstaw powyżej" i "usuń wiersz" wyłączone). Szerokości kolumn - brak, zgodnie z zakresem.
- `js/lib/editor/node-views.js`, `schema.js` - obraz: uchwyty po bokach, etykieta "600 px", podgląd na żywo
  i jedna zmiana przy `pointerup` (120-760, krok 10, ograniczone szerokością kolumny), strzałki na uchwycie;
  podpis = atrybut `title`, renderowany jako `figcaption` (edycja w miejscu, Enter zatwierdza, Esc cofa).
- `js/lib/addon-files.js` - `uploadAddonFile` przyjmuje `AbortSignal` (zamiast `aborted()`), postęp podaje
  numer kawałka i ich liczbę; wywołujący (`specialized-audio-capture-renderer.js`, `form-file-color-renderer.js`)
  przepięci na `AbortController`.
- `js/lib/editor/images.js`, `index.html` (`i-upload`) - karta wysyłania: przyciemniony podgląd, nazwa,
  procent, "Wysyłanie · 1,8 MB · kawałek 2 z 4", `tf-progress-bar`, Anuluj (przerywa przez sygnał, nie wstawia
  obrazu); zamknięcie edytora przerywa wszystkie wysyłki.
- `js/lib/collab/doc-store.js` - `versionHead`: `list_versions` przy każdym Join (seq 0, bez slotu zadania,
  odpowiedź traktowana jak push), ramka `versions` aktualizuje głowę.
- `js/components/tf-code-editor.js` - `markLines()` (podświetlenie bloku), `scrollLine` (ułamkowa linia),
  zdarzenie `scroll-change`.
- `js/lib/editor/source-preview.js` (nowy) - podgląd z `PreviewMarkdown` (ramka 28): debounce 400 ms,
  minimalny odstęp 1 s, po `rate_limited` przerwa 3 s, jedno żądanie naraz; komunikaty `too_large`,
  błąd i offline. `block_lines` służą do podświetlenia aktywnego bloku po obu stronach, kliknięcia
  w podglądzie (przejście do linii) i synchronizacji przewijania w obie strony.
- `js/components/tf-rich-editor.js` - podział, gdy szerokość edytora > 900 px (ResizeObserver), pasek stanu
  "306 słów · 2 min czytania · Wersja 8" (słowa/200, min. 1, liczba mnoga przez i18n; wersja ukryta przy
  `head = 0`), podpięcie uchwytów tabeli.
- `css/controls.css` - style stopki menu, uchwytów tabeli, obrazu, karty wysyłania, podziału i paska stanu
  (czas czytania i wersja chowane w kontenerze < 440 px).
- `i18n/*.json` - 25 nowych kluczy `sdk_runtime.rich_editor_*` we wszystkich pięciu językach (199 kluczy
  `sdk_runtime` w każdym).
- Testy: bez nowych. `collab-client.test.js` i `note-media.test.js` - pomocnik `take()` pomija `list_versions`
  tak jak `presence` (te testy sprawdzają synchronizację, zapytanie o wersje idzie obok).

### Weryfikacja

- `npm test`: 708 testów, 8 porażek = baseline (7 plików `sdk-runtime/*-renderer` + kody odmów TentaNas).
  Po drodze złapane i naprawione dwie regresje: uchwyty tabeli używały globalnego `addEventListener`
  (teraz okno dokumentu edytora) oraz `list_versions` zjadało numer zadania.
- Prawdziwa binarka Core (port 18977), Chromium i WebKit, 1440 i 390, porównanie z n02:
  - stopka menu `/` i `[[` ze skrótami;
  - menu kolumny/wiersza (pozycje nagłówka wyłączone), przeciąganie wiersza i kolumny, Alt+strzałka
    (fokus zostaje na pasku), "+" dodaje wiersz i kolumnę;
  - karta wysyłania z postępem i kawałkami, anulowanie usuwa kartę bez wstawienia obrazu;
  - obraz: przeciągnięcie uchwytu zapisuje jedną zmianę szerokości, podpis zapisany jako `title`;
  - podział: podgląd z prawdziwego handlera `PreviewMarkdown`, podświetlenie aktywnego bloku po obu
    stronach, przewijanie zsynchronizowane, podgląd nadąża za pisaniem;
  - pasek stanu: "453 słowa · 2 min czytania".
- Naprawione po kontroli wizualnej: na 390 w WebKit prawy uchwyt obrazu wisiał poza obrazem pod klasycznym
  paskiem przewijania (kliknięcie trafiało w przewijany kontener, szerokość się nie zapisywała) - uchwyty
  są teraz wewnątrz obrazu; ramka zaznaczenia przylega do obrazu także wtedy, gdy podpis jest szerszy.
- Zrzuty: `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/p8ef-{chromium,webkit}-{1440,390}-*.png`.
  Środowisko testowe (serwer, baza) usunięte.

### Uwagi i sprawy do Core / addonu

- **Podział przy 1440.** Próg dotyczy szerokości edytora, nie okna. Przy 1440 z listą notatek i panelem
  kontekstu edytor ma 561-753 px, więc podział pojawia się dopiero na szerszym ekranie (sprawdzone przy 1920,
  edytor 1060 px). Ukrycie panelu kontekstu zostawia w układzie `workspace` addonu puste pole zamiast
  poszerzyć edytor - do poprawy po stronie addonu.
- **TTL niepotwierdzonych kawałków istnieje**: `addon/files/store.rs`, `STAGING_TTL_MS` = 1 h
  (`expire_pending` usuwa porzucone częściowe wysyłki, `sweep_staging` przeterminowane pliki).
- **Błąd Core: anulowane wysyłki blokują limit.** Anulowana wysyłka trzyma slot `MAX_PENDING_PER_INSTANCE` (8)
  aż do TTL, a protokół nie ma ramki zwolnienia. Po 8 anulowaniach każda nowa wysyłka dostaje
  `file_quota_exceeded` na kawałku 0 przez godzinę (odtworzone dwa razy). Propozycja: ramka abort/release
  dla `upload_id` albo zwalnianie slotu przy zamknięciu połączenia.
- **Środowisko**: `sync/storage_monitor.rs` przy krytycznym zapełnieniu dysku (tu 97%) odrzuca replikowane
  bloby > 1 MiB, więc obraz 1,9 MB nie mógł się zatwierdzić; pełna wysyłka testowana obrazem 890 KB.
- Wersja w pasku stanu jest ukryta dla nowej notatki (`head = 0`); Core odpowiada na `list_versions`.
- Nadal otwarte z P8d-F (b): podwójne "Zapisano" na telefonie wymaga zmiany w addonie.

## P8e-C - wynik

Historia wersji po stronie Core (ramki 24-31 z P8s), plus trzy poprawki zgłoszone przez P8c i P8e-F.

### Sonda: migawka Yjs czy markdown

Wybrana jest **migawka Yjs** (`yrs::Snapshot`, `encode_v1`). Sonda (tymczasowy test, usunięty) karmiła dwa dokumenty
tymi samymi aktualizacjami: 5 z Yjs 13.6.33 (`editor-vendor.js`, w tym formatowanie i usunięty akapit) oraz 2 z yrs
(wstawienie i usunięcie w jednej transakcji). Migawki brane z żywego dokumentu z GC, a stan odtwarzany przez
`encode_state_from_snapshot` z dokumentu `skip_gc`. Dla wszystkich 7 migawek świeży dokument pokazał dokładnie
zapisany tytuł i treść, a migawka przeszła `encode_v1`/`decode_v1` bez zmian. Dokument z GC zwraca `Err(Gc)`,
dlatego stan wersji zawsze odtwarzany jest z porcji `note_updates` w dokumencie `skip_gc`. Wariant markdown nie
był potrzebny: migawka ma kilkadziesiąt bajtów zamiast kopii tekstu i daje dokładny stan Yjs (formatowanie,
podpis obrazu), nie przybliżenie przez markdown.

### Co powstało

- `collab/versions.rs` (nowy): zapis, lista, stan i podgląd wersji. Id wersji = `fields_digest(
  ["tentaflow.collab.version.v1", doc_id, migawka])`, tak samo na każdym węźle.
- Zapis to jeden replikowany upsert (`transaction_for_collab`, tylko Core pisze): fakty wersji (rodzaj, autorzy,
  `ins/del`, `restored_from`, węzeł, czas) z wiersza o najmniejszym `(created_at, node_id)`, nazwa z
  największego `(name_ms, name_by)`, `WHERE first OR renamed`. Węzły zbiegają się do tego samego wiersza
  niezależnie od kolejności; zwykły UPDATE odpadł, bo replikowany UPDATE bez trafienia jest luką kolejności.
- `ins_chars` / `del_chars` liczone wyłącznie z dwóch migawek (arytmetyka przedziałów na `state_map` i
  `delete_set`), w jednostkach Yjs: znak UTF-16 plus jeden na element i zmianę formatowania. Autorzy: różni
  `author_user_id` porcji po poprzedniej wersji (najwyżej 64, tablica CBOR tekstów); nazwy i odcień
  rozwiązywane przy odczycie (`AddonExports::user_name`, nowa metoda, `presence::tone_of`).
- Kiedy powstaje wersja (`room.rs`, `VersionDue`): po zamknięciu sesji z edycjami (`retire` po udanym zapisie
  kolejki), po 10 min ciszy z edycjami (`maintain`), przy zapisie bez klienta do pokoju bez uczestników
  (`kind = 2`, migawka brana w `end_commit` przed zmianami odroczonymi), na żądanie (`MarkVersion`, także
  nadanie nazwy) i przy przywróceniu. Punkt wersji wymaga ciszy pokoju (brak wstrzymanych, kolejki, recheck,
  zapisu w toku). Błąd zapisu wersji nie cofa zapisu dokumentu: pokój oznacza edycje i bierze wersję przy
  następnym punkcie.
- `RestoreVersion`: najpierw wersja bieżącego stanu, potem struktura wersji (`restore_from`, patrz poprawki Astra) na żywym dokumencie
  (wiersz `note_updates` `kind = 2`) i wersja `kind = 1` z `restored_from`; odpowiedź `Written`, a `Versions`
  idzie do wszystkich uchwytów.
- Stan wersji (`GetVersion`): odbudowa z porcji (wejście do 32 MiB, inaczej `too_large`; stan poniżej wektora
  migawki = `not_ready`), wynik do `STATE_MAX_BYTES` (limit części odbiorcy minus 64 KiB), cache 4 ostatnich
  stanów; powyżej 256 KiB stan idzie w częściach. `PreviewMarkdown`: `richdoc::parse_with_lines` (nowe,
  numery linii bloków) + `to_ydoc`, limity tekstu 20 MB i 65 536 bloków.
- Dostęp: `ListVersions` odpowiadane od razu, bez slotu zadania; uchwyt `Read` dostaje samo `head`, `GetVersion`
  z `Read` = `denied`, `MarkVersion`/`RestoreVersion` z `Read` zamykają uchwyt (`Closed{invalid}`). Push
  `Versions` (`seq = 0`) po każdej nowej wersji, także z replikacji (hook po zapisie replikowanym): pełna lista
  dla `Write`, `head` dla `Read`.
- Notatki: `note_versions` w migracji 007 (niewydanej), indeks `(note_id, created_at, id)`, czyszczenie przy
  purge (`notes_collab_purged` + nowy trigger `note_versions_purged`), manifest `versions_table`,
  sprawdzanie kolumn w `lifecycle.rs`.
- Korpus richdoc: obraz z podpisem (`title`) i szerokością w `02-dialekt.md`; `corpus_round_trip` wymaga go.
- Dokumentacja: `ADDON_BINARY_PROTOCOL_v1.md` §20.2 i `ADDON_HOST_FUNCTIONS.md` (historia wersji, Z7).

### Poprawki z P8c (dyktowanie)

- **Decyzja właściciela (2026-12-15):** język STT dyktowania to język interfejsu wybrany przez użytkownika
  w dashboardzie (`user_accounts.preferred_language`, zapisywany przez `MePreferencesUpdateRequest`), a gdy nie jest
  ustawiony - polski (`pl`). Bez autodetekcji. Zadanie to zawsze transkrypcja, nigdy tłumaczenie.
- `collab_exports.rs::transcribe` dostaje `user_id` i wysyła zawsze `language: Some(..)`. Język przechodzi przez
  wszystkie ścieżki: flow STT (`envelope.meta.language`), lokalny embedded (MLX: wcześniej brak języka = wymuszony
  `en`, stąd angielski tekst z polskiej mowy), whisper.cpp, backend HTTP i mesh (`AudioOperation::STT.language`
  obok `exact_model`). Węzeł STT w flow użytkownika z własnym `language` w konfiguracji ma pierwszeństwo.
- whisper.cpp: usunięte `TranscribeParams.translate` i parametr wdrożenia `default_translate` - jedyna droga,
  którą transkrypcja mogła stać się tłumaczeniem; silnik dostaje zawsze `translate: false`.
- `collab.dictated`: Core wysyła je addonowi-właścicielowi (`notify_dictated`, ten sam payload
  `CollabDictatedEvent {0 store, 1 doc_id}`, `source_user` = dyktujący) po udanym `Transcript` z `final = true`
  i niepustym tekstem. Uwaga: finał będący komendą głosową też je wysyła (Core nie odróżnia komendy); Notatki
  ustawiają tylko `origin = 'dictated'`, więc to nieszkodliwe.

### Poprawka z P8e-F (przerwana wysyłka)

- Nowe warianty (dopisane na końcu `AddonDocumentPayload`): `UploadAbortRequest {addon_id, upload_id}` ->
  `UploadAbortResponse {upload_id, released}`. Klucz to (org sesji, addon, użytkownik sesji, połączenie,
  `upload_id`) - ten sam, pod którym leżą kawałki wysyłki do magazynu (`file_store` i załączniki collab), więc
  sięga tylko własnej wysyłki. Przeglądarka: `encode('AddonDocumentBody', 'UploadAbortRequest', { addon_id,
  upload_id })`.
- Zamknięcie połączenia WS (`ws_binary.rs`) zwalnia wszystkie niedokończone wysyłki tego połączenia
  (`store::release_connection`). Gotowe, nie zatwierdzone pliki (`staged`) nie zajmują tych 8 miejsc i nadal
  wygasają po 1 h.
- `ListVersions` z `seq = 0`: handler odpowiada tym samym `seq`, a odpowiedź ma tę samą treść co push dla tego
  uchwytu, więc traktowanie jej jak pushu jest poprawne; zmiana nie jest potrzebna.

### Testy (reguła 10)

- `collab::tests::a_version_restores_past_text`, `history_needs_a_write_handle`; `corpus_round_trip` z podpisem;
  `addon::files::tests::a_cancelled_upload_frees_its_slot` (regresja z P8e-F). Golden wektory ramek 24-31 dodał
  już P8s.

### Poprawki po przeglądzie Astra 6.3 (P8c/P8d/P8e)

Każdy bloker sprawdzony w kodzie przed poprawką; wszystkie były prawdziwe.

- **#1 Restore mógł zgubić bieżącą treść.** `restore_version` ignorował wynik `persist_queue`, a błąd zapisu
  wersji sesji był pomijany. Teraz: kolejka musi się zapisać (inaczej `rate_limited`), punkt wersji jest brany
  zawsze (`VersionDue::Always`, więc nie zależy od `inner.edited`, którego zmiany replikowane nie ustawiają),
  a wersja bieżącego stanu musi się zapisać (`record_version` z błędem = `failed`, nic nie jest przywracane).
  Zmiany zdalne są wersjonowane na węźle, z którego przyszły; tu wchodzą do migawki bieżącego stanu, bo
  wersja przed przywróceniem bierze cały dokument. `let _` przy wersji w zwykłym `write()` zostaje celowo:
  zapis dokumentu się udał, a pokój bierze wersję przy następnym punkcie.
- **#2 Restore nadpisywał równoległą zmianę tytułu.** `base_sha256` obejmował tylko markdown treści. Nowe pole
  `RestoreVersion.base` (klucz 4, bstr, dopisane w `wire-numbers.lock`) = wektor stanu Yjs v1 kopii, z której
  użytkownik przywraca. Core porównuje go z wektorem stanu migawki bieżącego dokumentu (tytuł i treść), a potem
  drugi raz w `compute_write` pod zapisem; różnica = `stale`.
- **#3 Przywrócona treść różniła się od podglądu.** Markdown gubił puste akapity i kolejne twarde złamania.
  Nowe `tentaflow_richdoc::restore_from`: struktura i tytuł brane wprost z dokumentu stanu wersji i nakładane
  strukturalnym `diff_blocks` jako nowa porcja (`WriteContent::Version`, tryb Replace, bez kroku markdown,
  historia nie jest przepisywana). `markdown_of_state` usunięte (ostatni użytkownik).
- **#4 Dwa id jednej migawki.** yrs 0.28.2 koduje `StateVector` w kolejności HashMap. `versions::canonical_v1`
  pisze migawkę w tym samym formacie v1 z klientami rosnąco (zbiór usunięć scalony per klient, puste wpisy
  pominięte); z tych bajtów liczony jest id i one są zapisywane. Wynik dekoduje się do tej samej migawki.
- **#5 Rozbieżne nazwy po replikacji.** `renamed` porównuje teraz `(name_ms, name_by, COALESCE(name, ''))`, więc
  dwie nazwy z tym samym czasem i autorem rozstrzyga porównanie bajtów nazwy, tak samo na każdym węźle.
- **#9 `auto` mogło dać angielski.** Węzeł STT z `language = "auto"` (albo pustym) bierze język z
  `envelope.meta.language` (język użytkownika dyktowania). MLX Whisper: brak języka, `auto` albo kod spoza
  tokenizera = wykrycie języka z nagrania (`WhisperDecoder.detectLanguage`, argmax po tokenach języków), nigdy
  wymuszone `en`; Rust przekazuje wtedy NULL. Desktop i iOS zmienione tak samo. whisper.cpp dostaje `auto` jako
  autodetekcję. Dyktowanie zawsze wysyła jawny język, więc wykrycie działa tylko dla innych wywołań.
- **#10 Parakeet ignorował język.** Oba `server.py` (python i docker): `parakeet-tdt-0.6b-v3` zna 25 języków
  europejskich i nie przyjmuje wymuszenia (sam rozpoznaje język z tego zbioru), pozostałe checkpointy są tylko
  angielskie. Język spoza zbioru modelu = 400 `unsupported_language` z czytelnym komunikatem; nigdy cichy
  transkrypt w złym języku. Polski na v3 przechodzi, na v2 jest odmowa.
- **Nieblokujące:** `collab.dictated` w pustym szkicu - pokój trzyma autora dyktowania, dopóki wiersz rodzica
  nie istnieje (`hold_dictated`), i wysyła je zaraz po `collab.created` (`room_created`, także po zatwierdzeniu
  załącznika i gdy wiersz utworzył peer). `collab_exports.rs`: błąd odczytu preferencji języka jest
  propagowany, nie traktowany jak brak.

Dla frontu (poza moim zakresem, `www/`): `RestoreVersion` wymaga `base` = `Y.encodeSnapshot(Y.snapshot(doc))` kopii (zmienione w drugim przeglądzie, wcześniej wektor stanu)
przeglądarki (`{kind: 'restore_version', versionId, base}`); odpowiedź `stale` = dokument zmienił się od
tej kopii, trzeba odświeżyć podgląd i zapytać ponownie.

Testy (reguła 10): `a_version_restores_past_text` rozszerzony o puste akapity, podwójne twarde złamanie, tytuł
(struktura po przywróceniu = struktura wersji) i `stale` po zmianie tytułu; nowy
`a_version_id_does_not_depend_on_client_order`.

### Poprawki po drugim przeglądzie Astra

- **#2 (samo usunięcie).** Potwierdzone: usunięcie nie zmienia wektora stanu, więc obie kontrole przechodziły.
  `RestoreVersion.base` (klucz 4, bstr; pole niewydane, przedefiniowane w miejscu, wpis w `wire-numbers.lock`
  bez zmian) to teraz pełna migawka Yjs v1 (zbiór usunięć + wektor stanu, `Y.encodeSnapshot(Y.snapshot(doc))`).
  Core porównuje ją w obu miejscach (`Room::restore_point` pod blokadą pokoju i `compute_write` pod zapisem)
  przez `versions::same_snapshot`, czyli w postaci kanonicznej (klienci rosnąco, przedziały scalone), bo Yjs i
  yrs mogą inaczej dzielić przedziały usunięć.
- **#1 (utracony znacznik wersji).** Potwierdzone: `version_point(Always)` zerowało `edited` przed porównaniem
  bazy. Nowe `Room::restore_point(base)` sprawdza ciszę pokoju i bazę pod blokadą i zeruje `edited` dopiero po
  zgodności; odmowa (`stale`, `rate_limited`) zostawia wersję sesji należną. Błąd zapisu wersji przywraca ją
  jak wcześniej (`record_version` -> `version_failed`).
- **#10 (Parakeet v3).** Potwierdzone: `pl` przechodziło kontrolę, a `transcribe()` i tak wykrywało język.
  Parakeet nie przyjmuje języka, więc v3 odmawia każdego jawnego języka (400 `language_not_enforceable`);
  checkpointy angielskie przyjmują tylko `en` (inaczej `unsupported_language`); brak języka albo `auto` bez
  zmian. Dyktowanie na Parakeet kończy się więc głośnym błędem.
- Front: przeglądarka wysyła `base = Y.encodeSnapshot(Y.snapshot(doc))` (Uint8Array) kopii, z której
  przywraca. Test: `a_version_restores_past_text` ma teraz krok "samo usunięcie z tytułu" -> `stale`.

## P8e-H - wynik

Zakres: historia wersji (N08) - oś czasu `DocHistory` (0x0614), widok porównania w edytorze sterowany
`RichEditor.version_path` (pole 13), oznaczanie i przywracanie wersji, kolor autora. Zmiany tylko
w `tentaflow-core/www/` (bez Core, bez addonów). Budowane pod kontrakt ramek 24-31 z P8s i sprawdzone
na prawdziwym handlerze P8e-C (binarka zawierała już `GetVersion`/`MarkVersion`/`RestoreVersion`), więc nic
nie czeka na Core.

### Pliki

- `js/lib/editor/version-diff.js` (nowy) - porównanie dwóch dokumentów ProseMirror: bloki najwyższego poziomu
  dopasowane przez LCS (z obcięciem wspólnego początku i końca, limit 4 M komórek, powyżej środek jako całe
  usunięcie + dodanie), niesparowani sąsiedzi tego samego kształtu stają się jednym zmienionym blokiem i są
  porównywani dalej (elementy list i wiersze tabel przez LCS, komórki po pozycji) aż do słów; formatowanie jest
  częścią tożsamości słowa. Obraz i linia pozioma nigdy się nie parują. Każdy wiersz wychodzi trzy razy
  (stara strona z `<del>`, nowa z `<ins>`, oba w jednym tekście), więc przełączenie "Obok siebie" / "W tekście"
  nie liczy różnicy ponownie. Statystyki: znaki +/-, zmienione bloki, tabele, obrazy.
- `js/lib/editor/version-compare.js` (nowy) - widok porównania: pasek (nowsza/starsza, awatary, "Wersja N ·
  rodzaj", autorzy, data, nazwa; "Oznacz wersję", "Przywróć tę wersję", zamknięcie), podsumowanie z legendą
  i `tf-segmented` układu, tytuł z różnicą, nagłówki kolumn, wiersze z etykietą przy dodanym/usuniętym bloku
  ("Dodany akapit", "Usunięta tabela"...). Cache 6 zdekodowanych wersji, żywy tekst odświeża różnicę
  z debounce 400 ms, błąd z kodem i "Spróbuj ponownie". Układ obok siebie tylko przy szerokości edytora
  >= 720 px (ResizeObserver), węższy wymusza "W tekście".
- `js/lib/editor/version-actions.js` (nowy) - wspólne dla osi i porównania: rodzaj wersji, awatary autorów
  (`tf-avatar` w kolorze obecności), opisy, znaki, komunikaty błędów, przepływy oznaczenia (`promptDialog`,
  nazwa do 120 znaków) i przywrócenia (`confirmDialog`), toasty.
- `js/sdk-runtime/specialized-doc-history-renderer.js` (nowy) - oś czasu: "Oznacz wersję", podpowiedź ↑↓,
  grupy dni (Dzisiaj/Wczoraj/data), wiersz z kropką rodzaju (oznaczona/przywrócenie/zapis/sesja), awatarami,
  "Wersja N", chipem "Bieżąca", godziną, opisem, autorami i znakami; listbox z `aria-activedescendant`,
  ↑/↓/Home/End, Esc czyści wybór, klik wybiera. Wybór zapisywany do `version_path` (lokalny stan `__ui`).
  Uchwyt `Read` widzi tylko numer bieżącej wersji i tekst, że historia wymaga prawa edycji.
- `js/lib/collab/doc-tasks.js` - `getVersion` (stan wersji; części składa generycznie
  `collab-client.js reassemble()`), `markVersion`, `restoreVersion`.
- `js/lib/collab/doc-store.js` - `versions` obok `versionHead` z ramki `versions` (odpowiedź i push).
- `js/components/tf-rich-editor.js` - opcje `versionId`/`onVersion`, porównanie zamiast przewijanej treści,
  otwierane tylko przy uchwycie `write`; nasłuch zmian Y.Doc odświeża różnicę.
- `js/sdk-runtime/specialized-rich-editor-renderer.js` - pole 13 `version_path`.
- `js/components/tf-avatar.js` - rozmiar `xs`, atrybut `color` (#rrggbb). `js/lib/collab/presence.js` -
  `presenceColor(tone)`. `js/lib/confirm-dialog.js` - `promptDialog` (tf-window + tf-input).
- `js/sdk-runtime/bootstrap.js` - rejestracja renderera. `index.html` - symbole `i-restore`, `i-diff`, `i-columns`.
- `css/controls.css` - style porównania, różnic i osi czasu (zapytania kontenerowe dla wąskiego panelu).
- `i18n/*.json` - 67 nowych kluczy `sdk_runtime` (266 w każdym z pięciu języków).
- Testy: `renderer-field-keys-parity.test.js` (`UNRENDERED` pusty) i `component-registry-completeness.test.js`
  (0x0614 usunięty z `KNOWN_MISSING`); nowych testów brak (reguła 10).

### Weryfikacja

- `npm test`: 708 testów, 8 porażek = baseline.
- Prawdziwa binarka Core (port 18977), Chromium i WebKit, 1440 / 1920 / 390, porównanie z n08:
  - pusta historia, oznaczenie v1 ("Pierwszy szkic", "510 znaków na start"), edycja, oznaczenie v2
    ("+269 / -25 znaków"), pasek stanu "Wersja 2";
  - porównanie: "3 akapity zmienione, 1 tabela", słowa w `<ins>`/`<del>`, zmiana komórki i usunięty wiersz
    tabeli, akapit dodany na końcu; nowsza/starsza przechodzi między wersjami;
  - przywrócenie v1 zamyka porównanie, powstaje v3 "przywrócenie · przywrócono wersję 1", treść wraca do v1;
  - 1920: układ obok siebie i przełączenie na "W tekście"; 1440: edytor węższy niż 720 px, więc tylko
    "W tekście"; 390: oś w arkuszu kontekstu, "Wróć do notatki" pokazuje porównanie w tekście;
  - klawiatura: trzy razy ↓ wybiera v3, v2, v1 w obu przeglądarkach.
- Naprawione po kontroli: przebudowa osi odpinała listę i gubiła fokus (druga strzałka nic nie robiła) - fokus
  wraca na listę; komunikat "ta sama treść" w układzie obok siebie był przecięty linią środkową - jest
  nieprzezroczystą plakietką.
- `ListVersions` z `seq = 0`: odpowiedź Core z P8e-C potwierdza, że handler odsyła ten sam `seq` z treścią
  pushu - traktowanie odpowiedzi jak pushu zostaje.
- Ścieżka `Read`: addon nie pokazuje `DocHistory` czytelnikowi i nie ustawia mu `version_path`; sprawdzone
  w kodzie (renderer pokazuje tylko `head`, edytor nie otwiera porównania bez `write`).
- Zrzuty: `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/p8eh-{chromium,webkit}-{1920,1440,390}-*.png`.
  Środowisko testowe (serwer, baza) usunięte.

### Poza zakresem / dla innych

- Addon: `sdk-showcase/src/catalog.rs` `RENDERER_NOT_IMPLEMENTED` nadal wymienia 0x0614 - do usunięcia przez
  agenta addonów.
- Przypisanie autorstwa do fragmentów tekstu to N8; teraz kolor jest per wersja, a `<ins>` dostaje kolor autora
  tylko wtedy, gdy jeden autor napisał wszystkie nowsze wersje.
- Karta "Sesja trwa" z makiety nie powstała (brak danych o otwartej sesji w ramce `versions`).

### Dopięcie: przerwana wysyłka (`UploadAbortRequest`)

- `js/protocol/requests.js` + `codec.js` - `addonDocumentUploadAbortRequest {addonId, uploadId}` (`AddonDocumentBody`
  `UploadAbortRequest`).
- `js/lib/addon-files.js` - `uploadAddonFile`: przerwanie przez `AbortSignal` po wysłaniu choć jednego kawałka
  wysyła do Core zwolnienie tej wysyłki. Idzie ono dopiero po rozstrzygnięciu ostatniego wysłanego kawałka,
  żeby spóźniony kawałek nie otworzył wysyłki na nowo. Użytkownik nie czeka na odpowiedź; nieudane zwolnienie
  zostawia wysyłkę jej TTL, tak jak wcześniej. Dotyczy wszystkich wywołujących (edytor, dyktowanie, pola plików).
- `npm test`: 708 testów, 8 porażek = baseline.
- Na żywo (binarka release-fast z 09:29, port 18977), Chromium i WebKit: 9 wysyłek 1,9 MB przerwanych po
  pierwszym kawałku - każde zwolnienie `released = true`, potem prawdziwa wysyłka obrazu przechodzi, bez błędu
  kawałka i bez `file_quota_exceeded` (limit to 8 miejsc). Skrypt:
  `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/p8eabort.cjs`.
- Wyniki: `tentaflow-core --lib` (filtry `collab::`, `addon::files::`, `dispatch::`) 164 ok; wcześniej sam
  `collab::` 33 ok; `notes_collab_write_paths` 5 ok; `tentaflow-richdoc` 6 ok; addon notes 170 ok.
- Po `cargo clean`: `tentaflow-codec-core` 20 ok; `tentaflow-protocol` lib 38 ok + 13 ok. Test
  `upload_chunk_bytes_encode_as_cbor_byte_string_not_array` miał próg 1100 B, który przekroczyły pola
  `file_store` i `collab_handle` (1105 B, nadal byte-string) - próg podniesiony do 1200 B. 16 doctestów
  `types.rs` (przykłady bez importów, np. `EmbeddingsPayload`, `AudioOperation`) nie kompiluje się niezależnie
  od tej zmiany - do naprawy osobno. Build `./scripts/build.sh --profile release-fast -j 4` od zera: exit 0
  (33 min 30 s), binarka `target_shared/release-fast/tentaflow`.

### Split: pane wypełnia miejsce po ukrytym sąsiedzie

- `css/controls.css` - pane ukryty (`hidden` na panelu, czyli warunkowy slot) albo zawierający tylko ukryty
  korzeń (binding Show) znika, a drugi pane zajmuje cały Split: `flex: 1 1 auto`, bez `max-width`/`max-height`
  (wygrywa z inline `flex-basis` i `max_primary` oraz ze stosowym 45vh), divider ukryty.
- `js/sdk-runtime/layout-containers-renderers.js` - `hiddenZoneCss` (dawne `hiddenUnlessCss`) stosowane do
  `hidden_unless` i do responsywnego `hidden: true`: strefa zabiera swój pane, drugi rośnie także ponad
  `max_primary` (wcześniej tylko wysokość, a responsywne `hidden` nie ruszało pane w ogóle).
- Sprawdzone w Chromium i WebKit na stronie z `controls.css` i wstrzykniętą regułą kontenerową: pane główny
  64% / max 900 px rośnie do pełnej szerokości we wszystkich trzech przypadkach. `layout-containers-renderers`
  + `addon-app`: 62/62.
- Wstępnie na prawdziwych Notatkach (binarka jeszcze z obejściem): 1440 w Chromium i WebKit - po zamknięciu
  panelu edytor ma 876 z 876 px, także po ręcznym ustawieniu inline `flex-basis: 64%` / `max-width: 400px`
  (czyli bez obejścia), po ponownym otwarciu wraca do 561 / 311. 390: panel jest arkuszem, edytor ma całą
  szerokość. Pełne sprawdzenie po przebudowie z addonem bez obejścia.
- Dla agenta addonów: w Notatkach można usunąć obejście `__ui.ctx_width` 100% / `__ui.ctx_width_open` oraz
  `max_primary` 8192 w `ws-work` (`ui_workspace.rs` `ctx_close_steps`/`ctx_open_steps`). Slot `ws-ctx` ma
  widoczność warunkową, więc jego pane dostaje `hidden`, a edytor wypełnia wiersz sam.

### Poprawki po przeglądzie Astra 6.3 (blokery frontu P8c/P8d/P8e)

Wszystkie cztery blokery potwierdzone w kodzie jako prawdziwe i naprawione (tylko JS, bez cargo).

- **6. Spóźniona komenda głosowa wznawiała nagrywanie po Pauzie** (`dictation.js` `runCommand`): odpowiedź STT
  z komendą przestawiała `paused` na `command`, a `frame()` odrzuca próbki tylko w `paused`/`ended`/`denied`,
  więc mikrofon nagrywał dalej, a `tick` przechodził do `listening`. Teraz komenda nadal się wykonuje (np. nowy
  akapit), ale w `paused` i `denied` stan się nie zmienia, tak jak wcześniej w `ended`.
- **7. Dwie sesje odbierały ten sam final** (`dictation.js` `transcribe`): korelacja szła po numerze wypowiedzi
  (`seq` od 1 w każdej sesji), więc po stop i szybkim starcie na tym samym uchwycie obie czekały na
  `seq=1, final=true`. Teraz `Transcribe` ma numer zadania wpisu (`entry.nextTaskSeq()`), a numer wypowiedzi
  zostaje tylko do kolejności wstawiania (`settle`). Core tylko odsyła `seq` (`src/collab/mod.rs`, `Transcribe`
  -> `Transcript`), więc zmiana go nie dotyczy.
- **8. "Cofnij zdanie" mogło usunąć cudzy tekst** (`dictation.js` `undoSentence`): gdy dyktowane zdanie zmieniono,
  zapasowa ścieżka `lastIndexOf` po całym dokumencie trafiała w identyczne zdanie współpracownika. Teraz każde
  wstawione zdanie ma zakres zapisany jako pozycje względne Yjs (`relativeRange`), a cofnięcie usuwa wyłącznie
  ten zakres i tylko wtedy, gdy nadal zawiera dokładnie wstawiony tekst. W przeciwnym razie odmawia, a toast
  `rich_editor_dictation_undo_gone` mówi teraz, że zdanie zmieniono albo usunięto (5 języków).
- **11. Zdalna zmiana podpisu obrazu była nadpisywana bez lokalnej edycji** (`node-views.js`): `update()` nie
  odświeżał podpisu z fokusem, a `blur` zapisywał stary tekst. Teraz przy `focus` zapamiętywana jest wartość
  bazowa, `input` oznacza edycję. Bez edycji `blur` nic nie zapisuje i pokazuje bieżący tytuł. Podpis z fokusem,
  ale bez edycji, podąża za zmianami zdalnymi (baza też). Przy edycji zapis następuje tylko wtedy, gdy tytuł nadal
  równa się bazie; przy konflikcie zostaje zmiana zdalna. Escape kasuje znacznik edycji.
- Nieblokujące: `soleAuthorColor` (`version-actions.js`) bierze kolor z płaskiej listy autorów nowszych wersji,
  więc pusta lista autorów najnowszej wersji nie kończy się `undefined.tone`.
- Testy regresji (po jednym na błąd, dla 6, 7, 8 i 11): `dictation.test.js` (odpowiedź trafia do sesji, która
  pytała; komenda po Pauzie zostawia `paused`; cofnięcie odmawia po edycji zdania i zostawia identyczne cudze)
  oraz `collab-binding.test.js` (wyjście z podpisu bez pisania zostawia tytuł współpracownika; na starym kodzie
  test pada z `'A'` zamiast `'B'`). Ręcznie sprawdzona też poprawna ścieżka cofania dwóch kolejnych zdań.
  `js/lib/editor/*.test.js` + `js/lib/collab/*.test.js`: 27/27.

### `RestoreVersion.base` (zmiana kontraktu po przeglądzie)

- `doc-tasks.js` `restoreVersion(entry, versionId, base)` wysyła `{kind:'restore_version', versionId, base}`.
  `base` to `Y.encodeSnapshot(Y.snapshot(entry.ydoc))` (Yjs v1: delete set + wektor stanu, cały dokument),
  bo zmiana złożona z samych usunięć przechodziła kontrolę wektora stanu.
- `version-compare.js` zapisuje `base` przy każdym rysowaniu różnicy, czyli dokładnie dla tej kopii, którą
  użytkownik ogląda, i podaje ją do przywrócenia klikniętego w tym widoku. Odpowiedź `stale` rysuje porównanie
  od nowa i pokazuje toast `version_restore_stale` ("Notatka zmieniła się od tego porównania. Porównanie zostało
  odświeżone - sprawdź je i przywróć ponownie.", 5 języków, 267 kluczy `sdk_runtime`). Ponowienia automatycznego
  nie ma; użytkownik klika i potwierdza jeszcze raz.
- Kodek: `tentaflow-protocol-wasm/src/collab.rs` koduje pola generycznie z metadanych `tentaflow-sdk-spec`
  (`RestoreVersion { handle, seq, version_id, base: Vec<u8> }`, `bstr` z `Uint8Array`), więc źródło kodeka nie
  wymaga zmiany. Wymagana jest tylko przebudowa wasm, którą robi build Core.
- Testy: `js/lib/editor`, `js/lib/collab`, `js/*.test.js`: 32/32. Sprawdzenie na żywo po przebudowie.

### Sprawdzenie na żywo po poprawkach Astry (binarka 12:02, port 18977, Chromium i WebKit)

- Przywracanie: v1 z pustym akapitem i podwójnym twardym złamaniem, potem edycja (dopisek, usunięty pusty
  akapit), przywrócenie v1 - JSON dokumentu i tytuł identyczne z v1 w obu przeglądarkach; porównanie z v1 po
  przywróceniu: "Tylko tytuł albo bez zmian w treści +0 / -0". Wersja 3 "przywrócenie · przywrócono wersję 1".
- Nieaktualna baza: karta 1 otwiera potwierdzenie, karta 2 zmienia tytuł, karta 1 potwierdza - toast
  `version_restore_stale`, porównanie odświeżone (różnica tytułu widoczna), dokładnie jedna ramka
  `restore_version` (bez ponowienia), bez nowej wersji. Sprawdzone jeszcze z wektorem stanu; snapshot jest
  podpięty po tym przebiegu i czeka na binarkę Core.
- Dyktowanie (prawdziwy mlx-whisper, nagranie po polsku): UI pl - tekst polski, "nowy akapit" działa. UI en -
  język idzie za ustawieniem i polska mowa wychodzi po angielsku ("The meeting will be in the morning. Nowy
  akapit You need to prepare for the next year."), polska komenda nie jest komendą w en. Pauza wciśnięta po
  wysłaniu finału z komendą: komenda wykonana, stan zostaje `paused` przez 18 s. "Cofnij zdanie" usuwa zdanie.
  Szybki stop i start (A: zdanie 1, B: zdanie 2): każde zdanie raz, numery zadań różne. Przełączenie notatki
  po stop A i starcie B przed finałem A: inna notatka bez zmian przez 20 s.
- Podpis obrazu: A ma fokus w podpisie, B zmienia na "Podpis B", A wychodzi bez pisania - u obu "Podpis B";
  potem prawdziwa edycja A zapisuje się ("Podpis B i A").
- Zaobserwowane raz w przebiegu en: `TypeError ... matchesNode` przy przełączeniu języka UI w trakcie aktywnego
  dyktowania; w trzech kolejnych przebiegach się nie powtórzyło, przyczyny nie ustaliłem.
- Dla agenta addonów: zajawka notatki na liście pokazuje twarde złamanie jako `\` ("Po pustym akapicie\ po dwóch").
- Zrzuty: `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/p8restore-{chromium,webkit}-{compare,restored,history,stale}.png`,
  `dict-pause-*.png`, `dict-undo-*.png`.

### Poprawki po ponownym przeglądzie Astry

- **Blokada (#7): spóźniony final w innej notatce.** Sesja zapamiętuje `entry` i jego `ydoc`; `liveView()` daje
  widok tylko, gdy edytor pokazuje ten sam dokument (`ySync.doc === ydoc`), a `tf-rich-editor` podaje sesji
  widok tylko dla notatki, na której ją uruchomiono. Edytor trzyma wszystkie sesje (`dictations`), także wcześniejsze
  czekające na odpowiedzi, a `endDictation()` (zmiana notatki, przebudowa, zamknięcie) usuwa je wszystkie. Test:
  `dictation.test.js` "a late final of a session started on another note writes nothing into the note shown now"
  (na starym kodzie zdanie trafia do drugiej notatki). Na żywo: patrz wyżej.
- **Cofanie a spacja sąsiada:** zakres cofania obejmuje dokładnie wstawione `lead + tekst + trail` (tylko spacje
  dodane przez sesję); heurystyka usuwania sąsiedniej spacji usunięta.
- **Snapshot jako `base`** (opisane wyżej).
- `npm test`: 713 testów, 8 porażek = baseline.

### Końcowy przebieg na żywo (binarka 12:44, snapshot `base` w Core, Chromium i WebKit)

- Nieaktualna baza przy samym usunięciu: karta 2 usuwa tylko słowo z treści (osobny przebieg: z tytułu), karta 1
  potwierdza - w obu przeglądarkach i obu wariantach toast `version_restore_stale`, porównanie odświeżone,
  jedna ramka `restore_version`, bez nowej wersji. Zwykłe przywrócenie: dokument identyczny z v1, porównanie
  z v1 "+0 / -0".
- Zajawka na liście notatek: twarde złamanie jako spacja ("Po pustym akapicie po dwóch złamaniach."), bez `\`.
- `matchesNode`: odtworzone stale przy zmianie języka UI w trakcie dyktowania (3/3). Przyczyna: y-prosemirror
  1.3.7 `yCursorPlugin` odkłada odświeżenie kursora po zmianie obecności na timeout, a jego zabezpieczenie
  (`binding.isDestroyed`) czyta flagę, której nic nie ustawia - po zniszczeniu widoku treści `dispatch` trafiał
  w widok bez `docView`. Poprawka: widok treści w `tf-rich-editor.js` ma `dispatchTransaction`, który dla
  zniszczonego widoku nic nie robi. Test: `tf-rich-editor.test.js` "a presence change right before teardown
  reaches no destroyed view" (przed poprawką pada z tym samym `TypeError`). Na żywo po poprawce 0 błędów w obu
  przeglądarkach. Przełączenie języka przebudowuje edytor, więc trwające dyktowanie się kończy (jak przy
  zmianie notatki).
- Znalezione na zrzucie i poprawione: różnica słów traktowała pierwsze słowo bloku jako nowe, gdy usunięto słowa
  przed nim ("~~Pierwszy akapit.~~ akapit." zamiast "~~Pierwszy~~ akapit."), bo klucz słowa zawierał spację przed
  nim. Klucz to teraz samo słowo, a tekst łączony bierze dla zachowanego słowa spację starej wersji, gdy stoi za
  usuniętymi.
- `npm test`: 714 testów, 8 porażek = baseline.
- Zrzuty: `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/vis/p8restore-{chromium,webkit}-stale-{body,title}.png`,
  `preview-{chromium,webkit}.png`. Serwer zatrzymany, baza usunięta.

### Trzecia kontrola Astry - kolejność dyktowania przed spacją

- **Bloker (C.5):** potwierdzony na prawdziwym `EditorView` z Yjs. Przy kursorze `Test| X` i zdaniach "Ala.", "Kot." wynik to `Test Kot. Ala. X`.
  - **Przyczyna:** y-prosemirror zapisuje zmianę jako diff tekstu, więc zdanie wpisane przed spacją ląduje za nią. Znacznik zakotwiczony na tej spacji zostaje przed nowym zdaniem.
  - **Poprawka:** `dictation.js` `insertText` przestawia znacznik na koniec zdania po każdym wstawieniu, a nie tylko gdy dodał spację końcową.
  - **Test:** `sentences dictated before an existing space stay in spoken order` w `dictation.test.js`. Na starym kodzie pada z `Test Kot. Ala. X`. Sprawdza też, że dwa cofnięcia zostawiają `Test X` z istniejącą spacją.
- **Zakończone sesje w `tf-rich-editor`:** `toggleDictation` przed startem nowej sesji usuwa z `dictations` sesje zakończone, które nie czekają na żadną odpowiedź.
- **Zmiana samej spacji w porównaniu:** słowo z inną spacją przed sobą nie sąsiadujące z usuniętymi ani dodanymi słowami pokazuje tę spację jako `<del>`/`<ins>`.
  - Przykład: `a b` → `a  b` daje `a<del> </del><ins>  </ins>b`.
  - Dotyczy też spacji na końcu i na początku bloku.
  - Bieg z samych spacji zostaje w elemencie z klasą `tf-version-diff__ws` (`white-space: pre-wrap` w `controls.css`), więc nie znika.
  - Pętla słów jest jedna dla bloków i tytułu (`Differ.words`).
  - Sprawdzone jednorazowym skryptem: dotychczasowe przypadki (`<del>Pierwszy</del> akapit.`, `Ala <del>ma</del> kota`) bez zmian.
- **npm test:** 715 testów, 8 porażek = baseline. Bez cargo, bez commita.

### Czwarta kontrola Astry - odmowa w trakcie hipotezy

- **Problem:** odmowa `denied` w trakcie częściowej transkrypcji kończyła sesję, ale wypowiedź w toku zostawała. Sesja miała wtedy `pending() === 1` przy `inFlight === 0`, a bufor audio zostawał w pamięci.
- **Poprawka:** `report('denied')` w `dictation.js` porzuca bieżącą wypowiedź i bufor `pre`, a jej numer zamyka przez `settle(seq, null)`. Zakończona sesja nie czeka już na nic, więc następny start ją usuwa.
- **Weryfikacja:** sprawdzone jednorazowym skryptem: `pending()` = 0, wypowiedź usunięta, `visible()` = false.
- **Testy:** editor, collab i `tf-rich-editor` przechodzą 31/31. Bez commita.

## Audyt zgodności z makietami - wynik

Stan na 2026-12-15. Binarka `target_shared/release-fast/tentaflow` (12:44), front z dysku (`TENTAFLOW_WWW_DIR` =
`tentaflow-core/www`, jak w poprzednich przebiegach), port 18993, świeży katalog danych (usunięty po audycie). Chromium
z Playwright, 1440x900 i 390x844, motyw ciemny. Makiety `mockups/notatki-20261202/` z `file://`, te same rozmiary.

**Dane przed porównaniem** (przez prawdziwy UI i protokół): foldery Praca > Spotkania / Architektura / Przetargi oraz
Dziennik i Pomysły; 18 notatek o treści zbliżonej do makiet; 18 tagów; wiki-linki między notatkami (7 linków
przychodzących do notatki głównej); tabela; obraz wysłany do notatki; notatka "Spotkanie z Euvic - 28.11" przypięta,
udostępniona Piotrowi Jarockiemu (edycja) i Marcie Zielińskiej (odczyt); 9 wersji tej notatki, w tym jedna Piotra.

Zrzuty: `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/fidelity/`
(`<ekran>-<szerokość>-{mock,app}.png`), pary obok siebie w podkatalogu `pairs/` (`<ekran>-<szerokość>-pair.png`).

### Ogólny wniosek

Edytor (treść, typografia prozy, tabela, menu `/`, `[[`, historia wersji, porównanie) jest blisko makiet. Ocena
"wygląda źle" bierze się prawie w całości z **ramy obszaru roboczego**: panele jako zaokrąglone karty z odstępami i
grubymi separatorami zamiast płaskich kolumn, jeden przewijany panel boczny (lista notatek ląduje pod 18 tagami, poza
ekranem), kontrolki 40 px tam, gdzie makieta ma 28 px, górny pasek bez kart z ikonami i bez prawego paska ikon, wiersz
meta rozbity na dwie linie z avatarem 11 px, oraz błąd: wiersz meta znika przy drugiej otwartej notatce. To jest
głównie kompozycja addonu (`ui_workspace.rs`) i kilka braków w SDK, a nie edytor.

### Tabela różnic

Ważność: wysoka = widoczne od razu albo zła struktura; średnia; niska.

#### A. Kompozycja addonu (`tentaflow-core/addons/notes/src/`)

| # | Ekran | Obszar | Makieta | Aplikacja (pomiar) | Ważność | Gdzie poprawić |
|---|---|---|---|---|---|---|
| A1 | N01 1440 | panel boczny - przewijanie | drzewko (Widoki/Foldery/Tagi) w górnej części, lista notatek w osobnym, własnym przewijaniu od y=494 | cały panel to jedna kolumna przewijana przez `tf-split__pane` (`scrollHeight` 1663 przy 884); nagłówek listy przy y=1109, więc lista jest poza ekranem; po otwarciu notatki panel sam przewija się o 779 px i nagłówek "Notatki" znika | wysoka | `ui_workspace.rs` (`ws-side-nav`: `ws-scopes` jako przewijany blok o ograniczonej wysokości, `list_block` jako `grow` z własnym przewijaniem) |
| A2 | N01/N10 | wysokość listy notatek | lista wypełnia resztę panelu do dołu | `ws-note-list` ma stałe 380-405 px; na 390 px pod listą 164 px pustego miejsca, widać 5 z 18 notatek | wysoka | `ui_workspace.rs` (`list_block`: `grow`, bez stałej wysokości); ewentualnie `layout-containers-renderers.js` jeśli `List` nie umie `height: Full` |
| A3 | N01 | wygląd paneli | płaskie kolumny: panel boczny 288 px na `--bg-2`, 1 px obramowania, bez zaokrągleń i odstępów | `panel_style()`: karta `rgba(255,255,255,.04)`, ramka, promień 12 px, padding 8 px; panel boczny 300 px; kontekst zaczyna się przy y=56 jako osobna karta | wysoka | `ui.rs` `panel_style()` + brak tokenu tła (patrz C1) |
| A4 | N01 | tagi w panelu | chmura znaczników `.nt-tagchip` 22 px, 11 px / 600 | każdy tag to wiersz listy 38 px, 14 px, "#vllm (4)"; 18 tagów = 683 px | wysoka | `ui_workspace.rs` `tags_section` (wiersz chipów zamiast `List`) |
| A5 | N01 | nagłówek listy | jeden wiersz: "Wszystkie notatki 2 431" 12 px / 700, pole "Filtruj" 28 px z lejkiem, ikona sortowania 28 px | tytuł 14 px; `SearchBox` 233x40; `Select` sortowania 233x40 w osobnym wierszu (razem 96 px zamiast 28) | wysoka | `ui_workspace.rs` `list_block` (sort jako `MenuButton` z ikoną); rozmiar pól - patrz C3 |
| A6 | N01 | nagłówek listy po wyborze folderu | "Spotkania 623" | "Folder 0/1" (nazwa folderu nie trafia do nagłówka) | średnia | `ui_workspace.rs` (`ws-list-title` dla `VIEW_FOLDER`) |
| A7 | N01 | wiersz notatki | 74 px; tytuł 13 / 600; po prawej ikony: pinezka, udostępniona, kropka obecności; data 11 px | 76 px; tytuł 14 / 600 ucinany do "Spotkanie z..." przez znacznik tekstowy "Przypięta"; brak ikony udostępnienia; data 11,9 px | średnia | `ui_workspace.rs` (szablon `ws-note-row`: ikony zamiast `Badge`) |
| A8 | N01 | sekcje Widoki/Foldery/Tagi | nagłówek 10 px / 800 z chevronem zwijania i "+" po prawej; "Ostatnie" w widokach | nagłówek 10,5 px / 400, bez zwijania; w miejscu "+" menu "⋯" 38x38; zamiast "Ostatnie" jest "Moje" | średnia | `ui_workspace.rs` (`views_section`, `folders_section`, `tags_section`) |
| A9 | N01 | drzewko folderów | ikona folderu, licznik wyrównany do prawej, chevron, "⋯" przy wierszu | brak ikon (wariant `Compact`), licznik w etykiecie "Praca (1)", strzałka tekstowa "▸", jedno menu "⋯" w nagłówku sekcji działa na zaznaczonym folderze | średnia | `ui_workspace.rs` (`TreeVariant::WithIcons`); licznik i menu wiersza - patrz C4 |
| A10 | N01 | pole szukania w panelu | "Szukaj lub przejdź do…" z `⌘K` na górze panelu | brak; szukanie jest chipem "Szukaj" na górnym pasku | średnia | `ui_workspace.rs` (`SearchBox` z `shortcut_hint`, otwiera paletę) |
| A11 | N01 | górny pasek - karty | karta 139x37, 12 px / 600, ikona pliku, tytuł z wielokropkiem, krzyżyk 20 px, aktywna z tłem obszaru pracy i linią akcentu u góry, "+" po kartach | karta bez ikony, 14 px, bez ucinania (karta "Architektura wspólnej wiedzy: notatki i projekty" ma ok. 360 px), krzyżyk 30 px, podkreślenie u dołu, brak "+"; pasek 48 px | wysoka | `ui_workspace.rs` (`ws-tab`: ikona, `max_lines`, szerokość) + C5 |
| A12 | N01 | górny pasek - prawa strona | po prawej ikony: lupa, Graf, skupienie, ustawienia, przycisk kontekstu (gdy zwinięty) | zaraz za kartami (nie do prawej): chipy tekstowe "Szukaj" i "Graf" 22 px, ikona "i" (kontekst), kwadrat (skupienie); przycisk panelu bocznego to ikona `list` zamiast `panel-left` | wysoka | `ui_workspace.rs` (`ws-tabbar`: odstęp `grow`, `icon_button` zamiast `Chip`, ikony `panel-left/right`) |
| A13 | N01 | nagłówek panelu kontekstu | zakładki 12 px / 600 w wierszu 38 px równym z górnym paskiem, przycisk `panel-right` w nagłówku | pasek kart rozciąga się nad kontekstem; kontekst pod nim od y=56, bez własnego przycisku zwijania | średnia | `ui_workspace.rs` (pasek kart tylko nad strefą pracy; przycisk w nagłówku kontekstu) |
| A14 | N01 | wiersz meta - błąd | zawsze widoczny | po drugiej otwartej notatce w sesji slot `ws-ed-meta` jest pusty (sprawdzone na 4 kolejnych notatkach, czekanie 6 s): brak autora, stanu, Udostępnij, folderu, tagów, menu, także przypięcia | wysoka | `ui_workspace.rs` `render_note` / wysyłka slotów `meta_slot`/`aside_slot` (albo `specialized-rich-editor-renderer.js`, jeśli slot nie jest podmieniany przy nowym `doc_path`) - do diagnozy |
| A15 | N01 | wiersz meta - układ | jeden wiersz 22 px: avatar 22 px w kolorze, nazwisko, obecni, "✓ Zapisano 12:41", avatary odbiorców 22 px, mały przycisk udostępniania 34x22, projekt, folder "Spotkania", tagi z "+N", "⋯" przy prawej krawędzi | dwa wiersze (76 px): avatar 11x11 (`size xs`), nazwisko 11,9 px, "Zapisano" bez godziny i bez ikony, avatary odbiorców 18 px nachodzące na siebie, `Button` "Udostępnij" 106x30, folder "Praca / Spotkania" (pełna ścieżka), tagi w drugim wierszu, "⋯" 38x38 za tagami | wysoka | `ui_workspace.rs` (`ws-meta`: rozmiar avatara, `nowrap`, kolejność, zwijanie tagów do "+N", folder jako sama nazwa) + C6 (stopniowe chowanie przy braku miejsca) |
| A16 | N01 | karty "Linkują tutaj" | karta 10 px promienia: tytuł 13 / 600 z ikoną (biały), ścieżka + data 11 px, fragment 12 px z wyróżnionym tytułem bieżącej notatki; cała karta klikalna | tytuł jako `Button` ghost w kolorze akcentu 11 px / 600; w drugiej linii sama godzina "14:08"; brak ścieżki folderu; fragment bez wyróżnienia; nagłówek sekcji bez licznika i bez strzałki | wysoka | `ui_links.rs` (karta: tytuł jako tekst, ścieżka, licznik w nagłówku); wyróżnienie - C7 |
| A17 | N01 | panel kontekstu bez LLM | Powiązania: przychodzące, wychodzące, wzmianki, podobne | sekcja "Powiązania automatyczne" z pomarańczowym "Skonfiguruj alias notes-llm" na stałe w panelu | niska | `ui_links.rs` (komunikat jako cichy wiersz albo raz, jak N09 "brak modelu") |
| A18 | N01 | klik w liście | klik = bieżąca karta, Ctrl/Cmd+klik = nowa | każdy klik w wiersz dodaje nową kartę (4 kliknięcia = 4 karty) | średnia | `ui_workspace.rs` (kroki otwierania z listy: podmiana aktywnej karty) |
| A19 | N01 | zaznaczenie w liście | wiersz otwartej notatki zaznaczony | zaznaczenie zostaje na poprzedniej notatce po otwarciu innej | niska | `ui_workspace.rs` (`selected` listy związane z `UI_ACTIVE_TAB`) |
| A20 | N09 | pusty start | duża plansza "Zacznij od pierwszej notatki" z trzema kartami (Napisz / Podyktuj / Zaimportuj, skróty N/D/I) i podpowiedzią `⌘K`; kontekst z krótkim tekstem | `EmptyState` "Brak otwartej notatki" przy górnej krawędzi; panel kontekstu z ikoną gwiazdek i dużym nagłówkiem | średnia | `ui_workspace.rs` `send_editor_placeholder`, `ui_links.rs` `send_ctx_placeholder` |
| A21 | N09 | kosz | wiersz: kto usunął (avatar), "zostanie usunięta za 28 dni", ikony przywróć/usuń przy najechaniu; stopka "Kosz czyści się sam po 30 dniach" + "Opróżnij"; baner "Tylko do odczytu" w jednym wierszu z przyciskami; pasek narzędzi wyszarzony | wiersz jak zwykła notatka; tekst i "Opróżnij kosz" nad listą; baner dwuwierszowy; pasek narzędzi ukryty | średnia | `ui_workspace.rs` (`trash_bar`, szablon wiersza w widoku Kosz) |
| A22 | N09 | offline | w meta "Offline - 3 zmiany czekają w tej karcie" w kolorze ostrzeżenia z ikoną; pasek w obszarze pracy z "Połącz ponownie" | w meta szare "Offline"; ramka ostrzeżenia nad treścią (z edytora); globalny pasek platformy u góry (decyzja P8d, zgodna) | średnia | `ui_workspace.rs` (`ws-meta-save`: ton ostrzeżenia, liczba zmian) |
| A23 | N10 | telefon - lista | nagłówek "Wszystkie notatki 2 431 ▾" 17 px / 800, lupa, "+"; poziomy pasek zakresów (Wszystkie, Przypięte, Ostatnie, Praca...); "Filtruj" + ikona sortu w jednym wierszu | mały chip "Wszystkie notatki 18"; brak paska zakresów (zakresy otwierają się jako pełna lista z tagami 38 px); filtr 40 px i `Select` 40 px w dwóch wierszach | wysoka | `ui_workspace.rs` (`phone_head`, poziomy `FilterChips` zakresów) |
| A24 | N10 | telefon - edytor | pasek z "wróć", kartą, ikonami (zakres, lupa, ustawienia, kontekst); pod tytułem meta w 3 krótkich wierszach | "wróć" + tytuł + "Zapisano" + ikona "i"; meta jak A15 | średnia | `ui_workspace.rs` (`ws-tabbar` w trybie telefonu) |
| A25 | N10 | telefon - kontekst | arkusz do połowy z uchwytem, zakładki, karty linków | arkusz z "Wróć do notatki"; karty jak A16 | niska | `ui_links.rs` (po A16 wystarczy) |
| A26 | N08 | oś historii - avatary | avatary w kolorze osoby (AK fioletowy, PJ morski), przy wspólnej wersji dwa | szare obrysy z inicjałami | średnia | `specialized-doc-history-renderer.js` (kolor z `VersionAuthor.tone`, który Core już wysyła) |

#### B. Generyczne renderery, komponenty i CSS (`tentaflow-core/www/`)

| # | Ekran | Obszar | Makieta | Aplikacja (pomiar) | Ważność | Gdzie poprawić |
|---|---|---|---|---|---|---|
| B1 | N01 | separatory paneli | 1 px `--border`, uchwyt niewidoczny | `tf-split__divider` 4 px, tło `rgb(31,37,72)`, pełna wysokość, wyraźny pas | wysoka | `layout-containers-renderers.js` / `controls.css` (`tf-split__divider`: 1 px linia + szersza strefa chwytu) |
| B2 | wszystkie | rozmiar bazowy interfejsu | 13 px | 14 px w całym shellu addonu (`.addon-app-shell`); etykiety widoków, drzewka, tytuły wierszy o 1 px większe | średnia | `addon-app.css` / `controls.css` (gęstość addonu `tf-text` body = 13 px) |
| B3 | N01/N02 | pasek narzędzi edytora | wyrównany do lewej, "⋯" przy prawej krawędzi; przyciski 24x28; przy 600 px widoczne listy i mikrofon | wyśrodkowany (od x=625 w kolumnie 561 px; w N02 od 585); przyciski 30x30; przy 1440 z otwartymi panelami listy idą do "więcej" (makieta zwija je dopiero poniżej 520 px) | średnia | `controls.css` (sekcja `tf-rich-editor__toolbar`), `lib/editor/toolbar.js` (progi zwijania liczone dla 30 px) |
| B4 | N02 | tryb źródła | tytuł, meta i pasek narzędzi zostają; źródło bez numerów linii, podgląd obok | pasek narzędzi znika; numery linii w `tf-code-editor`; po przełączeniu z przewiniętej notatki zewnętrzne przewinięcie zostaje i ekran jest prawie pusty (źródło i podgląd 150 px u góry) | średnia | `tf-rich-editor.js` (zerowanie `scrollTop` przy zmianie trybu, pasek narzędzi w trybie źródła), `lib/editor/source-preview.js` |
| B5 | N02 | podpowiedź `[[` | filtr po wpisanym tekście, wyróżnione litery, ścieżka folderu po prawej | pełna lista notatek alfabetycznie, bez ścieżki | średnia | `lib/editor/suggest.js` (ścieżka wymaga pola w kolekcji - addon `feed.rs`) |
| B6 | N02 | menu "więcej" | kolory jako rząd kółek (`nt-tb-swatch`) | sześć osobnych pozycji "Kolor: …" (menu 520 px) | niska | `lib/editor/toolbar.js` |
| B7 | N02 | statusbar - przełącznik trybu | `Wizualny` + dwie ikony, 133x20 | trzy etykiety (przy szerokim edytorze) albo trzy ikony 140 px na telefonie | niska | `tf-rich-editor.js` |
| B8 | N08 | porównanie - obraz | obraz widoczny po obu stronach | ramka z tekstem "schemat-klastra" zamiast obrazu | średnia | `lib/editor/version-compare.js` / `version-diff.js` (render `att:` jak w edytorze) |
| B9 | N08 | rodzaje wersji | "automatyczna" akcent, "oznaczona" bursztyn z bursztynową kropką, "przywrócenie" jasny | wszystkie w akcencie (kolor rodzaju nieużyty) | niska | `specialized-doc-history-renderer.js`, `controls.css` |
| B10 | N10 | telefon - pasek narzędzi | nad klawiaturą, zamiast dolnego paska trybów | przy edycji pasek narzędzi przykrywa dolny pasek trybów (ikony trybów prześwitują spod niego) | średnia | `tf-rich-editor.js` / `addon-app.css` (ukrycie `ws-modebar` gdy edytor ma fokus) |
| B11 | N01 | przycisk "Nowa notatka" | 28x28, tło akcentu 14% | 30x30, gradient z poświatą | niska | addon `new_note_icon` (wariant `secondary`/`ghost` z tonem) albo `controls.css` |

#### C. Brakujące możliwości SDK (nowy token, pole albo komponent)

| # | Potrzeba | Dla | Ważność | Gdzie |
|---|---|---|---|---|
| C1 | token tła "powierzchnia" (`--bg-2`) i obramowanie tylko z jednej strony w `BoxStyle` - dziś `BackgroundToken` ma tylko `none/subtle/muted/accent/inverse`, więc addon nie zbuduje płaskiej kolumny jak w makiecie | A3 | wysoka | `tentaflow-sdk-spec/src/protocol/ui/tokens.rs` + `layout-containers-renderers.js` |
| C2 | `Split` z cienkim separatorem (wariant) i pamięcią szerokości - lub zgoda, by B1 zmienić globalnie | B1 | wysoka | `Split` w katalogu + renderer |
| C3 | rozmiar `sm` (28 px, 12 px) dla `SearchBox` i `Select` (dziś 40 px, `tf-select` nie ma `size`) | A5, A23 | wysoka | katalog `0x0307`, `tf-searchbox.js`, `tf-select.js`, `controls.css` |
| C4 | `Tree`: licznik po prawej i akcje wiersza (`⋯`) w węźle (`nodes_path` ma tylko `{id,label,children}`; `badge` w `tf-tree` jest dla stanu pliku) oraz ikona chevronu zamiast znaku "▸" | A9 | średnia | katalog `0x0213`, `data-tree-empty-renderer.js`, `tf-tree.js` |
| C5 | karta-zakładka: `List` poziomy z ikoną, maks. szerokością i środkowym klikiem zamknięcia - albo komponent `DocTabs` | A11 | średnia | nowy komponent lub rozszerzenie `NavTabs` |
| C6 | "oddawanie" elementów wiersza przy braku miejsca (priorytety jak w SPEC: nazwisko, ścieżka, tagi pod "+N", napis "Udostępnij") - `Cluster` umie tylko zawijać | A15 | średnia | `Cluster` (`collapse_priority`) albo nowy `OverflowRow` |
| C7 | tekst z wyróżnionymi zakresami (fragment z `mark`) - `Text` nie ma zakresów, `RichText` to markdown | A16 (też N05) | średnia | pole `highlights: [(start,len)]` w `Text` |

### Odłożone (nie są lukami)

- **N7 - projekt:** chip "PRJ-7" w meta, sekcja Projekty w panelu, "+ Projekt", mosty; w scenach makiety projekt jest wszędzie.
- **N7 - obecność:** pierścień obecności "MZ" z kropką online przy autorze, obecni na liście (zielona kropka w wierszu).
- **N8 - kolor autora we fragmencie:** legenda "kto co napisał: Ty / Marta / usunięte" i podświetlenie wstawek kolorem osoby
  w porównaniu; dziś legenda "dodane / usunięte" i podkreślenie.
- **N5 - stan indeksu:** "Zaindeksowano · graf aktualny" w pasku stanu, sceny "Indeksowanie" i "Brak modelu" w N09.
- **N05 - wyszukiwanie** (powiązane, nie w zakresie tego audytu): karta Szukaj w aplikacji to pole + dwa chipy
  "Słowa/Znaczenie"; makieta ma zapisane i ostatnie zapytania, zakres "Notatki + projekty", filtry, odpowiedź z
  przypisami i panel "Zawęź" z encjami.

### Elementy zależne od konfiguracji backendu

- **Mikrofon w pasku narzędzi** pojawia się tylko, gdy działa alias `notes-stt`; na świeżym węźle go nie ma. Makieta
  pokazuje go zawsze. Decyzja: ukrywać (dziś) czy pokazywać wyłączony z podpowiedzią.
- **Powiązania automatyczne, encje, "Podobne"** wymagają `notes-llm`/`notes-embeddings`; bez nich panel kontekstu ma tylko
  linki (A17).
- **Avatary w kolorze osoby** w meta i historii: Core wysyła `tone` w `VersionAuthor`, ale stała paleta osób
  (`--nt-c1..c6`) nie ma odpowiednika w tokenach dashboardu.

### Zgodne (bez działań)

Typografia prozy (15 / 25,5 px, nagłówki 18 px / 700, kolumna 760 px), tytuł 28 / 800, wiki-link jako znacznik akcentu,
tabela z uchwytami wierszy i kolumn, menu `/` ze skrótami i stopką, okno udostępniania, oś historii (grupy dni,
"Bieżąca", "Oznacz wersję", strzałki), pasek porównania "Obok siebie / W tekście", przywracanie, przełączanie notatki bez
wskaźnika ładowania (treść po 60 ms), pasek statusu "181 słów · 1 min czytania · Wersja 9".

### Pakiety pracy (kolejność według wpływu na wygląd)

1. **R1 - rama obszaru (addon, `ui_workspace.rs`, `ui.rs`) + C1/C2/B1:** płaskie kolumny 288 / 1fr / 312, separatory
   1 px, osobne przewijanie drzewka i listy, lista do dołu panelu (A1, A2, A3, B1). Największa zmiana odbioru.
2. **R2 - błąd meta (addon albo renderer):** diagnoza i poprawka znikającego slotu przy drugiej notatce (A14), razem z
   klikiem w liście w bieżącej karcie (A18, A19).
3. **R3 - górny pasek i karty (addon + C5):** karty z ikoną i wielokropkiem, "+", ikony po prawej, nagłówek kontekstu
   na tej samej wysokości (A11, A12, A13).
4. **R4 - gęstość panelu bocznego (addon + C3/C4, frontend B2):** nagłówek listy w jednym wierszu 28 px, tagi jako chipy,
   sekcje zwijane z "+", drzewko z ikonami i licznikami, wiersz listy z ikonami, pole "Szukaj… ⌘K" (A4-A10).
5. **R5 - wiersz meta (addon + C6):** jeden wiersz, avatar 22 px, "Zapisano 12:41", mały przycisk udostępniania, sam
   folder, tagi pod "+N" (A15, A22).
6. **R6 - karty powiązań (addon `ui_links.rs` + C7):** A16, A17, A25.
7. **R7 - telefon (addon):** pasek zakresów, nagłówek listy, pasek narzędzi nad paskiem trybów (A23, A24, B10).
8. **R8 - edytor i historia (frontend):** pasek narzędzi do lewej i progi zwijania, tryb źródła, `[[` z filtrem i
   ścieżką, obraz w porównaniu, kolory w historii, menu kolorów (B3-B9, A26).
9. **R9 - stany N09 (addon):** pusty start z trzema drogami, kosz, offline w meta (A20-A22).

Każdy pakiet kończy się zrzutami obok makiet na danych jak wyżej (puste dane ukrywają A1, A2, A4, A7).

### SDK pod zgodność z makietami (C1-C4, C6, C7) - kontrakt na drucie

Tylko kierunek addon → Core → przeglądarka. Istniejące wektory golden bez zmian (nowe pola są
opcjonalne); codegen Rust i C# odświeżony.

- **C1:** `BackgroundToken::Surface` (`"surface"`, 5) = nieprzezroczysta płaszczyzna panelu (`--bg-2`),
  bez blur i przezroczystości. Płaska kolumna = `BoxStyle { background: Surface, radius: None,
  border: tylko jedna krawędź }` - promień i krawędzie per strona już były.
- **C2:** bez zmian w SDK: `Split.divider = SplitDivider::Line` to separator 1 px (pole trafienia 8 px),
  `Split.size_path` pamięta szerokość. Addon przechodzi z `Handle`/`None` na `Line`.
- **C3:** `SearchBox.size: Option<InputSize>` (klucz 7, brak = md). `Select`/`MultiSelect`/`Combobox`
  miały `size` w specyfikacji; brakuje tylko CSS `sm` = 28 px, font 12 px.
- **C4:** `Tree.row_menu: Option<Vec<MenuItem>>` (klucz 5) + handler `context_menu` z `{node_id, id}`;
  klucze węzła `count` (licznik) i `menu` (podzbiór id pozycji, `[]` chowa wyzwalacz).
- **C6:** `Box.collapse_priority: Option<u8>` (klucz 12): w niezawijanym rzędzie chowany od najwyższego
  numeru, 0/brak = nigdy. "+N" przy tagach nie wynika z tego pola.
- **C7:** `Text.highlights: Option<BindRef>` (klucz 8): `[[start, len], ...]` w znakach Unicode.
- **Karta dokumentu (A16):** bez nowego komponentu - `Card { clickable }` z `Cluster` (ikona + tytuł),
  `Text` caption ze ścieżką i `Text` z `highlights` na fragment.
- **"+N" w wierszu (N01):** `Cluster.overflow_indicator: Option<bool>` (klucz 5), tylko z `wrap = false`:
  chip `+N` z liczbą dzieci schowanych przez `collapse_priority`, popover z nimi po aktywacji; tylko klient.
- **Otwieranie w bieżącej karcie (NOTATKI_PLAN ~978):** `LocalAction::ListReplace { path, old, value,
  max_len, select_path }` (dyskryminant 21, pola 1-5): `value` już jest → tylko zaznacz; inaczej `old`
  zastąpiony na swojej pozycji; brak `old` → jak `ListAdd`. Addon musi zadeklarować `list_replace` w
  `[local_capabilities] declarations`. Wektor golden `handler_list_replace` (Rust i C#).
- **`EventKind::ItemAuxClick`** (`"item_aux_click"`, 80) na `List`: Ctrl/Cmd+klik i środkowy przycisk,
  najpierw zapis `selected_path`, params `{id, index}`; bez handlera taki klik = `item_click`.
- **Ikony:** `IconName` 142-146: `panel_left`, `panel_right`, `sort`, `hash`, `focus` (glify z
  `mockups/notatki-20261202/shared/sprite.js`); symbole `i-*` w `index.html` i `icon-*` w `img/icons.svg`
  dodaje frontend.

Żadne z tych dodatków nie idzie od Core do addonu (drzewa UI, handlery i `EventKind` addon tylko
koduje), więc `ADDON_WIRE_REV` dalej 2. Lock: `BackgroundToken.Surface`, `EventKind.ItemAuxClick`,
`IconName.PanelLeft..Focus`, `LocalAction.ListReplace` + 5 pól.

## R8 - edytor i historia (frontend) - wynik

Zakres: `www` (JS/CSS/i18n), bez addonu i bez Rust. Weryfikacja na zasianych danych (port 18977),
pary makieta | aplikacja w 1440 i 390 (N02 główny, źródło, `[[`, 390; N08 1440, obraz, 390).

**Pasek narzędzi (N02).** Pasek wyrównany do lewej jak w makiecie: rząd 40 px, padding 20 px, przyciski
28 px, separator 1x18 px, select 108 px, rozmiar 50 px. "Więcej" stoi przy prawej krawędzi
(`margin-left:auto`). Usunięte auto-marginesy, które centrowały grupy. Wariant wąski działa przez
container query (≤663 px: przyciski 24 px, select 88 px), więc przy otwartych panelach (561 px)
wszystkie grupy zostają na pasku i nic nie spada do "więcej" wcześniej niż w makiecie.

**Tryb źródła.** Pasek nie znika: jest widoczny, przygaszony i `inert` (`toolbar--inert`). Przy wejściu
w źródło przewijanie wraca na górę, więc przełączenie z przewiniętej notatki nie zostawia prawie
pustego ekranu.

**Podpowiedź `[[`.** Lista filtruje się w trakcie pisania. Dopasowany fragment tytułu jest
pogrubiony: nowy atrybut `match` w `tf-menu-item`, ustawiany w `suggest.js` i `wikilinks.js`.

**Historia (N08).**
- Kolorowe awatary: paleta `presence.js` jak w makiecie, bez szarego i bez różowego, który był za
  blisko czerwieni usunięć.
- Porównanie obok siebie z przełącznikiem "Obok siebie / W tekście".
- Legenda "kto co napisał": jedna próbka `ins` na osobę w jej kolorze, plus "usunięte".
  Do legendy dochodzi "dodane", gdy autor nie jest znany.
- Przypisanie słów: `attributeWords` w `version-diff.js` dopasowuje do 12 nowszych wersji przez
  LCS tokenów. Obrazy liczą się jako jeden token. Wersja z kilkoma autorami daje autora nieznanego.
- Brakujące nowsze wersje są doczytywane po kolei.
- Tag dodanego bloku ma kolor autora.
- Obrazy w porównaniu renderują się po obu stronach (leasy z `note-media.js`, zwalniane w `destroy`).

**Gęstość (globalnie, `controls.css`).** Do wysokości z tokenów `control.height`:
- `tf-button`, `tf-input`, `tf-select`, `tf-combobox` i `tf-multiselect`: 36 px;
- `tf-searchbox`: 36 px;
- przyciski `sm`: 28 px.

Obszar roboczy addonu ma tekst 13 px (`typography.scale.body`); proza notatki zostaje 15 px.
Na zrzutach ekranów Użytkownicy i Ustawienia nic się nie rozjechało.

**i18n.** Doszedł klucz `version_who` we wszystkich 5 locale.

**Testy.** Edytor, collab i komponenty: 96/96. Pełne `npm test`: 715 testów, 9 porażek, czyli
8 z bazy plus "every strict renderer allows exactly the field keys the spec defines". Ta ostatnia
wynika z nowych props SDK (Box/Tree/Text/SearchBox) agenta Core. Zniknie po dodaniu ich rendererów.

**Nie zrobione (poza zakresem frontendu albo czeka na SDK):**
- Ścieżka folderu w `[[`: element notatki ma tylko `folder_id`, a foldery są osobną kolekcją.
  Potrzebny jest prop RichEditor albo dane z addonu.
- Numery linii w `tf-code-editor` w trybie źródła zostały. Makieta ich nie ma.
- B6 (próbki kolorów) i B7 pominięte jako niski priorytet. B10 należy do addonu (R7).
- Legenda pokazuje nazwy osób, nie "Ty".
- W 1440 przełącznik "Obok siebie / W tekście" zawija się do drugiego wiersza pod podsumowaniem.
  W makiecie stoi w tym samym rzędzie.

## R2 - błąd meta i klik w liście (addon) - wynik

**A14 - przyczyna w rendererze, nie w addonie.** Addon wysyła przy każdym otwarciu notatki dwa komunikaty w
tej kolejności: `SlotContent ws-editor` (nowy `RichEditor`) i `SlotContent ws-ed-meta`. Renderer `RichEditor`
nie ma updatera, więc reconcile podmienia cały `tf-rich-editor` (nowy element, nowy host
`data-slot-id="ws-ed-meta"`). `SlotManager` dowiaduje się o nowym hoście dopiero z `MutationObserver`
(mikrozadanie), a `ws-ed-meta` przychodzi synchronicznie wcześniej: wpis slotu wskazuje jeszcze stary,
odłączony host, `_applySlotContent` robi reconcile w nim (dowód: obserwator na starym hoście widzi
`Praca / Spotkania` i menu notatki "Retro sprintu 23" wpisane przy `isConnected=false`). Potem obserwator
wyrejestrowuje stary host (`unregisterSlot` czyści jego treść i `_pendingContent`), rejestruje nowy - bez
żadnej treści do odtworzenia. Pierwsza notatka działa, bo placeholder nie ma hosta meta: treść trafia do
`_pendingContent` i jest odtworzona. To samo dotyczy `ws-ed-aside` (przypięcie).

Poprawka należy do `www/js/sdk-runtime/slot-manager.js` (frontend):
1. `handleSlotContent` (i `Clear/Show/Hide`): gdy `entry.element.isConnected === false`, wyrejestrować
   wpis, poszukać w obserwowanym korzeniu połączonego `[data-slot-id="<id>"]`; jest - `registerSlot` i
   zastosować treść; nie ma - zbuforować w `_pendingContent`.
2. `_autoUnregisterTree`: wyrejestrować id tylko wtedy, gdy `this._slots.get(id).element` jest usuwanym
   węzłem (albo leży w nim) - inaczej spóźniona mutacja usunięcia skasuje już przepięty slot.
3. Test regresji w testach slot-managera: podmiana elementu z hostem slotu i `SlotContent` dla tego slotu w
   tym samym zadaniu, bez czekania na obserwator - treść ma być w nowym hoście, także po przebiegu
   obserwatora.

Addon nie dostał obejścia ani testu (błąd nie jest w jego logice).

**A19 - zaznaczenie idzie za otwartą notatką (zrobione).** `UI_LIST_SELECTED` przeniesione do `ui.rs` jako
osobna ścieżka zaznaczenia listy (nie aktywna karta: klik w liście zapisuje ją przed swoim handlerem, a
kroki kart muszą jeszcze widzieć, która karta była aktywna - potrzebne dla A18). Nowy krok `follow_active()`
(Conditional bez Sequence: brak karty = `DeleteState`, inaczej `set_from` z `UI_ACTIVE_TAB`) stoi po każdej
zmianie aktywnej karty: `open_note_handler`, nowa notatka, karta Szukaj i Graf, klik w pasku kart, zamknięcie
karty, zamknięcie karty usuniętej notatki, "Utwórz" z linku. `UI_LIST_SELECTED` jest w `persist`, więc reload
zachowuje zaznaczenie. Sprawdzone w Chromium 1440 (port 18991, 18 notatek): otwarcie z listy, klik w kartę i
zamknięcie karty przenoszą zaznaczenie na notatkę widoczną w edytorze.

**A18 - klik w liście w bieżącej karcie: potrzebne SDK.** `NOTATKI_PLAN.md` (linia ok. 978): "Kliknięcie na
liście otwiera w bieżącej karcie, a `Ctrl/Cmd`+klik w nowej" (o środkowym przycisku plan nic nie mówi;
wiki-link zawsze w nowej karcie). Istniejące akcje lokalne nie wyrażą podmiany: `ListAdd` dopisuje na koniec,
a `StateCondition` nie ma "zawiera", więc nie da się rozróżnić "cel już otwarty - tylko aktywuj" od "podmień
bieżącą kartę". Potrzebne:
- `LocalAction::ListReplace { path, old: BindRef, value: BindRef, max_len, select_path }`: gdy `value` (ten sam
  element jak w `ListAdd`) już jest - tylko zaznaczenie; gdy jest `old` - zastąpienie go na jego pozycji i
  zaznaczenie; inaczej jak `ListAdd`.
- Rozróżnienie kliknięcia z modyfikatorem w `List`: nowy `EventKind` `item_aux_click` (Ctrl/Cmd+klik oraz
  środkowy przycisk), który tak samo zapisuje `selected_path`. Addon: `item_click` = `ListReplace` bieżącej
  karty, `item_aux_click` = dzisiejsze otwarcie w nowej karcie.

**Testy:** `tentaflow-addon-notes` 170/170 (w tym spacer powłoki: brak zagnieżdżonych Sequence).

## R8b - renderery nowych pól SDK i naprawa slotów (frontend) - wynik

**Renderery (C1-C4, C6, C7 oraz `Cluster.overflow_indicator`).**
- **C1 `surface`:** `--tf-bg-surface` = `--bg-2`, nieprzezroczyste i bez blur. Obsługa w `BoxStyle`
  oraz w klasach Flex i Card.
- **C2 `Split.divider = line`:** separator zajmuje 1 px układu. Pole trafienia 8 px daje wystający
  pseudo-element nad panelami, więc między płaskimi kolumnami nie zostaje pasek tła. Najechanie lub
  przeciąganie podświetla linię kolorem akcentu.
- **C3 `size = sm` (28 px, 12 px):** dla SearchBox (klucz 7, brak = md), Select, MultiSelect
  i Combobox. Klasy `--size-sm` mają teraz CSS.
- **C4 Tree:**
  - licznik `count` przy prawej krawędzi;
  - wyzwalacz "⋯" (`tf-button`) jest widoczny przy hover, focus, zaznaczeniu, otwartym menu
    i zawsze na dotyku, a wtedy zastępuje licznik;
  - prawy klik oraz Shift+F10 / klawisz ContextMenu otwierają to samo menu. Z klawiatury fokus
    wchodzi w listę;
  - `menu: []` chowa wyzwalacz, a prawy klik zostawia wtedy menu przeglądarki;
  - wybór pozycji wysyła `context_menu {node_id, id}` i nie zmienia zaznaczenia;
  - chevron zamiast "▸";
  - pozycje menu buduje `buildMenuItems`, wyeksportowane z `action-menu-renderer.js`; podzbiór
    pozycji poprawnie chowa separatory.
  - Nowy klucz i18n `components.tree_row_menu`.
- **C6 `Box.collapse_priority`:** chowanie działa w Cluster `wrap=false`, we Flex z rzędem
  `no_wrap` i w Box z rzędem.
  - Mechanizm: ResizeObserver plus MutationObserver. Każde przeliczenie zaczyna od pokazania
    wszystkiego, potem chowa od najwyższego numeru, a równe numery razem.
  - Kryterium "mieści się": rząd nie przepełnia się i żadne pokazane dziecko nie jest węższe niż
    jego treść. Dzieci flex kurczą się, zanim rząd się przepełni, więc samo przepełnienie nie
    wystarczało.
  - Uwaga dla kompozycji: celowo ucinany tekst w takim rzędzie (np. `max_lines`) też liczy się
    jako "nie mieści się".
- **`Cluster.overflow_indicator`:** chip "+N" na końcu rzędu, jego szerokość wlicza się do miejsca.
  Otwiera panel z prawdziwymi, schowanymi dziećmi, więc ich handlery działają. Escape i klik poza
  panelem zamykają go, a dzieci wracają na swoje miejsca. Nowy klucz i18n
  `components.collapse_more` z liczbą mnogą.
- **C7 `Text.highlights`:** zakresy liczone w znakach Unicode (`Array.from`) i nakładane po
  `format`. Wyjście poza tekst jest przycinane, nakładające się zakresy łączone, niepoprawne wpisy
  pomijane. Każdy zakres trafia do `<mark>` w odcieniu akcentu.

Weryfikacja: minimalna strona z prawdziwym `ComponentRenderer` i Chromium, w 900 px i 390 px
(dotyk).
- Pola 28 i 36 px, czcionka 12 px.
- Zakresy w tekście z emoji.
- Separator Split o szerokości 1 px z polem trafienia ±3.5 px; tło `surface` = `#0a0d24`.
- Drzewo: liczniki, wyzwalacze, podzbiór menu, prawy klik, Shift+F10. Zdarzenia
  `context_menu {work, del}` i `{home, rename}`; zaznaczenie bez zmian.
- Rząd 900 / 520 / 330 / 700 px: brak, +1, +4, brak. Panel chipu i powrót kolejności po Escape.

**Naprawa A14 (pusty wiersz meta od drugiej notatki) - `slot-manager.js`.**
- `handleSlotContent`: gdy zarejestrowany element slotu jest odłączony, slot jest wyrejestrowany,
  a następnie przypięty do podłączonego elementu z tym samym `data-slot-id`. Gdy takiego nie ma,
  treść czeka w buforze.
- Obserwator przy usunięciu wyrejestrowuje slot tylko wtedy, gdy jego element jest usuniętym
  węzłem albo leży w nim, więc spóźnione usunięcie nie cofa przepięcia.
- Jeden test regresji: element zastąpiony i treść wysłana w tym samym zadaniu, obserwator
  uruchomiony potem. Na starym kodzie test daje "", na nowym przechodzi.

**Testy.** Test zgodności kluczy rendererów ze specyfikacją przechodzi. SlotManager: 37/37.
`npm test`: 715 testów, 9 porażek:
- "every refusal code…" (z bazy);
- 8 plików `sdk-runtime/*-renderer.test.js`, które padają już przy ładowaniu modułów:
  - 7 przez łańcuch `bootstrap` → `lib/addon-files.js` (plik nieśledzony) → bezwzględny import
    `/js/protocol/api-binary-shim.js`, którego Node nie rozwiązuje;
  - `feedback-overlay` przez `tf-modal.js` → bezwzględny import `/js/i18n.js`.
- Te zmiany nie są przyczyną żadnej z tych porażek. Wśród tych plików jest
  `data-tree-empty-renderer.test.js`, więc testy jednostkowe Tree nie uruchamiają się w Node;
  zachowanie Tree sprawdziłem w przeglądarce.

## R8c - prawdziwy baseline testów, list_replace, item_aux_click, ikony, Cluster "+N" (frontend) - wynik

**Korekta raportu R8b.** Osiem plików testów rendererów SDK, które „padały przy ładowaniu”,
to była regresja N4, a nie baseline. Moja wcześniejsza diagnoza (bezwzględne importy) była
błędna: uruchamiałem pliki bez `--import ./js/_test-register.js`. Na HEAD (worktree w
scratchpadzie, już usunięty) wszystkie osiem przechodzi.

Przyczyna: testy rendererów definiują atrapy komponentów tylko wtedy, gdy prawdziwe nie są
zarejestrowane. Graf importów `bootstrap.js` w N4 zaczął rejestrować prawdziwe
`tf-button`, `tf-menu`, `tf-modal`, `tf-chip` i `tf-input`. Wynikało to z importów
w trzech plikach:
- `specialized-rich-editor-renderer.js` (tf-rich-editor);
- `specialized-doc-history-renderer.js` (tf-button, tf-chip);
- `lib/editor/version-actions.js` (tf-toast, tf-avatar).

Naprawa:
- importy usunięte z rendererów;
- `tf-rich-editor` importuje `modules/addon-app.js` obok bootstrapu;
- `version-actions.js` bierze `tf-toast` z rejestru (`customElements.get`), a komponenty
  definiuje `components/index.js`.

Przy okazji wyszedł błąd w Tree: `menu.close()` na niezaktualizowanym `tf-menu`. Otwieranie
i zamykanie idzie teraz przez atrybut `open`. Wynik: `data-tree` 23/23.

**Baseline po zmianach:** `npm test` daje 715 testów, 714 pass i 1 fail. Jedyna porażka
jest wcześniejsza: `tentanas/format.test.js` „every refusal code…”, czyli brak tłumaczeń kodów
odmowy, poza zakresem N4. Test wydajności `collection-store` (limit 30 ms) bywa niestabilny:
w jednym przebiegu zmierzył 31,1 ms, w kolejnym przeszedł.

**`list_replace`** (`local-actions.js`, 22. wariant LocalAction):
- funkcja `listReplace(current, old, value, maxLen)`;
- `value` już jest w tablicy: pozycje się nie zmieniają;
- w przeciwnym razie zastępuje pierwszy element równy `old`, w tym samym miejscu;
- `old` nieobecne, null albo nieznalezione: działa jak `list_add` z `max_len`;
- `select_path` jest zapisywane zawsze;
- `value` równe null: nic się nie dzieje;
- równość i identyfikator zaznaczenia są takie same jak w `list_add`.

W teście §10.3 dodałem trzy asercje, a liczba wariantów w teście wynosi teraz 22.

**`item_aux_click`** (List):
- `tf-list` emituje `item-click` z `aux: true` dla Mod+click (Cmd na Apple, Ctrl gdzie
  indziej) oraz dla `auxclick` z `button === 1`;
- klik w kontrolkę wewnątrz wiersza i klawiatura nie wywołują aux;
- renderer zapisuje `selected_path`, a potem emituje `item_aux_click {id, index}`, jeśli
  lista ma taki handler; bez handlera emituje `item_click`;
- `item_aux_click` jest na białej liście EventKind.

Wykrywanie platformy to teraz jedna funkcja `isMacPlatform()` w `utils.js`. Usunąłem jej
dwie kopie z `addon-app.js` i `tf-command-palette.js`. Dodałem jeden test regresji w
`data-list-renderer.test.js` (środkowy przycisk, Mod+click, brak handlera, prawy przycisk).

**Ikony** `panel_left`, `panel_right`, `sort`, `hash`, `focus`:
- symbole `i-*` w `index.html` i `icon-*` w `img/icons.svg`, glify z
  `mockups/notatki-20261202/shared/sprite.js`;
- nazwy dopisane do `ICON_NAMES`; zestaw jest zgodny 1:1 z `icon_name.rs` (147);
- test liczności `icon-renderer.test.js` poprawiony na 147;
- `icon-sprite.test.js` przechodzi.

**Cluster "+N"** porównany z ostateczną specyfikacją (klucz 5, tylko przy `wrap=false`):
- chip nie ma `collapse_priority`, więc nigdy nie jest chowany;
- jest widoczny podczas sprawdzania, czy rząd się mieści, więc jego szerokość wlicza się
  do miejsca w rzędzie;
- gdy nic nie jest schowane, chipu nie ma;
- klik, Enter i Spacja działają natywnie przez przycisk `tf-button`;
- popover pokazuje te same dzieci w kolejności rzędu, zawinięte, z działającymi handlerami;
- Escape i klik poza popoverem go zamykają;
- działa tylko po stronie klienta.

Poprawka semantyki: `aria-haspopup="dialog"` (wcześniej `true`, co czytnik ogłaszał jako
menu), a panel ma `role="dialog"` z etykietą z nowego klucza `components.collapse_panel`
(we wszystkich pięciu językach, z liczbą mnogą). Etykieta chipu to nadal
`components.collapse_more`.

Nic nie zostało skomitowane.

### Wczytanie pokoju przy zajętej bazie (błąd z P9)

Pierwsze wczytanie pokoju po starcie, gdy indeksowanie pisało do bazy addonu, kończyło się
`Closed{not_found}` i edytor zamykał istniejącą notatkę. Dwie przyczyny w `collab/`:

- `store::arm_running` czytał, a potem pisał w transakcji DEFERRED; gdy inny pisarz zatwierdził
  coś w międzyczasie, SQLite zwracał SQLITE_BUSY od razu, bez `busy_timeout`. Teraz IMMEDIATE.
- `spawn_load` zamieniał KAŻDY błąd wczytania na `not_found`. Teraz błąd przejściowy (`is_retryable`:
  busy, locked, limit puli) jest ponawiany po 200/400/800/1600/3200 ms, a to, co dalej zawodzi,
  zamyka uchwyty nowym `CollabCloseReason::Unavailable` (`"unavailable"`, 7); zatrzymywana instancja
  daje `expired`. `not_found` zostaje tylko dla potwierdzonego braku (szkic bez wiersza rodzica).
  Bez bumpu `ADDON_WIRE_REV`: ramka `Closed` idzie od Core do przeglądarki, addon jej nie dekoduje.

Test `a_busy_store_on_load_is_retried_not_reported_missing` wstrzykuje dwa błędy „database is
locked” przy wczytaniu i oczekuje `Hello` bez `Closed`.

### Limit pokoi przy zapisie zbiorczym (błąd 4 z P9)

`Collab::write` zwalnia pokój, którego nikt nie ma otwartego, zaraz po zapisaniu (`retire` bez
wymuszenia: najpierw kolejka, generacja i stan, dopiero potem wyjście z mapy). Pokój, który nie
zapisał wszystkiego, zostaje i ponawia jak dotąd. Dodatkowo `Collab::room` przy limicie
`MAX_ROOMS_PER_INSTANCE` zwalnia jeden bezczynny pokój (bez uchwytów, wszystko zapisane) zamiast
od razu zwracać `Quota`; `Quota` zostaje tylko, gdy każdy pokój instancji jest w użyciu. Nic nie
jest gubione po cichu. Test `a_bulk_write_does_not_stop_at_the_room_cap`: 257 zapisów bez pokoju
po każdym, potem zapis przy 256 bezczynnych pokojach.

### 38/40 zapisów „niezmaterializowanych” (obserwacja 7 z P9)

Przyczyna w teście, nie w produkcie: wzorzec był identyczny we wszystkich przebiegach (38 × false,
2 × true na końcu). Zapisana notatka wskakuje na górę listy, a `pick` to pierwszy widoczny wiersz
inny niż aktywny, więc zapisy chodzą na zmianę po DWÓCH notatkach. Kontrola porównywała notatkę z
treścią po danym zapisie, a notatka trzymała już późniejszą; prawdziwe były tylko ostatnie zapisy
obu notatek. `addon-action-budget.spec.js` porównuje teraz każdą notatkę z jej końcową treścią.

Przy okazji poprawiony błąd produktu z tej samej ścieżki: `materialize::run_group` po błędzie
odczytu dokumentu (zajęta baza) usuwał go z kolejki, a zapis trafiał do widoku dopiero po
następnym starcie instancji (z trwałego znacznika). Teraz błąd przejściowy ponawia odczyt po 1 s
(`STORE_RETRY_DELAY`); inne błędy zostawiają jak dotąd sam znacznik. Test
`a_busy_store_on_materialize_is_read_again`.

### SDK dla makiet, druga tura (a-e) - kontrakt na drucie

Wszystko opcjonalne, bez bumpu `ADDON_WIRE_REV` (2): drzewa UI dekoduje tylko Core i przeglądarka.
Lock: dopisane `ListOrientation.Wrap = 2`. Golden: `rich_editor_history_component` niesie
klucze 14 i 15 (Rust, C#, `vectors.txt`).

- (a) Chmura tagów: `ListOrientation::Wrap` = 2 (`"wrap"`) w `List.orientation` (klucz 11).
  Elementy od lewej, łamane na linie; każdy klikalny (`item_click {id, index}`), licznik z
  szablonu (`__item.count`); strzałki jak w poziomej. Pozioma i wrap odmawiają `virtualize`.
- (b) `MenuButton.selected_path` (klucz 5, `StatePath`, pod `__ui`): przeglądarka zapisuje id
  wybranej pozycji przed `select`; pozycja o id równym wartości ma znacznik wyboru.
- (c) Nowy komponent `Icon`, tag 0x0227 (sekcja danych): 0 `glyph: IconRef` (named: name, size,
  tone | asset), 1 `label: BindRef?` (brak = dekoracyjna, `aria-hidden`; jest = `role="img"`).
  Bez pól `icon` w elementach listy i karcie: wiersze składają `Icon` w szablonach, `TabItem`
  ma już `icon`.
- (d) `RichEditor.dictation_disabled_reason` (klucz 14, `BindRef?`): mikrofon wyłączony z tym
  tekstem jako podpowiedzią.
- (e) `RichEditor.focus_path` (klucz 15, `StatePath?`, pod `__ui`): przeglądarka pisze `true` przy
  fokusie treści i `false` po jego utracie.

`MenuButton.selected_path` i `RichEditor.focus_path` spoza `__ui` odrzuca `validate_tree`
(walidator dekoduje te komponenty typowo, jak `List`).

## R1, R3-R7 - układ obszaru roboczego (addon) - wynik

Zrobione w addonie (bez commita):

- R1: kolumny płaskie (`BackgroundToken::Surface`, `SplitDivider::Line`), nagłówki kolumn 38 px z dolną linią.
  Sekcje widoków, folderów i tagów przewijają się osobno (najwyżej 50% wysokości kolumny).
  Lista notatek wypełnia resztę wysokości (`grow` + `min_height 0`) i nie ma już stałej wysokości.
- R3: nagłówek listy to jeden wiersz: filtr (`SearchBox` sm) i sortowanie (`Select` sm, 132 px).
- Foldery: `Tree` z ikonami, liczbą notatek w kluczu `count` (etykieta to tylko nazwa), menu wiersza `row_menu`
  (nowy podfolder, zmiana nazwy, przeniesienie, usunięcie) i `ContextMenu`. "+" w nagłówku sekcji tworzy folder główny.
  Menu sekcji `ws-folder-menu` usunięte. Usunięte nieużywane klucze `notes.folders.menu` i `notes.list.folder` (5 lokali).
- R4: wiersz meta w jednej linii: awatar, nazwa (`collapse_priority` 2), stan zapisu, udostępnianie jako `IconButton`,
  folder (priorytet 1), do 12 chipów tagów (priorytety 1..12) w `Cluster` z `overflow_indicator`, menu notatki.
- R5: karty powiązań: `Card` klikalna, tytuł, ścieżka folderu i data, fragment z podświetleniem (`Text.highlights`)
  dla linków przychodzących (`wikilinks::link_snippet`).
- R6: pasek kart: przełącznik panelu (`PanelLeft`), karty z tytułem przyciętym do 112 px, "+", po prawej ikony
  Szukaj, Graf, panel kontekstu (`PanelRight`) i tryb skupienia (`Focus`) zamiast chipów Szukaj/Graf.
- A18: klik w wiersz listy otwiera notatkę w BIEŻĄCEJ karcie (`list_replace`, old = aktywna karta; z karty
  Szukaj/Graf dodaje kartę), środkowy przycisk (`item_aux_click`) otwiera nową kartę. Zaznaczenie listy idzie za notatką.
- e2e: `notes-folders-trash.spec.js` przepisany na "+" i menu wiersza oraz liczbę w `.tf-tree__count`;
  `notes-wikilinks-fts.spec.js` na karty powiązań.

Weryfikacja: `cargo test -p tentaflow-addon-notes` 170/170, release-fast, Chromium na 18991, dane z 18 notatkami
i 6 folderami. A14: wiersz meta jest dla każdej z 6 kolejno otwartych notatek. A18: 5 kliknięć w wiersze daje
jedną kartę z kolejnymi notatkami, środkowy klik dodaje drugą kartę. Pary 1440 i 390 (N01, N10 lista, N10 edytor).

Błędy frontendu znalezione przy weryfikacji (sprawdzone na kopii `www` w scratchpadzie, w repo nie zmieniałem):

1. `data-tree-empty-renderer.js` `validateNode`: `count` przychodzi ze stanu jako BigInt (`value_to_js` daje BigInt
   dla każdej liczby), więc `Number.isInteger` odrzuca węzeł i CAŁE drzewo folderów jest puste.
2. `layout-containers-renderers.js` `renderBox`: `collapse_priority` też jest BigInt; walidacja rzuca, a
   `JSON.stringify(BigInt)` w komunikacie rzuca drugi raz. Slot `ws-ed-meta` się nie renderuje (wygląda jak A14).
   Ten plik ma już `requireU8`, który obsługuje BigInt - wystarczy go użyć.
3. `data-text-renderer.js` `highlightRanges`: pary z BigInt są po cichu pomijane, więc nie ma żadnych podświetleń.
4. "+N" w `Cluster` liczy dzieci ukryte przez `Show`/`Conditional` (nieobecne tagi): notatka z 3 tagami pokazuje "+10".
   Licznik powinien pomijać dzieci `hidden`.

Potrzeby SDK, których addon nie da się zrobić bez obejść:

- chmura chipów tagów: `List` (albo kolekcja) z zawijaniem w poziomie;
- sortowanie jako ikona: `MenuButton` z `selected_path` (wybór zapisuje się do stanu);
- ikony w wierszach listy, na kartach i w tytule karty powiązań: samodzielny komponent `Icon` (lub `icon` w szablonie
  elementu listy/zakładki);
- mikrofon wyłączony z podpowiedzią przy braku aliasu `notes-stt`: pole `RichEditor` z tekstem powodu wyłączenia dyktowania;
- telefon: pasek narzędzi edytora vs pasek trybów (B10): stan fokusu edytora dostępny w stanie UI;

## P9 - wynik

Binarka `./target_shared/release-fast/tentaflow`, port 18995, świeży katalog danych, www z dysku (`TENTAFLOW_WWW_DIR`).
Porównanie zrzutów z makietami pominięte na decyzję PM (przebudowa wyglądu). Selektory: tagi komponentów, role, atrybuty, teksty i18n.

### Specy (Chromium / WebKit)

| Spec | Chromium | WebKit |
|---|---|---|
| `notes-editor.spec.js` | 5/6 (pada `table handles`, błąd 1) | 5/6 (to samo) |
| `notes-collab.spec.js` | 3/3 na binarce sprzed przebudowy UI; powtórka na binarce z 16:07 (przebudowa wyglądu Notes w toku): 1/3, dwa testy czekają na `btn-share-open`, którego nowy układ nie pokazuje (dryf UI, nie błąd collab) | 3/3 |
| `notes-dictation.spec.js` | pass | pass |
| `notes-external-images.spec.js` | pass | pass |
| `notes-workspace.spec.js` | 2/3 (błąd 3) | nie uruchamiano |
| `notes-folders-trash.spec.js` | 3/4 (błąd 4) | nie uruchamiano |
| `notes-wikilinks-fts.spec.js` | 1/2 (błąd 5) | nie uruchamiano |
| `addon-ordering.spec.js` | 3/4 w każdym z 5 powtórzeń (15 pass, 5 fail: szybkie klikanie, błąd 3) | nie uruchamiano |
| `addon-action-budget.spec.js` | 2 pełne przebiegi z 5; 3 zablokowane błędem 2 | nie dotyczy |

C.3 pokrywają testy Rust `migration_007_on_two_nodes_yields_one_init` i `divergent_init_never_corrupts` (dwa węzły nie są budowane w Playwright).

Wyniki edytora: "zapisano" po ostatnim klawiszu p95 238 ms (Chromium) / 235 ms (WebKit), n=20; resize obrazu krokiem 10 px, 0 update w trakcie, 1 po puszczeniu; fonty Manrope + JetBrains Mono lokalne, CSP OK, zero obcych żądań; obcy użytkownik z grantem załącznika dostaje NotFound. Collab: peer p95 7,4-10,7 ms (Chromium), 19 ms (WebKit); pasek offline role=status, 40-41 px, bez blur i nakładki; historia v1/v2, porównanie, przywrócenie; czytelnik bez zakładki Historia, `getVersion` = denied, zapis przez uchwyt Read zamyka go (`invalid`); odebranie udziału daje `revoked`. Dyktowanie: finały w kolejności mowy, każdy raz, pisanie zachowane. Obrazy zewnętrzne: placeholdery z hostem i alt, `Załaduj` przez collab, "Zapisz w notatce" daje `att:`, zero żądań poza węzeł.

### Budżety C.8 (release-fast, Chromium, p95 ms)

| Miara | Przebieg 1 | Przebieg 3 | Cel / N3a |
|---|---|---|---|
| open_from_list | 26,5 | 26,4 | cel 20: FAIL (N3a 19,7-20,3) |
| switch_tab_warm | 27,4 | 27,5 | cel 20: FAIL, < 50 OK (N3a 19,1-20,1) |
| switch_tab_cold | 26,9 | 25,5 | cel 150 OK |
| quick_filter | 5,3 | 4,8 | OK |
| fts_search | 17,5 | 17,9 | regresja (N3a 12,1-12,5) |
| fts_search_10k | 22,4 | 15,7 | regresja (N3a 11,3-12) |
| save_content | 276 | 276,9 | cel 600 OK (N3a 315-322) |
| save_roundtrip | 275,5 | 276,3 | tylko zapis |
| char_on_screen | 5,2 | 2,4 | cel 16 OK |
| open_app_10k_cold | 1246,6 | 570,3 | N3a 324-331 |
| open_app_warm | 84,9 | 52,6 | |

Event Timing klawisza p95: pass w przebiegu 1, fail w przebiegu 3 (wartość niezalogowana). C.9 (brak treści notatki w konsoli i logu serwera): pass w przebiegu 1. Część przebiegów szła równolegle z obcym buildem rustc. Trzeci pełny przebieg wymagany przez PM: brak (błąd 2).

### Błędy produktu (testy zostawione jako padające)

1. Akcje menu uchwytów tabeli nie działają: `www/js/components/tf-menu.js:541-546` woła `close()` przed `action`, zdarzenie close (linia 303) w `lib/editor/table-handles.js:101-104` zeruje `menuTarget`, `menuAction` (326-329) wraca. Repro: test `table handles` w `tests/e2e/notes-editor.spec.js`, `col-delete` z uchwytu kolumny.
2. Błąd Store przy ładowaniu pokoju zamyka uchwyt jako `not_found` bez ponowienia: `tentaflow-core/src/collab/mod.rs:1366-1370`, choć `CollabError::Store` jest retryable (mod.rs:143); log `collab/mod.rs:1369 room load failed error="store"`. Repro: `addon-action-budget.spec.js`, 10k notatek indeksowanych po restarcie, pierwsza notatka z listy się nie otwiera.
3. Wiersz meta znika po przełączeniu notatki: `www/js/sdk-runtime/slot-manager.js:207-218` pisze do odłączonego slotu, rejestracja dopiero w MutationObserver (~425); wyzwalacz `addons/notes/src/ui_workspace.rs:3138-3158`. Zrzut `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/fork/a.png`.
4. Zmiana nazwy tagu na ponad 256 notatkach staje: `collab/mod.rs:49` `MAX_ROOMS_PER_INSTANCE = 256` daje Quota (1340), pokoje otwarte do zapisu żyją 5 min (`room.rs:55`, `:1661`).
5. Linki wychodzące nie odświeżają się na żywo: `ui_links.rs:352` `send_ctx` nie jest wołane po materializacji/indeksacji (`index.rs:309`).
6. Pasek zakładek przepełnia się przy 1440 px i 5 zakładkach: `ui_workspace.rs:1738`; zrzut `/private/tmp/claude-501/-Users-critix-repos-rust-TentaFlow/26f19efc-fd9e-4941-a557-94bffbe8fa69/scratchpad/fork/tab.png`.
7. Obserwacje: przełączniki paneli wysyłają ramki `CollabCbor`, pointerdown 56-120 ms (baza 40-56); wiersz "Folder 1" nieklikalny po przełącznikach; w przebiegu 3 38/40 zapisów niezmaterializowanych w 30 s (przyczyna nieznana); pierwszy `open_app_cold` ~26 s.

### Nie pokryte

- Firefox (niezainstalowany), IME na WebKit/Firefox.
- Porównanie z makietami (wycięte przez PM).
- Mikrofon: zamiast `--use-file-for-fake-audio-capture` (wisi na macOS) zaślepka getUserMedia z AudioContext odtwarzającym WAV.
- Podgląd w trybie źródła nie pokazuje się przy 1440 px (próg 900 px panelu), sprawdzany tylko warunkowo.
- C.3 na dwóch węzłach w Playwright (pokryte testami Rust).
- Specy N3 na WebKit.

## R8d - liczby BigInt ze stanu, menu uchwytów tabeli, wiersz meta (frontend) - wynik

**Liczby ze stanu jako BigInt.** `value_to_js` zamienia każdą liczbę całkowitą w stanie
panelu na BigInt, a nowe sprawdzenia z N4 przyjmowały tylko Number. Poprawki:
- `data-tree-empty-renderer.js`: `count` jako BigInt jest poprawny, a do `tf-tree` trafia
  jako Number. Wcześniej foldery z licznikiem znikały.
- `layout-containers-renderers.js`: `Box.collapse_priority` jest sprawdzane przez istniejące
  `requireU8`. Ścieżka błędu nie woła już `JSON.stringify` na BigInt, który zabierał cały
  wiersz meta.
- `data-text-renderer.js`: zakresy podświetleń jako BigInt są zamieniane na Number. Zakres
  poza tekstem jest i tak przycinany.
- Cluster "+N": licznik obejmuje tylko dzieci, które biorą udział w rzędzie. Dziecko ukryte
  własną widocznością (atrybut `hidden` albo `display: none`, np. pusty slot tagu) nie jest
  zwijane ani liczone. Zmiana atrybutu `hidden` u dziecka uruchamia ponowne przeliczenie.
  Sprawdzone tylko w kodzie, nie w przeglądarce.

Audyt pozostałych pól liczbowych z N4:
- `SearchBox.size` to enum, więc problem go nie dotyczy;
- `max_len` w `list_replace`/`list_add` przechodzi przez `Number()`;
- `delta` w `list_move` obsługuje BigInt;
- uchwyt RichEditor obsługiwał BigInt już wcześniej;
- wersje w historii dokumentu pochodzą z dekodera protokołu (Number), nie ze stanu.

Test regresji `js/sdk-runtime/bigint-state.test.js`: łatka stanu jest zakodowana w CBOR,
zdekodowana prawdziwym `decodeUiPayload` z Wasm, nałożona na `StateStore` i wyrenderowana.
Sprawdza licznik Tree, podświetlenie Text i priorytet Box.

**Menu uchwytów tabeli.** Rzeczywista przyczyna była inna niż w zgłoszeniu. `openMenu` ustawia
`heading` na zamkniętym menu, a `tf-menu._update` w gałęzi zamkniętej wysyłał `close` przy
każdej zmianie atrybutu. Listener uchwytów czyścił wtedy `menuTarget` zaraz po jego
ustawieniu, więc żadna pozycja menu nic nie robiła.

Poprawki w `tf-menu`:
- `close` jest wysyłane tylko przy przejściu z otwartego do zamkniętego;
- `action` idzie teraz przed zamknięciem (o to prosił koordynator);
- jeśli handler ponownie otworzył menu, menu zostaje otwarte (licznik otwarć).

Test regresji w `components/component-extensions.test.js`. Test e2e
`tests/e2e/notes-editor.spec.js` "table handles" przechodzi w Chromium i WebKit. Uruchomiłem
go z kopii w scratchpadzie na porcie 18977, bo port 18995 zajmował węzeł P9; `tests/e2e`
pozostało bez zmian.

**Wiersz meta po przełączeniu notatek.** `slot-manager.js:207-218` to już kod poprawki A14:
odłączony element slotu jest wyrejestrowywany, a treść trafia do podłączonego elementu
albo do bufora. Zgłoszenie P9 dotyczyło więc kodu sprzed A14, a drugą przyczyną znikania
wiersza był BigInt w `collapse_priority`, naprawiony wyżej. Sprawdzenie w przeglądarce
(Chromium i WebKit, 3 notatki, 12 przełączeń) pokazuje „Udostępnij” w wierszu meta po
każdym przełączeniu.

**npm test:** 717 testów, 716 pass i 1 fail. Jedyna porażka jest wcześniejsza:
`tentanas/format.test.js` („every refusal code…”).

Nic nie zostało skomitowane.

### R8e - SDK druga tura (frontend)

- (a) `ListOrientation::Wrap` (klucz 11 = `wrap`): `tf-list` z atrybutem `wrap` układa elementy w wierszach z zawijaniem (`controls.css`), strzałki działają jak w liście poziomej (`_alongLine`), `item_click {id,index}` bez zmian. `wrap` + `virtualize` jest odrzucane w rendererze; wirtualizacja tylko dla `vertical`.
- (b) `MenuButton.selected_path` (klucz 5, ścieżka `__ui`): przy wyborze przeglądarka zapisuje id przez `localSetState`, potem wysyła `select`. `tf-menu-item` dostał atrybut `checked` (rola `menuitemradio`, `aria-checked`, ikona `i-check`); pozycja o id równym wartości ze store jest zaznaczona i śledzi zmiany store.
- (c) Komponent `Icon` (0x0227): `span.tf-icon-box` z glifem; bez `label` `aria-hidden`, z `label` `role=img` + reaktywne `aria-label`. Dodany do `component-registry-completeness.test.js`.
- (d) `RichEditor.dictation_disabled_reason` (klucz 14): mikrofon widoczny, wyłączony, tekst powodu w tooltipie (`toolbar.js` `blocked`).
- (e) `RichEditor.focus_path` (klucz 15, `__ui`): `true` gdy treść edytora ma fokus, `false` przy blur, przejściu do tytułu i przy sprzątaniu renderera (bez duplikatów zapisu).
- Powód zamknięcia collab `unavailable` (7): `doc-store` daje status `unavailable` zamiast `closed`; edytor pokazuje `sdk_runtime.rich_editor_unavailable` z przyciskiem `rich_editor_reopen`. Ponowne otwarcie = resync panelu (PanelClose + PanelOpen), bo tylko addon otwiera uchwyt; nowy Hello czyści `closedReason`. Nowy hook `resyncPanel` w `ComponentRenderer` (ctx), podany przez `addon-app.js`. Klucze i18n w 5 lokalach.
- BigInt: nowe pola nie czytają liczb ze stanu poza `selected_path` (porównanie przez `String(...)`, więc BigInt i Number dają ten sam wynik).
- Testy: `npm test` 717, 716 pass, 1 fail (istniejący wcześniej `tentanas/format.test.js` "every refusal code..."). Parity kluczy rendererów 3/3. Brak weryfikacji w przeglądarce dla wrap/MenuButton/Icon/focus/unavailable.
- Bez commitu.

## P9b - linki na żywo, pasek kart, nowe pola SDK, telefon (addon) - wynik

Zrobione w addonie (bez commita):

- Linki wychodzące na żywo: `index::run_batch` porównuje zapisane linki z nowymi (`links_changed`) i woła
  `ui_links::push_outgoing`; lista `ws-ctx-out` (szablon `ws-out-row`, stan `ctx.out.<id>`) dostaje patch per czytelnik
  (`readers_of`, `wikilinks::outgoing_for`), grupowany po identycznej wartości, wysyłany `render_to`.
- Licznik linków przychodzących w nagłówku (`ws-ctx-in-count`).
- Pasek kart: narzędzia trzymają szerokość (`keep_width`), pasek kart przewija się w poziomie wewnątrz paska.
- `db::load_note`: wiersz notatki i udostępnienia w jednym `read_lists` (jedno wywołanie hosta mniej na `get_note`).
- Nowe pola SDK: chmura tagów `List` `orientation: Wrap` (chip 22 px: `#tag` + licznik); sortowanie jako `MenuButton`
  z ikoną `sort` i `selected_path = __ui.sort` (zamiast `Select`); `Icon` w wierszu listy (pinezka, udostępniona),
  w karcie powiązań (`file-text`) i w karcie paska (rodzaj karty); mikrofon zawsze widoczny, przy braku aliasu
  `notes-stt` wyłączony z powodem (`notes.editor.stt_missing`, 5 lokali); `focus_path = __ui.ed_focus` chowa
  `ws-modebar` (B10).
- Telefon: nagłówek listy to tytuł zakresu `H3` + licznik + chevron (otwiera zakresy); poziomy pasek zakresów
  `ws-ph-scopes` (chipy Wszystkie/Przypięte/Moje/Udostępnione + pozioma lista folderów); filtr i ikona sortu w jednym wierszu.
- Kosz: pasek `ws-trash-bar` z wcięciem jak nagłówek listy.
- PanelOpen odtwarza aktywną notatkę z `__ui.active_tab` (`restore_active_tab`), więc "ponownie otwórz" po `unavailable`
  działa: sprawdzone przeładowaniem (ta sama notatka w edytorze).
- e2e: `notes-folders-trash.spec.js` (menu folderu z ponowieniem, gdy patch drzewa zamknie menu; chipy tagów po
  `ws-tag-row-text`/`ws-tag-row-count`), `notes-wikilinks-fts.spec.js` (wiersze `ws-out-row` po kluczu),
  `addon-action-budget.spec.js` (faza `open_tabs` przed `switch_tab_warm`).

Weryfikacja: `cargo test -p tentaflow-addon-notes --lib` 170/170, release-fast, Chromium.
`notes-folders-trash` 4/4, `notes-wikilinks-fts` 1/2 (błąd Core niżej), `notes-collab` 3/3 w pełnym przebiegu;
C.2 osobno: 1 z 3 pass ("B can still edit after the revoke"), niestabilne niezależnie od addonu.

### Budżety C.8 (release-fast, Chromium, p95 ms, 3 przebiegi)

| Miara | run1 | run2 | run3 | Cel |
|---|---|---|---|---|
| open_from_list | 28,1 | 28,3 | 35,7 | 20: FAIL |
| switch_tab_warm | 27,6 | 27,7 | 27,4 | 20: FAIL |
| switch_tab_cold | 26,5 | 28,2 | 27,8 | 150 OK |
| quick_filter | 4,9 | 5,0 | 4,9 | 30 OK |
| fts_search | 12,3 | 11,9 | 11,9 | OK (N3a 12,1-12,5) |
| fts_search_10k | 12,1 | 11,9 | 11,7 | OK (N3a 11,3-12) |
| save_content | 278,1 | 279,1 | 279,0 | 600 OK |
| char_on_screen | 4,3 | 4,3 | 4,4 | OK |
| open_app_10k_cold | 374,5 | 377,9 | 383,0 | 800 OK |
| open_app_cold | 3796 | 5157 | 1871 | 800 FAIL (pierwsze otwarcie po starcie) |

Event Timing klawisza p95 40-56 ms (budżet 16), pointerdown przełączników paneli 40-72 ms i ramki `CollabCbor`
przy lokalnych interakcjach - jak w P9 (obserwacja 7).

Rozkład czasu open_from_list (ślad Chrome + log serwera z wyrównanym zegarem): addon kończy render edytora po ~6-8 ms
(`ui_action_latest` średnio 7-8 ms), ramka ctx po ~9-10 ms; przeglądarka dostaje ramkę edytora dopiero po 14-17 ms,
w tej samej milisekundzie co ramka 623-884 B (Hello collab po `spawn_confirm`). Luka 5,5-10 ms jest po stronie Core
(dostarczenie ramki slotu czeka na otwarcie pokoju/Hello). Potem ~11,7 ms jednego zadania przeglądarki (dekodowanie
4,5 ms, montaż edytora, layout 2,3 ms). Ukryty `tf-relation-graph` kręci pętlę rAF z wymuszonym layoutem ~4 ms na
otwarcie, choć zakładka Graf jest schowana. Bez tych dwóch open_from_list mieści się w 20 ms.

### Wymagania dla innych

- Core (collab): `Collab::write` w trybie `Create` z pustym markdownem tworzy `body` bez bloków; `check_schema`
  (`doc` = `block+`) odrzuca to jako `Unreadable`, więc "Utwórz" z linku do nieistniejącej notatki nie tworzy jej
  (audit `collab.apply denied unreadable_document`, `collab/mod.rs` ~2437 + `tentaflow-richdoc` `to_ydoc`). Pusty
  dokument powinien dostać jeden pusty akapit. Repro: `notes-wikilinks-fts.spec.js:181`.
- Core: ramka slotu `open_note` dochodzi do przeglądarki 5,5-10 ms po `ui_render_cbor`, razem z Hello collab.
- Frontend: ukryty `tf-relation-graph` nie powinien kręcić rAF; pozioma `tf-list` (pasek kart) powinna przewijać
  zaznaczoną kartę do widoku (szósta karta stoi poza ekranem przy x=1440).
- SDK: zawijanie zależne od szerokości (`ResponsiveRule.wrap` dla `Cluster`/`Box`) - wiersz meta na telefonie ma
  iść w 3 krótkich liniach (N10), a na desktopie zostać jednym wierszem z `collapse_priority`; dziś da się tylko jedno.
- Frontend: drzewo folderów bez ikon folderów mimo `TreeVariant::WithIcons` (N01 makieta ma ikony).

Pary wizualne (1440: N01, N02, N08, N09 kosz; 390: N10 lista i edytor) w scratchpadzie `fid2/p-*.png`.
Zgodne: chmura tagów, ikona sortu, ikony kart i wierszy, mikrofon wyłączony z podpowiedzią, pasek trybów znika przy
fokusie, pasek zakresów na telefonie. Różnice: brak ikon folderów, sekcje bez zwijania (A8), wiersz meta na telefonie
w jednej linii (SDK wyżej), brak pola "Szukaj lub przejdź do" (A10).

### R8f - frontend z P9b (graf, pasek kart, ikony folderów)

- `tf-relation-graph`: IntersectionObserver wstrzymuje rAF, gdy graf nie jest widoczny (ukryta zakładka, ukryty przodek, przewinięty poza ekran, odłączenie). Przed pierwszym raportem observera graf też nie rysuje i nie czyta rozmiaru (`_hidden()` blokuje `_resizeCanvas` i `_fitViewIfNeeded`), więc ukryty graf nie wymusza layoutu przy otwarciu notatki. Po pokazaniu: rozmiar, dopasowanie widoku (jeśli użytkownik nie ruszał kamery) i wznowienie symulacji. Sprawdzone w Chromium i WebKit na stronie testowej: 0 ramek ukryty, ~22 po pokazaniu, 0 nowych po ponownym ukryciu.
- `tf-list` poziomy (pasek kart): po zmianie `selectedKey` jedna klatka rAF przewija wiersz tak, by zaznaczona karta była cała widoczna, `scrollTo({behavior:'instant'})` (bez smooth). Jeśli wiersza jeszcze nie ma albo lista ma szerokość 0, następny render próbuje ponownie. Sprawdzone w Chromium i WebKit: karta 9 z 10 w pasku 400 px trafia w widok, powrót do 0 przewija na początek.
- Ikony folderów: frontend już renderuje `icon` węzła przy `TreeVariant::WithIcons` (`data-tree-empty-renderer.js` + `tf-tree`), katalog dokumentuje kształt `{ id, label, type, icon? }`. Spec nie wymaga zmian - addon (`folders.rs`, budowa węzła) nie wysyła `icon`. Wystarczy dodać do każdego węzła `icon: {kind: "named", name: "folder"}` (mapa z kluczami tekstowymi w stanie).
- `npm test`: 717, 716 pass, 1 fail (istniejący `tentanas/format.test.js`). Bez commitu.

## P9c - pole "Szukaj lub przejdź do...", ikony folderów, czyste dane (addon) - wynik

- `ws-go-to` (desktop, góra kolumny notatek): `SearchBox` sm, wspólny stan z zakładką Szukaj (`__ui.fts_query`).
  Enter (`change`) otwiera kartę Szukaj w trybie słów i uruchamia `fts_search`; klik w trafienie otwiera notatkę.
  Sprawdzone: "klastrze" + Enter = karta `search`, 2 trafienia. Klucz `notes.workspace.go_to` w 5 lokalach.
- `Mod+K` jest akordem zastrzeżonym dashboardu (`RESERVED_CHORDS`), więc addon nie może nim fokusować pola; ten akord
  otwiera paletę dashboardu, która już ma źródła notatek, folderów i tagów oraz pełnotekstowe (przejście do notatki).
  `SearchBox.shortcut_hint` nie jest rysowany przez `tf-searchbox` (tylko `data-shortcut-hint`), więc podpowiedzi
  "⌘K" nie ustawiam. Wymaganie: frontend - rysować `shortcut_hint` (z `Mod` po platformie); ewentualnie SDK/frontend -
  akcja otwarcia palety z pola albo przejście do notatki po dokładnym tytule (dziś nie da się tego wyrazić lokalnie).
- Drzewo folderów: węzeł ma `icon {kind: named, name: folder}`; zestaw ikon nie ma folderu otwartego, więc rozwinięty
  węzeł ma tę samą ikonę.
- Czyste dane do par: `fid2/clean` (`seed.cjs`: Praca > Spotkania/Architektura/Przetargi, Dziennik, Pomysły i 18
  notatek z `notes.cjs`), serwer `DATA=fid2/clean ./up.sh`. Nowe pary `fid2/p-*.png` (N01, N02, N08, N09 kosz, N10).
  Licznik folderu nadrzędnego liczy tylko jego własne notatki (Praca 1), makieta pokazuje sumę z podfolderami.
- Licznik folderu w drzewie obejmuje całe poddrzewo (`folders::tree_value`: suma własnych notatek i dzieci liczona
  przy składaniu drzewa, bez zapytań na węzeł). Czyste dane: Praca 11 = 1 + Spotkania 4 + Architektura 4 + Przetargi 2.
  Lista po wyborze folderu nadrzędnego nadal pokazuje tylko jego własne notatki (warunek `folder_id`).

### R8g - piksel po pikselu: pasek kart i kontrolki N01/N02/N08/N10 (frontend)

Pary wycinków (makieta / aplikacja, 2x i 4x) w `scratchpad/fid2/px/` (`*-mock.png` / `*-app.png`, `tab-*.png`). Aplikacja na własnym serwerze 18977 z kopią `clean` (`mine/`), bo 18991 był w tym czasie restartowany przez innego agenta.

Ustalenie wyjściowe: w makiecie N01 linia pod aktywną kartą NIE jest zakryta (`.nt-tabs-list` ma `overflow-x:auto`, więc `::after` z `bottom:-1px` jest przycięte); dolna ramka paska biegnie pod wszystkimi kartami. U nas problemem była linia akcentu na dole (2px pod ramką 1px) i za niska/za wysoka karta (46 px w pasku 38).

Zmiany frontendu:
- Pasek kart dokumentów = poziomy `List` z `selected_path` i `divider: true` (`.tf-list-wrapper--divider > tf-list[horizontal]`): karty na całą wysokość paska, separatory 1px (`--tf-border`, lewa ramka pierwszej), szerokość `flex: 0 1 216px` / min 104, padding `0 5px 0 11px`, gap 7, 12px/600, nieaktywna `--tf-text-3`, hover `--tf-text-2` + wash, aktywna tło `--tf-bg` + kolor tekstu + linia akcentu 2px u GÓRY; ikona 13px, ton ikony tylko na aktywnej; X 20x20, promień 5, ikona 12px, stroke 1.75, opacity 0 / .75 (hover, aktywna) / 1 + `--tf-bg-3` na hoverze. Lista bez `divider` (folderowe chipy telefonu) bez zmian. Zmierzone po symulacji zmian addonu: ikona i etykieta na tych samych przesunięciach co makieta (12/32 px od krawędzi karty, X 8 px od góry, karta 37 px).
- `IconRef.tone` nie miał żadnego CSS: dodane `.tf-icon--tone-{primary,success,warning,critical,info,muted}` (primary = `--tf-accent-2`, jak `--k-note` makiety).
- Tokeny `--tf-text`, `--tf-text-2`, `--tf-bg-2`, `--tf-bg-3` wyrównane do `style.css` / makiety (#e8ebf5, #a0a8c8, #0a0d24, #111535), zgodnie z regułą `design/MIGRATION.md` b) ("wygrywa style.css"). Nowe `--tf-hover-wash`, `--tf-accent-tint` (14%), `--tf-accent-tint-strong` (24%) = `--nt-hover` / `--nt-tint` / `--nt-tint-strong`. To zmiana globalna (subtelnie ciemniejszy tekst drugorzędny w całym dashboardzie).
- `tf-sidebar` (Widoki): wiersz 26 px bez przerw, hover wash, aktywny tint 14%, ikona aktywnego `--tf-accent-2`.
- `tf-tree`: wiersz 26 px, wcięcie `8px + poziom*16px` przez `--tf-tree-depth` (zamiast inline `1.25em`), gap 8, kolor `--tf-text-2`, hover wash + tekst, zaznaczony tint + 600 + ikona akcentu, strzałka 15 px z marginesem -4 (ikona +23, etykieta +46 jak makieta), ikony `with_icons` 15 px, liczba 11/500.
- Pionowe listy addonu (`listbox`): krawędź zaznaczenia 2 px, tint 14%, hover wash bez przesunięcia, linia między wierszami `--tf-border` 70%.
- `tf-searchbox` sm: promień 8, tekst 400, lupa stroke 1.75.
- `tf-chip` addonu: 11px/700, padding 2/8, promień 12 (jak `.chip` systemu).
- `Tabs` compact (panel kontekstu): podkreślenie pełnym `--tf-accent-1`, promień 2, bez poświaty.
- Tekst `overline` (nagłówki sekcji): 0.77em (10 px przy 13), 800, `letter-spacing: .1em`.
- Edytor: wciśnięty przycisk paska = `--tf-accent-tint-strong` + kolor tekstu (było `--tf-bg-3` + akcent), strzałka selektów 12 px `--tf-text-3`, ikony trybów `type` / `code` / `book` (było `edit` / `code` / `eye`); `icon-code` w `icons.svg` ma glif makiety `<>`, dodane `icon-type` i `icon-book` (wewnętrzne, nie IconName).

Wymaga addonu notes:
- `ws-tab-strip`: `divider: true` (włącza styl paska kart); Boxy `ws-tabbar`, `ws-tabbar-tabs`, `ws-tabbar-strip` z `align: stretch` (karty na całą wysokość); `ws-tab-label-box` bez `max-width: 112px`, z `grow` (etykieta wypełnia kartę 216 px); ikona notatki `tone: primary` zamiast `muted` (ikony Szukaj/Graf bez tonu); tło `ws-tabbar` = `--tf-bg-2` (powierzchnia paska jak `.nt-tabs`).
- Przypinka w nagłówku: przycisk `secondary` (makieta: wypełniony 28 px), dziś ghost.
- Chipy tagów w panelu: obramowanie 1px `--tf-border`, tło `--tf-bg-3`, `#` w kolorze tagu (osobny Text z tonem), 11/600.
- Chipy zakresów na telefonie: `status: neutral`, aktywny przez `active` (makieta: obrys, aktywny z obrysem akcentu), dziś wszystkie `accent`.
- Ramka panelu kontekstu: zakładki przy górnej krawędzi (bez paddingu 8 nad nimi), nagłówek 38 px z ramką na całą szerokość.
- Wcięcie paneli: makieta 6 px od krawędzi (nav, drzewo), u nas `padding sm` = 8.

Wymaga SDK:
- Skala typografii: brak stylu 13 px (tytuł wiersza listy 13/600, nawigacja, tytuł panelu 13/800) i 12 px (podgląd wiersza, tytuł listy 12/700); `body_strong` daje 14/600, `caption` 11. Do decyzji: nowe `TextStyle` albo zmiana rozmiarów istniejących.
- Ikona lejka (`filter`) dla `SearchBox` filtrującego (makieta) - dziś zawsze lupa.
- Zwijane nagłówki sekcji ze strzałką (A8) - bez zmian.

Testy: `npm test` 717, 716 pass, 1 fail (istniejący `tentanas/format.test.js`). Bez commitu.

## P9b - wynik (core, richdoc, SDK)

### Opóźnienie ramki UI po kliknięciu (open_from_list, switch_tab_warm)
Core nie wstrzymuje ramki. Pomiar na serwerze (release-fast, znaczniki tymczasowe, usunięte):
akcja `open_note` startuje 1,5 ms po wysłaniu, Hello trafia do gniazda +3,4 ms, editor (7,9 KB)
+5,7 ms, ctx (4,6 KB) +8,1 ms, ack +9,3 ms. Przeglądarka dostaje pierwszą ramkę zawsze ok.
+17 ms, choć wątek główny jest wolny od kliknięcia do +17 ms (licznik MessageChannel bez przerw).
Ten sam przebieg wywołany syntetycznym `el.click()` (nie zdarzenie wejścia): ramki +4,6/+5,5 ms,
notatka widoczna po 15-20 ms. Chromium po dyskretnym zdarzeniu wejścia dostarcza zadania sieciowe
dopiero po następnej klatce (~16,7 ms). Dalsze ~12 ms to render edytora w przeglądarce (wątek zajęty
od +17 do +30 ms), za nim czeka ramka ctx. Hello przed ack (A.4) bez zmian.

### open_app_cold (1,9-5,2 s)
Przyczyna: pętla ponownych otwarć panelu. Po zimnym otwarciu (reload, przeglądarka bez kursorów
kolekcji) delta kolekcji wysłana w tle (feed) trafiała do panelu między jego PanelShell a resetem
kolekcji z samego otwarcia. Przeglądarka z kursorem `null` uznaje deltę bez resetu za lukę
i robi resync (PanelClose + PanelOpen). Nowy PanelOpen zmieniał epokę, więc trwające jeszcze
otwarcie (reset 776 KB dla 2000 notatek, ok. 100 ms) kończyło się `epoch_mismatch` / "rendered no
shell", a jego shell znów przepuszczał deltę tła - 56-97 nieudanych otwarceń w jednym przebiegu.
Poprawka w Core (`addon/ui_session.rs`): PanelOpen zapisuje, dla których kolekcji przeglądarka
podała kursor (`set_panel_context`); kolekcja bez kursora (`holds_nothing`) pomija dla tego
połączenia deltę bez resetu (`CollectionStep::AwaitingReset`, jak `AlreadyHeld` - nie wysyłana,
nie luka) do pierwszego resetu. Reguła kontynuacji (Core / C# / JS) bez zmian. Test regresji
`a_cold_panel_skips_deltas_until_its_reset`.

### Pusta notatka z linku
`tentaflow-richdoc`: `to_ydoc` i Replace w `apply_markdown` budują treść przez `body_nodes` -
pusty dokument to jeden pusty akapit, więc schema check nie odrzuca go (`unreadable_document`).
Test `an_empty_body_is_one_empty_paragraph`.

### SDK, trzecia tura
- `ResponsiveRule.wrap` (klucz 12, bool): poniżej progu dzieci kontenera zawijają się
  (`flex-wrap: wrap`); wiersz meta z `collapse_priority` na desktopie pokazuje na telefonie
  wszystko w kilku liniach.
- `TextStyle`: `body_sm` = 15, `body_sm_strong` = 16 (13 px), `body_xs` = 17,
  `body_xs_strong` = 18 (12 px); `_strong` = 600. Istniejące style bez zmian.
- `SearchBox.icon` (klucz 8, `IconName`): ikona na początku pola; lejek = istniejący
  `IconName.Filter` = 55. Brak = lupa.
- Zwijane sekcje: istnieje `Collapsible` (0x010D) ze strzałką (`.tf-collapsible__header::after`,
  obrót 90 stopni). Stan lokalny: `expanded` = `BindRef::Match` na `__ui.sidebar.<sekcja>_collapsed`
  (true -> false, w przeciwnym razie true, czyli domyślnie rozwinięta), handlery `open`/`close`
  (EventKind 15/16) = `LocalAction::Toggle` tej ścieżki. Bez nowego pola.

### P9d - poddrzewo folderu, piksele R8g, nowe elementy SDK (addon notes)

- Lista folderu nadrzędnego z poddrzewem: wstrzymane. `CollectionQuery` przyjmuje jako wartość warunku tylko literał albo ścieżkę (`tentaflow-sdk-spec` `inline.rs`, walidacja `a condition value or text must be a literal or a bound path`), więc `folder_id In collection_field(folders, __ui.folder, "subtree")` nie przechodzi walidacji. Klient (`collection-query.js`) rozwiązuje dowolny BindRef, więc blokuje tylko walidacja specyfikacji (i subskrypcja zmian kolekcji folderów dla listy). Wymaganie dla Core: dopuścić `collection_field` jako wartość warunku. Addon wrócił do `folder_id Eq`; diff pola `subtree` jest w `scratchpad/subtree-folders.diff`. Wiersz listy pokazuje już ścieżkę folderu (`ws-row-path`, ikona + "Praca / Architektura"; podgląd ma 1 linię, wysokość 76 px bez zmian).
- R8g zrobione w addonie: `ws-tab-strip` divider, `ws-tabbar`/`-tabs`/`-strip` stretch, etykieta karty bez limitu 112 px z grow, ikona notatki `primary`, pasek na `Surface` z linią u góry, przypinka `secondary`, chipy tagów z obramowaniem, chipy zakresów telefonu `neutral`, ramka kontekstu bez paddingu (pasek zakładek na całą szerokość), wcięcie sekcji 6 px.
- Nowe SDK użyte: wiersz meta jako Box z `ResponsiveRule.wrap` na telefonie, style 13/12 px (`ws-row-title` body_sm_strong, `ws-side-title` body_sm_strong, `ws-row-preview` body_xs, `ws-list-title` body_xs_strong), `SearchBox.icon = Filter`, sekcje Widoki/Foldery/Tagi w `Collapsible` (`__ui.sidebar.<sekcja>_collapsed`, Toggle na open/close).
- Wycinki 4x: `scratchpad/fid2/px/x4-{tabbar,pin,tags,ctxhead,side}-{mock,app}.png` (+ `x4-row`, `x4-meta` app).
- Zostaje po stronie frontendu: (1) klik w przycisk w nagłówku `Collapsible` (`+` folderów, `⋯` tagów) zwija sekcję - przez to pada `notes-folders-trash` "folder tree" (5/6; menu folderu w ukrytym body); (2) nagłówek `Collapsible`: strzałka po prawej zamiast przed tytułem, dziecko nagłówka nie rośnie (narzędzia lądują przy tytule), body ma dodatkowe 8 px paddingu; (3) X karty: rozmiar 12 px i kreska 1,75 są z CSS, kolor `--tf-text` x 0,75 jest jaśniejszy niż w makiecie (addon nie przekazuje rozmiaru ani grubości); (4) pozycje nawigacji (Sidebar) 13 px to styl renderera.
- Brakuje w SDK: tło `--tf-bg-3` (`BackgroundToken`, chipy tagów mają dziś `subtle`), ton koloru tagu (`--k-tag`, dla `#`), styl 11 px/600 (`caption_strong` ma 700).
- Testy: lib 170/170, release-fast OK, `notes-wikilinks-fts` 2/2, `notes-folders-trash` 5/6 (punkt 1 wyżej). Bez commitu.

### SDK, czwarta tura (P9d)
- `QueryCondition.value` przyjmuje `collection_field(collection, id_path, field)` (id_path pod
  `__ui`), np. `folder_id In collection_field(folders, __ui.folder, "subtree")`. `text` zostaje
  literałem albo ścieżką. Koszt: wartość rozwiązywana raz na ewaluację, `In` ma limit
  `QUERY_MAX_IN_VALUES` = 2048 (folderów jest najwyżej 2000) i jest dopasowywane przez zbiór
  haszujący - dłuższa lista nie dopasowuje niczego. Klient (`collection-query.js`) robi dziś
  `In` przez `.some` na tablicy (O(elementy x lista)): wymaga zmiany na `Set` i limitu.
  Ta sama reguła (`collection::validate_condition_value`, jedna funkcja) obowiązuje w
  `collection_count`, `derive` i źródłach palety, więc licznik nad listą przyjmuje ten sam
  warunek poddrzewa. Frontend: licznik / derive / źródło z `collection_field` musi liczyć
  się od nowa także przy zmianie kolekcji, do której odwołuje się `collection_field`
  (np. `folders`), nie tylko przy zmianie ścieżki `__ui`.
- `Tone.Tag` = 7 (`--k-tag`), `ChipVariant.Raised` = 6 (tło `--tf-bg-3` + obramowanie 1 px),
  `BackgroundToken.Raised` = 6 (`--tf-bg-3`, dla chipów-Boxów chmury tagów),
  `Chip.prefix` (klucz 8, `ChipPrefix { 0: text 1..=8 B, 1: tone? }`) - "#" w tonie `tag`.
  W Boxie "#" to osobny Text z `tone: tag`.
- `TextStyle.CaptionSemibold` = 19 (`caption_semibold`, 11 px / 600).

### R8h - renderery, budżety, P9d frontend, SDK czwarta tura (frontend)

**A. Renderery.** `ResponsiveRule.wrap` (klucz 12, `flex-wrap`), `TextStyle` `body_sm`/`body_sm_strong` (13 px, 13 px/600), `body_xs`/`body_xs_strong` (12 px, 12 px/600), `caption_semibold` (11 px/600), `SearchBox.icon` (klucz 8, `tf-searchbox icon=`, Filter = lejek).

**P9d, frontend.**
- `Collapsible`: strzałka przed tytułem (12 px, obrót -90 st. po zwinięciu), dziecko nagłówka rośnie (narzędzia po prawej), body bez paddingu. Klik w kontrolkę w nagłówku (`+`, menu) nie zwija sekcji, klawisz tylko na samym nagłówku. Druga przyczyna padającego "folder tree": `tf-menu` emituje bąbelkowe `open`/`close`, które docierały do handlerów open/close sekcji (Toggle) - menu wiersza folderu zwijało sekcję Foldery i od razu zamykało się (kotwica 0x0). Nagłówek i body sekcji zatrzymują teraz zagnieżdżone `open`/`close`. Test regresji w `layout-cards-renderers.test.js`.
- X karty: `i-x` ma `stroke-width: var(--tf-x-stroke, 3)`, karta ustawia 1,75 (cienki, kolor dziedziczony, 0,75 bez hover).
- Pozycje nawigacji (Sidebar) już miały 13 px (computed), bez zmian.
- `notes-folders-trash` (kopia na porcie 18977, binarka release-fast z 21:22): 4/4.

**B. Budżety.**
- `GET /img/icons.svg` x11: serwer daje `no-cache`, a Chrome rewaliduje zewnętrzny `<use href>` przy każdym nowym `<use>`. Renderery (`icon-renderer`, `tf-empty-state`, `tf-section-card`, `tf-stat-card`, `tf-segmented`) używają sprite'a strony `#i-*` (`icon-sprite.test.js` gwarantuje każdy IconName). Usunięte `www/img/icons.svg` i martwe `modules/sdk-icons.js`; dodany symbol `i-book`. Teraz 0 żądań.
- Otwarcie notatki: EditorView budowany z podłączonym miejscem ustawiał `contenteditable` na podłączonym korzeniu - przeliczenie stylów ok. 2 ms na edytor (tytuł + treść = ok. 4 ms). Edytor buduje się odłączony (`new EditorView(() => {}, ...)`), potem `append(view.dom)`. Do tego cache `Intl.DateTimeFormat` (`lib/intl-cache.js`: `date-format.js`, `bind-resolver.js`, `version-actions.js`). Oś czasu po zmianach: akcja wysłana +0,9 ms, ramki panelu +16,5, render ok. 4 ms, collab join +21, Hello +23, widoczne ok. 23 ms (wcześniej 33-36). Pozostałe ok. 15,6 ms to droga akcji przez Core (Core loguje wyjście ramki edytora +5,7 ms, ok. 10 ms nie jest wyjaśnione), przy ok. 2 ms dla join -> Hello collab. To punkt dla Core.
- Klawisz (Event Timing p95 40-48 vs 16): sufit środowiska. W tej samej przeglądarce (channel chromium + GPU) pusta strona z contenteditable daje 24-32 ms na klawisz (pierwsze 64-72) i 40 ms na klik; bez GPU (shell headless) klik 16 ms. Praca aplikacji na klawisz to ok. 4-5 ms (handlery ok. 1,2 ms), `char_on_screen` p95 4,4 ms. 16 ms nie jest osiągalne w tym launcherze.
- `local_ui` p95 56 = baseline 56 (margines 8) - w normie.
- 2x `CollabCbor` podczas local_ui: keepalive Awareness z y-protocols (sprawdzenie co 3 s, odnowienie lokalnego stanu po 15 s, PresenceBridge wysyła na zmianę 'local'). Obecność w pokoju ma w Core TTL 30 s, więc keepalive jest potrzebny; ramki idą z timera, nie z kliknięć. Do decyzji: wykluczyć je w teście albo wydłużyć TTL po stronie Core.
- Trzy przebiegi `addon-action-budget` (kopia spec na porcie 18977, release-fast 21:22), p50/p95 ms:

| akcja | run1 | run2 | run3 | budżet p95 |
|---|---|---|---|---|
| open_from_list | 23,1/30,4 | 22,7/60,2 | 23,3/60,2 | 20 |
| switch_tab_warm | 21,6/38,9 | 23,2/58,7 | 22,8/32,2 | 20 |
| switch_tab_cold | 24,0/25,3 | 23,9/25,0 | 24,4/25,4 | 150 |
| quick_filter | 3,2/3,7 | 2,9/3,6 | 2,9/3,7 | 30 |
| fts_search | 10,1/11,9 | 9,9/10,9 | 10,1/17,1 | 20 |
| fts_search_10k | 9,7/10,2 | 10,0/12,1 | 9,9/11,7 | 200 |
| save_content | 249,4/279,1 | 250,3/278,2 | 249,4/280,1 | 600 |
| save_roundtrip | 249,0/278,8 | 249,9/277,9 | 249,0/279,7 | (50, nie egzekwowany) |
| char_on_screen | 2,5/4,3 | 2,5/4,5 | 2,5/4,4 | - |
| char_input ET p95 | 48 | 48 | 48 | 16 |
| local_ui ET p95 | 56 (baseline 56) | 56 (56) | 56 (56) | baseline + 8 |
| open_app_cold / warm | 149,8/166,6 / 50,8/53,7 | 132,4/149,3 / 52,2/52,5 | 142,1/146,6 / 43,4/63,7 | 800 / 300 |
| open_app_10k_cold / warm | 369,7/378,7 / 42,0/49,2 | 380,3/381,6 / 50,8/54,8 | 372,3/381,9 / 51,6/52,6 | 800 / 300 |

  Każdy przebieg kończy się 1 failed (miękkie asercje): char_input (sufit środowiska), 2x CollabCbor (keepalive), open_from_list i switch_tab_warm p95 (p50 ok. 22-23 ms; p95 to pojedyncze próbki 40-87 ms, a ok. 15,6 ms każdego otwarcia to droga akcji przez Core). Prywatność logów: konsola i serwer 0 trafień.

**SDK, czwarta tura (frontend).**
- `collection-query.js`: wartość warunku może być `collection_field` (rozwiązywana raz na kompilację, nie na element). `In` dopasowuje przez `Set` budowany raz (tekst po złożeniu, liczby po wartości, więc BigInt 7n == 7), limit `QUERY_MAX_IN_VALUES` = 2048 - dłuższa lista nie dopasowuje niczego. quick_filter na 10k: 3,6 ms p95.
- Śledzenie zależności: `collection_count` subskrybuje warunki rekurencyjnie (`collection_field` -> kolekcja folderów + ścieżka `__ui`); lista robiła to już przez `subscribeBindRef`; kolekcja pochodna (`derive`) rozwiązuje `collection_field` przez rejestr i przelicza się po delcie kolekcji, do której się odwołuje, ale tylko gdy rozwiązane warunki się zmieniły; paleta subskrybuje też kolekcje z `collection_field`. Walidacja `assertConditionValue` (literał, ścieżka albo `collection_field` z id_path pod `__ui`) dla List.query i collection_count. Test regresji w `collection-store.test.js`.
- `Tone.Tag` (`--tf-tag: #f472b6` = `--k-tag` makiety): wspólne `TONES` w `data-chart-shared.js` (12 rendererów importuje je zamiast lokalnych kopii), klasy `--tone-tag` wszędzie, gdzie jest `--tone-muted`; `tf-chip` dot/tag/prefiks; jawne wpisy w mapach tonów (alert, progress, badge, chip w molecule-page).
- `ChipVariant.Raised` (22 px, 1 px `--tf-border`, `--tf-bg-raised`, 11 px/600; hover i `active` z akcentem), `BackgroundToken.Raised` (`--tf-bg-raised: var(--tf-bg-3)`, Box i Card), `Chip.prefix` (klucz 8, `{text, tone?}`, "#" 800 z marginesem -4 px jak w makiecie).
- npm test: 718, 717 pass; jedyny fail to istniejący wcześniej `tentanas/format.test.js` (kody odmów). Brak półpauz w diffie.

**Zostaje.** Opisy zewnętrznego sprite'a w `design/foundations/iconography.md`, `design/README.md`, `design/components/*.md` oraz komentarz w `tentaflow-sdk-spec/src/protocol/ui/icon_name.rs` (bez edycji, żeby nie wymuszać przebudowy innym agentom). Bez commitu.

### R8h, dopytania koordynatora

**(1) char_input - baza N3a.** Worktree `git worktree add --detach` na 9c92269e4 w scratchpadzie (`scratchpad/n3a`, własny `target_shared`, release-fast zbudowany od zera, native-libs przez symlink). Pomiar w tym samym launcherze (channel chromium + GPU, Metal ANGLE) jednym skryptem `scratchpad/cb/char.spec.js`: binarka + www + helpery danego drzewa, 60 klawiszy co 60 ms w treść notatki, potem w tej samej stronie pusty textarea i pusty contenteditable. Dwa przebiegi naprzemiennie:

| drzewo | edytor | Event Timing p95 | max processing | pusty textarea | pusty contenteditable |
|---|---|---|---|---|---|
| N3a (9c92269e4) run1 | TEXTAREA | 40 | 0,4 ms | 40 | 40 |
| bieżące run1 | rich editor (DIV) | 40 | 0,9 ms | 40 | 40 |
| N3a run2 | TEXTAREA | 40 | 0,4 ms | 40 | 40 |
| bieżące run2 | rich editor | 40 | 0,6 ms | 40 | 32 |

Każdy klawisz, także w bazie N3a i w pustym textarea, raportuje 24-40 ms; handlery zajmują poniżej 1 ms. Brak regresji - to czas przeglądarki od wejścia do następnej klatki w tym launcherze (pełna spec daje 48, bo między klawiszami dochodzi jej własna instrumentacja). Zmiana w `tests/e2e/addon-action-budget.spec.js`: egzekwowany jest `char_on_screen` (klawisz -> znak w DOM edytora) p95 < 16 ms, Event Timing klawisza zostaje w raporcie (`char_input.enforced: false`) z komentarzem o pomiarze.

**(2) local_ui.** Spec dostaje init script `tagAwarenessKeepalive` (po `installWireTap`): timer, którego callback odnawia lokalny stan Awareness (`getLocalState()` + `setLocalState(`), jest oznaczany, znacznik przechodzi na `setTimeout` planowane z jego wnętrza (PresenceBridge koalescuje przez `setTimeout`), a ramka wysłana pod znacznikiem zapisuje swój numer w tapie. Z `other_frames` odpadają tylko te `CollabCbor`; obecność wywołana interakcją nadal się liczy. Raport ma `awareness_keepalive_frames`.

**(3) Dokumentacja sprite'a.** `design/foundations/iconography.md` (jeden sprite inline `i-*`, 221 symboli, wspólny z `IconName` przez `safeIconName`, stroke 1,75, `icon-sprite.test.js`; ręczna lista ikon zastąpiona poleceniem grep), `design/README.md`, `design/components/{README,icon,stat-card,empty-state}.md`.

**Przebieg kontrolny** pełnej spec po zmianach (równolegle szedł build innego agenta, liczby zaszumione): char_on_screen 1,3/2,4 (budżet 16), quick_filter 3,4/4,2, fts 9,3/10,9, save_content 246/275, switch_tab_cold 23,8/25,1; local_ui: other_frames [], 2 ramki keepalive odfiltrowane, ET 56 = baseline 56. Pozostają czerwone tylko open_from_list (23,4/73,6) i switch_tab_warm (23,9/35,4) - p50 powyżej 20 o ok. 3 ms, z czego ok. 15,6 ms na otwarcie to droga akcji przez Core.

### P9e - poddrzewo folderu i wycinki 4x po R8h (addon notes)

- Folder nadrzędny listuje całe poddrzewo: `folder_id In collection_field(folders, __ui.folder, "subtree")`, licznik listy z tych samych warunków. Czyste dane: Praca 11 (= drzewo), Architektura 4, Dziennik 3. W widoku folderu wiersz ma 1 linię podglądu + ścieżkę folderu; poza folderem 2 linie podglądu bez ścieżki (jak `.nt-row` N01).
- Tagi: chip chmury = "#" (Text, ton `tag`) + nazwa `caption_semibold` + licznik, tło `raised`, ramka; chipy meta = `Chip` `raised` z `prefix` "#". Usunięty klucz `notes.tags.item`.
- Pozostałe drobne: odstęp sekcji panelu `xxs`; stan zapisu w wierszu meta = sam zielony check (z etykietą), w nagłówku telefonu check + tekst; separatory `Divider` pionowe przy stanie zapisu; wcięcie paneli kontekstu 16 px.
- e2e: `notes-folders-trash` (z nowym sprawdzeniem: rodzic listuje poddrzewo, licznik 2) i `notes-wikilinks-fts` 6/6 dwa razy; jeden wcześniejszy przebieg 4/6 (tag bez notatek nie zniknął, lista folderu) przy równoległych buildach innych agentów, nie powtórzył się.
- Różnice, które zostają (wycinki `scratchpad/fid2/px/n01-*`, `n10-*`): autor w meta z nazwą (makieta: same awatary, nasza nazwa zwija się pierwsza - decyzja z N2); "Zapisano" bez godziny; chipy zakresów telefonu bez liczników (Chip nie ma licznika) i aktywny wypełniony zamiast obrysu akcentu (renderer); tytuł w edytorze telefonu większy niż w makiecie i przypinka 28 px zamiast 44 (renderer/rozmiar dotykowy); "Udostępnij" na telefonie bez etykiety; tytuł ekranu telefonu 500 zamiast 800 (styl H3 renderera); dane testowe inne niż w makiecie.
- Zatrzymane zgodnie z decyzją właściciela (podział handlerów na klienta i serwer); brak nowych prac layoutowych. Bez commitu.

## P10 - weryfikacja wspólnego SDK i Notatek

### Granice odpowiedzialności

Kod panelu w Rust jest kompilowany do WASM. Część przeglądarkowa obsługuje m.in. wybór
karty i folderu, lokalne filtry i stan dialogów. Część serwerowa odczytuje dane, sprawdza
dostęp i publikuje zmiany. Współedycja i trwały zapis dokumentu korzystają z Core.
Listy, karty, drzewo, edytor, historia, graf i wyniki wyszukiwania mają wspólne
komponenty SDK. Mechanizm [aktualizacji przyrostowych](../addon-client-server/W10-WYNIK.md)
jest dostępny również dla innych addonów.

Karty współautorów wymieniają przyrostowe zmiany dokumentu Yjs. Zmiana
pojedynczego pola kolekcji powiadamia obserwatorów tego pola po zatwierdzeniu całej
paczki. Zmiana kolejności przenosi wiersz z jego kontrolkami. Otwieranie innego dokumentu
wymienia zawartość edytora, a przy zmianie magazynu albo przerwie w ciągłości danych
klient może potrzebować nowej migawki kolekcji. W tych sytuacjach zachowanie starej treści
mogłoby pokazać inny dokument lub dane, do których użytkownik utracił dostęp.

### Odtwarzanie i pomiary

- Testy SDK obejmują 600 wygenerowanych paczek aktualizacji panelu. W jednej z sekwencji
  karta otrzymywała stan aktywny przed dołączeniem do DOM. Po poprawce komponent
  stosuje zapamiętany stan podczas montowania.
- W tytule dwóch współautorów zmiana emoji o wspólnej pierwszej jednostce UTF-16
  mogła pozostawić dwa znaki zastępcze u drugiej osoby. Test regresji sprawdza wspólny
  tekst po synchronizacji. Osobna próba 2500 zmian naprzemiennych przeszła poprawnie.
- Zmiana roli wpływa na widoczność Historii w istniejącym pasku kart. Zamknięcie
  dokumentu unieważnia akcje jego menu tabeli i okna odsyłacza. Po zmianie dokumentu
  spóźniony wynik wyboru pliku nie trafia do kolejnej notatki.
- Osobne raporty obejmują [współedycję i wznowienia](N4b.md), [prywatny i wspólny
  indeks](../notatki-n5/plan-pomiaru.md), [pomiary wektorów](../notatki-n5/wektory.md),
  [graf](../notatki-n6/wyniki-grafu.md), [Projekty](n7-prywatnosc.md)
  oraz [historię, telefon i przenoszenie notatek](n8.md).

### Aktualizacja istniejącej instancji

W panelu addonów wybierz „Aktualizuj” przy Notatkach także wtedy, gdy numer wersji
to nadal `0.5.0`. Zmieniła się zawartość pakietu. W sieci z innym węzłem wykonującym
kod zatwierdź tam również lokalny pakiet. Po aktualizacji sprawdź uprawnienia
[manifestu](../../../tentaflow-core/addons/notes/manifest.toml) dla zwykłego użytkownika.
Akcje panelu wymagają `ui`, a operacje SQL, współedycja i dostęp do plików mają własne
uprawnienia.

- Indeks korzysta z `knowledge.read` i `knowledge.write`. Wyszukiwanie słów w SQLite
  addonu działa również bez indeksu wiedzy.
- Powiązania z projektami wymagają `projects.read`. Dołączenie ich treści do wyszukiwania
  wymaga `knowledge.federate` i dostępu osoby do danego projektu.
- Modele współdzielone z Projektami działają pod aliasami `rag-embeddings` i `rag-llm`.
  Za dyktowanie odpowiada opcjonalny `notes-stt`. Samo otwarcie i pisanie w notatce
  nie wymaga tych modeli.
