# TentaGraf, zakres wiedzy, usunięcie Cozo i SPLADE - plan implementacji

Data: 2026-12-01, gałąź `main`, HEAD `218cedc1b`. Dokument jest planem; kod nie był zmieniany.

Źródła (wiążące w kolejności): decyzje użytkownika z 2026-12-01 (sekcja 1), `CLAUDE.md` (zasady
jakości), `docs/TENTAGRAF_INGEST_PROJEKT.md` (dalej [P]), `docs/TENTAGRAF_ZAKRES_I_BEZPIECZENSTWO.md`
(dalej [Z]), `docs/SPLADE_VS_BM25_ANALIZA.md` (dalej [SP]), `docs/RAG_ANALIZA_STANU.md` (dalej [S]),
analiza wzorca w `/Users/critix/repos/rust/hipporag2-analiza/HIPPORAG2_ANALIZA.md` (dalej [A]).

Konwencje:
- ścieżki bez prefiksu są względem `tentaflow-core/`; `src/` = `tentaflow-core/src/`;
- numery linii odpowiadają HEAD `218cedc1b` i przesuną się w trakcie prac - przed edycją
  sprawdzić `grep`;
- "migracja core N" = `src/db/migrations.rs`, `get_migrations()` (`:393`); ostatnia to 215
  `agent_run_unpinned_temperature` (`:1360-1364`), test `:17448` pilnuje głowy drabiny
  (`assert_eq!(head, 215)`) i musi być podbijany z każdą nową migracją;
- "migracja project.db Vn" = `src/project_studio/project_db.rs`, `MIGRATIONS_PROJECT` (`:377`),
  `LATEST_SCHEMA_VERSION = 7` (`:374`; import archiwum sprawdza tę stałą);
- zasady obowiązujące każdy etap: bez stubów i TODO, bez aliasów starych nazw, bez nazw
  `_v2`/`_new`, usuwać martwy kod w tym samym etapie, komentarze po angielsku, i18n w pięciu
  locale (`www/i18n/{pl,en,de,es,fr}.json`, parytet kluczy), komponenty `tf-*`, liczba mnoga przez
  `{count|...}`, zero znaku U+2014, żaden identyfikator, plik, klucz ani tekst UI nie zawiera
  nazwy wzorca (mechanizm nazywa się TentaGraf).

---

## 1. Decyzje wejściowe i rozstrzygnięcia tego planu

### 1.1 Decyzje użytkownika (wiążące)

| # | Decyzja | Skutek w planie |
|---|---|---|
| U1 | Luki L1-L8 z [Z §3.4] odłożone | Żaden etap ich nie łata. Nowy kod nie może ich pogłębiać - reguły w 1.3. |
| U2 | `ctx.knowledge` (KnowledgeScope) zamiast zaszytego projektu; teraz tylko Projekty | Etap E1. |
| U3 | TentaGraf w SQLite wg [P], rekomendacje L2-L12 z [P] przyjęte | Etap E2. Odstępstwo od [P] co do pliku bazy - sekcja 2. |
| U4 | Cozo usuwamy z całego workspace; addon RAG i Notatki nie mogą się zepsuć | Etap E3; rozstrzygnięcie host fn w 1.2 (D4). |
| U5 | Dense + BM25 + SPLADE jednocześnie; SPLADE opcjonalny (działa, gdy jest usługa) | Etap E4. |
| U6 | Retrieval TentaGrafu tylko na końcu, krótko | Etap E5. |

### 1.2 Rozstrzygnięcia

**D1. Nazwy narzędzi - przemianowujemy teraz, w E1, w miejscu, z migracją danych.**

| Dziś | Po E1 | Uwagi |
|---|---|---|
| `core.project_search` | `core.knowledge_search` | parametr `project_id` -> `source` |
| `core.project_list_sources` | `core.knowledge_sources` | parametr `project_id` -> `source` |
| `core.project_list` | `core.knowledge_list` | zwraca uchwyty `source` (`project:<uuid>`) |
| `core.project_file_summaries` | `core.knowledge_file_summaries` | `project_id` -> `source` |
| `core.project_digest` | `core.knowledge_digest` | `project_id` -> `source` |
| `core.project_case_save` | **bez zmian** | to ujście Project Studio (zapis przypadku testu), nie wiedza |
| flow-narzędzie `flow.project_knowledge` (`agent_tool.name = "project_knowledge"`, `flows/rag/agentic.flow.json:5`) | `flow.knowledge_ask` | parametr `project_ids` -> `sources` |
| `FlowToolTarget::Project` (`"project"` w JSON) | `FlowToolTarget::Knowledge` (`"knowledge"`) | `src/flow_engine/types.rs:246-254` |
| typ bloku `project_knowledge` | `knowledge_search` | config `project_id` -> `source` |

Uzasadnienie: zasady repo 2 i 3 zakazują aliasów i równoległych nazw, więc zmiana nazwy jest
jednorazowa i obejmuje wszystkie miejsca naraz. Zrobienie jej później oznaczałoby drugą migrację
tych samych wierszy (`agents.tools_json`, `flows.flow_json`, `flow_versions.flow_json`) i drugą
rundę promptów. Wartość uchwytu `source` jest nieprzezroczysta (`project:<uuid>`), nigdy ścieżka
ani namespace - dzięki temu Notatki i addon RAG dostaną później własne uchwyty bez zmiany nazw.
`core.knowledge_list` w tym etapie zwraca tylko projekty; inne rodzaje źródeł są odrzucane
("nie istnieje") - to jest wymóg 1.3, nie stub.

Agenci, flow i ich listy narzędzi są synchronizowane przez Sync Ledger (`src/sync/core_registry.rs:389`
`flows`, `:434` `agents`, `:578` `flow_versions`). Migracja przepisuje wiersze lokalnie na każdym
węźle tym samym deterministycznym kodem i **nie** tworzy operacji ledgera (wynik jest identyczny na
każdym węźle). Stary węzeł wysyłałby jednak stare nazwy, dlatego E1 podbija
`SCHEMA_VERSION` 32 -> 33 (`tentaflow-protocol/src/envelope.rs:298`): stary i nowy węzeł
odrzucają się przy handshake (zasada z CLAUDE.md: przebudować cały mesh razem).

**D2. `ctx.knowledge` - tylko pola używane teraz.** Zasada "dodawaj tylko używane zmienne"
wyklucza pola na zapas. W E1 `KnowledgeScope` ma: `kind` (enum z jednym wariantem `Project`),
`source_id`, `org_id`, `label`, `vector_scope`, `data_home`, `access` (`Read | Write`),
`model_hint`. Pola `partition` (kolekcja addonu RAG) i `documents` (filtr ACL Notatek) oraz
`ctx.knowledge_grants` dochodzą razem z pierwszym użytkownikiem (przebudowa addonu RAG/Notatek,
ogólny agent) - opis w [Z §2.2] jest docelowym kształtem, nie listą do zaimplementowania teraz.
`vector_scope` zachowuje wartość `ps-<uuid>` jako klucz istniejących danych w
`addon_vector_namespaces` (bez migracji danych wektorowych), ale **nikt nie parsuje go już jako
projektu** (`project_id_from_scope` znika).

**D3. TentaGraf w pliku bazy źródła wiedzy (`project.db`), nie w osobnym `tentagraf.db`.**
Uzasadnienie w sekcji 2. Plik nadal leży w katalogu danych wskazanym przez `ctx.knowledge`
(`data_home/project.db`), więc decyzja U3 jest spełniona.

**D4. Host fns `graph_*` - usuwamy je razem z Cozo; addony przestają ich używać.**
Sprawdzone w kodzie:
- addon Notatki: zapisuje do Cozo tylko przez `drain_graph_outbox` (`addons/notes/src/analysis.rs:1985`,
  wywołania `:1056, :1472, :1689, :1924`, operacje `:2031-2056`); widok grafu czyta wyłącznie
  własne SQLite (`addons/notes/src/ui_graph.rs:6-7, 436-439`). Graf w Cozo nie ma czytelnika.
- addon RAG: zapisuje przez `drain_graph_outbox` (`addons/rag/src/lib.rs:4795`, `:4854-4881`),
  czyta jednym wywołaniem `graph_neighbors` w eksploratorze zakładki "Graf"
  (`handle_graph_explore`, `lib.rs:1921-1965`, `:1941`). Wyszukiwanie i odpowiedzi addonu grafu
  nie czytają (`handle_ask` `:393`, flow `core:rag-agentic` `:375`). Wszystkie węzły i krawędzie
  grafu addon trzyma już we własnej tabeli `graph_artifacts` (`migrations/002_graph_extraction.sql:26-49`,
  kolumny `kind`, `n_id`, `src`, `rel`, `dst`, indeksy po węźle i krawędzi), a fakty w `fact_state`.
- `graph_pagerank`/`graph_ppr` nie woła żaden addon; host fn nie mają wrapperów C#/Python
  (tylko Rust SDK `addon-sdk/sdk/src/lib.rs:394-414, 2586-2588, 4466-4603`).

Wariant przyjęty: eksplorator addonu RAG liczy sąsiedztwo SQL-em z `graph_artifacts` (te same dane,
które dziś trafiają do Cozo przez outbox), Notatki tracą martwy zapis, oba addony tracą
`graph_outbox` (migracja addonu usuwa tabelę), a host fns, typy w `tentaflow-sdk-spec`, sekcja
`[[graph_collection]]` manifestu, uprawnienia `graph.read`/`graph.write` i tabela
`addon_graph_collections` znikają. Odrzucone: przeniesienie host fn na SQLite - po zmianach w
addonach nie miałyby żadnego wołającego w repo, a zasada 2 zakazuje utrzymywania drugiego
backendu "na wypadek". Zmiana ABI dotyczy addonów spoza repo (nie ustalono, czy istnieją, [Z §4]) -
wpis w notatce wydania. Addon RAG i tak przejdzie później na nasz flow i TentaGraf [P L1].

**D5. SPLADE: koder dokumentów jako wbudowana usługa ONNX (edycja full), zapytania tabelą static
w Rust, jedna powierzchnia usługi z dwoma rodzajami wejścia.** Szczegóły w E4. Nowa powierzchnia
`sparse_embeddings`, alias platformowy `rag-sparse` (seedowany bez celu, jak `rag-embeddings`).
Żądanie ma `kind: Document | Query`; silnik deklaruje, które rodzaje obsługuje. Silnik `splade-ort`
(desktop, `full`) robi oba: dokumenty przez ONNX INT8, zapytania przez tabelę static (bez
uruchamiania sieci). Na telefonach później: silnik tylko-zapytania (ta sama tabela static w Rust,
bez ORT) oraz koder dokumentów w Forge - oba rejestrują tę samą powierzchnię, więc
`store`/`vector` niczego nie zmieniają. Bez usługi albo bez pola `splade` w przestrzeni: dense + BM25
jak dziś.

**D6. Fuzja w Rust, nie w zvec.** zvec ma RRF tylko ze stałą rangi, bez wag list
(`c_api.h:2557`), a wagi `set_rerank_weighted` (`:2566`) ważą wyniki, nie rangi. Plan [SP §5.3]
wymaga ważonego RRF (dense 1.0, BM25 1.0, SPLADE 0.5) i czwartej listy (TentaGraf) spoza zvec.
Dlatego zvec zwraca osobne listy rankingowe, a jedna funkcja `fuse_weighted_rrf` w
`services/vector/doc_vectors.rs` łączy dowolną liczbę list z wagami.

**D7. Kolejność.** E0 (usunięcie `query.flow.json`) wyciągnięte przed E1 - patrz sekcja 3.

### 1.3 Reguły "nie pogłębiać luk" (U1) obowiązujące wszystkie etapy

1. `ctx.knowledge` ustawia wyłącznie Core w punkcie wejścia, po sprawdzeniu dostępu. Nie da się go
   ustawić z `envelope.meta`, argumentów narzędzia, configu bloku ani przez addon. Test regresji
   jak `ingest_entry_threads_graph_home_off_the_envelope` (`src/services/runtime/executor.rs:5249-5280`).
