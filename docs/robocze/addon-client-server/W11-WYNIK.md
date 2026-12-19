# W11 - Core: synchronizacja tożsamości i uprawnień (wynik)

Zakres: wiersz W11 tabeli §10 w SPEC. Oba błędy okazały się prawdziwe i zostały odtworzone testem
idącym przez prawdziwą ścieżkę (ledger nadawcy, inbox odbiorcy, drain, `maintenance_tick`), zanim
powstała poprawka. Runda 2 (§4) i runda 3 (§5) zamykają pozostałe drogi, którymi odebrany dostęp mógł
wrócić albo działać dalej. Bez zmian formatu na łączu, dwie migracje (236 i 237), bez commitów.

## 1. Co było źle

### (a) Awaria tego węzła kończyła operację konfliktem

Gałęzie drenu dla wierszy rdzenia, KV i plików oddawały każdy błąd do `classify_inbox_failure`,
a ta wszystko poza `DeferredOrdering` zapisywała jako konflikt. Konflikt jest stanem końcowym, więc
zajęta baza, pełny dysk albo błąd zapisu pliku oznaczały utratę zmiany na tym węźle. Magazyny SQL
addonów miały już na to osobną drogę (W2), reszta nie.

Odtworzenie: `an_outage_of_this_node_keeps_core_kv_and_file_operations_waiting`. Baza odbiorcy jest
w trybie `query_only`, a miejsce na fragment pliku zajęte. Przed poprawką pierwszy dren zapisywał
`conflicted: true`, `conflict_message: "attempt to write a readonly database"`.

### (b) Starsze dodanie cofało nowsze usunięcie

`GroupMember`, `OrgMembership`, `UserIdentityKey` i `NodeUserAssignment` nie brały udziału
w porządku "ostatni zapis wygrywa" (komentarz w kodzie twierdził, że są tylko dopisywane). Dodanie
czekające na wiersz użytkownika, grupy, roli albo węzła stosowało się po usunięciu, które w
międzyczasie przeszło jako pusta operacja, i osoba zostawała w grupie. To samo działo się między
dwoma autorami, zależnie tylko od kolejności dostarczenia.

Odtworzenie: `a_newer_membership_or_key_change_wins_in_every_arrival_order`. Sześć przypadków (cztery
rodzaje, usunięcie albo ponowne dodanie jako ostatni zapis), każdy z trzema zapisami od dwóch
autorów, we wszystkich 6 kolejnościach i z brakującymi wierszami dostarczonymi w każdym z 4 miejsc:
144 przebiegi. Przed poprawką 60 kończyło się złym stanem.

Po drodze znalezione dwie rzeczy, bez których porządek byłby nadal dziurawy:
- `reseed_core_state_from_current_rows` nadawał członkostwu w organizacji inny `resource_id`
  (kompozyt) niż zwykły zapis (`org:user`), czyli jeden wiersz miał dwa niezależne znaczniki wersji;
- ten sam reseed i migawka baseline powtarzały zakończone przypisanie węzła (`valid_until`) jako
  aktywne, bo `Insert` oznacza "aktywne".

## 2. Co zmieniono i dlaczego tak

### (a) Operacja czeka, a wstrzymany jest tylko niedziałający kawałek magazynu

- Klasyfikacja "awaria czy błąd trwały" to istniejące `addon::storage_sql::store_outage`. `sql_error`
  używa go teraz i zwraca nowe `SyncLedgerError::StoreBusy` / `StoreFailing`; `store_error` robi to
  samo dla funkcji zwracających `anyhow` (szuka błędu SQLite w łańcuchu przyczyn).
- Transakcje zapisu rdzenia i KV zaczynają się od `BEGIN IMMEDIATE`. Odmowa blokady przychodzi na
  wejściu, zanim ruszy kod rodzaju, a błąd `COMMIT` też jest klasyfikowany. Transakcja cofa się
  w całości, więc po nieudanej próbie nic nie zostaje.
- Pliki: każdy błąd dysku to awaria węzła (ścieżki powstają ze sprawdzonego skrótu). Zła suma, zły
  rozmiar i niemożliwy identyfikator instancji nadal są konfliktem. Niedokończony plik tymczasowy
  jest usuwany na każdej drodze wyjścia (`PartialFile`), wcześniej zostawał po błędzie zapisu.
