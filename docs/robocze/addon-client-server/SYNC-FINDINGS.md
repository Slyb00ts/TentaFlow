# Synchronizacja rdzenia: znalezione i nienaprawione

Lista z pracy W11 (trzy rundy i dwie recenzje). Błędy są starsze niż W11, poza punktami 2 i 3: tam starszy
kod spotyka się z uzgadnianiem dostępu dodanym w W11. Ścieżki względem `tentaflow-core/src/`, numery linii z 2026-12-18.

## Dostęp i tożsamość

**1. Administrator może stracić dostęp po przyłączeniu węzła.**
Kiedy: węzeł przejmuje bazę dawcy, a administrator istnieje tylko na nim i ma ten sam e-mail co zwykłe
konto dawcy (zostaje z nim scalony i usunięty) albo jest to konto startowe, które ma ten sam identyfikator
w każdej instalacji (hasło, stan i rola przychodzą od dawcy).
Skutek: nikt na tym węźle może nie mieć działającego konta administratora.
Propozycja: przed zatwierdzeniem importu sprawdzić, czy zostaje czynne konto administratora, i odmówić,
jeśli nie.
Miejsce: `sync/core_baseline.rs:2005` (nadpisanie konta), `sync/core_baseline.rs:2336` (scalanie).

**2. Scalanie kont po e-mailu gubi przypisanie węzła albo udostępnienie.**
Kiedy: dołączający węzeł ma to samo przypisanie lub udostępnienie na koncie dawcy i na własnym
bliźniaku, a u dawcy jest ono zakończone.
Skutek: `UPDATE OR IGNORE` pomija wiersz, bo klucz jest zajęty przez zakończony, a usunięcie bliźniaka
kasuje aktywny. Osoba ma mniej praw, nie więcej.
Propozycja: zdecydować regułę scalania i obsłużyć zakończony wiersz docelowy wprost.
Miejsce: `sync/core_baseline.rs:2337`, `sync/core_baseline.rs:2376`.

**3. Migawka od dawcy ze starszą wersją przywraca zakończone przypisania.**
Kiedy: dawca działa na wersji sprzed W11. Jego migawka podaje też zakończone przypisania, bez pola, które
by je odróżniało.
Skutek: przypisanie zakończone na dołączającym węźle znowu jest aktywne.
Propozycja: najpierw aktualizować dawcę albo dodać do migawki `valid_until` i wersję.
Miejsce: `sync/core_baseline.rs:2266`.