2. Semantyka parametrów narzędzi po zmianie nazwy jest **identyczna** z dzisiejszą: `source` ma to samo
   pierwszeństwo co dziś `project_id` (L1 pozostaje taka, jaka była, ale nie rośnie), brak `source`
   daje to samo co dziś (L2 bez zmian). Uchwyt innego rodzaju niż `project:` jest odrzucany jak
   nieistniejący - narzędzia nie dostają nowego zasięgu (np. przestrzeni addonów).
3. Bloki zapisu, które powstają lub zmieniają się w tym planie (`store`, `tentagraf_build`, zapis
   SPLADE), wymagają `ctx.knowledge.access == Write`, gdy działają na zakresie wiedzy. Czat dostaje
   `Read`, ingest `Write`. To jest nowy kod, więc dostaje kontrolę od razu (nie jest to łatanie L6
   w istniejących ścieżkach addonu).
4. Nowe klucze meta (`tentagraf_*`, `rag_sparse_*`) niosą tylko liczby i stany, nigdy decyzje o
   zakresie, modelu ani tożsamości.
5. `model_hint` przechodzi do `ctx.knowledge`, więc wybór modelu przestaje być czytany z meta
   (`project_model`) - to zawęża, a nie poszerza (L4 traci jeden klucz).

---

## 2. Zapis do kilku plików naraz i decyzja: jeden plik bazy źródła wiedzy

### 2.1 Problem

Ingest jednego dokumentu projektu zapisuje dziś (i po [P] zapisywałby) do kilku magazynów:

| Magazyn | Technologia | Transakcja |
|---|---|---|
| `project.db` (`source_files`, `ingest_jobs`, `file_summaries`, ustawienia) | SQLite WAL | atomowa w obrębie pliku |
| `tentagraf.db` wg [P E.1] | SQLite WAL | atomowa w obrębie pliku |
| `vectors/passages.usearch` | zvec: własne segmenty + RocksDB/Arrow w bibliotece (`tentaflow-zvec-sys/build.rs:51-57`), **nie SQLite** | brak; batch delete+insert, wycofanie emulowane (`doc_vectors::rollback_refs`, `:156`) |
| rejestr przestrzeni (`addon_vector_namespaces`), kolejka (`jobs.db`) | SQLite (core DB, `jobs.db`) | osobne pliki |

SQLite gwarantuje atomowość jednej transakcji w jednym pliku. Transakcja na kilku plikach przez
`ATTACH` jest atomowa tylko w trybie rollback-journal; w trybie WAL (którego używamy) każdy plik
zatwierdza się osobno, więc awaria między zatwierdzeniami zostawia rozjazd. zvec nie uczestniczy w
żadnej transakcji. Wniosek: "jeden dokument = jedna transakcja na wszystkich magazynach" jest
nieosiągalne niezależnie od decyzji o TentaGrafie. Spójność zapewniają: (1) kolejność - zvec przed
grafem ([P A.1], gałąź za `store`), (2) idempotentne zastąpienie wkładu dokumentu po `doc_id` w
każdym magazynie, (3) uzgadnianie przy odczycie statusu (pokrycie TentaGrafu wobec `source_files`).

### 2.2 Co daje jeden plik dla tabel TentaGrafu

Pytanie dotyczy tylko granicy `project.db` / `tentagraf.db` - zvec zostaje osobny w obu wariantach.

| Kryterium | Osobny `tentagraf.db` [P E.1] | Tabele `tg_*` w `project.db` |
|---|---|---|
| Usunięcie pliku źródła (`source_files` + wkład grafu) | dwa zatwierdzenia, okno rozjazdu | **jedna transakcja** (cztery miejsca w `dispatch/project_studio.rs:3868, 3963, 4231, 9591`) |
| Status pokrycia (`incomplete` = plik `ready` bez `tg_documents.status='ready'`) | porównanie dwóch plików w Rust ([P I.6]) | **jedno zapytanie SQL z JOIN** |
| Zapis grafu dokumentu + `source_files.status` | dwa pliki | ten sam plik; ingest może zatwierdzić status i błąd grafu (H.6) razem |
| Archiwum | druga ścieżka `VACUUM INTO` i nowy prefiks w `ALLOWED_PREFIXES` (`archive.rs:196`) | **bez zmian** - `project.db` już jest snapshotowany `VACUUM INTO` (`archive.rs:669-717`) |
| Usunięcie projektu | drugi uchwyt do zamknięcia przed kasowaniem katalogu | bez zmian |
| Pula połączeń | druga pula/LRU dla `tentagraf.db` | istniejąca pula `project_db` (LRU 16, sweeper, `checkpoint_all` przy zamknięciu) |
| Migracje | własny łańcuch `user_version` | migracja `project.db` V8 |
| Rywalizacja o blokadę zapisu | izolowana | **wspólna** - długa transakcja grafu blokuje zapisy statusów projektu |
| Rozmiar pliku | osobno | `project.db` rośnie o wektory grafu (rząd 64 MB na 1000 fragmentów, [P E.2]) |
| Addon RAG/Notatki później | ten sam plik w katalogu instancji | rdzeniowy plik bazy źródła w `data_home` instancji (np. `knowledge.db`), te same migracje TentaGrafu |

### 2.3 Decyzja

**Tabele TentaGrafu leżą w jednym pliku bazy źródła wiedzy razem z jego danymi: dla projektu w
`project.db` (migracja V8).** Każde źródło wiedzy ma dokładnie jeden rdzeniowy plik SQLite; dla
przyszłych źródeł bez `project.db` (instancja addonu, Notatki) Core założy w `data_home` jeden plik
`knowledge.db` z tym samym schematem TentaGrafu. SQL schematu żyje w jednym miejscu
(`services/tentagraf/schema.rs`) i jest wywoływany z łańcucha migracji pliku-gospodarza.

Uzasadnienie: realna atomowość tam, gdzie da się ją mieć (usunięcie pliku, status pokrycia, błąd
grafu razem ze statusem pliku), brak drugiej puli, drugiego WAL i drugiej ścieżki archiwum, brak
nowego katalogu do usuwania. Koszty i jak je ograniczamy:
- **Blokada zapisu**: transakcja grafu musi być krótka. KNN synonimii ([P G.1]) i embeddingi liczymy
  **przed** `BEGIN IMMEDIATE`, pod **procesowym mutexem per źródło wiedzy**
  (`tentagraf::write_gate(source_key)`), który szereguje zatwierdzenia dokumentów grafu. To zachowuje
  własność z [P G.3] (dokument B widzi nowe encje dokumentu A, bo A zatwierdził przed zwolnieniem
  mutexa), a blokada SQLite trwa tylko czas wstawień. Plik otwiera wyłącznie proces Core, więc mutex
  procesowy wystarcza.
- **Rozmiar**: wektory w BLOB, bez zmian względem [P]; `VACUUM` przy eksporcie jak dziś.
- **Bloki flow nie znały puli `project.db`**: dostają ją przez `ctx.knowledge` (`KnowledgeSource::database()`,
  E2) - to i tak jest punkt, przez który źródło wiedzy udostępnia swoje dane.

---

## 3. Kolejność etapów i praca równoległa

```
E0 (usunięcie query flow) ──> E1 (ctx.knowledge + nazwy narzędzi)
                                   │
                    ┌──────────────┴──────────────────────┐
                    v                                     v
   E2a services/tentagraf (czysty Rust)        E4a zvec: wiele pól sparse + fuzja w Rust
                    v                                     v
   E2b bloki + flow ingestu                    E4b powierzchnia sparse + silnik splade-ort
                    v                                     │
   E2c Project Studio + wire + UI  <── (E2b skończone) ── E4c store/vector/ingest natywny (po E2b)
                    v                                     v
   E3 usunięcie Cozo (core + addony)           E4d UI/i18n statusu SPLADE
                    v
   E5 retrieval TentaGrafu (PPR jako 4. lista)  <── wymaga E4a (fuzja wielu list) i E2
```

Dlaczego E0 przed E1: `query.flow.json` i jego bloki (`rag_plan`, `rag_judge`, `rag_overview`,
`rag_answer_*`, `rag_graph_*`) zawierają dużą część odwołań do projektu (`project_id_from_scope`,
pseudodokumenty `project-*`, `META_GRAPH_*` w `rag_multihop.rs`). Usunięcie ich najpierw zmniejsza
E1 i usuwa jedynych czytelników grafu Cozo, zanim E2 zastąpi zapis. E0 nie zależy od niczego.

Dlaczego E3 po E2: bloki `graph_extract`/`graph_conflicts`/`graph_fact_vectors` i graf projektów
używają Cozo do końca E2. E3 kasuje resztę (`services/graph`, host fns, addony, feature).

Dlaczego E4 równolegle z E2: E4a i E4b dotykają innych plików (`tentaflow-zvec`, `services/vector`,
nowe `services/sparse`, `services/runtime/executor.rs` w części embeddings/rerank). Konflikt jest
tylko w `node_adapters/store.rs` (E2b dodaje wyjście `fragments`, E4c dodaje pole `splade`) i w
`project_studio/ingest.rs` (ścieżka natywna) - dlatego E4c startuje po scaleniu E2b.

| Etap | Typ programisty | Główne pliki (konflikty) |
|---|---|---|
| E0 | Rust (+ drobny frontend: usunięcie mapowań pseudodokumentów) | `rag_multihop.rs`, `rag_graphrag.rs`, `seed.rs`, `dispatcher.rs`, `citations.rs` |
| E1 | Rust (rdzeń) + frontend (Flow Builder, agents.js, i18n) | `node_adapter.rs`, `dispatcher.rs`, `tool_exec.rs`, `builtins.rs`, `seed.rs`, `stream_handlers.rs`, `ingest.rs` |
| E2a | Rust | nowe `services/tentagraf/*`, `project_db.rs` |
| E2b | Rust | nowe bloki, `store.rs`, `embed_chunks.rs`, `ingest.flow.json`, `seed.rs`, `executor.rs` |
| E2c | Rust (dispatch, protocol) + frontend (Project Studio, i18n) | `ingest.rs`, `dispatch/project_studio.rs`, `tentaflow-protocol/src/project_studio.rs`, `project-studio.js` |
| E3 | Rust (core + addony WASM) | `services/graph/*`, `addon/*`, `addons/rag`, `addons/notes`, `Cargo.toml` |
| E4a | Rust | `tentaflow-zvec`, `services/vector/*` |
| E4b | Rust (+ manifest usługi) | nowe `services/sparse/*`, `inference/`, `services/catalog`, `tentaflow-protocol/src/types.rs` |
| E4c | Rust | `store.rs`, `vector.rs`, `knowledge.rs`, `ingest.rs` |
| E4d | frontend | `project-studio.js`, i18n |
| E5 | Rust | `services/tentagraf/retrieve.rs`, `vector.rs`/nowy blok, `agentic.flow.json` |

Równolegle bez konfliktów: E2a z E4a/E4b; E2c-frontend z E2b po ustaleniu wire (warianty protokołu
dopisać na początku E2c); E3-addony (rag/notes) z E3-core po ustaleniu, że host fns znikają.
`db/seed.rs` i `db/migrations.rs` są wspólne dla wielu etapów - każda migracja dostaje kolejny numer
dopiero przy scalaniu (konflikt rozwiązywany przenumerowaniem i podbiciem testu `:17448`).

Numeracja migracji core w tym planie (orientacyjna, ustalana przy scaleniu): 216 E0, 217 E1,
218 E2, 219 E3, 220 E4. `project.db`: V8 w E2a. `SCHEMA_VERSION`: 33 w E1; E4b dopisuje warianty
`ModelPayload`/`ModelResult` i podbija do 34, chyba że wchodzi w tym samym wydaniu co E1 (wtedy
jedno podbicie).

---

## 4. Etap E0 - usunięcie nieagentowego `query.flow.json`

**Cel.** Usunąć wycofany flow `core:rag-query` (`...0051`), bloki używane tylko przez niego,
jego agentów i jedyny odczyt grafu Cozo. Czat projektu i addon RAG używają `core:rag-agentic`
(`project_studio/rag_settings.rs:15, 52, 81`; `addons/rag/src/lib.rs:375`), więc zachowanie
produkcyjne się nie zmienia.