- Mechanizm wstrzymywania z W2 został uogólniony, nie skopiowany: `InboxStore` to baza addonu, jedna
  tabela rdzenia albo magazyn plików. Wstrzymane wpisy nie zajmują ograniczonego okna listy, a tick
  utrzymania próbuje każdy wstrzymany magazyn jedną, najstarszą operacją.
- Tabele są wstrzymywane osobno, bo pełny dysk odmawia tej, która rośnie, a inne nadal przyjmuje.
  Wyjątkiem jest zajęta baza: blokada jest jedna, a każda odmowa trwa pełne 5 s `busy_timeout` na
  pętli zdarzeń mesh. Pierwsza odmowa wstrzymuje więc wszystkie czekające tabele rdzenia i dren pyta
  o blokadę raz.
- Awaria nie zużywa żadnego licznika prób. Operacja rdzenia czekająca na brakujący wiersz też go nie
  zużywa, dopóki jakakolwiek tabela rdzenia jest wstrzymana, bo ten wiersz może być wśród czekających.
- Trzy prawie identyczne gałęzie drenu (pliki, rdzeń, KV) są teraz jedną.

### (b) Znacznik wersji zamiast pilnowania kolejności

Cztery rodzaje weszły do `is_lww_tracked`. Lokalne zapisy stemplowały je już wcześniej w
`core_resource_versions`, brakowało tylko sprawdzenia po stronie odbiorcy. Usunięcie zostawia
znacznik, więc starsze dodanie, kiedykolwiek przestanie czekać, jest rozpoznane jako nieaktualne
i schodzi z kolejki bez skutku.

Dlaczego nie kolejność: wstrzymywanie późniejszych operacji za czekającą działa w obrębie jednego
autora i jednego węzła, nie rozstrzyga pary od dwóch autorów i opóźnia odebranie uprawnień. Znacznik
daje ten sam stan końcowy przy każdej kolejności i nie każe niczemu czekać.

- Klucz znacznika dla trzech rodzajów o kluczu złożonym powstaje z pól operacji, nie z przysłanego
  `resource_id`. Dzięki temu członkostwo powtórzone przez starszy węzeł pod kompozytem trafia na ten
  sam znacznik. Reseed używa już postaci `org:user`.
- Powtórzenie klucza tożsamości przez węzeł spoza listy operatorów nadal jest ignorowane i nie
  stempluje wersji. Inaczej świeży czas takiego powtórzenia odrzuciłby nieco starsze unieważnienie
  wydane przez operatora.
- Reseed i migawka baseline pomijają zakończone przypisania (tak jak już pomijały odwołane
  udostępnienia).
- Import baseline kasuje stare znaczniki tych czterech rodzajów w tej samej transakcji. Usunięcie ze
  świata porzuconego przez dołączający węzeł, zrobione zegarem spieszącym się wobec dawcy,
  blokowałoby nowe dodanie u dawcy. Wiersze, które zostały, stempluje od nowa reseed.

## 3. W2 bez regresji

- Okno listy: wstrzymane i odłożone wpisy są poza nim. Test z oknem 3 i sześcioma czekającymi
  operacjami przed zapisem addonu stosuje ten zapis w pierwszym drenie.
- Koniec drenu: postępem jest nowe wstrzymanie, zwolnienie albo zdjęcie wpisu. Ponowna odmowa już
  wstrzymanego magazynu nie jest.
- `PermissionChecker`: odświeżany jak dotąd, po zwolnieniu blokady zapisu i raz na dren. Odrzucone
  starsze dodanie zwraca 0 wierszy i nie wywołuje odświeżenia.

## 4. Runda 2: inne drogi powrotu odebranego dostępu

Numery z briefu. Każdy punkt sprawdzony w kodzie przed zmianą; błędne okazało się tylko założenie #14.

