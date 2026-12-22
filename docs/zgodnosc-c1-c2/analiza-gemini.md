# Niezależna analiza zgodności TentaFlow z kryteriami SWZ C.1 i C.2 oraz usprawnieniem Zdarzeń

- **Autor analizy:** Gemini Neon (Etap 1 — analiza niezależna)
- **Podstawa oceny:** repozytorium TentaFlow, `HEAD 6243039e6` (`main`), wymagania SWZ (`swz_5269829`, str. 26 z 33: podkryteria C.1.1–C.1.5 oraz C.2.1–C.2.5) + wymaganie dodatkowe użytkownika dotyczące widoku drzewiastego Zdarzeń (`rozmowa → pytania → wywołania`).
- **Uwaga odbiorowa.** Według fragmentu SWZ czynności będą sprawdzane przy odbiorze. Niewykonanie zaoferowanych funkcji stanowi podstawę zastosowania kary z §16 ust. 8 wzoru umowy, odpowiednio dla C.1 i C.2. Szczegóły wymagają wglądu we wzór umowy.

---

## 1. Podsumowanie wykonawcze

W stanie na `HEAD 6243039e6` **TentaFlow nie spełnia jeszcze żadnego z dwóch podkryteriów C.1 i C.2 w zakresie pozwalającym przejść odbiór**. Platforma posiada jednak istotne, częściowo gotowe fundamenty techniczne (schemat SQL `compliance_*` z migracji v50, `AiGateway`, `events.db`, RBAC z rolą `dpo` i uprawnieniami `compliance.read`/`compliance.write`, zalążek rodowodu w `ml_studio.db`, mechanizmy wersjonowania w S3/TentaNAS oraz hashe artefaktów w `hub/model_store.rs`), ale **są one ze sobą niespięte, niekompletne semantycznie i w dużej mierze pozbawione warstwy RPC/GUI**.

### Macierz oceny 10 wymagań SWZ + Zdarzenia

| ID | Wymaganie (skrót SWZ) | Status odbiorowy | Co już istnieje w kodzie | Kluczowa luka odbiorowa |
|---|---|---|---|---|
| **C.1.1** | Rejestr czynności przetwarzania (ROPA) i rejestr naruszeń ODO | **NIE SPEŁNIA** (częściowe fundamenty DB/sync) | Tabele `compliance_processing_activities` i `compliance_breach_incidents` w SQLite, seed 4 czynności oraz synchronizacja tabeli czynności (`sync/core_registry.rs`) | Brak CRUD w repozytorium, protokole, dispatch i GUI; brak repozytorium i synchronizacji dla naruszeń; `legal` to wyłącznie generator PDF klauzul monitoringu |
| **C.1.2** | Powiązanie M:N wpisów z katalogiem danych w obie strony + nawigacja | **NIE SPEŁNIA** | Rozproszone moduły danych (ML Studio, TentaNAS, S3, RAG, Project Studio, Documents) | Brak jednolitego katalogu danych (ekran `catalog` to katalog silników AI), brak tabeli powiązań M:N i nawigacji dwukierunkowej |
| **C.1.3** | Osobne uprawnienia do wpisów i powiązań; dostęp do zasobu ≠ dostęp do rejestrów | **CZĘŚCIOWO (tylko szkielet RBAC)** | Uprawnienia `compliance.read`/`compliance.write` na rolach `org_admin`/`dpo`, 3 read-only handlery z `require_read` | Brak rozdzielenia uprawnień read/write/export/rejestry vs zasoby, brak enforcementu powiązań, błąd `AuthMeResponse` blokujący rolę `dpo` w UI |
| **C.1.4** | Osoba odpowiedzialna, status oraz historia zmian (autor, czas, zakres) | **NIE SPEŁNIA** | `owner_user_id` i `status` w `compliance_processing_activities`; `status` w `compliance_breach_incidents` | Brak `owner_user_id` w `compliance_breach_incidents`; **całkowity brak historii zmian** (autor, czas, zakres/diff) dla obu rejestrów |
| **C.1.5** | Eksport rejestrów z ID powiązanych zasobów do CSV zgodnie z uprawnieniami | **NIE SPEŁNIA** | Wzorzec bezpiecznego CSV w `services/org_structure/import/export.rs` oraz prosty eksport w `audit_log_export` | Brak eksportu CSV dla rejestrów compliance; istniejący eksport audytu (`audit_log_export`) ma wady (brak org-scoping, brak ochrony przed CSV injection, `Admin` zamiast RBAC) |
| **C.2.1** | Automatyczna ewidencja każdego zadania ML (ID, konto, czas, operacja, ID+wersje wszystkich zbiorów wejściowych, ID+wersja modelu) | **NIE SPEŁNIA** (fragmentarycznie) | `compliance_ai_events` (część wywołań chat/embeddings), `run_events` (flow/chat/embeddings), `ml_studio.db` (`training_runs`, 1 `dataset_id`) | Rozbicie na 3 niespójne bazy; brak ewidencji dla treningów ML Studio, STT, TTS, Vision/CV, ImageGen, Rerank; brak wielokrotnych zbiorów wejściowych, wersji/migawki zbiorów i wersji modelu; nadpisywanie datasetów ML Studio in-place |
| **C.2.2** | Dostęp do wszystkich informacji w jednym widoku szczegółów zadania | **NIE SPEŁNIA** | Ekran `events.js` (tylko `run_events`), `audit.js`, `ml-studio.js`, niepodpięta funkcja `get_model_lineage` | Brak jednego ekranu szczegółów zadania ML; dane rozrzucone między `tentaflow.db`, `events.db` i `ml_studio.db`; `ComplianceAdminPayload` nie jest w ogóle wywoływany w GUI |
| **C.2.3** | Cel wykorzystania i odwołanie do czynności (rejestr wewnętrzny lub ID zewnętrzny, niezależnie od C.1) | **NIE SPEŁNIA** | `compliance_ai_events.legal_basis_id` (twardo ustawiane na `lb-core-ai-legitimate-interest`) | Brak pola celu wykorzystania, brak referencji wewnętrznej (`activity_id`) i zewnętrznej (`external_activity_ref`) działającej przy wyłączonym C.1, brak edycji |
| **C.2.4** | Oznaczenie danych osobowych (z metadanych zbioru lub ręcznie) + wykaz braków (brak celu lub czynności) | **NIE SPEŁNIA** | `compliance_data_categories.personal_data` (niepowiązane ze zbiorami), reguły PII w `pii_rules_impl.rs` | Brak metadanych PII na zasobach/zbiorach danych, brak flagi i źródła (`metadata`/`manual`) na zadaniach ML, brak widoku/raportu braków |
| **C.2.5** | Filtrowanie (okres, konto, zbiór, wersja modelu) + eksport CSV zgodnie z uprawnieniami | **NIE SPEŁNIA** | `ComplianceAiEventListFilter` ma tylko `status`, `user_id`, `addon_id` | Brak filtrów po okresie, zbiorze danych i wersji modelu; brak eksportu CSV; brak rozdziału uprawnień dostępu/eksportu (w tym dla roli nie-admin, np. DPO/audytor) |
| **Zdarzenia+** | Widok drzewiasty `rozmowa → pytania → wywołania` | **NIE SPEŁNIA** | `events.js` + `run-events.js` grupują płasko po `runId#segment`; `events_browser.rs` rozwiązuje sesję tylko dla `project` | `DirectRun` nie zapisuje `session_id`; brak indeksu na `session_id`; rozmowy czatu tylko w `localStorage`; `progress_log.rs` porzuca zdarzenia podrzędne (`ChildSpawned`, `UserQuestion`); brak paginacji po rozmowach |

---

## 2. Szczegółowa ocena podkryterium C.1 — Powiązanie rejestrów ochrony danych z zasobami platformy

### C.1.1 — Rejestr czynności przetwarzania (ROPA) oraz rejestr naruszeń ochrony danych osobowych