**Programista:** Rust (core), drobna zmiana JS.

**Pliki - usunąć:**
- `flows/rag/query.flow.json`.
- Bloki tylko-query i ich testy: `rag_plan` (`node_adapters/rag_multihop.rs:1475/1492`), `rag_judge`
  (`:499`), `rag_overview` (`:772/917`), `rag_answer_check` (`:1205/1222`), `rag_answer_verdict`
  (`:1295/1347`) wraz ze stałymi `META_ANSWER_REJECTED`/`REPAIRED` (`:1187/1190`);
  `rag_graph_seed`, `rag_graph_facts` - cały `node_adapters/rag_graphrag.rs` (stałe `KG_COLLECTION` `:37`,
  `META_GRAPH_SEEDS` `:42`, `META_GRAPH_ENABLED` `:48`, `META_GRAPH_ROUND` `:83`, `META_GRAPH_FACTS` `:87`,
  testy `:1465-2183`).
- Zależności `rag_multihop.rs` od grafu: import `fuse_context`, `fuse_graph_round`,
  `graph_round_citations`, `META_GRAPH_*` (`:27-28`), port `"graph"` bloku `rag_accumulate`
  (`:436, 452-489`) i fuzja faktów (`:829-834, 1128-1144`) - bloki `rag_accumulate`/`rag_finalize`
  zostają (używa ich `agentic.flow.json`), tracą tylko gałąź grafu.
- Pseudodokumenty tylko z `rag_overview`: `PROJECT_WIDE_DOCS` (`rag_multihop.rs:249, 274, 859`),
  wstawki `project-files`/`project-overview` (`:1002, 1054`) - **o ile** po usunięciu `rag_overview`
  nie mają wołających; `file_notes` (`:843`) używa ich w `rag_finalize`, więc sprawdzić grepem i
  usunąć tylko martwe. Mapowanie w UI: `www/js/modules/project-studio.js:3793`
  (`CITATION_PSEUDO_DOCS`) - pozostawić tylko klucze z wołającym.
- `flow_engine/cache.rs:83-90` (`RAG_JUDGE_NODE_TYPE`, gałąź w `is_loop_gate`).
- `project_studio/citations.rs:98-140` gałęzie `rag_answer_repaired`/`rag_answer_rejected` w
  `finish_answer` i testy `:419-421`.
- Rejestracje: `flow_engine/dispatcher.rs:2623-2635` (siedem typów), eksporty w
  `node_adapters/mod.rs:38-42, 116-120, 140`; listy w `services/catalog/provider.rs:540, 544-550`.
- Szablony bloków `db/seed.rs:1129` (`rag_graph_seed`), `:1165` (`rag_overview`), `:1174`
  (`rag_graph_facts`), `:1183` (`rag_judge`), `:1201` (`rag_plan`), `:1210`, `:1219`.
- Agenci `rag-sedzia` (`...0090`, `seed.rs:2494-2498`, prompt `:2215`), `rag-weryfikator-odpowiedzi`
  (`...0098`, `:2514-2518`, `:2213`), `rag-planista` (`...0099`, `:2523-2527`, `:2211`); stałe
  `:2206-2209` poza `RAG_ANSWER_AGENT_ID` (`...0091` zostaje).
- Seed flow: `PLATFORM_RAG_FLOWS` wpis `core:rag-query` (`seed.rs:1696-1702`), `RAG_QUERY_FLOW_ID`
  (`:1668`) zastąpiony stałą retired (wzorzec `LEGACY_RAG_RETRIEVAL_ROUND_FLOW_ID`, `:1661`),
  `RETIRED_SEARCH_FLOW_ID` w `rag_settings.rs:15` wskazuje tę stałą.
- Etykiety i18n bloków (np. `en.json:4064-4125` - tylko klucze usuniętych typów, w pięciu locale).
- Testy odwołujące się do query flow: `seed.rs:4462, 4506, 4590, 4862 (listy 4993-5032), 5044/5066,
  5359, 6206`; `dispatch/stream_handlers.rs:6780-6786, 6849, 6887-7012`.
- Nieaktualne komentarze: `seed.rs:198-204, 1657-1667`, `dispatch/project_studio.rs:8`,
  `stream_handlers.rs:1936`, `project_knowledge.rs:47, 511`, `addons/rag/manifest.toml:226-229`.

**Zostaje:** `executor::run_region_before_producer` (`flow_engine/executor.rs:1004-1047`, ogólny
mechanizm dla flow użytkowników) i `run_post_producer_nodes` (`:2683-2765`, harness agenta).
Metody `GraphManager` `ppr_with_p_init`, `fact_in_use`, `entity_ids` tracą wołającego - usunąć w E0
(zasada 5), reszta `services/graph` żyje do E3.

**Migracja core 216 `retire_rag_query_flow`** (`MigrationStep::Rust`):
- `flows` `...0051`: status `draft`, zdjęcie publikacji nazwy `core:rag-query` (ten sam mechanizm co
  dla `...0052`; wiersz zostaje, bo `flow_executions.flow_id REFERENCES flows(id)` bez kaskady,
  `migrations.rs:11561, 11712`);
- `DELETE FROM agents WHERE id IN (...0090, ...0098, ...0099)` (brak FK do `agents`);
- `DELETE FROM flow_node_templates WHERE node_type IN (7 typów)`.
Flow użytkowników z tymi blokami: bez przeróbki (decyzja [P L9]); walidacja przy uruchomieniu
zwraca błąd z nazwą nieznanego bloku.

**Testy (realne):**
- `fresh_db_has_expected_default_flows` po zmianie: brak `core:rag-query`, flow `...0051` w stanie
  retired, `core:rag-agentic` opublikowany.
- migracja 216 na bazie z seedem sprzed zmiany: agenci usunięci, templates usunięte, flow retired,
  `flow_executions` wskazujące `...0051` nienaruszone.
- `rag_accumulate` bez portu `graph`: istniejące testy agentic przechodzą, nowy test - koperta z
  kluczami `META_GRAPH_*` z poprzedniej wersji nie zmienia wyniku (klucze ignorowane, brak paniki).
- `finish_answer` bez gałęzi naprawczych: odpowiedź i cytaty bez zmian dla flow agentowego.

**Weryfikacja:**
```
./scripts/build.sh build -p tentaflow-core
./scripts/build.sh test -p tentaflow-core --lib rag_multihop
./scripts/build.sh test -p tentaflow-core --lib seed
./scripts/build.sh test -p tentaflow-core --lib migrations
./scripts/build.sh test -p tentaflow-core --lib citations
./scripts/build.sh build -p tentaflow    # feature graph włączony w binarce
python3 scripts/check-cargo-workspace.py
grep -rn 'rag_graph_seed\|rag_judge\|core:rag-query' tentaflow-core/src tentaflow-core/flows tentaflow-core/www  # pusto poza stałą retired
```

**Kryterium ukończenia:** brak `query.flow.json` i siedmiu bloków; `cargo check` bez ostrzeżeń o
martwym kodzie; czat projektu i addon RAG działają jak przed zmianą (testy `stream_handlers` dla
agentic zielone); CLAUDE.md: usunięte akapity o pętli, sędzi, planiście, weryfikatorze, rundzie
naprawczej, `rag_graph_seed`/`rag_graph_facts` (sekcja "Chat and RAG flows" i następne, [S §7 p.1, 6, 7]).

---

## 5. Etap E1 - `ctx.knowledge` (KnowledgeScope) i nazwy narzędzi wiedzy

**Cel.** Jedno pole serwerowe opisujące źródło wiedzy przebiegu, ustawiane wyłącznie przez Core;
usunięcie przeciążenia `ctx.addon_id = "ps-<id>"`, pól `vector_home`/`graph_home`, odczytu projektu z
prefiksu i z `meta["project_id"]`/`meta["project_model"]`; przemianowanie narzędzi (D1).

**Programista:** Rust (większość), frontend (Flow Builder, `agents.js`, i18n) równolegle po ustaleniu
nazw.

### 5.1 Model

Nowy moduł `src/services/knowledge/` (wydzielony z `project_studio/knowledge.rs`, zgodnie z [Z §2.3 p.9]):

```rust
// src/services/knowledge/scope.rs
pub enum KnowledgeKind { Project }
pub enum KnowledgeAccess { Read, Write }

pub struct KnowledgeScope {
    pub kind: KnowledgeKind,
    pub source_id: String,      // project uuid
    pub org_id: String,
    pub label: String,          // project name, used in context headers
    pub vector_scope: String,   // storage key in addon_vector_namespaces ("ps-<uuid>" for existing data)
    pub data_home: PathBuf,     // <data>/projects/<id>
    pub access: KnowledgeAccess,
    pub model_hint: Option<String>, // project setting `project_model`
}
```

- Jedna fabryka `KnowledgeScope::for_project(org, project_id, user, access) -> Result<Self>`,
  która sprawdza członkostwo (`knowledge::require_member`) i czyta `project_dir`, `project_model`
  (`rag_settings.rs:89`) oraz nazwę projektu. Zastępuje rozproszone budowanie zakresu w
  `stream_handlers.rs:2144-2158`, `ingest.rs:2721-2755`, `tool_exec.rs:373-424`.
  Ingest nie ma użytkownika (`ingest.rs:2746-2753`) - wariant `for_project_ingest(org, project_id)`
  z `access = Write`, wołany tylko przy przyjęciu zadania (dostęp sprawdzony przy kolejkowaniu).
- Uchwyt narzędzi: `KnowledgeHandle` z `parse("project:<uuid>")`/`to_string()`; uuid przechodzi
  `validate_project_id` (`project_db.rs:74`). Inne prefiksy -> ta sama odmowa co "nie istnieje".
- Trait `KnowledgeCatalog` (lista źródeł, streszczenia, digest) z implementacją dla projektu
  (`project_db` + `summary.rs`); bloki `rag_finalize` (`file_notes`, `rag_multihop.rs:843-930`) i
  narzędzia przestają importować `project_studio::{project_db, summary}` (`rag_multihop.rs:847, 932, 891`;
  `tool_exec.rs:34-37`) i wołają katalog ze scope.

### 5.2 Pliki - zmiany