| # | Co było źle | Co jest teraz |
|---|---|---|
| 1, 5 | Dołączający węzeł zostawiał dostęp, który dawca już odebrał, i reseed rozsyłał go jako nowy. | `end_what_the_donor_removed` kończy w transakcji importu wiersze pięciu rodzajów, których rodziców dawca zna, a których nie podaje. Wiersz podany jako aktywny staje się aktywny (`valid_until = NULL`). |
| 3 | Każdy start dawał każdemu aktywnemu kontu brakujące członkostwo, także usunięte przez administratora. | Uzupełnienie robi raz migracja 236 i pomija konta z zapisanym usunięciem. Konto SSO dostaje członkostwo razem z kontem, zapisem replikowanym. Domyślny admin dostaje je tylko przy utworzeniu konta. |
| 4 | Odwołanie wiersza, którego jeszcze nie ma, czekało i mogło skończyć konfliktem, a starsze nadanie wchodziło później. | Odwołanie klucza, przypisania i udostępnienia zapisuje od razu swoją wersję, więc starsze nadanie jest odrzucane. Kontrola operatora zostaje pierwsza. Wpisy otwarte ponownie na końcu drenu dostają od razu następną rundę. |
| 6 | Lokalny zapis mógł dostać znacznik niższy niż zapisany (zegar innego węzła do przodu, CLI bez sync). | `stamp_local_write` nadaje znacznik ściśle powyżej zapisanego, w tej samej transakcji; capture niesie ten sam. Obejmuje też flagę operatora i współdzielone sekrety. |
| 7 | Odebranie uprawnień z innego węzła nie czyściło pamięci podręcznych. | Po zwolnieniu blokady czyszczone są `PermissionMatrix` i cache bramek, a epoka uprawnień sync rośnie w transakcji zapisu. Tak samo po imporcie baseline. |
| 8 | Usunięcie konta zostawiało członkostwa, a reseed podpisywał zapis nieistniejącym kontem i cofał się w całości. | Członkostwa znikają w tej samej transakcji, z replikacją. Reseed nie podaje autora. |
| 10 | Błędy SQLite zamieniane na tekst albo ignorowane. | Typ zachowany w `org_structure/replication.rs`, `provider_accounts/repository.rs`, `tentavm/access.rs`; błędy sprzątania przy odinstalowaniu addonu przerywają operację. |
| 11 | Każdy błąd odczytu fragmentu pliku znaczył "jeszcze nie dotarł". | Tylko `NotFound`. Reszta to awaria węzła. |
| 12 | Błąd ledgera w środku drenu pomijał odświeżenie uprawnień już zastosowanych zmian. | `run_drain_effects` działa przy każdym wyjściu, a efekt jest zapamiętany przed oznaczeniem wpisu jako zastosowany. |
| (b) | `SyncExplicitShare`, `FlowModelBinding` i `FlowVersion` były poza porządkiem wersji. | Są w `is_lww_tracked`. Import konfiguracji replikuje teraz powiązanie modelu. Odrzucone usunięcie wiersza fabrycznego nie zajmuje miejsca w porządku. |

Decyzje do oceny:
- Kończenie dostępu działa **przed** scalaniem kont. Jeśli dołączający węzeł ma pod tym samym adresem
  e-mail własne konto, jego grupy, przypisania i udostępnienia przechodzą na konto dawcy, tak jak
  dotychczas. Członkostwo w organizacji i klucze nie przechodzą, obowiązują te od dawcy.
- Epokę podnoszą członkostwa, przypisania i udostępnienia. Replikowane `SyncResourceAcl`, `SyncPolicy`
  i profile nadal jej nie podnoszą: ACL jest dużo, a każda zmiana epoki uruchamia ponowny przegląd.

## 5. Runda 3

Numery z recenzji rundy 2. Wszystkie zarzuty z listy potwierdziły się w kodzie.