- **Ocena:** **NIE SPEŁNIA** (dla czynności istnieją DDL, statyczny seed i synchronizacja między węzłami; dla naruszeń wyłącznie DDL bez repozytorium i synchronizacji).
- **Dowody w kodzie:**
  - Tabele istnieją w migracji `COMPLIANCE_CORE_FOUNDATION`:
    - `compliance_processing_activities` — [`tentaflow-core/src/db/migrations.rs:14670-14687`](../../tentaflow-core/src/db/migrations.rs#L14670-L14687)
    - `compliance_activity_categories`, `compliance_legal_basis`, `compliance_processors`, `compliance_dpia_records` — `tentaflow-core/src/db/migrations.rs:14700-14734, 14991-15054`
    - `compliance_breach_incidents` — [`tentaflow-core/src/db/migrations.rs:15015-15030`](../../tentaflow-core/src/db/migrations.rs#L15015-L15030)
  - Jedyny lokalny zapis do `compliance_processing_activities` to jednorazowy seed 4 domyślnych wpisów (`identity_and_access`, `ai_inference`, `crm_contacts`, `audit_and_security`) w [`tentaflow-core/src/compliance/repository.rs:159-192`](../../tentaflow-core/src/compliance/repository.rs#L159-L192) (ponadto wiersze tej tabeli replikują się przez [`sync/core_registry.rs:691`](../../tentaflow-core/src/sync/core_registry.rs#L691) i [`sync/core_materializer.rs:3628`](../../tentaflow-core/src/sync/core_materializer.rs#L3628)).
  - W [`tentaflow-core/src/compliance/repository.rs:332-763`](../../tentaflow-core/src/compliance/repository.rs#L332-L763) brak **jakichkolwiek** funkcji `list/get/create/update/delete` dla `compliance_processing_activities` oraz `compliance_breach_incidents`.
  - W [`tentaflow-protocol/src/compliance.rs:76-89`](../../tentaflow-protocol/src/compliance.rs#L76-L89) i [`tentaflow-core/src/dispatch/compliance_admin.rs:147-156`](../../tentaflow-core/src/dispatch/compliance_admin.rs#L147-L156) enum `ComplianceAdminPayload` zawiera wyłącznie 3 read-only warianty: `ListDataCategoriesRequest`, `ListRetentionPoliciesRequest`, `ListAiEventsRequest`.
  - W GUI ([`tentaflow-core/www/js/app.js:123-173`](../../tentaflow-core/www/js/app.js#L123-L173), [`tentaflow-core/www/js/protocol/requests.js:524-526`](../../tentaflow-core/www/js/protocol/requests.js#L524-L526)) brak ekranu Compliance; 3 istniejące encodery `encodeCompliance*` nie są wywoływane w żadnym module frontendu.
  - Istniejący ekran `legal` ([`tentaflow-core/www/js/modules/legal/index.js:1-130`](../../tentaflow-core/www/js/modules/legal/index.js#L1-L130), [`tentaflow-core/src/dispatch/legal_admin.rs:1-200`](../../tentaflow-core/src/dispatch/legal_admin.rs#L1-L200), [`tentaflow-core/src/services/legal/rodo_generator.rs:1-60`](../../tentaflow-core/src/services/legal/rodo_generator.rs#L1-L60)) **nie jest rejestrem ROPA ani naruszeń** — generuje wyłącznie statyczne PDF-y klauzul informacyjnych dla monitoringu wizyjnego (`DEFAULT_DATA_CATEGORIES` w [`rodo_generator.rs:36-41`](../../tentaflow-core/src/services/legal/rodo_generator.rs#L36-L41)) z możliwością unieważnienia.
- **Rozbieżności i braki:**
  1. **Brak warstwy aplikacyjnej dla obu rejestrów** (repozytorium, walidacja, protokół CBOR, handlery dispatch, UI).
  2. **Brak replikacji mesh dla rejestru naruszeń:** [`tentaflow-core/src/sync/core_registry.rs:677-725`](../../tentaflow-core/src/sync/core_registry.rs#L677-L725) replikuje 5 tabel compliance (`compliance_data_categories`, `compliance_processing_activities`, `compliance_legal_basis`, `compliance_retention_policies`, `compliance_processors`), natomiast **`compliance_breach_incidents` i `compliance_activity_categories` w ogóle nie są zarejestrowane w Sync Ledger**. W klastrze wielowęzłowym rejestr naruszeń byłby lokalny dla pojedynczego węzła!
  3. **Zakres formularzy do uzgodnienia z inspektorem.** W tabeli czynności istnieją m.in. cel, rola administratora, odpowiedzialny i status. Warto uwzględnić też kategorie osób i odbiorców, terminy usunięcia, przekazania oraz środki ochrony. Przy naruszeniu formularz powinien umożliwiać opis okoliczności, skutków i podjętych działań. Proponowane dodatkowe pola, np. ocena ryzyka i liczba rekordów, wspierają obsługę incydentu. Zdjęcie nie ustanawia osobnej punktacji za te pola. Punktem odniesienia do projektu formularzy są [art. 30 i art. 33 ust. 5 RODO, tekst w serwisie UODO](https://uodo.gov.pl/pl/file/1460#page=27).

### C.1.2 — Wielokrotne powiązania M:N z katalogiem zasobów danych + nawigacja dwukierunkowa

- **Ocena:** **NIE SPEŁNIA** (brak zarówno katalogu danych, jak i powiązań).
- **Dowody w kodzie:**
  - Ekran `catalog` ([`tentaflow-core/www/js/modules/catalog.js:1-115`](../../tentaflow-core/www/js/modules/catalog.js#L1-L115)) to **Katalog Silników AI** (`Service Manifest` z `tentaflow-containers/*/_services/*.toml`), a nie katalog danych platformy.
  - [`tentaflow-core/src/services/knowledge/catalog.rs:1-95`](../../tentaflow-core/src/services/knowledge/catalog.rs#L1-L95) to wewnętrzny trait Rust (`KnowledgeCatalog`) służący blokom flow do czytania plików projektu/addona, bez ID zasobów danych, bez tabeli DB i bez UI.
  - Dane i zasoby danych w TentaFlow są rozproszone w **6 niezależnych modułach i osobnych plikach SQLite**:
    1. **ML Studio** (`ml_studio.db`): `datasets` ([`tentaflow-core/src/ml_studio/db.rs:140-147`](../../tentaflow-core/src/ml_studio/db.rs#L140-L147)) — bez wersjonowania, bez klasyfikacji PII.
    2. **TentaS3** (`tentaflow.db`): `s3_buckets` ([`tentaflow-core/src/db/migrations.rs:2956-2981`](../../tentaflow-core/src/db/migrations.rs#L2956-L2981), `bucket_id`, `versioning`, `tags_json`) + obiekty/prefiksy w silniku S3 ([`tentaflow-core/src/dispatch/s3.rs:1-150`](../../tentaflow-core/src/dispatch/s3.rs#L1-L150)).
    3. **TentaNAS** (`tentanas.db` + live ZFS): `NasDataset` ([`tentaflow-core/src/tentanas/datasets.rs:18-75`](../../tentaflow-core/src/tentanas/datasets.rs#L18-L75)) i `NasSnapshot` ([`tentaflow-core/src/tentanas/snapshots.rs:75-110`](../../tentaflow-core/src/tentanas/snapshots.rs#L75-L110)) identyfikowane nazwą ZFS (`pool/dataset`), nie trwałym UUID katalogu.
    4. **RAG addon** (per-instance SQLite addona): `collections`, `documents`, `chunks` ([`tentaflow-core/addons/rag/migrations/001_init.sql:9-55`](../../tentaflow-core/addons/rag/migrations/001_init.sql#L9-L55)).
    5. **Project Studio** (per-project SQLite): `sources`, `files`, `generation_run_sources` ([`tentaflow-core/src/project_studio/project_db.rs:559-590`](../../tentaflow-core/src/project_studio/project_db.rs#L559-L590)).
    6. **Documents / TentaBus** (`tentaflow.db`): `document_files`/`generated_documents` ([`tentaflow-core/src/documents/store.rs:1-180`](../../tentaflow-core/src/documents/store.rs#L1-L180)) oraz tematy TentaBus z `bus_field_policies` (`tentaflow-core/src/bus/field_policies.rs`).
  - W żadnej tabeli `compliance_*` nie istnieje tabela wiążąca M:N między `compliance_processing_activities` / `compliance_breach_incidents` a zasobami katalogu danych (jedyna tabela z polimorficznym `(resource_kind, resource_id)` to nieużywana `compliance_data_subject_links` w [`tentaflow-core/src/db/migrations.rs:14940-14951`](../../tentaflow-core/src/db/migrations.rs#L14940-L14951), służąca podmiotom danych, nie rejestrom C.1).
- **Wiarygodność powiązań i rozbieżności:**
  - Ze względu na rozbicie baz (`tentaflow.db` vs `ml_studio.db` vs `tentanas.db` vs per-project DB vs per-addon DB) SQLite nie może wymusić `FOREIGN KEY` bezpośrednio do tabel źródłowych. Jeśli katalog zasobów będzie tylko „wolnym tekstem” bez centralnego rejestru zasobów (`data_catalog_assets` w `tentaflow.db` z trwałym `asset_id`, `asset_kind`, `source_ref`, statusem `active`/`archived`/`deleted`), powiązania będą kruche (sieroty po usunięciu zasobu, brak stabilnych ID do CSV, brak spójnych metadanych PII dla C.2.4).
  - Brak jakiejkolwiek nawigacji UI: z wpisu rejestru do karty zasobu oraz z karty zasobu (sekcja/zakładka „Powiązane wpisy ROPA / naruszeń”) do wpisów rejestrów.

### C.1.3 — Kontrola dostępu do wpisów i powiązań; dostęp do zasobu ≠ dostęp do rejestrów

- **Ocena:** **CZĘŚCIOWO (tylko podstawowy szkielet RBAC; brak egzekwowania na powiązaniach i defekty w autoryzacji UI/API)**.
- **Dowody w kodzie:**
  - Migracja v50 ([`tentaflow-core/src/db/migrations.rs:11905-11912`](../../tentaflow-core/src/db/migrations.rs#L11905-L11912)) dodaje `compliance.read` i `compliance.write` do ról `org_admin` oraz `dpo` (role preseed: [`db/migrations.rs:12580-12667`](../../tentaflow-core/src/db/migrations.rs#L12580-L12667)).
  - [`tentaflow-core/src/dispatch/compliance_admin.rs:26-42`](../../tentaflow-core/src/dispatch/compliance_admin.rs#L26-L42) weryfikuje `org.has("compliance.read")` dla 3 handlerów odczytu.
  - Natywne aplikacje danych używają **odrębnego mechanizmu uprawnień** — macierzy uprawnień aplikacji `app_gate::require_app_permission` / `require_instance_permission` ([`tentaflow-core/src/dispatch/app_gate.rs:21-106`](../../tentaflow-core/src/dispatch/app_gate.rs#L21-L106)):
    - ML Studio: `mlstudio.read`, `mlstudio.write` + członkostwo w `project_members` ([`tentaflow-core/src/dispatch/ml_studio.rs:46-66`](../../tentaflow-core/src/dispatch/ml_studio.rs#L46-L66))
    - TentaS3: `s3.read`, `s3.write`, `s3.admin` + `resource_permissions` ([`tentaflow-core/src/dispatch/s3.rs:108-120`](../../tentaflow-core/src/dispatch/s3.rs#L108-L120))
    - TentaNAS: `nas.read`, `nas.pools.manage`, `nas.shares.manage`, `nas.admin` (`tentaflow-core/src/dispatch/tentanas.rs:38-42, 134-146`)
- **Krytyczne rozbieżności i luki bezpieczeństwa:**
  1. **Brak osobnej granulacji uprawnień pod C.1/C.2:** istnieje tylko ogólna para `compliance.read` / `compliance.write`. SWZ wymaga kontroli dostępu do wpisów i powiązań (oddzielnie od uprawnień do zasobu; w praktyce często także osobno dla ROPA vs naruszeń, które zawierają szczególnie wrażliwe dane o incydentach, oraz osobno dla eksportu CSV).
  2. **Ryzyko wycieku istnienia wpisu naruszenia na karcie zasobu:** na ekranie zasobu (C.1.2 + C.1.3) użytkownik mający np. `mlstudio.read` lub `s3.read`, ale **nieposiadający** uprawnień do rejestrów (`compliance.ropa.read` / `compliance.breach.read`), **nie może zobaczyć nie tylko treści wpisów, ale też ich listy ani licznika ujawniającego istnienie naruszenia** (endpoint karty zasobu nie może dołączać powiązań ani nawet `breach_count > 0` bez sprawdzenia uprawnienia rejestru!).
  3. **Błąd `AuthMeResponse` uniemożliwiający pracę roli `dpo` w GUI:** [`tentaflow-core/src/dispatch/handlers.rs:1054-1076`](../../tentaflow-core/src/dispatch/handlers.rs#L1054-L1076) zwraca w `AuthMeResponse.role` wyłącznie `"admin" | "power_user" | "user"`, nigdy roli organizacyjnej (`dpo`) ani listy uprawnień z `OrgContext`. Skutek już widać w [`tentaflow-core/www/js/modules/legal/index.js:116-123`](../../tentaflow-core/www/js/modules/legal/index.js#L116-L123) (sprawdza `role === 'dpo' || me?.isAdmin === true`, co dla DPO zawsze daje `false`) oraz w [`tentaflow-core/www/js/app.js:164-179`](../../tentaflow-core/www/js/app.js#L164-L179) (sekcja Zarządzanie ukrywana dla kont bez roli konta `admin`).
  4. **Izolacja organizacji w `audit_log`:** `audit_log_list` i `audit_log_export` ([`tentaflow-core/src/dispatch/handlers.rs:10446-10541`](../../tentaflow-core/src/dispatch/handlers.rs#L10446-L10541), [`tentaflow-core/src/db/repository.rs:13807-13850`](../../tentaflow-core/src/db/repository.rs#L13807-L13850)) mają `#[policy(Admin)]` (DPO nie ma dostępu) oraz **nie filtrują po `org_id`**, mimo istnienia kolumny `audit_log.org_id` ([`db/migrations.rs:12687-12697`](../../tentaflow-core/src/db/migrations.rs#L12687-L12697)).

### C.1.4 — Osoba odpowiedzialna, status oraz historia zmian (autor, czas, zakres zmiany)

- **Ocena:** **NIE SPEŁNIA**.
- **Dowody w kodzie:**
  - `compliance_processing_activities` (`tentaflow-core/src/db/migrations.rs:14677, 14680`): posiada `owner_user_id TEXT NULL REFERENCES user_accounts(id)` oraz `status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('draft','active','retired'))`.
  - `compliance_breach_incidents` ([`tentaflow-core/src/db/migrations.rs:15015-15030`](../../tentaflow-core/src/db/migrations.rs#L15015-L15030)): posiada `status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','investigating','notified','closed'))`, ale **NIE posiada kolumny `owner_user_id`** — ma jedynie `created_by_user_id` (autor zgłoszenia ≠ przypisana i zmienialna osoba odpowiedzialna!).
  - **Brak jakiejkolwiek tabeli historii zmian** dla obu rejestrów (w `migrations.rs` nie istnieje `compliance_register_history` ani `compliance_change_log`). Triggery `AFTER UPDATE` (`migrations.rs:14691-14698, 15034-15041`) aktualizują wyłącznie `updated_at`, nadpisując poprzedni stan bez śladu.
  - Sam `audit_log` nie wystarcza jako jedyna historia wpisu, ponieważ nie gwarantuje ustrukturyzowanego zakresu zmiany (`changed_fields`, `before_json`/`after_json` powiązań i pól) ani nie jest dostępny dla roli DPO/compliance-reader bez roli globalnego admina.
- **Braki:**
  1. Dodać `owner_user_id` do `compliance_breach_incidents` (z walidacją przynależności użytkownika do tej samej organizacji `org_id`!).
  2. Dodać append-only tabelę historii zmian (np. `compliance_register_changes`: `change_id`, `org_id`, `register_kind` (`ropa`/`breach`), `entry_id`, `actor_user_id`, `changed_at`, `action` (`create`/`update`/`status_change`/`owner_change`/`link_add`/`link_remove`), `scope_summary`, `diff_json`) zapisywaną **w tej samej transakcji SQLite**, co mutacja wpisu lub powiązania (plus wpis w hash-chained `audit_log`).
  3. Wyświetlać czytelną oś czasu historii zmian w szczegółach każdego wpisu ROPA i naruszenia (autor po nazwie + ID, znacznik czasu UTC/lokalny, dokładny zakres: które pola/powiązania i z czego na co zmieniono).

### C.1.5 — Eksport danych rejestrów wraz z identyfikatorami powiązanych zasobów do CSV zgodnie z uprawnieniami

- **Ocena:** **NIE SPEŁNIA**.
- **Dowody w kodzie:**
  - Brak jakiegokolwiek eksportu CSV dla rejestrów compliance w `compliance/`, `dispatch/compliance_admin.rs`, `tentaflow-protocol/src/compliance.rs` i w GUI.
  - Istniejący w obszarze audytu eksport CSV — `audit_log_export` ([`tentaflow-core/src/dispatch/handlers.rs:10484-10541`](../../tentaflow-core/src/dispatch/handlers.rs#L10484-L10541)) oraz `escape_csv` ([`dispatch/handlers.rs:8108-8114`](../../tentaflow-core/src/dispatch/handlers.rs#L8108-L8114)) i [`audit/mod.rs:508-560`](../../tentaflow-core/src/audit/mod.rs#L508-L560) — wykazuje 3 konkretne problemy, których **nie wolno skopiować** (wartościowym, gotowym wzorcem w repozytorium jest natomiast [`tentaflow-core/src/services/org_structure/import/export.rs:58-68`](../../tentaflow-core/src/services/org_structure/import/export.rs#L58-L68), który implementuje neutralizację formuł `guard_formula` i filtrowanie kolumn wg uprawnień):
    1. `escape_csv` sprawdza tylko `,`, `"`, `\n` — pomija `\r` oraz **nie chroni przed CSV Formula Injection** (wartości zaczynające się od `=`, `+`, `-`, `@`, `\t`, `\r` wykonywane w Excelu/LibreOffice).
    2. Brak filtrowania po `org_id` i użycie `#[policy(Admin)]` zamiast dedykowanego uprawnienia RBAC.
    3. Brak limitu rozmiaru ramki WebSocket CBOR (`MAX_FRAME_SIZE`) — duży eksport zwracany jako pojedynczy `String` w wiadomości CBOR przekroczy limit ramki transportowej! (Dla dużych eksportów lepszy jest strumieniowy/autoryzowany endpoint HTTP `GET /api/compliance/.../export.csv` lub chunked download z audytem eksportu).
- **Braki:**
  1. Osobny eksport CSV dla rejestru ROPA i rejestru naruszeń (z uwzględnieniem aktywnych filtrów), zawierający kolumnę z deterministycznie posortowaną listą ID powiązanych zasobów (np. `linked_asset_ids` rozdzielone `;` oraz opcjonalnie `linked_asset_names`/`linked_asset_refs`).
  2. Twarda kontrola uprawnień po stronie serwera (w tym zasada: eksport naruszeń wymaga uprawnienia do naruszeń; użytkownik bez uprawnień do eksportu dostaje `403 / PolicyDenied`; eksport ograniczony wyłącznie do `org_id` użytkownika; audyt każdego eksportu w `audit_log`).
  3. Pełne RFC 4180 + UTF-8 BOM (opcjonalnie/spójnie pod Excel PL) + neutralizacja formuł CSV.

---

## 3. Szczegółowa ocena podkryterium C.2 — Powiązana ewidencja wykorzystania danych i modeli AI

### C.2.1 — Automatyczna ewidencja każdego zadania ML (ID zadania, inicjator, czas rozpoczęcia, rodzaj operacji, ID i wersje wszystkich zbiorów wejściowych, ID i wersja modelu)

- **Ocena:** **NIE SPEŁNIA** (krytyczne luki pokrycia, rozbicie danych na 3 bazy i brak wersjonowania zbiorów oraz modeli).
- **Dowody w kodzie — analiza pokrycia operacji ML:**

| Ścieżka uruchomienia modelu ML w TentaFlow | Plik i wiersze | `compliance_ai_events` (`tentaflow.db`) | `run_events` (`events.db`) | `ml_studio.db` | Co brakuje względem C.2.1 |
|---|---|---|---|---|---|
| Chat non-streaming / streaming (direct + flow) | [`routing/chat.rs:114-265`](../../tentaflow-core/src/routing/chat.rs#L114-L265), [`routing/streaming.rs:749-935`](../../tentaflow-core/src/routing/streaming.rs#L749-L935), [`flow_engine/dispatchers_impl/llm_impl.rs:79-145`](../../tentaflow-core/src/flow_engine/dispatchers_impl/llm_impl.rs#L79-L145) | **TAK** (uwaga: przy flow tworzy 2 wiersze: sesyjny + per-call!) | **TAK** (`DirectRun` lub `FlowDispatcher`) | NIE | Brak wersji modelu, brak zbiorów wejściowych (RAG/pliki/wiedza), brak rozróżnienia rodzaju operacji ponad `backend="chat"` |
| Anthropic `/v1/messages` | [`api/openai/anthropic.rs:1-15`](../../tentaflow-core/src/api/openai/anthropic.rs#L1-L15) → deleguje do routera chat | **TAK** (jak chat) | **TAK** | NIE | Jak wyżej |
| Embeddings (`/v1/embeddings`, flow, RAG) | [`routing/embeddings.rs:42-86`](../../tentaflow-core/src/routing/embeddings.rs#L42-L86), [`flow_engine/dispatchers_impl/embeddings_impl.rs:55-90`](../../tentaflow-core/src/flow_engine/dispatchers_impl/embeddings_impl.rs#L55-L90) | **TAK** (`backend="embeddings"`) | **TAK** (`DirectRun`, ale `correlation_id=None`!) | NIE | Brak korelacji między `run_events` i `compliance_ai_events`, brak ID/wersji zbioru/kolekcji, brak wersji modelu |
| ML Studio — trening tabelaryczny (Rust / AutoGluon) | [`dispatch/ml_studio.rs:1682-1805`](../../tentaflow-core/src/dispatch/ml_studio.rs#L1682-L1805), [`ml_studio/repository.rs:500-544`](../../tentaflow-core/src/ml_studio/repository.rs#L500-L544) | **NIE** | **NIE** | **TAK** (`training_runs`) | **Brak inicjatora (`user_id`)**, tylko 1 `dataset_id`, **brak wersji/migawki datasetu**, brak wersji modelu, brak rodzaju operacji jako kolumny |
| ML Studio — fine-tuning LLM (SFT/DPO/KD, lokalny i mesh) | [`dispatch/ml_studio.rs:2245-2485`](../../tentaflow-core/src/dispatch/ml_studio.rs#L2245-L2485), [`ml_studio/train_llm.rs:191-202`](../../tentaflow-core/src/ml_studio/train_llm.rs#L191-L202) | **NIE** | **NIE** | **TAK** (`training_runs`) | **Celowo zapisuje `dataset_id = None` i `training_run_id = None`!** Brak inicjatora; dla mesh liczy `blob_content_hash` ([`dispatch/ml_studio.rs:2362`](../../tentaflow-core/src/dispatch/ml_studio.rs#L2362)), ale nie zapisuje go w tabeli |
| ML Studio — RF-DETR, Classifier, OCR | `dispatch/ml_studio.rs:2907, 3318, 3554`, [`train_recognition.rs:253`](../../tentaflow-core/src/ml_studio/train_recognition.rs#L253), [`train_classifier.rs:212`](../../tentaflow-core/src/ml_studio/train_classifier.rs#L212), [`train_ocr.rs:210`](../../tentaflow-core/src/ml_studio/train_ocr.rs#L210) | **NIE** | **NIE** | **TAK** (`training_runs`) | Brak inicjatora, max 1 `dataset_id`, brak wersji/migawki datasetu, brak wersji modelu |
| ML Studio — destylacja QA i autolabel RF-DETR | [`ml_studio/distill.rs:1-120`](../../tentaflow-core/src/ml_studio/distill.rs#L1-L120), [`ml_studio/autolabel_recog_dataset.rs:1-90`](../../tentaflow-core/src/ml_studio/autolabel_recog_dataset.rs#L1-L90) | **NIE** | Częściowo (tylko `distill` via `infer.rs` → `run_events`) | **NIE** (stan wyłącznie in-memory!) | Brak trwałego zadania w DB! Po restarcie znika ślad zadania; `autolabel` w ogóle nie zostawia rekordu zadania ML |
| ML Studio — inferencja / ewaluacja modelu FT | [`ml_studio/infer.rs:64-82`](../../tentaflow-core/src/ml_studio/infer.rs#L64-L82), [`routing/direct_run.rs:336-370`](../../tentaflow-core/src/routing/direct_run.rs#L336-L370) | **NIE** (omija `AiGateway` — brak kompletnego wpisu ewidencji) | **TAK** (`execute_chat_recorded` z `origin=system` oraz opcjonalnym przypisaniem konta `attribution`) | NIE | Zapisuje wyłącznie ślad diagnostyczny w `events.db` (dla [`distill.rs:118`](../../tentaflow-core/src/ml_studio/distill.rs#L118) przekazuje `UserContext` bez `org_id`), bez trwałej ewidencji `AiGateway` (`compliance_ai_events`), wersji modelu i zbioru ewaluacyjnego |
| ML Studio — eksport/kwantyzacja GGUF | [`ml_studio/export_llm.rs:1-80`](../../tentaflow-core/src/ml_studio/export_llm.rs#L1-L80) | **NIE** | **NIE** | Tylko pole w `models.metrics_json` | Brak rekordu zadania/operacji z inicjatorem i wersjami wejście→wyjście |
| STT (`/v1/audio/transcriptions`, flow, meeting) | [`api/openai/server.rs:1642-1710`](../../tentaflow-core/src/api/openai/server.rs#L1642-L1710), [`flow_engine/dispatchers_impl/stt_impl.rs:33-105`](../../tentaflow-core/src/flow_engine/dispatchers_impl/stt_impl.rs#L33-L105) | **NIE** | Częściowo (tylko przez flow) | NIE | Brak zapisu w `compliance_ai_events` / ewidencji ML |
| TTS (`/v1/audio/speech*`, flow) | [`api/openai/server.rs:461-470`](../../tentaflow-core/src/api/openai/server.rs#L461-L470), [`flow_engine/dispatchers_impl/tts_impl.rs:41-85`](../../tentaflow-core/src/flow_engine/dispatchers_impl/tts_impl.rs#L41-L85) | **NIE** | Częściowo (tylko przez flow) | NIE | Brak zapisu w `compliance_ai_events` / ewidencji ML |
| Vision / OCR / Camera CV (`/v1/infer`, `/v1/depth`, flow, kamery) | `api/openai/server.rs:482-505, 2290-2350`, [`flow_engine/dispatchers_impl/vision_impl.rs:60-135`](../../tentaflow-core/src/flow_engine/dispatchers_impl/vision_impl.rs#L60-L135) | **NIE** | Częściowo | NIE | [`vision_impl.rs:64`](../../tentaflow-core/src/flow_engine/dispatchers_impl/vision_impl.rs#L64) nie przekazuje nawet `user_id` (`RuntimeContext::new(None, ...)`)! Brak ewidencji ML |
| Image Generation (`/v1/images/generations` ComfyUI) | [`api/openai/server.rs:883-955`](../../tentaflow-core/src/api/openai/server.rs#L883-L955) | **NIE** | **NIE** | NIE | Zero ewidencji ML |
| Rerank / Ranking (`/v1/rerank`, `/v1/ranking`, flow) | `api/openai/server.rs:508-525, 2995`, [`flow_engine/dispatchers_impl/rerank_impl.rs:34-96`](../../tentaflow-core/src/flow_engine/dispatchers_impl/rerank_impl.rs#L34-L96) | **NIE** | Częściowo | NIE | Brak ewidencji ML |
| Benchmark Studio / Tłumaczenia / Project Studio Generation | [`api/dashboard/handlers_translate.rs:254`](../../tentaflow-core/src/api/dashboard/handlers_translate.rs#L254), [`project_studio/generation.rs:1080-1140`](../../tentaflow-core/src/project_studio/generation.rs#L1080-L1140), `benchmark/runner.rs` | Częściowo (chat przez router; `add_ai_source` wyłącznie w [`generation.rs:1123`](../../tentaflow-core/src/project_studio/generation.rs#L1123)!) | Częściowo | NIE | Brak ujednoliconej ewidencji wejściowych źródeł i wersji |

- **Krytyczne luki w wiarygodności powiązań (wersje zbiorów i modeli):**
  1. **Brak niemutowalnej wersji/migawki zbioru danych:**
     - W [`ml_studio/db.rs:140-147`](../../tentaflow-core/src/ml_studio/db.rs#L140-L147) tabela `datasets` nie ma kolumny wersji ani tabeli snapshotów. Komentarz w [`tentaflow-core/src/ml_studio/repository.rs:1425-1426`](../../tentaflow-core/src/ml_studio/repository.rs#L1425-L1426) przyznaje wprost: *„no separate version column exists yet”*.
     - Co gorsza, `ml_studio_dataset_rows_save` ([`tentaflow-core/src/dispatch/ml_studio.rs:1603-1677`](../../tentaflow-core/src/dispatch/ml_studio.rs#L1603-L1677)) oraz `update_dataset_data` ([`ml_studio/repository.rs:409-424`](../../tentaflow-core/src/ml_studio/repository.rs#L409-L424)) **nadpisują `raw_data` i `row_count` w miejscu (in-place)**. Po edycji wierszy nie da się ustalić, na jakich dokładnie danych wytrenowano wcześniejszy model — co wprost łamie zdanie z C.2.1: *„Wersję zbioru może określać identyfikator utrwalonego stanu lub migawki pozwalający jednoznacznie ustalić dane użyte w zadaniu”*.
     - W RAG ([`addons/rag/migrations/001_init.sql:9-35`](../../tentaflow-core/addons/rag/migrations/001_init.sql#L9-L35)) dokumenty i kolekcje nie mają numeru wersji ani migawki kolekcji (dodanie/usunięcie dokumentu zmienia zbiór bez śladu rewizji użytej w konkretnym zadaniu RAG).
     - Natomiast **TentaS3** (`s3_buckets.versioning` — [`migrations.rs:2967`](../../tentaflow-core/src/db/migrations.rs#L2967)) oraz **TentaNAS** (snapshoty ZFS `dataset@snap` — [`tentanas/snapshots.rs:75-110`](../../tentaflow-core/src/tentanas/snapshots.rs#L75-L110)) mają już natywną mechanikę migawek/wersji, ale nie są spięte z ewidencją zadań ML.
  2. **Brak wersji modelu w ewidencji:**
     - `hub/model_store.rs:64-97, 210-235` pobiera z Hugging Face dokładny `revision.sha` i SHA-256 bloba, ale **ta informacja nie trafia do `model_registry`** ([`migrations.rs:14519-14530`](../../tentaflow-core/src/db/migrations.rs#L14519-L14530) nie ma kolumny `version` ani `revision`/`artifact_sha256`), nie trafia do `ml_studio.db::models` ([`ml_studio/db.rs:178-188`](../../tentaflow-core/src/ml_studio/db.rs#L178-L188)), ani do `compliance_ai_events` ([`migrations.rs:14824`](../../tentaflow-core/src/db/migrations.rs#L14824) ma tylko `model_id TEXT` — często będąc aliasem, który później można przepiąć na inny model!).
  3. **Brak relacji 1:N dla wejściowych zbiorów danych:**
     - `training_runs` ma tylko pojedynczą kolumnę `dataset_id TEXT` ([`ml_studio/db.rs:278`](../../tentaflow-core/src/ml_studio/db.rs#L278)). Nie potrafi zapisać wielu zbiorów wejściowych (np. zbiór treningowy + walidacyjny + słowniki lookup + wiele kolekcji RAG / plików projektu).
     - Tabela `compliance_ai_sources` ([`migrations.rs:14876-14888`](../../tentaflow-core/src/db/migrations.rs#L14876-L14888)) istnieje, ale `add_ai_source` jest wywoływane **wyłącznie w jednym miejscu w całym repozytorium** ([`tentaflow-core/src/project_studio/generation.rs:1123`](../../tentaflow-core/src/project_studio/generation.rs#L1123)) i zapisuje cytaty bez wersji/migawki zbioru.
  4. **Ryzyko utraty wpisów w trybie async `audit_worker`:**
     - [`tentaflow-core/src/compliance/audit_worker.rs:29-88`](../../tentaflow-core/src/compliance/audit_worker.rs#L29-L88) domyślnie zapisuje `compliance_ai_events` asynchronicznie w osobnym wątku (`ASYNC_ENABLED = true`), a błąd zapisu lub panic jest wyłącznie logowany ([`ai_gateway.rs:774-777`](../../tentaflow-core/src/compliance/ai_gateway.rs#L774-L777), [`audit_worker.rs:74-76`](../../tentaflow-core/src/compliance/audit_worker.rs#L74-L76)). Dla odbioru C.2.1 („automatyczne utworzenie dla każdego zadania”) cicha utrata zapisu ewidencyjnego jest poważnym ryzykiem niezawodności.
  5. **Rozbieżność retencji:** `events.db` ma domyślną retencję 30 dni ([`compliance/mod.rs:12`](../../tentaflow-core/src/compliance/mod.rs#L12), [`events/retention.rs:1-40`](../../tentaflow-core/src/events/retention.rs#L1-L40)), podczas gdy `compliance_ai_events` ma minimum 183 dni ([`compliance/mod.rs:9`](../../tentaflow-core/src/compliance/mod.rs#L9)). `events.db` nie może więc pełnić roli trwałej ewidencji C.2.

### C.2.2 — Dostęp do wszystkich informacji w jednym widoku szczegółów zadania (bez ręcznego łączenia dzienników)

- **Ocena:** **NIE SPEŁNIA**.
- **Dowody w kodzie:**
  - Brak ekranu ewidencji zadań ML i brak widoku szczegółów zadania ML w [`tentaflow-core/www/js/app.js:123-173`](../../tentaflow-core/www/js/app.js#L123-L173).
  - Dane potrzebne do odpowiedzi na pytanie „kto, kiedy, jaką operację, na jakich zbiorach (ID + wersja) i jakim modelem (ID + wersja) wykonał” są dziś rozbite między:
    - `tentaflow.db` (`compliance_ai_events`, `compliance_ai_sources`, `audit_log`, `user_accounts`, `model_registry`),
    - `events.db` (`run_events` — wyświetlane w `www/js/modules/events.js`, które pokazują model/tokeny dopiero po kliknięciu konkretnego kroku i rozpakowaniu `step_io`),
    - `ml_studio.db` (`training_runs`, `models`, `datasets` — gdzie nawet napisana funkcja `get_model_lineage` w [`ml_studio/repository.rs:1455`](../../tentaflow-core/src/ml_studio/repository.rs#L1455) **nie ma żadnego handlera RPC ani ekranu UI**!).
  - Nawet `ComplianceAdminPayload::ListAiEventsResponse` ([`tentaflow-protocol/src/compliance.rs:51-73`](../../tentaflow-protocol/src/compliance.rs#L51-L73)) nie zwraca źródeł (`compliance_ai_sources`), wersji modelu, celu ani odwołania do czynności i nie ma odpowiadającego wariantu `GetAiEventDetailRequest`.

### C.2.3 — Zapisanie celu wykorzystania danych i odwołania do czynności przetwarzania (wewnętrznej lub zewnętrznej, niezależnie od C.1)

- **Ocena:** **NIE SPEŁNIA**.
- **Dowody w kodzie:**
  - `compliance_ai_events` ([`tentaflow-core/src/db/migrations.rs:14831`](../../tentaflow-core/src/db/migrations.rs#L14831)) posiada wyłącznie kolumnę `legal_basis_id`, którą `AiGateway::start_event` ([`tentaflow-core/src/compliance/ai_gateway.rs:256`](../../tentaflow-core/src/compliance/ai_gateway.rs#L256)) **zawsze sztywno wypełnia** wartością `default_ai_legal_basis_id(&org_id)` (`lb-core-ai-legitimate-interest` z [`compliance/repository.rs:34-36`](../../tentaflow-core/src/compliance/repository.rs#L34-L36)), niezależnie od rzeczywistego celu i niezależnie od tego, czy zadanie przetwarza dane osobowe!
  - Brak na zadaniu ML kolumn:
    - `processing_purpose` (cel wykorzystania danych),
    - `processing_activity_ref_kind` (`internal` / `external` / `none`),
    - `internal_activity_id` (opcjonalne powiązanie z `compliance_processing_activities.activity_id` gdy C.1 jest włączone),
    - `external_activity_id` (+ opcjonalnie `external_register_name` / opis — identyfikator wpisu w rejestrze zewnętrznym, działający **bez włączonego/zaoferowanego C.1**).
  - Brak API/UI do deklarowania celu i czynności przy uruchamianiu zadania (np. w kreatorze treningu/ewaluacji lub w opcjonalnych metadanych zadania) oraz do uzupełniania/korekty po fakcie przez uprawnionego użytkownika (z historią zmian/audytem).
- **Ważna obserwacja architektoniczna (klauzula SWZ „Zaoferowanie C2 nie wymaga zaoferowania C1”):**
  - Obecnie `compliance_ai_events` żyje w jednej migracji z `compliance_processing_activities` i wymusza FK do `compliance_legal_basis` / `compliance_retention_policies` ([`migrations.rs:14831-14832`](../../tentaflow-core/src/db/migrations.rs#L14831-L14832)). Ewidencja C.2 musi mieć własną flagę funkcjonalną / modułowość: gdy C.1 jest wyłączone, pole wyboru czynności wewnętrznej znika lub jest nieaktywne, a użytkownik nadal może bez przeszkód wpisać cel i identyfikator czynności z rejestru zewnętrznego (bez łamania żadnych więzów FK).

### C.2.4 — Oznaczenie danych osobowych (z metadanych zbioru lub ręcznie) oraz wykaz zadań z brakami (bez celu lub odwołania)

- **Ocena:** **NIE SPEŁNIA**.
- **Dowody w kodzie:**
  - Jedyna flaga `personal_data` istnieje w słowniku `compliance_data_categories` ([`tentaflow-core/src/db/migrations.rs:14647`](../../tentaflow-core/src/db/migrations.rs#L14647)), który **nie jest powiązany** ani z datasetami ML Studio ([`ml_studio/db.rs:140`](../../tentaflow-core/src/ml_studio/db.rs#L140)), ani z bucketami S3 ([`migrations.rs:2956`](../../tentaflow-core/src/db/migrations.rs#L2956)), ani z datasetami TentaNAS (`tentanas/datasets.rs`), ani z kolekcjami RAG ([`addons/rag/migrations/001_init.sql:9`](../../tentaflow-core/addons/rag/migrations/001_init.sql#L9)).
  - Profiler datasetów tabelarycznych ([`tentaflow-core/src/ml_studio/profile.rs:50-115`](../../tentaflow-core/src/ml_studio/profile.rs#L50-L115)) wykrywa tylko typy techniczne (`Categorical`, `Integer`, `Float`, `Date`, `Text`) — nie klasyfikuje kolumn PII ani nie ustawia flagi danych osobowych.
  - Istniejące reguły PII ([`tentaflow-core/src/flow_engine/dispatchers_impl/pii_rules_impl.rs:24-30`](../../tentaflow-core/src/flow_engine/dispatchers_impl/pii_rules_impl.rs#L24-L30)) służą wyłącznie do opcjonalnej redakcji w węźle `pii_filter` flow i zawierają dodatkowy błąd wieloorganizacyjny: ładują reguły na sztywno wyłącznie dla `DEFAULT_ORG_ID` zamiast dla `org_id` bieżącego żądania!
  - Na zadaniach ML (`compliance_ai_events`, `training_runs`, `run_events`) brakuje:
    - flagi `contains_personal_data` w modelu trójstanowym (`tak` / `nie` / `nie określono` — brak wiedzy nie może być utożsamiany z `nie`),
    - pochodzenia oznaczenia (`personal_data_source`: `dataset_metadata` / `manual` / `none`, plus `personal_data_marked_by`, `personal_data_marked_at`, opcjonalne uzasadnienie przy zmianie ręcznej),
    - automatycznego dziedziczenia: jeśli **którykolwiek** ze zbiorów wejściowych zadania ma w katalogu danych `contains_personal_data = true`, zadanie automatycznie otrzymuje `contains_personal_data = true` ze źródłem `dataset_metadata`,
    - uprawnienia do ręcznego oznaczenia/korekty przez uprawnionego użytkownika (np. DPO / właściciel / operator z uprawnieniem),
    - widoku / filtra / raportu **wykazu braków**: zadania z `contains_personal_data = true` ORAZ (`processing_purpose` puste LUB brak `internal_activity_id` i brak `external_activity_id`).

### C.2.5 — Filtrowanie ewidencji (okres, konto, zbiór, wersja modelu) i eksport CSV zgodnie z uprawnieniami

- **Ocena:** **NIE SPEŁNIA**.
- **Dowody w kodzie:**
  - `ComplianceAiEventListFilter` ([`tentaflow-protocol/src/compliance.rs:42-49`](../../tentaflow-protocol/src/compliance.rs#L42-L49), [`tentaflow-core/src/compliance/models.rs:265-272`](../../tentaflow-core/src/compliance/models.rs#L265-L272), [`compliance/repository.rs:573-623`](../../tentaflow-core/src/compliance/repository.rs#L573-L623)) obsługuje wyłącznie 3 filtry: `status`, `user_id`, `addon_id` (plus `limit`/`offset` — paginacja offsetowa).
  - **Brak wymaganych przez SWZ filtrów:**
    1. okres (`started_at >= from` i `started_at <= to`),
    2. konto inicjujące (częściowo istnieje `user_id`, ale nie rozróżnia kluczy API / kont serwisowych / nazw wyświetlanych ani nie obejmuje zadań ML Studio, które nie mają `user_id`),
    3. zbiór danych (`dataset_id` / `asset_id` poprzez tabelę powiązań wejść zadania 1:N),
    4. wersja modelu (`model_id` oraz `model_version` / `model_revision`).
  - Brak eksportu wyników przefiltrowanej ewidencji do CSV (z poszanowaniem uprawnień i zakresu organizacji / zakresu widoczności konta).
  - Brak rozdzielenia uprawnień (np. użytkownik zwykły widzi tylko własne zadania lub brak dostępu, DPO/audytor/org_admin widzi ewidencję swojej organizacji, eksport CSV wymaga uprawnienia i podlega audytowi; sam dostęp do ekranu nie może wyciekać zadań z innych organizacji).

---

## 4. Analiza dodatkowego wymagania użytkownika: lepsze Zdarzenia — widok drzewiasty `rozmowa → pytania → wywołania`

### Jak Zdarzenia działają obecnie (dowody z kodu)

1. **Magazyn i schemat (`events.db`):**
   - Tabela `run_events` ([`tentaflow-core/src/events/db.rs:262-286`](../../tentaflow-core/src/events/db.rs#L262-L286)) przechowuje płaskie wiersze zdarzeń (`run_id`, `seq`, `at_ms`, `kind`, `origin`, `actor_kind`, `actor_id`, `actor_user_id`, `org_id`, `correlation_id`, `session_id`, `node_id`, `call_id`, `payload_json`).
   - Indeksy (`events/db.rs:216-222, 278-285`): `ix_run_events_time`, `ix_run_events_origin`, `ix_run_events_org`, `ix_run_events_actor`, `ix_run_events_corr`, `ux_run_events_idem`. **Brak indeksu na `session_id`!**
2. **Zapytanie i protokół (`events/browse.rs`, `dispatch/events_browser.rs`):**
   - `events::browse` ([`events/browse.rs:117-205`](../../tentaflow-core/src/events/browse.rs#L117-L205)) zwraca płaską stronę max `PAGE_SIZE = 200` wierszy ([`events.js:40`](../../tentaflow-core/www/js/modules/events.js#L40)) posortowaną `at_ms DESC, run_id DESC, seq DESC`.
   - `Names::session` ([`dispatch/events_browser.rs:230-252`](../../tentaflow-core/src/dispatch/events_browser.rs#L230-L252)) ma twardy warunek `if origin != "project" { return None; }` — dla czatu, Code Studio i agentów nigdy nie rozwiązuje tytułu rozmowy!
3. **Interfejs (`www/js/modules/events.js`, `www/js/lib/run-events.js`):**
   - `foldSteps` + `buildItems` ([`events.js:140-200`](../../tentaflow-core/www/js/modules/events.js#L140-L200)) składają wiersze w płaskie grupy `runId#segment` (nagłówek `ev-turnhead` + płaska lista `ev-row`). Nie ma poziomu **rozmowy** (`session_id`), nie ma zwijanego drzewa, nie ma wydobytej treści **pytania użytkownika** na poziomie węzła pytania.
   - Paginacja 200 surowych wierszy **rozrywa rozmowy i długie runy na kawałki** — w jednym załadowaniu widać końcówkę runu bez `request_started`, a kolejne pytania z tej samej rozmowy są porozrzucane pomiędzy innymi runami.
   - Lista wyboru aktora ([`events.js:810-828`](../../tentaflow-core/www/js/modules/events.js#L810-L828)) budowana jest wyłącznie z aktualnie załadowanych 200 wierszy (komentarz sam przyznaje brak katalogu aktorów).

### Krytyczne rozbieżności blokujące wiarygodne drzewo `rozmowa → pytania → wywołania`

1. **`DirectRun` gubi `session_id` (luka nr 1):**
   - [`tentaflow-core/src/routing/direct_run.rs:120-165`](../../tentaflow-core/src/routing/direct_run.rs#L120-L165) tworzy `FlowRequestMeta::new(...)`, kopiuje `user_id`, `org_id`, `correlation_id`, ale **NIGDY nie przepisuje `session_id`** z `request.memory_options.session_id`!
   - W konsekwencji każde wywołanie czatu idące bezpośrednio na model (bez flow) trafia do `run_events` z `session_id = NULL` i nie da się go połączyć z rozmową. (Wywołania czatu przez flow `Default Chat` w [`dispatch/stream_handlers.rs:116-123`](../../tentaflow-core/src/dispatch/stream_handlers.rs#L116-L123) + [`routing/mod.rs:447`](../../tentaflow-core/src/routing/mod.rs#L447) zapisują `session_id = conv.id`, ale direct-model — już nie!).
2. **Rozmowy czatu żyją wyłącznie w `localStorage` przeglądarki (luka nr 2):**
   - `tentaflow-core/www/js/modules/chat.js:12-13, 31, 130-143` trzyma listę rozmów i ich tytuły wyłącznie lokalnie w `localStorage` (`tentaflow_chat_conversations_v1`).
   - Po stronie serwera istnieje tabela `conversation_messages` ([`tentaflow-core/src/db/migrations.rs:9147-9162`](../../tentaflow-core/src/db/migrations.rs#L9147-L9162)) kluczowana przez `(session_id, seq)`, ale brakuje serwerowej tabeli metadanych rozmowy (tytuł, właściciel, org, źródło, utworzono/zaktualizowano). Dlatego w ekranie Zdarzenia (szczególnie u administratora/audytora przeglądającego cudze rozmowy) serwer **nie zna nazwy rozmowy** z Czatu (zna ją tylko dla `project_chats` w `project_studio`, oraz `code_studio` ma własną tabelę sesji, której [`events_browser.rs:232`](../../tentaflow-core/src/dispatch/events_browser.rs#L232) nie czyta!).
3. **Brak podglądu treści pytania użytkownika w `request_started` (luka nr 3):**
   - `EventPayload::RequestStarted` ([`tentaflow-core/src/events/store.rs:138-149`](../../tentaflow-core/src/events/store.rs#L138-L149)) zawiera tylko `model`, `flow_id`, `service_type`, `modality`, `bus_source`. Treść pytania użytkownika siedzi dopiero wewnątrz skompresowanego zstd/base64 wiersza `step_io` (który [`events_browser.rs:304-307`](../../tentaflow-core/src/dispatch/events_browser.rs#L304-L307) czyści na liście i każe pobierać osobnym RPC `EventsStepIoRequest` dopiero po kliknięciu!).
   - W efekcie na poziomie drzewa nie da się wyświetlić „Pytanie 1: Jakie są…” bez rozpakowywania `step_io` dla każdego runu albo bez zapisania skróconego, zredagowanego podglądu pytania (`prompt_preview`, np. 160–240 znaków po `redact::redact_text`, z pominięciem dla `FlowOrigin::Bus` i `private_documents`).
4. **Porzucanie relacji nadrzędny→podrzędny i wywołań zagnieżdżonych (luka nr 4):**
   - [`tentaflow-core/src/events/progress_log.rs:772-780`](../../tentaflow-core/src/events/progress_log.rs#L772-L780) jawnie ignoruje `ProgressEvent::ChildSpawned`, `ChildFinished`, `RouterDecision`, `UserQuestion`, `PermissionRequest`, `InteractionResolved`, `MapElement`, `Compaction`.
   - `run_events` nie posiada kolumny `parent_run_id` / `parent_node_id` (mimo że `flow_executions` ma `parent_execution_id` — [`db/migrations.rs:9170`](../../tentaflow-core/src/db/migrations.rs#L9170)), więc pod-agenty i pod-flow nie tworzą prawdziwego poddrzewa pod wywołaniem rodzica, a [`run-events.js:295-308`](../../tentaflow-core/www/js/lib/run-events.js#L295-L308) musi zgadywać zagnieżdżenie po fladze `flowBlock`.
   - `DirectRun::begin_child` ([`routing/direct_run.rs:169-197`](../../tentaflow-core/src/routing/direct_run.rs#L169-L197)) tworzy sztuczne kroki `llm-call-<uuid>`, które gubią powiązanie z konkretnym wywołaniem narzędzia/addona.
5. **Niespójna korelacja i martwy outbox Code Studio (luka nr 5):**
   - [`routing/embeddings.rs:72`](../../tentaflow-core/src/routing/embeddings.rs#L72) przekazuje `correlation_id = None` do `DirectRun::begin_embeddings`, więc wywołania embeddingów nie spinają się korelacją z `compliance_ai_events`.
   - Komentarz w [`tentaflow-core/src/events/audit_outbox.rs:103-106`](../../tentaflow-core/src/events/audit_outbox.rs#L103-L106) wskazuje, że `code_studio/audit_outbox.rs` nie ma żadnego wywoływacza drenującego jego outbox do `audit_log`.
6. **Brak widoku sesji bez `session_id` (wywołania pojedyncze / API / scheduler / kamera / ML Studio):**
   - Drzewo `rozmowa → pytania → wywołania` musi elegancko obsługiwać zarówno **rozmowy wieloturowe** (`session_id IS NOT NULL` — Chat, Project Studio, Code Studio, sesje agentowe, API z `session_id`), jak i **pojedyncze wywołania bez rozmowy** (API bez sesji, scheduler, kamera, TentaBus, zadania ML Studio) — np. jako węzły jednoelementowe lub grupę „Pojedyncze uruchomienia (bez sesji)” / przełącznik trybu `Drzewo rozmów | Oś czasu (płaska)`.

---

## 5. Propozycje do wspólnego planu (materiał na Etap 2)

Poniższe propozycje celowo **nie stanowią jeszcze wspólnego planu ani makiet**, lecz zestaw konkretnych decyzji architektonicznych do uzgodnienia przed implementacją.

### 5.1. Katalog zasobów danych platformy (wspólny fundament C.1.2 + C.2.1 + C.2.4)

Zamiast próbować robić JOIN-y po 6 różnych plikach SQLite, warto wprowadzić **lekki, centralny rejestr zasobów danych w `tentaflow.db`**:
- Tabela `data_catalog_assets` (replikowana przez Sync Ledger w obrębie `org_id`):
  - `asset_id` (stabilny UUID lub kanoniczny identyfikator, używany w powiązaniach C.1 i eksportach CSV C.1/C.2),
  - `org_id`, `asset_kind` (`ml_dataset` | `s3_bucket` | `s3_prefix` | `nas_dataset` | `rag_collection` | `project_source` | `document_collection` | `bus_topic` | `external_dataset`),
  - `source_ref` (jednoznaczny klucz techniczny w module źródłowym, np. `ml_studio:<project_id>:<dataset_id>`, `s3:<instance_id>:<bucket_id>`, `nas:<node_id>:<pool/dataset>`, `rag:<addon_id>:<collection_id>`, `project:<project_id>:source:<source_id>`),
  - `display_name`, `description`, `owner_user_id`, `status` (`active` | `archived` | `deleted`),
  - **metadane ochrony danych dla C.2.4:** `contains_personal_data` (`0`/`1`), `data_category_ids_json` (lub tabela łącząca z `compliance_data_categories`), `classification_updated_by`, `classification_updated_at`.
- Tabela `data_catalog_snapshots` (dla C.2.1 — jednoznaczna wersja/migawka użyta w zadaniu):
  - `snapshot_id` (UUID), `asset_id`, `version_label` (np. `v1`, `v2`, nazwa snapshotu ZFS, S3 versionId / ETag manifestu), `content_hash` (SHA-256), `row_count` / `size_bytes`, `metadata_json`, `created_at`, `created_by_user_id`.
  - **Kluczowa naprawa w ML Studio:** każde utworzenie lub edycja datasetu (`create_dataset`, `ml_studio_dataset_rows_save`, `update_dataset_data`, zmiana anotacji COCO) **musi tworzyć niezmienną wersję/migawkę** (przynajmniej utrwalony hash + niemutowalną kopię/blob przy edycji lub copy-on-write snapshot), tak aby wcześniejsze `training_runs` wskazywały na stan sprzed edycji!
- **Synchronizacja zasobów:** przy tworzeniu/usuwaniu zasobu w ML Studio, S3, TentaNAS, RAG, Project Studio automatyczny upsert/archive do `data_catalog_assets` + jednorazowy backfill istniejących zasobów w migracji (z zachowaniem miękkiego usuwania `status = 'deleted'`, żeby nie rwać historii C.1 i C.2!).

### 5.2. Rejestry C.1 (ROPA + Naruszenia + Powiązania + Historia + CSV)

- **Rozszerzenie schematu `tentaflow.db`:**
  - `compliance_processing_activities`: proponowane dodatkowe pola formularza (m.in. `data_subjects_desc`, `recipients_desc`, `third_country_transfers`, `retention_summary`, `security_measures_desc`, `legal_basis_summary`, `dpo_notes`).
  - `compliance_breach_incidents`: dodać **`owner_user_id`** (`REFERENCES user_accounts(id)`), `discovered_by`, `affected_subjects_desc`, `affected_records_count`, `consequences_desc`, `remediation_desc`, `risk_level`, `dpa_notification_required`, `dpa_reference`, `closed_at`. Zarejestrować w `sync/core_registry.rs`!
  - `compliance_register_asset_links` (powiązania M:N dla obu rejestrów):
    `link_id`, `org_id`, `register_kind` (`ropa` | `breach`), `entry_id`, `asset_id` (`REFERENCES data_catalog_assets(asset_id)`), `link_note`, `created_by_user_id`, `created_at`, `UNIQUE(org_id, register_kind, entry_id, asset_id)`.
  - `compliance_register_changes` (niezmienna historia zmian C.1.4):
    `change_id`, `org_id`, `register_kind`, `entry_id`, `actor_user_id`, `changed_at`, `change_type` (`created` | `updated` | `status_changed` | `owner_changed` | `asset_linked` | `asset_unlinked`), `changed_fields_json` (lista pól/zakres), `diff_json` (`before`/`after`). Zapisywana **atomowo w tej samej transakcji SQLite** co każda zmiana + wpis w `audit_log`.
- **Uprawnienia C.1.3 (i naprawa `AuthMeResponse`):**
  - Granularne uprawnienia RBAC w `roles`:
    - `compliance.ropa.read`, `compliance.ropa.write`, `compliance.ropa.export`,
    - `compliance.breach.read`, `compliance.breach.write`, `compliance.breach.export`,
    - `compliance.ml_registry.read`, `compliance.ml_registry.write` (oznaczanie PII / dopisywanie celu i czynności), `compliance.ml_registry.export`,
    - (zachowanie kompatybilności wstecznej z `compliance.read` / `compliance.write` lub czysta migracja rozszerzająca role `org_admin` i `dpo`).
  - **Naprawa `AuthMeResponse`:** dodać pole `org_role` oraz efektywną listę `permissions: Vec<String>` z `OrgContext`, aby DPO / audytor widział w sidebarze i w widokach zasobów dokładnie te sekcje, do których ma uprawnienia (bez udawania roli konta `admin`).
  - **Karta zasobu (C.1.2 + C.1.3):** endpoint zwracający powiązane wpisy rejestru dla `asset_id` **musi być oddzielnie bramkowany** po `compliance.ropa.read` i `compliance.breach.read`. Jeśli użytkownik ma dostęp tylko do zasobu (np. `mlstudio.read` / `s3.read`), serwer zwraca `403 PolicyDenied` (lub pusty brak sekcji bez ujawniania liczby powiązań!).
  - **Nawigacja dwukierunkowa:** z wpisu ROPA/naruszenia klik na zasób otwiera kartę zasobu (z uwzględnieniem ACL zasobu — jeśli DPO nie ma dostępu do treści danych w S3/ML Studio, widzi metadane w katalogu zasobów albo czytelny komunikat o braku dostępu do zawartości); z karty zasobu uprawniony użytkownik widzi listę powiązanych wpisów ROPA i naruszeń i przechodzi jednym kliknięciem do wpisu.

### 5.3. Powiązana ewidencja zadań ML (C.2 — niezależna od C.1)

- **Jedna, centralna tabela ewidencji zadań ML w `tentaflow.db` (np. `ml_job_registry` + `ml_job_input_datasets` + `ml_job_changes`):**
  - **Dlaczego osobna, ujednolicona ewidencja zamiast łatania tylko `compliance_ai_events`?**
    - `compliance_ai_events` służy audytowi promptów/odpowiedzi chat/embeddings (i przy flow tworzy duplikaty: wiersz sesyjny + wiersz per-call), ma FK do tabel C.1 (`compliance_legal_basis`) i nie obejmuje treningów ML Studio, destylacji, autolabel, STT, TTS, Vision, ImageGen ani Rerank.
    - Centralna tabela `ml_job_registry` (replikowana lub dostępna per-org, retencja ≥ 183 dni, **zapis synchroniczny** w transakcji przy starcie i aktualizacja przy końcu — bez cichej utraty w async kolejce) może być **jedynym źródłem prawdy dla C.2**, spinającym wszystkie powierzchnie:
      - `job_id` (UUID), `org_id`,
      - `initiated_by_kind` (`user` | `api_key` | `addon` | `system`), `initiated_by_id`, `initiated_by_user_id` (realny człowiek za sesją lub kluczem API),
      - `started_at`, `finished_at`, `status` (`running` | `succeeded` | `failed` | `cancelled`),
      - `operation_type` (zamknięty słownik: `ml_train_tabular`, `ml_train_llm_ft`, `ml_train_vision_detect`, `ml_train_classifier`, `ml_train_ocr`, `ml_distill`, `ml_autolabel`, `ml_export`, `llm_chat`, `embeddings`, `rerank`, `stt`, `tts`, `vision_cv`, `image_gen`, `document_infer`),
      - `model_id`, `model_version` (wyliczane automatycznie: dla HF — `revision.sha` / blob SHA-256 z `hub/model_store.rs`; dla ML Studio — `model_id` + wersja/hash checkpointu lub `base_model` + run; dla modeli lokalnych/zewnętrznych — digest pliku GGUF/ONNX lub `engine_version` + `served_model` + opcjonalny tag),
      - `source_module` + referencje krzyżowe (`ml_training_run_id`, `run_events_run_id`, `compliance_ai_event_id`, `correlation_id`, `session_id`),
      - **pola RODO / C.2.3 i C.2.4:**
        - `contains_personal_data` (`0` | `1`),
        - `personal_data_source` (`dataset_metadata` | `manual` | `none`),
        - `personal_data_updated_by`, `personal_data_updated_at`,
        - `processing_purpose` (TEXT NULL),
        - `activity_ref_mode` (`none` | `internal` | `external`),
        - `internal_activity_id` (TEXT NULL — używane tylko gdy C.1 aktywne, **bez twardej zależności modułu C.2 od C.1**),
        - `external_activity_id` (TEXT NULL), `external_register_name` (TEXT NULL).
  - Tabela `ml_job_input_datasets` (1:N — wszystkie zbiory wejściowe zadania):
    - `job_id`, `asset_id` (ID z katalogu danych), `snapshot_id` (ID migawki/utrwalonego stanu), `dataset_version` (czytelna etykieta/hash z chwili uruchomienia), `input_role` (`train` | `validation` | `eval` | `rag_corpus` | `source_document` | `media_input` | `lookup_dict`), `asset_personal_data_at_run` (migawka flagi PII z chwili uruchomienia, żeby późniejsza zmiana flagi na zasobie nie fałszowała historii!).
  - **Obowiązkowe podpięcie wszystkich miejsc uruchomienia modeli:**
    1. Wszystkie 6 torów treningowych ML Studio (`tabular`, `autogluon`, `llm_ft` — naprawić `dataset_id = None`!, `recognition`, `classifier`, `ocr`) + `distill` + `autolabel` + `export_llm` + `infer` (przekazywać realnego `org.user_id` jako inicjatora!).
    2. `ModelRuntimeExecutor` (`execute_chat`, `stream_chat`, `execute_embeddings`, `execute_rerank`, `execute_stt`, `execute_tts`, `execute_camera_cv`, `execute_documents`, `execute_document_infer`) + `/v1/images/generations` + `/v1/ranking` (z deduplikacją dla wywołań w obrębie jednego flow, aby nie duplikować wierszy jak obecnie w `routing/chat.rs` + `llm_impl.rs`).
    3. RAG / Knowledge / Project Studio: rejestrowanie faktycznie użytych kolekcji/źródeł i ich rewizji w `ml_job_input_datasets`.
- **Widok szczegółów, wykaz braków, filtrowanie i eksport CSV (C.2.2, C.2.4, C.2.5):**
  - Jeden ekran „Ewidencja AI / ML” z zakładkami/filtrami: **Wszystkie zadania** oraz **Braki zgodności (dane osobowe bez celu lub odwołania)** (`contains_personal_data = 1 AND (COALESCE(TRIM(processing_purpose), '') = '' OR (activity_ref_mode = 'none' OR (activity_ref_mode = 'internal' AND COALESCE(internal_activity_id, '') = '') OR (activity_ref_mode = 'external' AND COALESCE(external_activity_id, '') = '')))`).
  - Filtry serwerowe: okres (`from`/`to`), konto inicjujące (`user_id` / `actor_id`), zbiór danych (`asset_id` / `dataset_id`), wersja modelu (`model_id` + `model_version`), opcjonalnie rodzaj operacji i flaga PII/braki.
  - Widok szczegółów jednego zadania pokazuje **w jednym miejscu**: metryki zadania, inicjatora, operację, model + wersję, listę wszystkich wejściowych zbiorów z ID i wersją/migawką (klikalne do katalogu danych), flagę PII + źródło + przycisk ręcznej zmiany (dla uprawnionych), cel i odwołanie do czynności (wewnętrznej — klikalnej do ROPA jeśli C.1 włączone i użytkownik ma uprawnienia — albo zewnętrznej), oraz bezpośredni link do przebiegu w Zdarzeniach (`run_id`/`correlation_id`).
  - Eksport CSV wyników spełniających aktywne filtry z neutralizacją formuł CSV, kontrolą uprawnień, org-scopingiem i wpisem do `audit_log`.
- **Niezależność C.2 od C.1 (kluczowy wymóg SWZ):**
  - Konfigurowalny przełącznik/feature flag w ustawieniach instancji/licencji (np. `compliance.c1_registers_enabled`, `compliance.c2_ml_registry_enabled`), przetestowany w wariancie `C.1 = OFF, C.2 = ON` — w tym wariancie C.2 działa w 100% (z odwołaniem do ID zewnętrznego rejestru czynności), bez odwołań do ekranów ani tabel C.1.

### 5.4. Lepsze Zdarzenia — widok drzewiasty `rozmowa → pytania → wywołania`

- **Naprawa propagacji i indeksowania w backendzie:**
  1. **`DirectRun::begin_with` ([`routing/direct_run.rs:120-165`](../../tentaflow-core/src/routing/direct_run.rs#L120-L165)):** obowiązkowo przekazywać i zapisywać `session_id` (z `request.memory_options.session_id`, z zachowaniem `mint_api_session_id` dla `FlowOrigin::Api`).
  2. **Indeks w `events.db`:** dodać indeks kompozytowy `CREATE INDEX ix_run_events_session ON run_events(org_id, session_id, at_ms DESC, run_id DESC, seq DESC)` (oraz `session_id, at_ms DESC` dla zapytań super-admina i `actor_user_id, session_id, at_ms DESC` dla `events.read`).
  3. **Serwerowe metadane rozmów (dla Czatu i spójności z Project Studio / Code Studio):** utworzyć lekką tabelę `chat_sessions` (lub rozszerzyć istniejący byt) z `(session_id, org_id, user_id, title, origin, created_at, updated_at)` albo utrwalać tytuł/pierwsze pytanie przy zapisie do `conversation_messages`, oraz rozszerzyć `Names::session` ([`dispatch/events_browser.rs:230-252`](../../tentaflow-core/src/dispatch/events_browser.rs#L230-L252)) na wszystkie originy (`chat`, `project`, `code_studio`, `agent`, `meeting`).
  4. **Podgląd pytania bez rozpakowywania `step_io`:** dodać w `EventPayload::RequestStarted` pole opcjonalne `prompt_preview: Option<String>` (zredagowane przez `redact::redact_text`, ucięte np. do 240 znaków; `None` dla `FlowOrigin::Bus` i `private_documents`).
  5. **Relacja wywołań zagnieżdżonych:** dodać opcjonalne `parent_run_id` / `parent_call_id` (lub utrwalać `ChildSpawned`/`ChildFinished` i powiązanie `tool_call` → `llm`/`addon` zamiast porzucać je w [`progress_log.rs:772-780`](../../tentaflow-core/src/events/progress_log.rs#L772-L780)), a także naprawić `correlation_id` w [`routing/embeddings.rs:72`](../../tentaflow-core/src/routing/embeddings.rs#L72).
- **Nowy kształt zapytań RPC dla drzewa (bez rozrywania rozmów paginacją 200 wierszy):**
  - Zamiast pobierać płaskie 200 wierszy i składać je po stronie klienta, dodać serwerowe zapytania agregujące (z tą samą regułą widoczności `events.read` vs `events.read_all` + pin do `org_id` w SQL!):
    1. `EventsConversationsListRequest` — lista rozmów (zgrupowanych po `session_id`, plus pojedyncze uruchomienia bez `session_id` jako osobne pozycje), z tytułem, originem, aktorem, czasem ostatniej aktywności, liczbą pytań (`COUNT(DISTINCT run_id)`), łączną liczbą wywołań, statusem błędu/trwania oraz kursorową paginacją po rozmowach.
    2. `EventsConversationTurnsRequest(session_id)` — leniwie ładowana lista pytań (tur/runów) w ramach wybranej rozmowy: treść `prompt_preview`, czas startu, czas całkowity, model(e), liczba wywołań (LLM / narzędzia / kroki / pod-agenty), status zakończenia, link do szczegółów zadania w Ewidencji C.2.
    3. Rozwinięcie konkretnego pytania ładuje jego wywołania (istniejący `EventsRunRequest(run_id)` + `EventsStepIoRequest`), a istniejący `<tf-run-timeline>` może automatycznie skupiać się na rozwiniętym pytaniu/rozmowie.
  - Zachować przełącznik trybu `Drzewo (Rozmowa → Pytania → Wywołania)` (domyślny) / `Płaska oś czasu` (dla diagnostyki niskopoziomowej), a także dodać serwerową listę aktorów do filtra (zamiast budować ją z załadowanych 200 wierszy).

### 5.5. Kwestie otwarte do uzgodnienia w Etapie 2 (wspólny plan)

1. **Zakres katalogu danych platformy (MVP odbiorowe vs pełny zakres):** czy katalog danych obejmuje od razu wszystkie 6 źródeł (ML Studio, S3, TentaNAS, RAG, Project Studio, Documents/TentaBus), czy priorytetyzujemy kluczowe (np. ML Studio + S3 + TentaNAS + RAG + możliwość rejestracji zasobu zewnętrznego)?
2. **Granulacja definicji „zadania ML” w C.2.1 dla chatu/agentów z wieloma krokami:** czy jedno pytanie użytkownika z wieloma wewnętrznymi krokami LLM/RAG/rerank w ramach flow/agenta ma być **jednym zadaniem nadrzędnym** w ewidencji C.2 (z listą wszystkich użytych modeli/zbiorów), czy osobnym rekordem per wywołanie modelu (z linkiem do rodzica)? (Dla odbioru C.2.2 czytelniejszy jest 1 rekord zadania z pełną listą zbiorów i modeli lub jasna relacja zadanie→wywołania).
3. **Semantyka wersjonowania zbiorów w RAG i S3:** czy dla S3 bez włączonego wersjonowania bucketu generujemy manifest ETag/hash prefiksu w chwili uruchomienia zadania, a dla RAG tworzymy lekki `collection_revision` (inkrementowany przy każdym ingeście/usunięciu dokumentu + hash listy dokumentów)?
4. **Kto dokładnie może ręcznie oznaczać PII i uzupełniać cel/czynność w C.2.3/C.2.4:** tylko `org_admin` i `dpo`, czy również inicjator zadania (właściciel projektu ML) z osobnym uprawnieniem?
5. **Eksport CSV dużych zbiorów:** czy idziemy przez autoryzowany endpoint REST streamingowy (`GET /api/compliance/.../export.csv` z tokenem/sesją i krótkim limitem), aby ominąć ograniczenie `MAX_FRAME_SIZE` protokołu WS CBOR?

---

## 6. Propozycje scenariuszy odbiorowych (do weryfikacji każdego wymagania)

Każdy scenariusz jest sformułowany tak, aby mógł zostać wykonany podczas formalnego odbioru SWZ (test pozytywny + test negatywny / brzegowy).

### Scenariusze dla C.1

- **SO-C1.1 (Prowadzenie obu rejestrów):**
  1. Zaloguj się jako użytkownik z uprawnieniami do rejestrów (`dpo` lub `org_admin`).
  2. Utwórz nowy wpis w **Rejestrze czynności przetwarzania** (nazwa, cel, rola administratora/procesora, kategorie danych, podstawa prawna, status `draft` → `active`, osoba odpowiedzialna) i zweryfikuj trwałość po odświeżeniu/restarcie (oraz replikację na drugi węzeł mesh).
  3. Utwórz nowy wpis w **Rejestrze naruszeń ODO** (data wykrycia, tytuł, opis, waga, status `open` → `investigating` → `notified` → `closed`, osoba odpowiedzialna, daty powiadomień UODO/podmiotów) i zweryfikuj trwałość oraz replikację.
- **SO-C1.2 (Powiązania M:N i nawigacja dwukierunkowa):**
  1. Powiąż 1 wpis ROPA z co najmniej **2 różnymi zasobami** katalogu danych (np. dataset ML Studio + bucket S3 / kolekcja RAG) oraz 1 wpis naruszenia z co najmniej **2 zasobami** (w tym wspólnym zasobem powiązanym z wieloma wpisami).
  2. Z poziomu wpisu ROPA i wpisu naruszenia kliknij każdy powiązany zasób — zweryfikuj bezpośrednie przejście do widoku tego zasobu w katalogu/module.
  3. Z poziomu zasobu otwórz sekcję powiązanych wpisów — zweryfikuj wyświetlenie wszystkich powiązanych wpisów ROPA i naruszeń oraz przejście z powrotem do konkretnego wpisu.
  4. Zarchiwizuj/usuń zasób źródłowy i zweryfikuj, że wpis w rejestrze nie traci historycznego powiązania (wyświetla stabilne ID i status `deleted`/`archived`).
- **SO-C1.3 (Izolacja uprawnień — test negatywny kluczowy dla odbioru!):**
  1. Przygotuj 3 konta w tej samej organizacji: **Użytkownik A** (ma dostęp do zasobu, np. `mlstudio.read` / `s3.read`, brak uprawnień `compliance.*`), **Użytkownik B** (DPO: ma `compliance.ropa.read`/`write` i `compliance.breach.read`/`write`, brak dostępu do zawartości danych w ML Studio/S3), **Użytkownik C** (inna organizacja `org-2`, ma `org_admin`).
  2. Jako **Użytkownik A** otwórz kartę zasobu powiązanego z wpisem ROPA i naruszenia: sekcja wpisów rejestrów jest niewidoczna/niedostępna; bezpośrednie wywołanie API/RPC listy wpisów, szczegółów wpisu, powiązań dla zasobu oraz eksportu CSV zwraca `PolicyDenied` / `403` (bez ujawniania istnienia ani licznika wpisów!).
  3. Jako **Użytkownik B (DPO)** zweryfikuj pełny dostęp do rejestrów i ich powiązań w UI (bez konieczności posiadania roli globalnego `admin`!).
  4. Jako **Użytkownik C (`org-2`)** wywołaj RPC z ID wpisu z `org-1` — system musi zwrócić `NotFound`/`PolicyDenied` bez wycieku danych między organizacjami.
- **SO-C1.4 (Właściciel, status, historia zmian):**
  1. Zmień osobę odpowiedzialną, status oraz powiązania zasobów na wpisie ROPA i na wpisie naruszenia z dwóch różnych kont uprawnionych (np. najpierw `org_admin`, potem `dpo`).
  2. Otwórz zakładkę **Historia zmian** obu wpisów: zweryfikuj, że każda operacja (utworzenie, zmiana pól, zmiana właściciela, zmiana statusu, dodanie/usunięcie powiązania zasobu) ma zapisanego **autora**, **czas** oraz **zakres zmiany** (`przed → po`), a historii nie można zmodyfikować ani usunąć z poziomu UI/API.
- **SO-C1.5 (Eksport CSV rejestrów z ID zasobów i kontrolą uprawnień):**
  1. Utwórz wpis zawierający znaki specjalne (przecinki, cudzysłowy, polskie znaki, nową linię) oraz wartość testową zaczynającą się od `=SUM(A1:A2)` (test CSV injection), powiązany z 2 zasobami.
  2. Wyeksportuj osobno CSV rejestru ROPA i rejestru naruszeń jako uprawniony użytkownik: sprawdź poprawność kolumn (w tym kolumny z ID powiązanych zasobów odpowiadających ID w katalogu danych), poprawność kodowania UTF-8, neutralizację formuły CSV i zapis zdarzenia eksportu w `audit_log`.
  3. Powtórz próbę eksportu jako użytkownik z dostępem do zasobu, ale bez uprawnienia do eksportu rejestru — żądanie musi zostać odrzucone (`403 / PolicyDenied`).

### Scenariusze dla C.2

- **SO-C2.1 (Automatyczna ewidencja różnych typów zadań ML + wersje zbiorów i modeli):**
  1. Uruchom kolejno co najmniej 3 różne typy zadań ML na platformie z zalogowanego konta (oraz 1 przez klucz API powiązany z kontem):
     - trening w ML Studio (np. tabular + fine-tuning LLM) na zbiorze z 2 wejściami (lub zbiór + walidacja/słownik),
     - zapytanie RAG/LLM korzystające z kolekcji dokumentów,
     - zadanie z innej modalności (np. STT / Vision OCR / Embeddings).
  2. Bez żadnych ręcznych akcji sprawdź, że dla każdego zadania powstał automatycznie rekord zawierający: `job_id`, inicjujące konto, czas rozpoczęcia, rodzaj operacji, listę **wszystkich** wejściowych zbiorów danych z ID i identyfikatorem utrwalonej wersji/migawki, oraz ID i wersję (hash/rewizję) modelu.
  3. **Test niemutowalności migawki:** zmodyfikuj zawartość datasetu ML Studio (`ml_studio_dataset_rows_save`) lub dodaj/usuń dokument w kolekcji RAG i uruchom drugie zadanie — zweryfikuj, że zadanie 1 nadal wskazuje starą wersję/migawkę `v1`, a zadanie 2 nową `v2`, pozwalając jednoznacznie ustalić dane użyte w każdym z nich.
- **SO-C2.2 (Jeden widok szczegółów zadania):**
  1. Otwórz dowolne zadanie z powyższych w jednym widoku szczegółów zadania ML.
  2. Zweryfikuj, że na jednym ekranie — bez przełączania się do `audit_log`, `events.db` czy osobnego projektu ML Studio — widoczne są: ID zadania, konto inicjujące, czas startu/zakończenia, status, rodzaj operacji, model i jego wersja, wszystkie wejściowe zbiory danych z ID i wersją/migawką, flaga danych osobowych wraz ze źródłem oraz cel i odwołanie do czynności przetwarzania.
- **SO-C2.3 (Cel i czynność — wewnętrzna, zewnętrzna oraz niezależność od C.1):**
  1. Przy włączonym C.1 i C.2: zapisz dla zadania wykorzystującego dane osobowe cel wykorzystania i wskaż czynność z wewnętrznego rejestru ROPA; zweryfikuj zapis i link do czynności.
  2. Dla drugiego zadania zapisz cel i **identyfikator wpisu w rejestrze zewnętrznym** (np. `EXT-ROPA-2026-042`).
  3. **Test niezależności C.2 od C.1:** uruchom konfigurację z wyłączonym modułem C.1 i włączonym C.2 — zweryfikuj, że pełna funkcjonalność C.2 (ewidencja, oznaczanie PII, zapis celu + ID zewnętrznego rejestru czynności, wykaz braków, filtry, CSV) działa bez błędów i nie wymaga rejestrów C.1.
- **SO-C2.4 (Oznaczanie danych osobowych z metadanych i ręcznie + wykaz braków):**
  1. Oznacz zbiór danych w katalogu jako zawierający dane osobowe (`contains_personal_data = true`). Uruchom zadanie ML na tym zbiorze bez podania celu/czynności — zweryfikuj, że zadanie zostało **automatycznie** oznaczone jako wykorzystujące dane osobowe (źródło: metadane zbioru) i pojawiło się w **wykazie zadań z brakami**.
  2. Uruchom drugie zadanie na zbiorze bez flagi PII, a następnie oznacz je **ręcznie** jako wykorzystujące dane osobowe jako uprawniony użytkownik (oraz sprawdź odmowę dla użytkownika nieuprawnionego) — zweryfikuj pojawienie się zadania w wykazie braków (źródło: ręczne).
  3. Dla zadania 1 uzupełnij sam cel (bez czynności) — zadanie nadal pozostaje w wykazie braków; po uzupełnieniu czynności (wewnętrznej lub zewnętrznej) znika z wykazu braków. Dla zadania 2 sprawdź odwrotną kolejność (sama czynność bez celu → nadal w wykazie braków; po dodaniu celu → znika).
- **SO-C2.5 (Filtrowanie wielokryterialne i eksport CSV z uprawnieniami):**
  1. Przygotuj zadania wykonane przez co najmniej 2 konta, w 2 różnych przedziałach czasowych, na 2 różnych zbiorach danych i 2 różnych wersjach modelu.
  2. Przetestuj każdy z 4 filtrów pojedynczo oraz łącznie: **okres**, **konto inicjujące**, **zbiór danych**, **wersja modelu** — zweryfikuj precyzję wyników.
  3. Wyeksportuj przefiltrowany zestaw do CSV: zweryfikuj, że plik zawiera dokładnie wiersze spełniające filtry wraz ze wszystkimi wymaganymi polami C.2 (w tym zbiory + wersje, model + wersja, PII, cel, odwołanie do czynności).
  4. Powtórz przeglądanie i eksport jako użytkownik bez uprawnień do ewidencji / z innej organizacji — zweryfikuj odmowę dostępu / izolację danych oraz wpis w `audit_log` po udanym eksporcie.

### Scenariusze dla widoku drzewiastego Zdarzeń (`rozmowa → pytania → wywołania`)

- **SO-EV.1 (Pełne drzewo rozmowy wieloturowej w Czacie — zarówno przez flow, jak i direct model):**
  1. Uruchom rozmowę w Czacie (oraz osobną rozmowę w Project Studio) i zadaj 3 kolejne pytania: jedno na direct model (bez flow), jedno z użyciem narzędzia (tool call) i jedno z użyciem agenta/pod-kroku.
  2. Otwórz ekran **Zdarzenia** w trybie drzewiastym: zweryfikuj, że wszystkie 3 pytania są zgrupowane pod **jednym węzłem rozmowy** z czytelnym tytułem, pod spodem widoczne są 3 zwijane węzły **pytań** z podglądem treści pytania i czasem całkowitym, a rozwinięcie pytania pokazuje hierarchię **wywołań** (LLM, narzędzia, kroki flow, pod-agenty) z poprawnymi czasami TTFT/decode i możliwością podglądu `step_io`.
- **SO-EV.2 (Bezpieczeństwo, paginacja i przejście do Ewidencji C.2):**
  1. Zweryfikuj, że użytkownik z `events.read` (bez `events.read_all`) widzi w drzewie wyłącznie własne rozmowy (w tym wykonane jego kluczem API), a rozwijanie cudzego `session_id`/`run_id` zwraca `NotFound`.
  2. Zweryfikuj, że dla rozmowy z >200 zdarzeniami surowymi paginacja rozmów/pytań nie rozrywa rozmowy na fragmenty, a zapytanie wykorzystuje indeks `session_id`.
  3. Kliknij link z pytania/wywołania do powiązanego rekordu w Ewidencji zadań ML (C.2) i w drugą stronę (dla uprawnionego użytkownika).