| Plik | Zmiana |
|---|---|
| `src/flow_engine/node_adapter.rs:131-252` | `ExecutionContext`: dodać `knowledge: Option<Arc<KnowledgeScope>>`; usunąć `vector_home` (`:220`) i `graph_home` (`:232`); `stub_ctx` (`:911-923`). `graph` (`:260`, Cozo) zostaje do E3. |
| `src/flow_engine/dispatcher.rs:514-595, 616-624, 756-783` | `FlowRequestMeta`: `knowledge` zamiast `vector_home`/`graph_home` (`:530, 535`); `make_context` kopiuje pole. Komentarz o meta zapisywalnej (`:539-545`) obejmuje `knowledge`. |
| `src/services/runtime/executor.rs:278, 282, 4386-4387, 2454-2498` | `IngestRequest`: `knowledge` zamiast homes; `execute_ingest` przenosi do meta przebiegu; test `:5249-5280` przepisany na `knowledge` (wroga meta `knowledge`/`project_id`/`project_model` nie zmienia zakresu). |
| `src/dispatch/stream_handlers.rs:2144-2158` | czat: `meta.knowledge = for_project(.., Read)`; bez `addon_id = vector_scope`. `:3182-3208` (Code Studio assist): `knowledge = for_project(.., Read)` zamiast `meta["project_id"]`. |
| `src/project_studio/rag_settings.rs:168-211` | `search_envelope` nie stempluje `project_id` ani `project_model`; zostaje `session_id`, `output_mode`. Stała `PROJECT_MODEL_META` (`db/seed.rs:1678`) znika. |
| `src/project_studio/ingest.rs:2593-2631, 2721-2755` | `ingest_flow_options` bez `PROJECT_MODEL_META` (model z `knowledge.model_hint`); `IngestRequest.knowledge = for_project_ingest`; `rctx.addon_id` nie jest ustawiane. `vector_scope` (`:102-103`) przenosi się do `KnowledgeScope::for_project` (jedyne miejsce tworzenia `ps-`); wewnętrzne użycia (`:863, 876, 913, 954, 999, 1039, 3188`, `archive.rs:746, 2084, 2102`, `summary.rs:588`, `dispatch/project_studio.rs:4369`, `knowledge.rs:130`) biorą `scope.vector_scope` albo funkcję `project_vector_scope(id)` z modułu knowledge (jedna definicja). |
| `src/flow_engine/node_adapters/store.rs:50, 426` i `vector.rs:80, 400` | `addon_scope()` -> `storage_scope(ctx)`: `ctx.knowledge.vector_scope` (z `data_home/vectors`) albo instancja addonu z `ctx.addon_id` (addon RAG do czasu jego przebudowy - dwa prawowite źródła, nie fallback). Zapis w `store` przy `knowledge` wymaga `access == Write` (1.3 p.3). |
| `src/flow_engine/node_adapters/rag_multihop.rs:788-790, 843-930, 973` | usunąć `project_id_from_scope`; `file_notes` i katalog przez `KnowledgeCatalog` ze `ctx.knowledge`; nagłówki "Pliki projektu" -> `scope.label`. Pseudodokumenty, które przetrwały E0, dostają nazwy `source-files`/`source-overview` (+ `project-studio.js:3793`, `knowledge.rs:320, 338, 348`, `citations.rs:350`). |
| `src/flow_engine/node_adapters/llm.rs:33-52`, `agent_context.rs:684-702`, `graph_extract.rs:339-347` | `model_meta_key` znika; config bloku `"knowledge_model": true` oznacza "użyj `ctx.knowledge.model_hint`". Kolejność: config `model` -> model agenta -> `model_hint` (gdy `knowledge_model`) -> `model_fallback`. Testy `llm.rs:1298-1352`, `graph_extract.rs:1847-1872` przepisane. |
| `src/agents/builtins.rs:45-71, 147-152, 219-233, 298-303, 473-633` | warianty `KnowledgeSearch`, `KnowledgeSources`, `KnowledgeList`, `KnowledgeFileSummaries`, `KnowledgeDigest`; `public_name` wg D1; parametr `source` (opis: "uchwyt z core.knowledge_list"); `CaseSave` bez zmian. |
| `src/flow_engine/node_adapters/tool_exec.rs` | `PROJECT_KNOWLEDGE` (`:243-247`) -> `KNOWLEDGE_TOOLS`; `run_project_knowledge_call` (`:1029`) -> `run_knowledge_call`: źródło = `args.source` -> `ctx.knowledge` -> czytelne projekty (do 8) - kolejność jak dziś (1.3 p.2); `requested_project_queries`/`project_query_key` (`:159-189`) czytają `source`; `ask_project` (`:373-424`) -> `ask_source` z `for_project(.., Read)`; `run_flow_tool_call` arm `Knowledge` (`:488-555`), `sources` zamiast `project_ids`. |
| `src/flow_engine/types.rs:246-254` | `FlowToolTarget::{None, Knowledge}`. |
| `src/agents/flow_tools.rs:23, 49-56` | `MAX_ASKED_SOURCES = 4`, parametr `sources` (opis odwołuje się do `core.knowledge_list`). |
| `src/flow_engine/node_adapters/project_knowledge.rs` | plik -> `knowledge_search.rs`, typ bloku `knowledge_search`; `pick_project_id` (`:50-68`) -> źródło z configu `source` albo `ctx.knowledge`; rejestracja w `dispatcher.rs`, `node_adapters/mod.rs`, `services/catalog/provider.rs:518, 703`, szablon `seed.rs:1066`. |
| `flows/rag/agentic.flow.json:4-5` | `agent_tool: {"name": "knowledge_ask", "target": "knowledge"}`; opis bez "dla czatu Projektów". |
| `flows/rag/ingest.flow.json:160, 184` | `model_meta_key` -> `"knowledge_model": true`. |
| `src/db/seed.rs` | stałe i prompty: `RAG_RESEARCH_AGENT_TOOLS` (`:2194`, prompt `:2196-2201`: "Parametru source nie podawaj"), `general_agent_tools` (`:3298, 3300`), `PROJECT_RESEARCHER_AGENT_TOOLS` (`:3385`, prompt `:3406-3416`), generator/dokumentalista (`:3429, 3433, 3653, 3658, 3737-3738, 4238, 4268-4280, 4341`), harnessy (`:2238, 2278`), szablony (`:1088, 1097`), testy (`:4500-4554, 5261-5281, 5498, 5578, 5724`). |
| `src/project_studio/generation.rs:965-967`, `summary.rs:771, 840`, `knowledge.rs` | teksty narzędzi w promptach i komunikatach. |
| `www/js/modules/flows-builder/agent-tool.js:16, 83-86` | `TARGETS = ['none', 'knowledge']`; etykieta "Na bazie źródła wiedzy"; test `agent-tool.test.js:13-41`. |
| `www/js/modules/agents.js:171-172` | grupa narzędzi z nowymi nazwami; usunąć martwy wpis `'core.case_save'`. |
| `www/i18n/*.json:19755-19757` | `flow_agent_tool.target_project` -> `target_knowledge` (pl: "Źródło wiedzy (jak czat projektu)"), pięć locale. |
| `tests/e2e/fixtures/agents-runs-seed.sql:28`, `tests/e2e/agents-ui.spec.js:314` | nowe nazwy narzędzi. |
| `tentaflow-protocol/src/envelope.rs:298` | `SCHEMA_VERSION = 33`. |
| `CLAUDE.md` | sekcje "Projekty (Project Studio)" i "Flow engine": `ctx.knowledge`, nazwy narzędzi, brak `ps-` w `addon_id`. |

**Pliki - usunąć:** `project_id_from_scope` i jego test (`rag_multihop.rs:2033-2034`); `PROJECT_MODEL_META`;
gałęzie odczytu `meta["project_id"]` (`tool_exec.rs:497-503, 1063-1071`, `project_knowledge.rs:50-68`).
`meta["ps_generation"]` zostaje (L4 odłożone).

### 5.3 Migracja core 217 `knowledge_tool_names` (`MigrationStep::Rust`, wzorzec `unpin_agent_run_temperature` `:1371`)

W jednej transakcji, deterministycznie, bez operacji Sync Ledger:
1. `agents.tools_json` (`migrations.rs:7159`, tablica JSON napisów): mapowanie nazw wg D1
   (`core.project_*` -> `core.knowledge_*`, `flow.project_knowledge` -> `flow.knowledge_ask`);
   duplikaty po mapowaniu usuwane z zachowaniem kolejności.
2. `flows.flow_json` i `flow_versions.flow_json`: `agent_tool.target "project"` -> `"knowledge"`,
   `agent_tool.name "project_knowledge"` -> `"knowledge_ask"`; węzły typu `project_knowledge` ->
   `knowledge_search` (config `project_id` -> `source: "project:<id>"`); config
   `"model_meta_key": "project_model"` -> `"knowledge_model": true`; w configach węzłów `agent`/
   `tool_exec` listy dozwolonych narzędzi (jeśli przechowują nazwy) - to samo mapowanie.
3. `flow_node_templates`: typ `project_knowledge` -> `knowledge_search`.
Parsowanie JSON przez `serde_json::Value`; wiersz z niepoprawnym JSON zostaje bez zmian i trafia do
logu (nie przerywa migracji). Flow fabryczne nieedytowane podążą za binarką (`seed_factory_flow`,
`seed.rs:1719-1758`); migracja obejmuje edytowane kopie i wiersze `-factory`.

### 5.4 Testy (realne)

1. Wroga meta: przebieg czatu z `meta = {project_id: B, project_model: X, knowledge: ...}` - zakres
   i model pochodzą z `ctx.knowledge` projektu A (rozszerzenie testu `executor.rs:5249-5280` i
   `flow_engine/executor.rs:7264`).
2. `KnowledgeScope::for_project` odmawia nie-członkowi tą samą odmową co nieistniejącemu projektowi.
3. `store` z `knowledge.access = Read` -> błąd, zero zapisów (licznik zapisów przestrzeni = 0).
4. `KnowledgeHandle::parse`: `project:<uuid>` OK; `project:../x`, `addon:foo`, pusty -> odmowa.
5. `core.knowledge_search` bez `source` w przebiegu z `ctx.knowledge` = A szuka w A; z
   `source = project:B` (członek B) - zachowanie identyczne z dzisiejszym `project_id = B`
   (test dokumentuje 1.3 p.2 - L1 nie rośnie).
6. Migracja 217: fixture z agentem `tools_json = ["core.project_search","flow.project_knowledge","core.project_case_save"]`,
   flow z `target: "project"` i węzłem `project_knowledge` w `flows` i `flow_versions` -> dokładnie
   oczekiwane wartości po migracji; drugi przebieg migracji niczego nie zmienia (idempotencja).
7. `llm::pick_model` z `knowledge_model: true` i `model_hint = M` wybiera M; bez `ctx.knowledge` -> fallback.
8. `rag_finalize` z katalogiem z `ctx.knowledge` daje te same nagłówki plików co dziś (porównanie z
   fixture), z etykietą z `scope.label`.
9. JS: `agent-tool.test.js` - deklaracja `knowledge` zapisuje się i odczytuje; nieznana wartość ->
   `none`.
10. Parytet i18n (istniejący test liczby kluczy).

**Weryfikacja:**
```
./scripts/build.sh build -p tentaflow-core
./scripts/build.sh test -p tentaflow-core --lib tool_exec
./scripts/build.sh test -p tentaflow-core --lib knowledge
./scripts/build.sh test -p tentaflow-core --lib migrations
./scripts/build.sh test -p tentaflow-core --lib executor
./scripts/build.sh test -p tentaflow-core --lib seed
./scripts/build.sh build -p tentaflow
cd tentaflow-core/www && node --test js/modules/flows-builder/agent-tool.test.js
python3 scripts/check-cargo-workspace.py
grep -rn 'core\.project_search\|core\.project_list\|core\.project_digest\|core\.project_file_summaries\|project_id_from_scope\|vector_home\|graph_home\|"ps-' tentaflow-core/src tentaflow-core/www tentaflow-core/flows
```
Ostatni grep: puste poza `project_vector_scope` w module knowledge (jedyna definicja `ps-`) i
testami migracji (stare nazwy jako dane wejściowe).

**Kryterium ukończenia:** brak `vector_home`/`graph_home`/`project_id_from_scope`/`PROJECT_MODEL_META`;
`ctx.addon_id` znaczy tylko instancję addonu; narzędzia i Flow Builder używają nazw z D1; e2e
`agents-ui.spec.js` i czat projektu przechodzą; `SCHEMA_VERSION = 33`.

---

## 6. Etap E2 - TentaGraf: ingest w SQLite, usunięcie starego grafu projektów

Specyfikacja merytoryczna (OpenIE, prompty, normalizacja, model danych, synonimia, cykl życia,
koszt) jest w [P] sekcje A-J i obowiązuje w całości z dwiema zmianami tego planu:
1. Tabele `tg_*` w `project.db` (D3, sekcja 2) zamiast `tentagraf.db`; [P E.1] "osobny plik" i
   [P H.5] "prefiks `tentagraf/` w archiwum" nie obowiązują.
2. Bramka uruchomienia [P A.3 p.1] = "`ctx.knowledge` ustawione i `access == Write`" zamiast
   `ctx.graph_home`; `collection_id` z [P A.4] nie jest potrzebne teraz (brak `partition`, D2).

Przyjęte rekomendacje [P L2-L12]: klucz `graph_extraction` i pole wire bez zmian, nowe teksty
(L2); awaria tylko TentaGrafu = plik `ready` i szukalny, `tg_documents.status = 'failed'`, zadanie
`failed` (L3); backfill przy niezgodnym cięciu przepisuje dense/BM25 i liczy to (L4); parser
odporny bez `response_format`, pomiar w E2 (L5); tekst faktu `"s p o"` (L6); `kind`/`pending_total`
zostają na wire, puste (L7); mobile domyślnie OFF, desktop ON (L8); cudze flow bez przeróbki (L9);
graf zawsze w archiwum - spełnione automatycznie przez D3 (L10); `concurrency = 2` (L11); backfill
ręczny z szacunkiem kosztu (L12).