| # | Co było źle | Co jest teraz |
|---|---|---|
| 12 | Migracja 236 dawała członkostwo także nieczynnym kontom, w tym rolę administratora organizacji. | Tylko czynnym. Konto aktywowane później dostaje pierwsze członkostwo przy aktywacji, chyba że ma albo miało już jakieś. Nieczynne konto nie liczy się jako administrator organizacji. |
| 4 | Sprzeczna zmiana klucza (czas odwołania bez stanu "odwołany") dawała różny wynik zależnie od kolejności. | Odwołaniem jest tylko zmiana ze stanem `revoked`. Sprzeczna jest odrzucana tak samo, gdy wiersz jest i gdy go nie ma. |
| 3 | Zapis bez uruchomionej synchronizacji miał w bazie węzeł `bootstrap`, a na łączu prawdziwy. | Znacznik bierze identyfikator instalacji z bazy. Zapisy sprzed nadania identyfikatora dostają go przy pierwszym starcie. Wersja, dziennik i podpisana operacja mają ten sam znacznik. |
| 5 | Nowsza zmiana powiązania modelu nie przywracała go po starszym usunięciu i kończyła konfliktem. | Pełna zmiana działa jak dodanie. |
| 10 | Dren przerwany błędem zostawiał potwierdzone zmiany do następnego ruchu albo restartu. | Zaległy dren przejmuje tick utrzymania, także po częściowym otwarciu wpisów. Jedna próba na tick. |
| 1 | Koniec przypisania, dezaktywacja i zmiana flagi administratora czyściły cele wysyłki tylko domyślnej organizacji. | Epoka rośnie w każdej organizacji, lokalnie i po replikacji. Zmiana samego opisu konta jej nie rusza. |
| 9 | Udostępnienie z usuniętej organizacji dawcy stawało się udostępnieniem jego czynnej organizacji. | Import i uzgadnianie biorą tylko udostępnienia czynnej organizacji. |
| 2 | Otwarty panel trzymał uprawnienia z chwili połączenia, także brak członkostwa. | Jeden `SessionOrgContext` na połączenie, ważny dla jednej generacji `PermissionMatrix`. Korzystają z niego żądania, strumienie, sesja UI addonów i bramka współpracy. Bez zmian koszt żądania to jeden odczyt atomowy. |
| 11 | Utworzenie konta z panelu to były trzy transakcje i błąd zostawiał konto bez praw. | Rola sprawdzona najpierw, potem konto, rola, członkostwo i grupy w jednej transakcji. Nieznana grupa też cofa całość, wcześniej była pomijana po cichu. |
| dokumenty | Dokument prawny trzymał członkostwo autora i wywracał import baseline. | Migracja 237: autor jest zwykłym tekstem, bez klucza obcego. Wyjątek dla autora przy usuwaniu konta zniknął. |

Decyzje do oceny:
- Otwarty strumień (na przykład kamera albo lidar) kończy się błędem `StreamCancelled`, gdy osoba traci którekolwiek
  z praw, które miała przy otwarciu, albo organizację. Sprawdzenie jest przy następnej porcji danych, nie
  w chwili odebrania prawa.
- Połączenie zostaje w swojej organizacji, dopóki osoba do niej należy, także gdy przybędzie starsze
  członkostwo.
- Zmiana konta z panelu zapisuje teraz najpierw rolę, bo z niej wynika pierwsze członkostwo przy aktywacji.
- Migracja 237 przepisuje tabelę `legal_documents`. Porównuje wiersze przed podmianą, sprawdza klucze obce
  obu powiązanych tabel i przy każdej różnicy cofa się w całości. Tabela nie miała wyzwalaczy ani łańcucha
  skrótów, jej indeks jest odtworzony.

Sześć nowych rodzajów z głównej gałęzi (`SttCorrection`, `TtsReadingRule`, cztery `Document*`) sprawdziłem:
zapisy lokalne idą przez `stamp_local_write`, rodzaje są w `is_lww_tracked`, błędy SQLite zachowują typ. Bez
zmian.

## 6. Znane ograniczenia

Błędy, których nie naprawialiśmy, są opisane w `SYNC-FINDINGS.md`. Użytkownik może zauważyć, że:
- po przyłączeniu węzła do innej sieci jego dotychczasowy administrator może stracić dostęp;
- dwa węzły, które niezależnie powiązały ten sam model, zostają przy różnych powiązaniach;
- zmiana powiązania wbudowanego wyszukiwania RAG znika na węźle po jego restarcie;
- nieudane przyłączenie wygląda w panelu na trwające, dopóki nie sparuje się węzłów ponownie;
- węzły ze starszą wersją pracują dalej i do aktualizacji same mają opisane tu błędy. Konto SSO utworzone
  na takim węźle przychodzi bez członkostwa.

Konflikty zapisane przed poprawką nie są odzyskiwane, a usunięcie zastosowane przez starszą wersję nie
zostawiło znacznika, więc dodanie czekające w chwili aktualizacji nadal się zastosuje. Utrata zasilania może
zostawić uszkodzony fragment pliku; manifest kończy się wtedy konfliktem sumy.

### #14: starsze węzły NIE są odrzucane