**4. Migawka cofa usunięcie zrobione u dawcy w trakcie przyłączania (recenzja 1, #2).**
Naprawione 18.12.2026 (S3-8): migawka niesie wersje wierszy dawcy (`row_versions`), a dołączający podaje
zaimportowane wiersze dalej z tymi wersjami, nie ze świeżym czasem. Wiersz, który u dawcy nie ma wersji,
i migawka od dawcy ze starszą wersją dają świeży czas jak dotąd.
Stan 19.12.2026: zamknięte z tymi dwoma wyjątkami. Wiersz, który ostatnio zapisał inny węzeł, idzie przy
ponownym rozesłaniu tuż poniżej swojej wersji i pod identyfikatorem rozsyłającego. Przy rodzajach, których
nie ma w migawce, to rozjeżdża węzły, zob. punkt 21.
Miejsce: `sync/core_baseline.rs` (`take_over_row_versions`), `db/repository.rs` (`reseed_at_stored_versions`).

**5. Usunięcie rodzica nie zostawia śladu po dzieciach (recenzja 1, #9).**
Kiedy: węzeł, grupa lub konto znika, baza kaskadowo kasuje przypisania i członkostwa, a rodzic wraca pod
tym samym identyfikatorem (na przykład ponowne parowanie po wygaśnięciu zaufania).
Skutek: starsze dodanie dziecka, które nadal czeka w kolejce, stosuje się i przywraca dawne prawo.
Propozycja: zapisywać usunięcia dzieci albo trzymać przy rodzicu dolną granicę czasu.
Miejsce: `db/repository.rs:14629` (`delete_sync_node`), `mesh/pipeline.rs:3947`.

**6. Replikowana zmiana właściciela lub zaufania węzła nie odświeża celów wysyłki.**
Kiedy: operator zmienia `owner_user_id` albo stan zaufania węzła na innej maszynie. Lokalna zmiana podnosi
epokę uprawnień każdej organizacji, replikowana nie.
Skutek: operacje czekające w kolejce mogą jeszcze iść według starej listy celów, dopóki epoki nie ruszy
inna zmiana.
Propozycja: podnosić epokę także w materializatorze, ale tylko gdy te dwa pola naprawdę się zmieniły.
Miejsce: `sync/core_materializer.rs:492` (lista rodzajów podnoszących epokę).

## Przepływy i powiązania modeli

**7. Dwa węzły wiążą ten sam model i żaden nie przyjmuje wpisu drugiego (recenzja 2, #6).**
Kiedy: oba niezależnie utworzą powiązanie tego samego `model_pattern`, każde z własnym identyfikatorem.
Skutek: oba wpisy kończą trwałym konfliktem, węzły na stałe mają różne powiązania.
Propozycja: wyznaczać zwycięzcę po wersji w obrębie `model_pattern` i zapisać usunięcie przegranego. Zwykłe
`INSERT OR REPLACE` nie wystarczy, bo o wyniku decydowałaby kolejność dostarczenia.
Miejsce: `sync/core_materializer.rs:2472`, `db/repository.rs:8342`.

**8. Przyłączenie węzła rozsyła powiązania i historię, które dawca wcześniej usunął (recenzja 2, #7).**
Naprawione 18.12.2026 (S3-8): wersje z migawki obejmują też wiersze usunięte u dawcy, więc powiązanie
usunięte u dawcy znika przy imporcie, a historia przepływu idzie dalej z czasem powstania i przegrywa z
późniejszym przycięciem.
Od 19.12.2026 przepływ, powiązanie, grupa i wpis dostępu (`sync_resource_acl`) usunięte u dawcy znikają też
na dołączającym węźle, jeżeli ich wersja jest tam starsza od usunięcia. Usuwa je ta sama funkcja co
replikowane usunięcie. Od 20.12.2026 tak samo znika konto usunięte u dawcy, razem ze swoimi prawami (punkt 23).
Wiersz zmieniony na dołączającym później niż usunięcie zostaje z własną wersją i wraca do dawcy razem z
dziećmi, które dawca skasował tylko kaskadowo (punkt 24). Przepływ z historią uruchomień i grupa wskazana
jako domyślna grupa SSO zostają, bo trzyma je klucz obcy: ze starszą wersją, a bez własnej wersji tuż poniżej
usunięcia (punkt 25). Nie wygrywają więc u nikogo, kto zna usunięcie, a usunięcie zabiera je, gdy nic ich już
nie trzyma. Trzeci węzeł, który bierze migawkę tylko od tego węzła, dostaje taki wiersz jako żywy, dopóki nie
dotrze do niego usunięcie. Organizacja i rola usunięte u dawcy zostają na dołączającym węźle, ale nie wracają
do sieci: usunięcie organizacji jest stanem, roli nic nie usuwa.
Miejsce: `sync/core_baseline.rs` (`remove_what_the_donor_deleted`, `carry_what_went_with`,
`remove_an_account_the_donor_deleted`, `take_over_row_versions`), `sync/core_materializer.rs`
(`delete_replicated_row`).

**9. Każdy start nadpisuje powiązania przepływów RAG (recenzja 2, #8).**
Kiedy: administrator zmieni priorytet, przepływ albo usunie powiązanie wbudowanego wyszukiwania, a potem
węzeł zostanie uruchomiony ponownie.
Skutek: na tym węźle wracają wartości fabryczne, na innych zostaje zmiana administratora. Nie ma wpisu w
synchronizacji, więc różnica nie znika.
Propozycja: tworzyć powiązanie raz, pod stałym identyfikatorem, i szanować zapisaną wersję.
Miejsce: `db/seed.rs:1724`.

**10. Code Studio zapisuje historię przepływu poza synchronizacją (recenzja 2, #13).**
Kiedy: sesja przypina bieżącą wersję przepływu albo ktoś przywraca wersję fabryczną.
Skutek: wiersz zostaje lokalny, a po pełnym ponownym rozesłaniu danych trafia jednak do innych.
Propozycja: zdecydować, czy przypięcia są lokalne. Jeśli nie, zapisywać je wspólną funkcją z przechwyceniem.
Miejsce: `code_studio/tools.rs:3470`, `code_studio/tools.rs:3542`.

**11. `BusSchemaVersion` jest poza porządkiem "ostatni zapis wygrywa".**
Kiedy: spóźnione dodanie wersji schematu przychodzi po jej usunięciu albo stare usunięcie trafia na
odtworzony temat o tym samym numerze wersji.
Skutek: usunięta wersja wraca lub znika nowa.
Propozycja: porządek w obrębie wcielenia tematu i sprawdzanie `generation` także przy usuwaniu. TentaBus ma
osobnego właściciela.
Miejsce: `sync/core_materializer.rs:5795`.

## Działanie i zegary

**12. Nieudane przyłączenie zostaje w stanie "Importing".**
Kiedy: import cofa się z błędem. Dane są nietknięte, ale znacznik etapu został zapisany wcześniej.
Skutek: panel pokazuje trwające przyłączanie, start go nie wznawia, a ręczne czyszczenie odmawia. Pomaga
dopiero ponowne parowanie z tym samym dawcą. Komentarz przy wznawianiu twierdzi, że taki stan nie występuje.
Propozycja: po potwierdzonym cofnięciu wracać do stanu, z którego można wznowić.
Miejsce: `sync/core_baseline.rs:1243`, `sync/baseline_transport.rs:567`, `dispatch/mesh_write_handlers.rs:3225`.

**13. Synchronizacja może zatrzymać pętlę mesh do 5 s (recenzja 1, #13).**
Kiedy: inne połączenie trzyma blokadę zapisu bazy, a przychodzi paczka zmian.
Skutek: węzeł w tym czasie nie odpowiada na inne zdarzenia mesh.
Propozycja: stosować operacje w wątku blokującym, potwierdzenie wysyłać zaraz po trwałym zapisie kolejki.
Miejsce: `mesh/pipeline.rs:2980`, `sync/runtime.rs:2271`, `db/mod.rs:332`.

**14. Zegar na górnej granicy przestaje rosnąć.**
Kiedy: węzeł przyjmie operację z czasem `i64::MAX` i pełnym licznikiem. W normalnej pracy nie występuje,
wymaga uszkodzonego albo złośliwego zaufanego węzła.
Skutek: żaden późniejszy zapis tego wiersza nie może być nowszy.
Propozycja: odrzucać operacje z czasem niemożliwie odległym i odmówić zapisu bez następnika.
Miejsce: `sync/hlc.rs:130`.

**15. Ponowne rozesłanie danych nie stempluje flagi operatora.**
Naprawione 18.12.2026 (S3-8): flaga operatora idzie osobną operacją, z czasem jej ostatniej zmiany.
Stan 19.12.2026: zamknięte. Flagę ostatnio zmienioną na innym węźle rozesłanie podaje tuż poniżej jej wersji,
pod własnym identyfikatorem, tak jak wiersze w punkcie 21.
Miejsce: `db/repository.rs` (`reseed_core_state_from_current_rows`, `K::SyncNode`).

**16. Mesh nie sprawdza wersji protokołu.**
Kiedy: w sieci pracują węzły z różnymi wersjami. `SCHEMA_VERSION` porównuje tylko WebSocket panelu i
funkcja, której nikt nie woła.
Skutek: starszy węzeł pracuje dalej ze swoimi błędami, a zdanie w CLAUDE.md o odrzucaniu przy powitaniu
nie jest dla mesh prawdą.
Propozycja: egzekwować wersję przy powitaniu albo poprawić zdanie.
Miejsce: `mesh/ufp2/codec.rs:106`, `net/iroh/handler.rs:99`.

## Czerwone miejsca w zatwierdzonym kodzie

**17. `tentaflow-cli` się nie kompiluje.**
Kiedy: zawsze, na zatwierdzonym kodzie. `Db::lock` nie istnieje, a `ClaimContext` nie ma wypełnionych pól
`gate_id` i `org_id`.
Skutek: nie ma narzędzia wiersza poleceń, a zapisów bez uruchomionej synchronizacji nie da się sprawdzić
prawdziwym programem.
Propozycja: poprawić oba wywołania i dodać pakiet do sprawdzania w CI.
Miejsce: `tentaflow-cli/src/commands/audit.rs:54`, `tentaflow-cli/src/commands/policy.rs:478`.

**18. Czerwony test katalogu dla `rag_subqueries`.**
Naprawione 19.12.2026 (S3-8): blok jest na liście bloków, które przekazują dalej to, co dostały (obok
`rag_followup`). Raz woła model i podaje dalej tekst podzapytań.
Miejsce: `services/catalog/provider.rs` (`MODALITY_PASSTHROUGH_NODE_TYPES`).

**19. Test `v4l2_rejects_non_device_path` jest czerwony na macOS.**
Kiedy: zawsze poza Linuksem. Funkcja najpierw odmawia z powodu systemu, a test oczekuje odmowy z powodu
ścieżki.
Skutek: pełny przebieg testów na Macu nigdy nie jest zielony.
Propozycja: ograniczyć test do Linuksa.
Miejsce: `services/camera_ingest/local.rs:150`, `services/camera_ingest/local.rs:194`.

**20. Testy OAuth addonów zależą od katalogu domowego, który zmieniają inne testy.**
Kiedy: duży przebieg w jednym procesie. Klucz główny jest czytany z `HOME` osobno przy zapisie i odczycie,
a inny test zmienia `HOME` pomiędzy.
Skutek: losowo czerwony `test_oauth_get_token_*` ("bad key/tag"), osobno zawsze zielony. Poza tym testy
czytają klucz z prawdziwego katalogu danych użytkownika, a gdy go nie ma, tworzą go tam.
Propozycja: użyć `test_home_lock` i katalogu tymczasowego, jak w `addon/fs_sandbox.rs`.
Miejsce: `addon/host_functions/oauth.rs:579`, `addon/oauth_master_key.rs:86`.

## Uzgadnianie epok (przegląd S3-8, runda 3)

Oba punkty dotyczą węzłów, które już były w jednej sieci, a jeden z nich podniósł epokę (zmiana środowiska
tam i z powrotem). Po ponownym połączeniu węzeł z inną epoką bierze migawkę od nadawcy operacji. Punkt 21
wynika z rundy S3-8, błąd z punktu 22 występuje tak samo na `origin/main`. Żaden nie jest naprawiony.

**21. Po odbudowie ten sam alias modelu prowadzi na dwóch węzłach do dwóch modeli.**
Kiedy: A i C zmieniają cel tego samego aliasu na X i Y w tej samej milisekundzie, A ma większy identyfikator,
więc (t, 0, A) wygrywa z (t, 0, C). B dostaje X od A, A znika, zanim dotrze do C, a C nie zdążył wysłać Y do B.
B podnosi epokę i rozsyła stan od nowa. Alias, który zapisał A, ogłasza jako (t-1, 4294967295, B), choć u
siebie trzyma (t, 0, A). C przyjmuje epokę B, a aliasów nie ma w migawce, więc C rozsyła swoje Y z (t, 0, C).
Skutek: na C ogłoszenie B jest starsze od Y, na B Y jest starsze od X. B na stałe kieruje alias do X, C do Y,
ponowienie niczego nie zmienia. Tak samo może się rozjechać każdy rodzaj spoza migawki, który ostatnio zapisał
inny węzeł.
Propozycja: przy ponownym rozesłaniu podawać zapisaną wersję bez zmian, z identyfikatorem autora, a nie
nadawcy. Porównanie wymaga wersji ściśle większej, więc taka operacja nie wygra remisu z tym samym zapisem ani
z usunięciem przyniesionym przez migawkę, przed czym dziś chroni obniżenie. Trzeba sprawdzić, czy przyjęcie
operacji nie wymaga, żeby wersja nosiła identyfikator nadawcy. Druga droga: dodać takie rodzaje do migawki
razem z wersjami.
Miejsce: `db/repository.rs` (`reseed_at_stored_versions`), `sync/core_materializer.rs` (`incoming_hlc_wins`),
`sync/core_baseline.rs` (`BASELINE_TABLE_NAMES`).

**22. Przyjęcie epoki innego węzła kasuje potwierdzoną edycję przepływu.**
Kiedy: A i B mają przepływ F. Rozłączony A podnosi epokę jak w punkcie 21, F nie zmienia. Na B użytkownik
zapisuje nowy graf F i dostaje sukces, tylko B ma tę zmianę. Po połączeniu różnica epok każe B pobrać
migawkę A. Import wstawia wiersze dawcy z nadpisaniem po id bez porównania wersji, potem B przejmuje wersję A,
czyści partycje i dziennik, a odbudowa czyta już stary graf.
Skutek: edycja B znika bez śladu poza historią przepływu i żaden węzeł jej nie ogłosi. Samo nadpisanie
treści było przed S3-8; przejęcie wersji dawcy nie odróżnia pierwszego przyłączenia od uzgadniania epok w
istniejącej sieci.
Propozycja: przy imporcie pominąć wiersz dawcy, którego wersja jest starsza od lokalnej, i zostawić
lokalny z jego wersją (jak wiersze zatrzymane w `remove_what_the_donor_deleted`), tak żeby odbudowa ogłosiła
edycję. Albo przy uzgadnianiu epok najpierw wymienić niewysłane operacje, a migawkę brać dopiero potem.
Miejsce: `sync/core_baseline.rs` (`upsert_donor_rows`, `take_over_row_versions`), `sync/runtime.rs`
(różnica epok przy przyjmowaniu operacji, `adopt_donor_baseline_epoch`).

## Przyłączenie węzła po poprawce N3 (przegląd 20.12.2026)

Przegląd: `PRZEGLAD-S3-N3-SYNC.md` w katalogu planu lakehouse, kod z `e06018206`.

**23. Konto usunięte u dawcy trafia żywe na trzeci węzeł.**
Kiedy: A i B mają konto U z członkostwem, C go nie ma, B jest odłączony. A usuwa U (`delete_user_account`
zapisuje wersję usunięcia), zmienia środowisko i wraca. B bierze migawkę A: U w niej nie ma, jest wersja jego
usunięcia. Import kont nie usuwa, `end_what_the_donor_removed` pomija U, bo dawca go nie ma, pętla kont
lokalnych dopisuje U do organizacji dawcy (`attach_local_user_to_donor_org`), a `take_over_row_versions` daje
mu wersję usunięcia. C przyłącza się do B i dostaje U z `password_hash`, `is_active` i członkostwem, z wersją
równą usunięciu.
Skutek: usunięte konto loguje się na B i C. Ani powtórzone usunięcie, ani kolejna migawka z A tego nie cofną,
bo wersje są równe. Na `main` przed scaleniem S3 to samo konto wracało nawet do A.
Propozycja: po scalaniu po e-mailu usunąć albo wyłączyć konto, którego wersja u dawcy nie ma wiersza i jest
nowsza od lokalnej, razem z jego członkostwami, kluczami, przypisaniami i udostępnieniami, i nie dopisywać go
do organizacji dawcy. Konto zmienione tu później zostaje z własną wersją.
Miejsce: `sync/core_baseline.rs` (pętla kont lokalnych, `attach_local_user_to_donor_org`,
`remove_what_the_donor_deleted`, `take_over_row_versions`), `db/repository.rs` (`delete_user_account`).
Naprawione 20.12.2026 (gałąź `t3/sync-join-u1`): po scalaniu po e-mailu import sprawdza każde lokalne konto,
którego wersję migawka niesie bez wiersza (`remove_an_account_the_donor_deleted`). Konto starsze od usunięcia
znika tą samą ścieżką co replikowane usunięcie konta (`delete_replicated_row`, `UserAccount`), a przed nim jego
członkostwa, członkostwa w grupach, klucze tożsamości, przypisania do węzłów i udostępnienia. Nie trafia do
organizacji dawcy i nie dostaje wersji usunięcia. Konto scalone po e-mailu z kontem dawcy nie jest liczone jako
usunięte. Konto zmienione tu później niż usunięcie zostaje z własną wersją i wraca do dawcy, ale bez członkostwa w
organizacji i w grupach, także nadanego już po usunięciu: dawca mógł je odebrać, zanim usunął konto, a migawka tego
nie rozróżnia. Import odbiera je na wszystkich węzłach (`end_org_membership`, `end_members`, punkt 24) i nadaje je
ponownie administrator. Konto żywe dokładnie w wersji usunięcia zostawił import sprzed tej
zasady: liczy się jako usunięte (tak samo przepływ, grupa i wpis dostępu). Jeżeli węzeł miał aktywnego
administratora, a po imporcie nie ma żadnego, czy to przez usunięte konto, czy przez rolę zastąpioną zwykłą,
import jest odrzucany i węzeł zostaje taki, jaki był. Testy:
`an_account_the_donor_deleted_does_not_travel_on_with_the_next_baseline`,
`an_account_changed_after_the_donor_deleted_it_outlives_the_baseline`,
`an_account_that_outlived_its_deletion_comes_back_without_rights_on_every_node`,
`what_an_earlier_import_kept_at_the_version_of_its_deletion_goes`,
`a_baseline_that_takes_the_last_administrator_role_is_refused`.
Zostaje: konto, na które coś tu jeszcze wskazuje kluczem obcym, nie może zniknąć. Jest wyłączane, bez praw,
z wersją tuż poniżej usunięcia, i znika z następnym usunięciem albo migawką, gdy nic już na nie nie wskazuje.
Konta u dostawców tożsamości i stanowiska w strukturze organizacji usuniętego konta nie są w migawce, jak w
punkcie 21. Klucze API usuniętego konta zostają w bazie; brama odrzuca je, dopóki konta nie ma albo jest
wyłączone. Kontu zmienionemu tu później nie wracają do dawcy klucze, przypisania do węzłów ani udostępnienia.

**24. Wiersz zachowany jako nowszy wraca do dawcy bez dzieci, które dawca skasował kaskadowo.**
Kiedy: A i B mają przepływ F z powiązaniem K oraz grupę G z członkiem M, B jest odłączony. A usuwa F i G.
Zapisuje usunięcie tylko rodzica, a K, historia F i (G, M) znikają kaskadowo, choć ich wersje zostają u A.
B w tym czasie zmienia F i G. Po zmianie środowiska B bierze migawkę A. F i G zostają z wersją B, K i (G, M)
dostają wersje A. Odbudowa B oddaje A wiersze F i G, a K i (G, M) podaje z wersją równą albo niższą, więc A
je odrzuca.
Skutek: A ma F bez K i G bez M, B i węzły biorące migawkę od B mają K i M. Alias modelu kieruje różnie na
różnych węzłach, a M ma prawa grupy tylko na części węzłów. Rozjazd się nie zbiega. Jeżeli A zmienił K przed
usunięciem F, B kasuje K, choć F zostaje.
Propozycja: dzieci wiersza zachowanego jako nowszy, usunięte u dawcy tylko kaskadowo, zostawić i podać z
wersją podniesioną ponad wersję dawcy. Albo zapisywać w `delete_flow` i `delete_group` także usunięcie dzieci.
Test `a_row_changed_after_the_donor_deleted_it_outlives_the_baseline` ma porównywać u dawcy wszystkie wiersze
i historię, a nie tylko `rows[..3]`.
Miejsce: `sync/core_baseline.rs` (`remove_what_the_donor_deleted`, `take_over_row_versions`),
`db/repository.rs` (`delete_flow`, `delete_group`, `reseed_at_stored_versions`).
Naprawione 20.12.2026 (gałąź `t3/sync-join-u1`), pierwszym z dwóch sposobów: powiązania modeli przepływu, który
przetrwał usunięcie, zostają i wracają do dawcy z wersją tuż ponad tą, którą dawca ma bez wiersza, pod id tego
węzła (`carry_what_went_with`), o ile ich wersja tutaj nie jest starsza od wersji dawcy, czyli zniknęły u dawcy
tylko kaskadowo. Członkostwo w grupie jest prawem i od 22.12.2026 nie wraca wcale: grupa, która przetrwała
usunięcie, jest pusta na wszystkich węzłach, także bez członków dodanych już po usunięciu, i członków dodaje
ponownie administrator. Tak samo konto, które przetrwało usunięcie, nie należy do żadnej grupy. Członkostwo znika
kaskadowo z grupą na każdym węźle, do którego dotarło jej usunięcie, a jego wersja zostaje, więc węzeł nie odróżnia
takiego braku od odebrania. Każda próba odtworzenia zawodziła w jakiejś kolejności dostaw: podniesiona wersja
wygrywała z odebraniem na trzecim węźle ze spóźnionym zegarem, a niepodniesiona nie przywracała członka tam, gdzie
grupa zdążyła zniknąć. Import zapisuje więc odebranie zawsze tuż ponad ostatnią wersją znaną temu węzłowi albo dawcy
(`end_members`), także wtedy, gdy wersja jest własna i bez wiersza: tak samo wygląda własne nadanie, które zniknęło
z grupą. Odbudowa rozsyła każde członkostwo zakończone przez ten węzeł (`ended_memberships`). Historia
przepływu nie jest w migawce, więc zostaje i wychodzi tuż ponad wersją, którą ma tutaj. Drugi sposób odpadł:
zmienia lokalne usuwanie i zwykłą replikację (`delete_flow`, `delete_group`), nie pomaga danym, które już są w
sieci, a i tak potrzebuje podniesienia wersji, żeby dawca przyjął dzieci z powrotem. Dziecko, o którym dawca zapisał coś później, niż wie
ten węzeł, znika: dawca mógł je zmienić albo usunąć, a migawka tego nie rozróżnia. W wariancie, w którym A zmienił
powiązanie przed usunięciem przepływu, B je kasuje, a przepływ wraca do A bez niego, tak samo na obu węzłach. Testy:
`a_row_changed_after_the_donor_deleted_it_outlives_the_baseline` (porównuje u dawcy wszystkie wiersze),
`what_the_donor_wrote_later_about_a_child_goes_with_the_outliving_parent`,
`a_group_that_outlived_its_deletion_comes_back_empty_on_every_node` (trzy węzły, obie kolejności dostawy),
`a_grant_that_went_with_its_group_is_ended_above_itself`.
Zostaje: `delete_flow` i `delete_group` dalej zapisują usunięcie tylko rodzica, więc zwykła replikacja zachowuje
się jak dotąd. Dziecko zmienione u dawcy przed usunięciem rodzica znika, choć rodzic przetrwał. Wersja, z którą
powiązanie modelu wraca do dawcy, zostaje poniżej każdego późniejszego zapisu, gdy id tego węzła jest wyższe od id
autora wersji. Gdy jest niższe, bierze następny krok licznika (`just_above`) i może wygrać ze zmianą tego powiązania
na trzecim węźle, którego zegar się spóźniał. Członkostwo nadane na węźle, o którym w chwili importu nie wiedział
ani dawca, ani ten węzeł, idzie zwykłą replikacją, z jej znanym ograniczeniem opisanym wyżej. Drugi import, zanim
dawca dowiedział się o odebraniu, przesuwa jego wersję o krok, więc może wygrać z członkostwem nadanym w tym czasie na
węźle ze spóźnionym zegarem. Członek znika wtedy wszędzie tak samo i trzeba go dodać jeszcze raz.

**25. Wiersz trzymany kluczem obcym bez własnej wersji dostaje wersję usunięcia.**
Kiedy: na B jest przepływ bez wpisu w `core_resource_versions` (na przykład z seeda, przed pierwszą
odbudową) z historią uruchomień albo grupa wskazana jako domyślna grupa SSO. A go usunął. Przy imporcie klucz
obcy zatrzymuje usunięcie, wiersz nie trafia do zachowanych, a `take_over_row_versions` zapisuje mu wersję
usunięcia.
Skutek: wiersz żyje z wersją usunięcia, jak w N3. Węzeł biorący migawkę od B dostaje go żywego, a później
ani migawka z A, ani powtórzone usunięcie go nie usuną.
Propozycja: zostawionemu wierszowi bez własnej wersji zapisać wersję tuż poniżej usunięcia.
Miejsce: `sync/core_baseline.rs` (`remove_what_the_donor_deleted`, `take_over_row_versions`).
Naprawione 20.12.2026 (gałąź `t3/sync-join-u1`): wiersz zatrzymany kluczem obcym bez własnej wersji dostaje
wersję tuż poniżej usunięcia (`just_below`), tak jak odbudowa podaje zapis innego węzła. Usunięcie wygrywa z
nim wszędzie, gdzie dotrze, i usuwa go, gdy nic już go nie trzyma. Test:
`a_held_row_without_a_version_of_its_own_stays_below_its_deletion` (przepływ z historią uruchomień i grupa
domyślna SSO, oba bez wpisu w `core_resource_versions`).
Zostaje: węzeł biorący migawkę od B dostaje taki wiersz żywy, dopóki nie dotrze do niego usunięcie albo migawka
od A.