### 6.1 E2a - `services/tentagraf/` (czysty Rust, bez flow)

**Programista:** Rust. Niezależny od E2b/E2c poza wspólnym interfejsem `KnowledgeSource::database()`.

**Nowe pliki:**
- `src/services/tentagraf/mod.rs` - API: `build_document(db, gate, input) -> BuildReport`,
  `delete_document(db, doc_id)`, `mark_failed(db, doc_id, error)`, `status(db) -> GraphStatus`
  (z pokryciem liczonym JOIN-em z `source_files`), `reembed(db, embedder)`, `rebuild_synonyms(db)`;
  `write_gate(source_key) -> MutexGuard` (procesowy, per źródło; sekcja 2.3).
- `schema.rs` - stała `SCHEMA_V1` = SQL z [P E.2] (tabele `tg_meta`, `tg_documents`, `tg_passages`,
  `tg_entities`, `tg_facts`, `tg_fact_passages`, `tg_passage_entities`, `tg_synonyms`,
  `tg_openie_cache`), `tg_documents.doc_id` z `REFERENCES source_files(id) ON DELETE CASCADE` -
  dzięki temu usunięcie pliku w `project.db` kasuje wkład grafu tą samą transakcją; `PRAGMA
  foreign_keys=ON` w puli `project_db` (sprawdzić, czy jest włączone; jeśli nie - włączyć i dodać test).
- `normalize.rs` - `nfkc_lower_alnum_v1`, id encji/faktów ([P D.1-D.2]), `listed_form` przeniesione
  z `graph_extract.rs:939-965` (z testami).
- `openie.rs` - parser odpowiedzi ([P C.7] p.3: pierwszy obiekt z polem, naprawa uciętego JSON,
  trójki 3-elementowe, rzutowanie, deduplikacja), filtr papugowania przykładu, `extractor_id`
  ([P C.6]), budowa tur z `params_json.examples`.
- `synonyms.rs` - KNN nowe-kontra-wszystkie ([P G.1]), macierz encji w pamięci per źródło
  unieważniana `graph_version`.
- `store.rs` - transakcje [P H.1-H.3] w wersji z sekcji 2.3: embeddingi i KNN przed
  `BEGIN IMMEDIATE`, pod `write_gate`; transakcja tylko wstawia/usuwa i podbija `graph_version`.
- `tests.rs`.

**Zmiany:**
- `src/project_studio/project_db.rs:374-377` - `(8, PROJECT_SCHEMA_V8)` = `tentagraf::schema::SCHEMA_V1`,
  `LATEST_SCHEMA_VERSION = 8`. Import archiwum akceptuje 8 (`archive.rs`, kontrola wersji).
- `src/services/knowledge/` - `KnowledgeSource::database()` zwraca pulę `project_db::open(source_id)`.
- `tentaflow-core/Cargo.toml` - `unicode-normalization` jako zwykła zależność (dziś tylko przez
  `inference-supertonic`, `:39`); wersja z root `Cargo.toml` (`workspace = true`).
- `src/services/mod.rs` - `pub mod tentagraf` bez bramki feature.

**Testy (realne, na prawdziwym `project.db` w katalogu tymczasowym, atrapa embeddingów z ręcznie
dobranymi wektorami):** lista [P K.2] p.1-20 w całości, z dostosowaniem:
- p.14 (usunięcie): usunięcie wiersza `source_files` kasuje `tg_documents` kaskadą w tej samej
  transakcji; osierocone fakty/encje/cache sprząta `delete_document` (wołane w tej samej transakcji
  przez funkcję usuwania pliku - test sprawdza stan po jednym `COMMIT`);
- p.13 (współbieżność) dotyczy `write_gate`: dwa równoległe `build_document` z wzajemnie podobnymi
  nowymi encjami -> krawędź synonimii istnieje; dodatkowo: w trakcie KNN drugiego dokumentu
  równoległy zapis statusu `source_files` nie czeka dłużej niż czas transakcji wstawień (pomiar w
  teście: blokada SQLite nie jest trzymana podczas KNN - asercja na kolejności zdarzeń, nie na czasie);
- nowy: `status()` liczy `incomplete` = pliki `ready` bez `tg_documents.status='ready'` (fixture 3
  pliki, 1 bez grafu, 1 failed);
- nowy: migracja V8 na kopii `project.db` V7 z danymi - dane nienaruszone, tabele `tg_*` puste.

**Weryfikacja:** `./scripts/build.sh test -p tentaflow-core --lib tentagraf`,
`./scripts/build.sh test -p tentaflow-core --lib project_db`.

**Kryterium:** moduł kompiluje się bez feature `graph`, testy zielone. E2a jest rozwijane osobno, ale
do `main` trafia razem z E2b (jeden PR albo kolejne commity jednego scalenia) - zasada 5 nie pozwala
zostawić w `main` publicznego API bez wołającego.

### 6.2 E2b - bloki i flow ingestu

**Programista:** Rust.

**Nowe pliki:**
- `src/flow_engine/node_adapters/tentagraf_openie.rs`, `tentagraf_build.rs` ([P A.2, A.4, C, H.1]);
  bramka: `ctx.knowledge` z `access == Write` i `tentagraf_enabled != false`.
- `src/flow_engine/node_adapters/model_call.rs` - `ask`/`ask_model` wydzielone z
  `graph_extract.rs:500-593` (krok w dzienniku zdarzeń z rozumowaniem, deadline na wywołanie).

**Zmiany:**
- `flows/rag/ingest.flow.json` - układ z [P A.1]: `... -> embed -> store -> {result, tentagraf_openie -> tentagraf_build}`;
  usunięte węzły `graph_extract` (`:153`), `graph_conflicts` (`:177`), `graph_fact_vectors` (`:201`);
  `knowledge_model: true` w `tentagraf_openie`.
- `node_adapters/store.rs:464-478` - wyjście `fragments:[{index, ref_id, text, embedding}]`; tryb
  weryfikacji dla backfillu ([P H.7] p.3-4, `rag_index_targets`).