Założenie briefu się nie potwierdziło. `SCHEMA_VERSION` (35, w v0.6.0-beta 33) jest porównywane tylko
w dwóch miejscach: w `net/iroh/handler.rs::decode_envelope_and_body`, do którego nie prowadzi żadne
wywołanie, i na WebSocket panelu (`api/dashboard/ws_binary.rs`). Ścieżka mesh
(`mesh/ufp2/codec.rs::decode_incoming`) sprawdza tylko `FRAME_PROTOCOL_VERSION = 2`, taki sam w
v0.6.0-beta, jak i nazwy ALPN. Ograniczenia dotyczące starszych węzłów zostają więc w mocy, a zdanie
w CLAUDE.md "old/new binaries reject each other on handshake" nie jest dziś prawdą dla mesh. To osobna
decyzja: albo egzekwować wersję, albo poprawić zdanie.

## 7. Proponowane zdanie do CLAUDE.md, "Sync"

> A core, KV or file operation that fails on this node's own state (lock, disk, memory -
> `SyncLedgerError::StoreBusy` / `StoreFailing`) is never a conflict: its `InboxStore` (one core
> table, a file store, an addon database) is held out of the drain window and tried with one
> operation per maintenance tick; keep the `rusqlite::Error` in the chain, or the failure cannot be
> told from a refused row. Every replicated kind whose rows can be removed or revoked belongs in
> `is_lww_tracked`, under the version id its local writes stamp (`version_resource_id`), and in the
> baseline's `forget_membership_removals`; a revocation never waits for its row. Every local write is
> stamped by `stamp_local_write`, above the stored version and under this node's own id. An account gets
> its first membership once, when it is created or first activated, through a captured write - never from
> a seed that runs on every start. A change that is not scoped to an organization (account, node
> assignment) bumps the sync epoch of every organization. An open connection reads its organization only
> through `SessionOrgContext`, never from a copy of its own.

## 8. Pliki

- `tentaflow-core/src/sync/runtime.rs`, `sync/runtime/retention.rs`
- `tentaflow-core/src/sync/ledger/{types.rs,fjall_store.rs,mod.rs}`
- `tentaflow-core/src/sync/core_materializer.rs`, `sync/tentavm_registry.rs`, `sync/resource_id.rs`
- `tentaflow-core/src/sync/core_baseline.rs`, `sync/core_baseline/tests.rs`
- `tentaflow-core/src/db/{repository.rs,seed.rs,migrations.rs}` (migracje 236 i 237), `sync/hlc.rs`
- `tentaflow-core/src/services/org/repo.rs`, `services/org_structure/replication.rs`,
  `services/config_bundle/mod.rs`, `provider_accounts/repository.rs`, `tentavm/access.rs`
- runda 3: `tentaflow-core/src/services/rbac/{middleware.rs,mod.rs}`, `api/dashboard/ws_binary.rs`,
  `addon/ui_session.rs`, `addon/host_functions/ui.rs`, `dispatch/handlers.rs`, `db/legal_documents.rs`,
  `tentaflow-core/tests/{e2e_smoke_cbor_test.rs,addon_dotnet_e2e.rs}`

## 9. Polecenia i wyniki

Wszystkie przez kolejkę `build-queue.py`, `./scripts/build.sh ... -j 4`.

### Runda 3 (stan końcowy, na połączonym drzewie)

| Polecenie | Wynik |
|---|---|
| 18 testów rundy 3 przed implementacją | 2 passed, 16 failed; drabina migracji tylko przez numer |
| te same po implementacji | 18 passed, 0 failed |
| 35 mutacji zabezpieczeń, po jednej na przebieg | w każdym przebiegu co najmniej jeden test czerwony |
| `test -p tentaflow-core --lib -- sync::` (osobny proces) | 456 passed, 0 failed, 0 ignored (2406 odfiltrowanych), 2513 s |
| `test ... -- addon:: dispatch:: collab:: db:: api::dashboard:: services:: provider_accounts:: tentavm:: auth:: --skip sync:: --skip bus::`, pierwszy przebieg | 1127 passed, 4 failed, 1 ignored, 1588 s |
| to samo po poprawce jednego testu | 1129 passed, 2 failed, 1 ignored, 1585 s |
| `check -p tentaflow --all-targets` | bez błędów |
| `check -p tentaflow-core --tests` | bez błędów, po poprawce dwóch plików testów integracyjnych |