- `node_adapters/embed_chunks.rs:186-206` - wektor z NaN/Inf lub innym wymiarem = błąd ([S #33]).
- `node_adapters/mod.rs` - eksporty; `BlockAgent` (`:224-245`) czyta `params_json.examples`.
- `flow_engine/dispatcher.rs:2704-2708` - rejestracja dwóch nowych typów zamiast trzech starych.
- `flow_engine/executor.rs:1862-1864` - `bounds_each_model_call`: `tentagraf_openie | tentagraf_build`.
- `services/catalog/provider.rs:522, 534-535, 686-690` - listy modalności.
- `services/runtime/executor.rs:4402-4447` - `flow_outcome_to_ingest_response` rozpoznaje z
  `outcome.trace` sukces `store` i błąd w bloku `tentagraf_*` -> odpowiedź z `tentagraf_error` ([P H.6]).
- `db/seed.rs` - szablony bloków (`:1084-1116`: usunąć trzy, dodać dwa); agenci `tentagraf-encje`
  (`...009b`) i `tentagraf-trojki` (`...009c`) z promptami [P C.2-C.3] (polskie znaki, bez U+2014);
  usunąć agentów `...0092`, `...0094`-`...0097` (`:2330-2441`) i test `:6632`.

**Usunąć:** `node_adapters/graph_extract.rs`, `graph_conflicts.rs`, `graph_fact_vectors.rs` z testami;
metody `GraphManager` bez wołającego po tej zmianie (lista [P A.5] ostatni wiersz) i stałe
`PASSAGE_LABEL`, `MENTION_REL`, `PENDING_PROPS`, `JUDGED_PROPS`.

**Testy:** [P K.2] p.19-22 (bramka przełącznika, przekroczony `unreadable_limit`, flow z atrapami:
`ref_id` pasaży = `ref_id` w zvec, błąd w `tentagraf_openie` -> dense obecne, plik `ready`,
`tg_documents.status='failed'`), parser tur z `examples` w `BlockAgent`, `embed_chunks` z NaN -> błąd.

### 6.3 E2c - Project Studio, wire, UI, migracja danych

**Programista:** Rust (ingest, dispatch, protocol) + frontend (Project Studio, i18n), równolegle po
dopisaniu wariantów protokołu.

**Zmiany Rust:**
- `project_studio/ingest.rs`: `ingest_flow_options` (`:2593`) - `graph_enabled` -> `tentagraf_enabled`;
  domyślna wartość przełącznika (`:50-57`) `true` na desktopie, `false` dla `cfg(any(target_os = "ios", target_os = "android"))`
  ([P L8]); poprawić komentarz "default off" (`:2613-2617`); ścieżka natywna ([P B.4]): po zapisie
  wektorów `tentagraf::build_document` z pasażami `not_applicable` dla kodu, pełne OpenIE dla URL;
  obsługa `tentagraf_error` w `process_file`/`job_outcome` (`:2446-2474`); zadania
  `tentagraf_backfill` (zakresy `missing|failed|all`) i `tentagraf_reembed` w tej samej kolejce i
  bramce co ingest ([P H.7-H.8]).
- Usunąć: `GRAPH_COLLECTION` (`:94`), `delete_file_graph` (`:902-916`), `project_graph` (`:945-986`),
  `drop_project_graph` (`:995-1002`), `clear_stale_file_graph` (`:2650`, wywołanie `:2711`), test
  `:4282-4354`, `graph_home` (`:2740`, już w E1).
- `dispatch/project_studio.rs`: cztery miejsca usuwania (`:3868, 3963, 4231, 9591`) - usunięcie
  pliku i wkładu grafu w jednej transakcji `project.db` (FK + `tentagraf::delete_document`);
  `knowledge_graph_v1` (`:4111-4140`) czyta `tg_*`; nowe handlery statusu i budowy.
- `project_studio/archive.rs`: `drop_project_graph` (`:112`) usunięty; manifest dostaje sekcję
  `tentagraf` (wersja schematu, `embedding_target_model`, wymiar, liczniki, `graph_version`); import
  przy niezgodnym odcisku ustawia `tg_meta.state = 'stale_embeddings'` i zeruje wektory ([P H.5]).
- `tentaflow-protocol/src/project_studio.rs` - na końcu `ProjectStudioPayload` (dziś 248 wariantów,
  append-only, golden test `project_studio_wire_golden`): `TentaGrafStatusRequest`,
  `TentaGrafStatusResponse`, `TentaGrafBuildRequest` (`scope: missing|failed|all|reembed`),
  `TentaGrafBuildResponse`; `KnowledgeGraphEntity.passage_count` z `#[serde(default)]`. `kind`,
  `pending_total` zostają na wire (puste/0, [P L7]). Golden test uzupełniony.

**Migracja core 218 `drop_project_cozo_graph`** (`MigrationStep::Rust`): usuwa wiersze
`addon_graph_collections` i `addon_vector_namespaces` (namespace `facts`) dla zakresów `ps-*`, pliki
`<proj>/graph/` i katalogi przestrzeni `facts`; agentów `...0092`, `...0094`-`...0097`; wiersze
`flow_node_templates` trzech typów. Kasowanie plików po zatwierdzeniu transakcji, błędy I/O tylko
logowane (wiersze rejestru są źródłem prawdy).

**Frontend:** `www/js/protocol/requests.js`, `codec.js` (nowe żądania), `www/js/modules/project-studio.js`
(ustawienia `:4681-4692`: teksty TentaGrafu i koszt; panel stanu: `ready|incomplete|stale|building|failed`,
liczniki, przyciski "Zbuduj brakujące", "Ponów nieudane", "Przelicz wektory" z szacunkiem kosztu przez
`{count|...}`; zakładka grafu: bez kolumny "Typ" i `graph_footer_pending`), komponenty `tf-button`,
`tf-stat-card`, `tf-table`, `tf-chip` (zasada 7). i18n w pięciu locale ([P H.9]).

**Testy:** [P K.2] p.23-25 (archiwum: ten sam model -> identyczne liczniki; inny -> `stale_embeddings`,
przeliczenie bez LLM; backfill bez zapisu zvec, z niezgodnym cięciem -> `tentagraf_dense_rewritten=1`;
parytet i18n), migracja 218 na fixture z wierszami `ps-*` i plikami, golden wire. E2E
`tests/e2e/project-tentagraf.spec.js` wg [P K.3] (scripted-model + dodane deterministyczne
`/v1/embeddings` w `tests/e2e/helpers/scripted-model.js:284-290`).

**Weryfikacja E2 łącznie:**
```
./scripts/build.sh build -p tentaflow-core
./scripts/build.sh test -p tentaflow-core --lib tentagraf
./scripts/build.sh test -p tentaflow-core --lib ingest
./scripts/build.sh test -p tentaflow-core --lib archive
./scripts/build.sh test -p tentaflow-core --lib migrations
./scripts/build.sh test -p tentaflow-protocol
./scripts/build.sh build -p tentaflow
python3 scripts/check-cargo-workspace.py
cd tests/e2e && npx playwright test project-tentagraf.spec.js
```
Pomiary (nie testy, wynik do raportu w `docs/`): trójki na fragment, odsetek nieczytelnych odpowiedzi
dla bielik/gemma, czas ingestu dokumentu ok. 200 fragmentów, czas KNN przy 10k/50k/100k encji
(decyzja [P L5] o `response_format` zapada na tej podstawie).

**Kryterium ukończenia E2:** ingest projektu zapisuje dense+BM25 i komplet danych TentaGrafu z [P I]
w `project.db`; usunięcie pliku i projektu nie zostawia wkładu grafu ani cache OpenIE; brak
`graph_extract`/`graph_conflicts`/`graph_fact_vectors` i grafu projektów w Cozo; CLAUDE.md: akapity
"Knowledge graph at ingest", "Graph conflicts", "Parallel branches", "Fact vectors" zastąpione
opisem niezmienników TentaGrafu (tabele w pliku bazy źródła, kolejność za `store`, cache OpenIE,
krótka transakcja pod `write_gate`).

---

## 7. Etap E3 - usunięcie Cozo z całego workspace

**Cel.** Zero `cozo` w drzewie zależności; usunięcie `services/graph`, host fns `graph_*` i ich
użycia w addonach (D4), bez zmiany zachowania wyszukiwania addonu RAG i Notatek.

**Programista:** Rust (core) + Rust/WASM (addony). Addony i core mogą iść równolegle po ustaleniu D4;
scalane razem (core bez host fn + addony bez importów), inaczej addony nie zlinkują się z hostem.

**Core - usunąć:**
- `src/services/graph/` w całości (`backend.rs`, `collection.rs`, `csr.rs`, `ppr.rs`,
  `provenance.rs`, `compute_guard.rs`, `error.rs`, `tests.rs`). `csr.rs`/`ppr.rs` są czystym Rust,
  ale po E2 nie mają wołającego - zgodnie z zasadą 5 usuwamy je, a E5 odtwarza je z historii git
  (`git show <commit-przed-E3>:tentaflow-core/src/services/graph/ppr.rs`) w `services/tentagraf/`.
- `src/services/mod.rs:44, 117, 133` (moduł, `GRAPH_MANAGER`, `graph_manager()`).
- `src/flow_engine/node_adapter.rs:260, 899, 941` (`ExecutionContext.graph`, `stub_graph`).
- `src/flow_engine/dispatcher.rs:737, 793, 897, 904, 2715-2718, 2818` (pole i rejestracja `graph_search`).
- `src/flow_engine/node_adapters/graph_search.rs`, `mod.rs:41, 119`.
- `src/addon/host_functions/graph.rs` (sześć funkcji `:305-775`), rejestracja `host_functions/mod.rs:24-25, 424-452`.
- `tentaflow-sdk-spec/src/protocol/graph.rs`, `protocol/mod.rs:25`, `lib.rs:72-76`.
- `addon-sdk/sdk/src/lib.rs:394-414, 2586-2588, 4466-4603` (extern, prelude, wrappery).
- Manifest: `addon/manifest.rs:348` (`GraphCollectionSpec`), `:742` (walidacja), `addon/mod.rs:193`,
  `addon/lifecycle.rs:487-492, 1194-1195, 1905-1913, 3146, 3173, 3240, 3847-3866`.
  Manifest z sekcją `[[graph_collection]]` po E3 jest **odrzucany** przy walidacji z komunikatem
  wskazującym sekcję (nieznana sekcja nie może być cicho ignorowana).
- `src/services/storage_admin.rs:385-386, 447-451`.
- `tentaflow-core/tests/graph_host_functions.rs`.
- Cargo: `Cargo.toml:126`; `tentaflow-core/Cargo.toml:81-99, 445-467`; `tentaflow/Cargo.toml:41`
  (`"graph"` z listy features); lockfile odświeżony (`Cargo.lock:3081, 3136`;
  `tentaflow-core/Cargo.lock` jeśli wersjonowany).

**Migracja core 219 `drop_graph_collections`** (`Sql` + `Rust` dla plików):
`DROP TABLE addon_graph_collections`; `ALTER TABLE addon_resource_limits DROP COLUMN graph_nodes_max`,
`DROP COLUMN graph_edges_max` (dodane w v91, `migrations.rs:6511-6518`); usunięcie uprawnień
`graph.read`/`graph.write` z ról (dodane v86/v92, `:779-780, 6473-6479`); skasowanie plików `*.cozo`
w katalogach instancji addonów (ścieżki z tabeli przed `DROP`). Funkcje historycznych migracji
(v91, v134 `repair_graph_collection_paths` `:5408-5500`) zostają - drabina migracji jest historią
i musi odtworzyć świeżą bazę.

**Addon Notatki (`addons/notes`):**
- usunąć `drain_graph_outbox` (`src/analysis.rs:1985`), `apply_outbox_op` (`~2016-2056`), wywołania
  `:1056, 1472, 1689, 1924`, zapisy do outboxu (`:1966`), `KG_COLLECTION` (`:47`), importy (`:18`);
- `manifest.toml:73, 79` (uprawnienia), `:213-215` (`[[graph_collection]]`);
- nowa migracja addonu `NNN_drop_graph_outbox.sql`: `DROP TABLE graph_outbox`;
- encje, linki i widok grafu (`ui_graph.rs`) bez zmian - czytają własne SQLite.

**Addon RAG (`addons/rag`):**
- usunąć `drain_graph_outbox` (`src/lib.rs:4795-4885`), zapisy do outboxu, `KG_COLLECTION` (`:58`),
  importy (`:14-15`), stuby testowe (`:7151-7157`);
- `handle_graph_explore` (`:1921`): sąsiedztwo z `graph_artifacts` - jedno zapytanie
  `SELECT src, rel, dst FROM graph_artifacts WHERE kind='edge' AND (src=?1 OR dst=?1) GROUP BY src, rel, dst LIMIT ?2`
  (waga = liczba dokumentów krawędzi, `COUNT(DISTINCT document_id)`); kontrakt odpowiedzi
  (`center`, `neighbors[{id, rel, weight, name}]`, `facts`) bez zmian, więc `src/ui.rs:2548` nie zmienia się;
- `manifest.toml:46, 52, 242-244`; migracja addonu `NNN_drop_graph_outbox.sql`.
- Zmiana migracji zmienia `bundle_hash` obu addonów (CLAUDE.md "Addons") - po aktualizacji admin
  zatwierdza nowy hash; wpis w notatce wydania.

**Testy:**
- addon RAG: test `handle_graph_explore` na prawdziwej bazie addonu z fixture `graph_artifacts`
  (dwa dokumenty z tą samą krawędzią -> `weight = 2`; krawędź w obu kierunkach względem centrum;
  `limit` przycina); test, że ingest addonu nie pisze do żadnej tabeli outboxu;
- addon Notatki: analiza notatki tworzy encje i linki w SQLite (istniejące testy) bez wywołań hosta grafu;
- core: walidacja manifestu z `[[graph_collection]]` -> błąd; migracja 219 na fixture z wierszami
  i plikiem `.cozo` -> tabela i plik usunięte, role bez `graph.*`;
- `cargo tree -p tentaflow -e normal | grep -c cozo` = 0.

**Weryfikacja:**
```
./scripts/build.sh build -p tentaflow-core
./scripts/build.sh build -p tentaflow
./scripts/build.sh build -p tentaflow --no-default-features      # slim
./scripts/build.sh test -p tentaflow-core --lib addon
./scripts/build.sh test -p tentaflow-core --lib migrations
./scripts/build.sh test -p tentaflow-core --lib manifest
cargo tree -p tentaflow -e normal | grep -i cozo                  # pusto
grep -rn 'cozo\|feature = "graph"\|graph_upsert\|graph_neighbors' --include=*.rs --include=*.toml . | grep -v '^./docs'
python3 scripts/check-cargo-workspace.py
```
Build addonów (`addons/rag`, `addons/notes`) przez `tentaflow-core/build.rs` (osadzanie bundli) -
wynik `build -p tentaflow-core` musi zawierać przebudowane `addon.wasm`.

**Kryterium ukończenia:** brak Cozo w workspace i lockfile; addon RAG: odpowiedzi i eksplorator
grafu działają (zakładka "Graf" pokazuje sąsiadów z SQLite); Notatki: widok grafu bez zmian; mobile
bez zmian (nigdy nie miało `graph`); CLAUDE.md: usunąć wzmianki o Cozo (`notes_kg`), feature `graph`
z tabeli features, opis host fn.

---

## 8. Etap E4 - SPLADE jako trzeci sygnał (dense + BM25 + SPLADE)

**Cel.** Przy zainstalowanej usłudze `rag-sparse` każdy fragment ma trzy reprezentacje (dense,
BM25 w polu `sparse`, SPLADE w polu `splade`), wyszukiwanie zwraca trzy listy rankingowe, a ważony
RRF w Rust je łączy. Bez usługi - dokładnie dzisiejsze dense + BM25.

### 8.1 E4a - zvec: wiele pól sparse, listy rankingowe, fuzja w Rust

**Programista:** Rust. Niezależny od E2.

- `tentaflow-zvec/src/lib.rs`:
  - `SPARSE_FIELD` (`:108`) -> enum `SparseField { Bm25, Splade }` z nazwami pól `"sparse"`
    (istniejące dane, nazwa bez zmian) i `"splade"`;
  - `Collection::create_or_open(.., sparse: bool)` (`:279`) -> `sparse_fields: &[SparseField]`; pole
    `splade` tworzone jak `sparse` (`SPARSE_VECTOR_FP32`, HNSW, IP, `:415-443`), ale **nullable** -
    fragment kodu bez SPLADE i ścieżka bez usługi nie mogą łamać insertu (dziś pole `sparse` jest
    non-nullable, `:431`, co przy `sparse: None` w ścieżce natywnej jest otwartym ryzykiem - E4c);
  - `UpsertDoc.sparse` (`:82`) -> `sparse: &[(SparseField, &[u32], &[f32])]`; `build_doc` (`:525,
    585-609`) serializuje każde pole;
  - `hybrid_search` (`:841-934`) i `enum Fusion` (`:114`) **usunięte**; w ich miejsce
    `ranked_lists(queries: &[ListQuery], k, filter, output_fields) -> Vec<Vec<Hit>>`, gdzie
    `ListQuery = Dense(&[f32]) | Sparse(SparseField, &[u32], &[f32])`; każda lista to osobne
    `zvec_collection_multi_query` z jednym sub-query (`c_api.h:2577-2660, 2686-2767, 3778`), bez rerankingu
    zvec (D6);
  - `rebuild` (`:1125`) zachowuje wszystkie pola sparse.
- `services/vector/backend.rs:70-151`: `hybrid_search` (`:110`) -> `ranked_lists`; `UpsertItem.sparse`
  (`:58`) -> lista par (pole, wektor). Host fn `vector_hybrid_search_v1`
  (`src/addon/host_functions/vector.rs:733-795`, wrapper `addon-sdk/sdk/src/lib.rs:334, 4145-4166`)
  jest publicznym ABI SDK (w repo nie woła go żaden addon - Notatki mają własne `run_hybrid`) i
  zostaje bez zmiany kontraktu: działa na polu `sparse` przestrzeni addonu, `Fusion::Rrf(k)` z
  `tentaflow-sdk-spec` (`protocol/vector_query.rs:71, 80`) mapuje na `fuse_weighted_rrf` z wagami 1/1,
  a `Fusion::Weighted(d, s)` na fuzję ważoną wynikami w `doc_vectors` (dotychczas robił to zvec,
  `set_rerank_weighted`). Test: wynik host fn na fixture taki sam przed i po zmianie.
- `services/vector/zvec_backend.rs:71, 110, 168, 207, 248` i `milvus_backend.rs` (feature
  `vector-milvus`): Milvus obsługuje dense + jedno pole sparse; przestrzeń z polem `splade` na Milvus
  jest odrzucana przy tworzeniu z jawnym błędem "SPLADE wymaga backendu zvec" (kontrola możliwości
  backendu, nie stub).
- `services/vector/doc_vectors.rs`:
  - `fuse_weighted_rrf(lists: &[(f32 /*weight*/, &[Hit])], k_rrf = 60) -> Vec<FusedHit>`:
    `score(d) = Σ w_i / (60 + rank_i(d))`, rank od 1, dokument spoza listy nie dostaje składnika;
    remis rozstrzygany najlepszą rangą dense, potem `ref_id` (determinizm);
  - `search_namespace` (`:58-109`) przyjmuje `QuerySignals { dense, bm25: Option, splade: Option }`
    i `FusionWeights { dense: 1.0, bm25: 1.0, splade: 0.5 }` ([SP §5.3]); listy brakujących sygnałów
    pomijane; zamiana na pseudo-odległość (`:101-107`) bez zmian;
  - E5 doda czwartą listę tą samą funkcją.
- `services/vector/namespace.rs:683-785, 852-868`: `stores_sparse` -> `stores_sparse_field(field)`;
  migracja core 220 `vector_namespaces_splade`: kolumny `addon_vector_namespaces.splade INTEGER NOT NULL DEFAULT 0`
  i `splade_model TEXT NOT NULL DEFAULT ''` (odcisk modelu, którym zakodowano dokumenty); odczyt
  `:1116`, zapis `:1167-1178`; kopia tabeli w archiwum `project_studio/archive.rs:2387`.
- `services/vector/remote.rs:143, 74, 92, 438`: wire zdalnego backendu niesie listę pól sparse
  (append-only pola, `#[serde(default)]`).

**Testy:**
1. `fuse_weighted_rrf`: trzy ręczne listy -> dokładne wyniki (wartości liczbowe); wagi 1/1 dla dwóch
   list dają ten sam porządek co dzisiejsza fuzja zvec RRF(60) na tej samej fixture (test regresji z
   ręcznie policzonym oczekiwanym porządkiem); lista pusta nie zmienia wyniku; determinizm remisów.
2. zvec (prawdziwa kolekcja w katalogu tymczasowym): przestrzeń z `[Bm25, Splade]`, insert
   dokumentu bez SPLADE (nullable) i z SPLADE, `ranked_lists` dla każdego pola zwraca oczekiwaną
   kolejność dla ręcznych wektorów; `rebuild` zachowuje oba pola.
3. Namespace: przestrzeń utworzona bez `splade` raportuje `stores_sparse_field(Splade) == false` po
   ponownym otwarciu z prośbą o `splade` (reguła "od założenia albo nigdy").
4. Milvus (z feature): żądanie pola `splade` -> błąd z komunikatem.

### 8.2 E4b - powierzchnia `sparse_embeddings`, silnik `splade-ort`, zapytania static

**Programista:** Rust (+ manifest usługi). Niezależny od E2.

**Kontrakt (nowy `src/services/sparse/mod.rs`):**
```rust
pub enum SparseInputKind { Document, Query }
pub struct SparseRequest { pub model: String, pub kind: SparseInputKind, pub inputs: Vec<String> }
pub struct SparseResponse { pub vectors: Vec<SparseVector>, pub model_fingerprint: String }
```
`model_fingerprint` = SHA-256 wag dokumentowych modelu (ta sama wartość dla 82M i tabeli static nad
nim - karta modelu podaje identyczny SHA wag, [SP §1.2]); zapisywany w `splade_model` przestrzeni i
porównywany przy zapytaniu.

**Zmiany:**
- `services/catalog/mod.rs:23-113, 410-413`: `ServiceSurface::SparseEmbeddings` (`as_wire_str` =
  `"sparse_embeddings"`); `services/manifest/vocabulary.rs:8, 24`: powierzchnia i modalność wyjścia
  `"sparse_embedding"`.
- `services/runtime/executor.rs` (obok `execute_embeddings` `:1750-1767` i `dispatch_embeddings_blocking`
  `:1936`): `execute_sparse` z `ResolveRequest { required_surface: SparseEmbeddings, .. }`, failover
  jak embeddings; backendy Embedded (lokalny silnik), Quic (mesh).
- `flow_engine/dispatchers/sparse.rs` + `dispatchers_impl/sparse_impl.rs` (wzorzec
  `dispatchers/embeddings.rs:15, 50`, `embeddings_impl.rs:95`); pole `ctx.sparse` w `ExecutionContext`.
- `tentaflow-protocol/src/types.rs:230, 1723`: na końcu `ModelPayload` wariant `SparseEmbeddings`, na
  końcu `ModelResult` wariant `SparseEmbeddings` (append-only, tagi po nazwie); `SCHEMA_VERSION` 34
  (albo wspólne podbicie z E1).
- `db/seed.rs:1824-1837`: alias `rag-sparse` z `methods = ["sparse"]` w `PLATFORM_RAG_ALIASES`
  (seedowany bez celu, nieaktywny - jak pozostałe).
- **Silnik `splade-ort`** (`src/inference/splade/`):
  - `document.rs` - sesja ONNX INT8 (`input_ids`, `attention_mask` -> `sparse_vector [batch, 50001]`,
    [SP §1.1]) przez istniejące `vision/ort_common.rs` (`ensure_ort_dylib` `:30`, `build_ort_session`
    `:806`) - na Linux ten sam ORT co reszta procesu (niezmiennik "one ONNX Runtime per process");
    budżet tokenów na przebieg <= 4096 i batch dobierany do niego ([SP §3]: szczyt ok. 4 GB przy
    batchu 8), fragment ucinany do 512 tokenów z licznikiem uciętych w odpowiedzi;
  - `query.rs` - **tabela static w czystym Rust**: tokenizer (`tokenizers`, `tokenizer.json` modelu),
    wiersze tokenów, całych słów i par sąsiednich słów, sześć slotów `(dim, weight)` na wiersz,
    wektor = max po slotach, 128 tokenów zapytania (port `static_query_expansion.py`, [SP §1.2, 4.4]);
    nie uruchamia ONNX;
  - plik `static_query.safetensors` czytany prostym czytnikiem safetensors - najpierw sprawdzić, czy
    czytnik z `tentaflow-infer/crates/forge-formats` da się użyć bez zależności HAL/CUDA (zasada 4);
    jeśli nie, mały czytnik (nagłówek długości + JSON + wycinek) w `inference/splade/safetensors.rs`;
  - rejestracja jako usługa embedded (wzorzec `vision/_services/onnx-ocr.toml` + `set_ocr_runner`).
- `tentaflow-core/Cargo.toml`: feature `inference-splade = ["dep:ort", "dep:tokenizers", ...]`;
  `tokenizers` z workspace (`Cargo.toml:294`, `default-features = false` - sprawdzić, czy pre-tokenizer
  RoBERTa wymaga backendu regex `fancy-regex`/`onig` i włączyć minimalny); `tentaflow/Cargo.toml`:
  `full` dodaje `tentaflow-core/inference-splade`. Moduł `query.rs` jest częścią tej samej feature
  w E4 (jedyny użytkownik to silnik); wydzielenie go do buildu mobile następuje razem z silnikiem
  tylko-zapytania (8.5).
- **Manifest** `tentaflow-containers/embeddings/_services/bielik-splade.toml`: `service_surfaces =
  ["sparse_embeddings"]`, `output_modalities = ["sparse_embedding"]`, `[deploy.native] runtime =
  "embedded"`, `platforms = ["linux", "windows", "macos"]`, `feature_flag` = `inference-splade`,
  `license = "Gemma"` (model pobiera użytkownik; nic nie jest wbudowane w binarkę), presety:
  dokumenty z `speakleash/Bielik-SPLADE-82M-v1.0-ONNX-INT8`, tabela i tokenizer z
  `speakleash/Bielik-SPLADE-static-v1.0`. Do sprawdzenia w `tentaflow-containers/_schema/SCHEMA.md`:
  czy preset przyjmuje dwa repozytoria; jeśli nie - rozszerzyć schemat presetu o listę artefaktów
  (generator `build.rs` i katalog GUI z jednego miejsca, CLAUDE.md "The catalog is filtered where
  it is generated"). Wpis przechodzi filtr slim tylko jeśli generator tak zdecyduje - silnik
  embedded jest wyłączony w slim (brak feature), więc wpis nie trafia do katalogu slim.

**Testy:**
1. `query.rs` na syntetycznej tabeli zbudowanej w teście (kilka wierszy tokenów, słów i par): wektor
   zapytania = max po slotach, para słów trafia wiersz pary, zapytanie dłuższe niż 128 tokenów
   ucinane, wynik deterministyczny i posortowany po indeksie.
2. Test `#[ignore]` z prawdziwym modelem (`TENTAFLOW_SPLADE_TEST_DIR`): wektory zapytań i 6
   fragmentów z sondy [SP §2.4] zgodne z referencją wygenerowaną offline skryptem Python (plik
   referencji poza repo, ścieżka z env), tolerancja na int8; czas zapytania static < 1 ms.
3. `execute_sparse`: brak usługi -> błąd "brak usługi sparse_embeddings" (wołający traktuje to jako
   pominięcie listy, 8.3); usługa tylko-`Query` dostaje żądanie `Document` -> odmowa przed
   wywołaniem silnika.
4. Golden protokołu dla nowych wariantów `ModelPayload`/`ModelResult`.

### 8.3 E4c - zapis i wyszukiwanie trzech sygnałów (po scaleniu E2b)

**Programista:** Rust.

- `node_adapters/store.rs:317-355, 413-417`:
  - przy zakładaniu przestrzeni: pola `[Bm25]` + `Splade`, gdy `rag-sparse` rozwiązuje się do usługi
    obsługującej `Document`; reguła "zastąp pustą przestrzeń" (`:317-349`) rozszerzona na zestaw pól;
  - zapis: BM25 jak dziś (`lexical::encode_passages`), SPLADE przez `ctx.sparse` (`kind = Document`,
    partie wg budżetu), `splade_model` przestrzeni = `model_fingerprint`; gdy przestrzeń ma `splade`,
    a usługa jest niedostępna -> błąd bloku z kodem "backend unavailable" (istniejące
    `ingest_with_backend_retry`, `ingest.rs:2484-2491`, czeka i ponawia), a nie cichy zapis bez
    SPLADE - inaczej indeks byłby po cichu niekompletny;
  - fingerprint usługi inny niż `splade_model` przestrzeni -> błąd "przestrzeń zakodowano modelem X,
    alias wskazuje Y - przebuduj indeks słowny" (ta sama zasada co [P F.3]);
  - wyjście `fragments` (E2b) bez zmian.
- `project_studio/ingest.rs:1021-1130` (ścieżka natywna kodu/URL): używa tej samej funkcji zapisu
  co `store` (zasada 4 - jedna ścieżka zapisu fragmentów), czyli BM25 i SPLADE także dla kodu/URL;
  znika `sparse: false` (`:1057-1067, 1106, 1110-1120`) i ryzyko [S #35] (projekt zaczęty od URL
  bez wyszukiwania słownego).
- `node_adapters/vector.rs:418-506`: `op_search` buduje `QuerySignals`: dense z wejścia, BM25 gdy
  `config.lexical` i pole istnieje (jak dziś), SPLADE gdy pole `splade` istnieje i `ctx.sparse`
  (`kind = Query`) odpowie z tym samym fingerprintem; inaczej lista pominięta i
  `meta["rag_sparse_skipped"] = "<powód>"` (sama etykieta, 1.3 p.4). Config `fusion_weights`
  (domyślnie 1/1/0.5). `op_hybrid` (`:580`, `parse_fusion` `:252`) przechodzi na
  `fuse_weighted_rrf`. Lookup miejsc (`:471-493`) bez zmian.
- `project_studio/knowledge.rs:121-176` (`core.knowledge_search` po E1): te same `QuerySignals`.
- `flows/rag/agentic.flow.json:44`: `vector` z `fusion_weights` jawnie (dokumentacja w flow).
- Przebudowa istniejących przestrzeni: zadanie projektu `vector_rebuild` (UI w E4d) - ponowny
  ingest wszystkich plików z pustą przestrzenią; TentaGraf trafia w cache OpenIE (0 wywołań LLM),
  dense liczone ponownie. Bez automatycznego startu (ten sam powód co [P L12]).

**Testy:**
1. Flow ingestu z atrapą `ctx.sparse`: przestrzeń ma pola `sparse` i `splade`, każdy fragment ma
   oba wektory, `splade_model` zapisany.
2. Bez usługi: przestrzeń bez `splade`, zapis i wyszukiwanie identyczne z dzisiejszym (porównanie
   wyników na fixture).
3. Przestrzeń ze `splade`, usługa znika -> ingest kończy się "backend unavailable", zvec nienaruszony
   dla tego dokumentu (stare wektory zostały - kolejność czyszczenia w `store.rs:304-315` musi być
   po sprawdzeniu dostępności usługi; [S #36]).
4. Wyszukiwanie: fixture, w której literał `art. 27` wygrywa w BM25, a parafraza w SPLADE ->
   ważony RRF stawia oba w top-3; z wagą SPLADE 1.0 literał spada (test dokumentuje uzasadnienie
   wagi 0.5 z [SP §5.3]).
5. Ścieżka natywna: plik kodu w nowej przestrzeni zapisuje BM25 (+ SPLADE z atrapą).

### 8.4 E4d - UI statusu SPLADE

**Programista:** frontend (+ jeden handler Rust w E4c, jeśli status nie mieści się w istniejącym
`ProjectSettings`).

Project Studio, ustawienia wyszukiwania: stan "Wyszukiwanie słowne: BM25" / "BM25 + SPLADE" /
"SPLADE dostępny - wymaga przebudowy indeksu" / "SPLADE: indeks zakodowany innym modelem"; przycisk
"Przebuduj indeks" z szacunkiem kosztu (`{count|plik|pliki|plików}`). Wire: pola dopisane na końcu
`ProjectSettings` z `#[serde(default)]` (`splade_state`), żądanie przebudowy jako nowy wariant na końcu
`ProjectStudioPayload`. `tf-chip`, `tf-button`; i18n w pięciu locale.

**Weryfikacja E4:**
```
./scripts/build.sh build -p tentaflow-core
./scripts/build.sh build -p tentaflow                                  # full: inference-splade
./scripts/build.sh build -p tentaflow --no-default-features            # slim: bez splade, kompiluje się
./scripts/build.sh test -p tentaflow-zvec
./scripts/build.sh test -p tentaflow-core --lib doc_vectors
./scripts/build.sh test -p tentaflow-core --lib namespace
./scripts/build.sh test -p tentaflow-core --lib sparse
./scripts/build.sh test -p tentaflow-core --lib store
./scripts/build.sh test -p tentaflow-core --lib vector
./scripts/build.sh test -p tentaflow-core --features inference-splade --lib splade
TENTAFLOW_SPLADE_TEST_DIR=... ./scripts/build.sh test -p tentaflow-core --features inference-splade --lib splade -- --ignored
./scripts/build.sh test -p tentaflow-protocol
python3 scripts/check-cargo-workspace.py
```
Pomiar (bramka z [SP §5.4 p.1], przed ustawieniem domyślnych wag na stałe): zbiór pytań z naszych
projektów, Recall@50/100 przed rerankerem i nDCG@10 po, warianty dense+BM25 i dense+BM25+SPLADE;
wynik w `docs/`.

**Kryterium ukończenia E4:** z zainstalowanym `bielik-splade` nowy projekt indeksuje trzy sygnały i
wyszukuje trzema listami; bez niego zachowanie bit w bit jak dziś (test 8.3 p.2); slim i mobile
kompilują się bez ORT dla SPLADE; CLAUDE.md: sekcja "Word search" opisuje trzy sygnały, wagi,
regułę "pole od założenia", fingerprint modelu i powierzchnię `sparse_embeddings`.

### 8.5 Telefony i Forge - jak to się podepnie później (nie implementujemy teraz)

- **Zapytania na iOS/Android:** silnik `splade-static` (ten sam `query.rs`, bez ORT) rejestruje
  powierzchnię `sparse_embeddings` tylko dla `Query`. Wymaga wydzielenia `query.rs` do osobnej
  feature (np. `splade-query`) włączanej w `tentaflow-mobile/core/Cargo.toml` (`:17, 34, 41, 53`).
  `vector.rs` nie zmienia się - pyta powierzchnię.
- **Dokumenty na telefonie:** silnik w Forge (`tentaflow-infer`) rejestruje tę samą powierzchnię dla
  `Document`. Warunki: koder RoBERTa z głowicą MLM i poolingiem `max log1p(relu)` - dziś
  `forge-engine` ma tylko pooling dense Mean/Last/Cls i nie obsługuje dwukierunkowych enkoderów
  (`forge-engine/src/model/mod.rs:2603`); core nie zależy od żadnego crate'u Forge. Kontrakt
  (`SparseRequest`, fingerprint wag) jest jedyną rzeczą, którą Forge musi spełnić.
- **Bez lokalnego kodera:** węzeł bez usługi dokumentowej koduje dokumenty przez mesh (backend Quic
  powierzchni), jak embeddings dziś.

---

## 9. Etap E5 - retrieval TentaGrafem (krótko)

**Cel.** TentaGraf jako czwarta, opcjonalna lista w fuzji, w stylu kodu wzorca: fakty po
podobieństwie -> filtr LLM -> seedy encji (specyficzność `1/|P(x)|`) + seedy pasaży -> PPR -> ranking
pasaży ([A §5], [P I]).

**Programista:** Rust.

**Zakres:**
- `services/tentagraf/ppr.rs`, `csr.rs` - odtworzone z historii git (usunięte w E3), bez bramki feature,
  działające także na mobile; CSR budowany z tabel (`GROUP BY` po parze, [P E.3 p.5]) i trzymany w
  pamięci per `graph_version`.
- `services/tentagraf/retrieve.rs` - kroki [A §5.2-5.8] z decyzjami [P I.4-I.6]: min-max po
  wszystkich faktach, top-5 do filtra (agent `tentagraf-filtr` z nowym id, prompt po polsku),
  pusty filtr -> lista pusta (dense już jest osobną listą), seedy pasaży ograniczone wariantem (b)
  z [P I.5] (stały udział masy pasaży), `state != ready` -> lista pusta i
  `meta["tentagraf_skipped"]`.
- Integracja: blok `vector` (albo nowy blok `tentagraf_search` przed fuzją) dodaje listę z wagą
  początkową 0.5 do `fuse_weighted_rrf` (E4a); `agentic.flow.json` - przełącznik w projekcie
  "Wyszukiwanie z TentaGrafem" (domyślnie wyłączony do pomiaru).
- Pamięć na mobile: macierze wektorów faktów/pasaży z limitem i LRU albo f16 ([Z §1.6]) - decyzja po
  pomiarze.
- Testy: PPR na ręcznym grafie (znany rozkład stacjonarny), seedy z fixture faktów, determinizm,
  pusty filtr, graf `incomplete`. Pomiar: zbiór pytań jak w E4, z grafem i bez.

**Kryterium:** włączony przełącznik daje czwartą listę; wyłączony - zero zapytań do `tg_*` w
wyszukiwaniu.

---

## 10. Ryzyka

| Ryzyko | Etap | Skutek | Mitygacja |
|---|---|---|---|
| Edytowane kopie flow użytkowników z usuniętymi blokami (`rag_*` query, `graph_*`) albo starymi nazwami narzędzi | E0, E1, E2 | błąd uruchomienia flow | migracja 217 przepisuje nazwy narzędzi i targety w każdym wierszu; usuniętych bloków nie przerabiamy ([P L9]) - czytelny błąd + przywrócenie fabrycznej wersji; lista w notatce wydania |
| Mieszany mesh po E1 (stare nazwy narzędzi w synchronizowanych agentach/flow) | E1 | rozjazd list narzędzi | `SCHEMA_VERSION` 33, przebudowa wszystkich węzłów razem |
| Addony spoza repo używające `graph_*` | E3 | addon nie zlinkuje się po aktualizacji | notatka wydania; walidacja manifestu z `[[graph_collection]]` daje jawny błąd |
| Zmiana `bundle_hash` addonów RAG i Notatki | E3 | addony stoją do zatwierdzenia nowego hasha | notatka wydania; to zachowanie zgodne z CLAUDE.md |
| Wspólna blokada zapisu `project.db` | E2 | opóźnione zapisy statusów przy dużych dokumentach | KNN i embeddingi poza transakcją pod `write_gate`; test kolejności zdarzeń (6.1); pomiar czasu transakcji przy 50k encji |
| Wzrost `project.db` (wektory grafu) | E2 | większe archiwum i kopie | szacunek [P E.2]; f16 dopiero na podstawie pomiaru |
| Słaby model lokalny nie trzyma JSON | E2 | pusty/dziurawy graf | parser [P C.7], `unreadable_limit`, pomiar decyduje o `response_format` ([P L5]) |
| Koszt pierwszego budowania grafu w istniejących projektach | E2 | czas i obciążenie modelu | backfill ręczny z szacunkiem ([P L12]); mobile domyślnie OFF |
| `tokenizers` bez domyślnych feature nie obsłuży pre-tokenizera modelu | E4b | brak zapytań static | sprawdzić na początku E4b na prawdziwym `tokenizer.json`; włączyć minimalny backend regex |
| Szczyt pamięci kodera dokumentów (logity MLM ok. 200 kB/token) | E4b | OOM przy równoległym ingeście | budżet tokenów na przebieg, bramka `document_ingest_concurrency`, liczenie w silniku |
| Fuzja trzech list pogarsza część zapytań ("fusion tax", [SP §2.2]) | E4 | spadek trafności literałów | waga SPLADE 0.5, reranker obowiązkowy, bramka pomiarowa przed utrwaleniem wag |
| Istniejące przestrzenie bez pola `splade` | E4 | SPLADE nie działa do przebudowy | jawny stan w UI i zadanie `vector_rebuild`; TentaGraf przy przebudowie trafia w cache |
| Milvus jako backend przestrzeni | E4a | brak SPLADE | jawny błąd przy tworzeniu przestrzeni ze `splade` |
| Licencja Gemma modelu SPLADE | E4b | - | decyzja użytkownika: model pobiera użytkownik, nic nie jest wbudowane; pole `license` w manifeście |
| Pole `sparse` non-nullable w istniejących przestrzeniach a zapis bez BM25 | E4c | odrzucony insert | E4c usuwa jedyną ścieżkę zapisu bez BM25 (natywną) |

---

## 11. Czego ten plan nie obejmuje

- Łatania luk L1-L8 z [Z §3.4] (U1). Reguły 1.3 gwarantują tylko, że nie rosną; `meta["ps_generation"]`,
  `meta["agent_id"]`, `conversation_id`, edytowalność wspólnych flow RAG zostają bez zmian.
- `ctx.knowledge_grants`, `KnowledgeKind::{AddonCollection, Notes}`, pól `partition` i `documents`
  (D2) - wchodzą z przebudową addonu RAG i Notatek na nasz flow.
- Przejścia addonu RAG na TentaGraf i usunięcia jego grafu MemGraphRAG w SQLite ([P L1]) - E3 usuwa
  tylko Cozo i outbox; tabele `graph_artifacts`, `fact_*`, `conflicts` addonu zostają do jego
  przebudowy.
- Silnika SPLADE na telefonach i w Forge (8.5).
- Zmiany nazwy agenta `project-researcher` (to dane użytkownika i nazwa agenta, nie narzędzie);
  jego lista narzędzi i prompt są aktualizowane w E1.