Czerwone testy:
- `services::catalog::provider::tests::every_seeded_node_type_has_modality_decision`: czerwony w obu
  przebiegach, bez naszych zmian też. Blok `rag_subqueries` jest w zatwierdzonym seedzie, a nie ma go w
  `provider.rs`, którego nie zmienialiśmy.
- `services::camera_ingest::local::tests::v4l2_rejects_non_device_path`: czerwony w obu przebiegach, bez
  naszych zmian też. Poza Linuksem funkcja odmawia wcześniej, z innego powodu niż oczekuje test.
- `addon::host_functions::oauth::tests::test_oauth_get_token_global_mode_uses_null_user`: czerwony tylko w
  pierwszym przebiegu, osobno i w drugim zielony. Klucz zależy od `HOME`, który zmienia inny test z
  zatwierdzonego kodu. Plików OAuth nie zmienialiśmy.
- `db::repository::org_membership_lifecycle_tests::a_local_write_is_stamped_above_the_stored_version`:
  nasz test, czerwony w pierwszym przebiegu. Zakładał, że w procesie nikt nie uruchomił synchronizacji, a
  robi to inny test. Sprawdza teraz, że znacznik nie ma węzła zastępczego; dokładny identyfikator
  sprawdza `an_offline_write_has_one_stamp_everywhere`. Zmiana dotyczy tylko testu i powstała po
  przebiegu `sync::`.

Wnioski o kodzie bez naszych zmian pochodzą z porównania z `git show HEAD:`, nie z osobnego przebiegu.

Dwie mutacje najpierw przeżyły (epoka przy usunięciu konta, filtr udostępnień w samym imporcie). Testy
zostały wzmocnione i wtedy były czerwone. Po mutacjach pliki przywrócono i sprawdzono sumą SHA.

Testy integracyjne `e2e_smoke_cbor_test` i `addon_dotnet_e2e` nie kompilowały się z dwóch powodów: pole
`action_id` usunięte z `UiCallStamp` przez inną pracę w tym drzewie i typ organizacji sesji zmieniony
tutaj. Oba są poprawione i skompilowane, nie uruchomione.

Nowe testy: `v237_keeps_legal_documents_and_frees_the_membership_of_their_author`,
`an_account_or_assignment_change_moves_the_epoch_of_every_organization`,
`an_account_is_created_with_its_rights_or_not_at_all`, `an_offline_write_has_one_stamp_everywhere`,
`an_open_connection_follows_memberships_and_roles` (prawdziwe połączenie WebSocket panelu). Pozostałe
przypadki dołączone do testów z rundy 2.

### Runda 2

| Polecenie | Wynik |
|---|---|
| 13 testów rundy 2 przed implementacją | 0 passed, 13 failed, każdy z oczekiwanego powodu |
| te same, `sync::core_baseline` i drabina migracji po implementacji | 69 passed, 0 failed |
| 47 mutacji zabezpieczeń, po jednej na przebieg | w każdym przebiegu co najmniej jeden test czerwony |
| `test -p tentaflow-core --lib -- sync::` (osobny proces) | 450 passed, 0 failed, 0 ignored (2317 odfiltrowanych), 2407 s |
| `test ... -- db:: services::org provider_accounts:: tentavm:: services::config_bundle auth:: sla:: services::rbac services::policy reseed services::legal --skip bus:: --skip sync::` | 151 passed, 0 failed |
| `test ... -- dispatch::handlers:: dispatch::ui_channel:: services::catalog:: --skip bus::` | 50 passed, 1 failed (poniżej) |
| `check -p tentaflow --all-targets` | bez błędów |
| `check -p tentaflow-cli --all-targets` | 2 błędy kompilacji (poniżej) |

Dwie czerwone rzeczy są starsze niż W11 i leżą w plikach, których nikt w tym drzewie nie zmieniał:
- `services::catalog::provider::tests::every_seeded_node_type_has_modality_decision`: typ bloku
  `rag_subqueries` jest w zatwierdzonym seedzie, a nie ma go na listach w `provider.rs`.
- `tentaflow-cli` nie kompiluje się: `commands/audit.rs:54` woła nieistniejące `Db::lock`, a
  `commands/policy.rs:478` pomija pola `gate_id` i `org_id`. Zapisy z CLI (#6) sprawdza więc tylko test
  funkcji, których CLI używa, bez uruchomionego sync.

Trzy mutacje najpierw przeżyły (zapamiętanie efektu przed oznaczeniem wpisu, błąd odczytu pliku
docelowego, klucz wersji udostępnienia); testy zostały wzmocnione i wtedy wszystkie trzy były
czerwone. Po mutacjach 15 plików przywrócono i sprawdzono sumą SHA-256.

Nowe testy: `adoption_ends_what_the_donor_no_longer_grants`,
`a_removed_membership_stays_removed_across_a_restart`,
`a_deleted_account_leaves_no_membership_and_no_reseed_fails_on_one`,
`a_local_write_is_stamped_above_the_stored_version`,
`v236_gives_accounts_without_a_membership_one_unless_it_was_removed`,
`a_revocation_of_an_unknown_row_refuses_the_older_grant`,
`an_entry_given_new_tries_is_drained_without_new_traffic`,
`a_replicated_revocation_takes_effect_in_memory`, `a_drain_that_fails_still_refreshes_what_it_applied`,
`an_unreadable_chunk_is_an_outage_and_not_a_missing_one`, `an_imported_binding_is_captured_and_versioned`.
Rozszerzone: `a_newer_membership_or_key_change_wins_in_every_arrival_order` (9 rodzajów zapisów, 216
przebiegów), `a_table_the_disk_does_not_take_holds_up_only_itself`,
`an_outage_behind_a_storage_helper_stays_an_outage`, `a_baseline_starts_the_order_of_memberships_over`,
`operations_from_before_v221_arrive_rewired_for_tentagraf`.

### Runda 1

| Polecenie | Wynik |
|---|---|
| `test -p tentaflow-core --lib -- an_outage_of_this_node... a_newer_membership...` przed poprawką | 0 passed, 2 failed (konflikt "readonly database"; 60 złych stanów ze 144) |
| te dwa oraz sześć pozostałych nowych i rozszerzonych testów, po poprawce | 8 passed, 0 failed |
| 21 mutacji zabezpieczeń, po jednej na przebieg | w każdym przebiegu co najmniej jeden test czerwony |
| `test -p tentaflow-core --lib -- sync::` (osobny proces) | 444 passed, 0 failed, 0 ignored (2305 odfiltrowanych), 2377 s |
| `test -p tentaflow-core --lib -- sla:: reseed services::org:: node_user_assignment group_member` | 17 passed, 0 failed |
| `check -p tentaflow --all-targets` | bez błędów |

Mutacje były wkompilowane pod jednym przełącznikiem środowiska (przebieg bez mutacji: 8 passed),
potem pliki przywrócone i sprawdzone sumą SHA-256. Objęły: klasyfikację awarii SQLite i szukanie jej
w łańcuchu `anyhow`, `BEGIN IMMEDIATE`, klasyfikację błędów plików i katalogu addonu, odmowę złej
instancji, usuwanie pliku tymczasowego, wstrzymanie wszystkich tabel i zaprzestanie prób po zajętej
bazie, pomijanie wstrzymanych wpisów, licznik odroczeń, każdy z czterech rodzajów na liście LWW, klucz
znacznika z pól, niestemplowanie powtórzenia bez uprawnień, kasowanie znaczników przy imporcie, dwa
filtry zakończonych przypisań i identyfikator w reseedzie. Po mutacjach zmieniła się jeszcze jedna
rzecz: `hold_core_tables` pomija tabele już wstrzymane i nie kopiuje nazw wszystkich wpisów; pełny
przebieg `sync::` jest z tą zmianą.

Nowe testy: `an_outage_of_this_node_keeps_core_kv_and_file_operations_waiting`,
`a_table_the_disk_does_not_take_holds_up_only_itself`, `a_locked_core_database_is_asked_once_per_drain`,
`a_newer_membership_or_key_change_wins_in_every_arrival_order`,
`a_baseline_starts_the_order_of_memberships_over`, `an_outage_behind_a_storage_helper_stays_an_outage`.
Rozszerzone: `replicated_file_reaches_target_and_verifies`,
`user_identity_keys_are_written_only_by_operator_nodes`.
