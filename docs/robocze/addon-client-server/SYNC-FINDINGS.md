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
Kiedy: dawca usuwa wiersz po zrobieniu migawki, a przed zakończeniem importu u dołączającego.
Skutek: dołączający wysyła wiersz ze świeższym czasem i usunięcie przegrywa na wszystkich węzłach.
Propozycja: przenosić w migawce oryginalne wersje wierszy i nie wysyłać zaimportowanych jako nowych.
Miejsce: `db/repository.rs:5351` (`reseed_core_state_from_current_rows`).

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
Kiedy: dawca usunął powiązanie albo przyciął historię przepływu, a dołączający nadal ma te wiersze.
Skutek: wracają do całej sieci jako nowe. Nie dotyczy to uprawnień, te W11 uzgadnia.
Propozycja: przy imporcie usuwać powiązania, których dawca nie podaje, a historii sprzed przyłączenia nie
wysyłać.
Miejsce: `sync/core_baseline.rs:1497` (uzgadnianie obejmuje tylko uprawnienia), `sync/core_baseline.rs:2074`.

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
Kiedy: po przyłączeniu węzła `SyncNode` jest wysyłany z polem `operator`, ale wersja trafia tylko do
ogólnego miejsca wiersza, nie do osobnego miejsca tej flagi.
Skutek: spóźniona starsza zmiana flagi może wygrać z wysłaną.
Propozycja: stemplować oba miejsca, tak jak zwykły zapis profilu.
Miejsce: `db/repository.rs:5544`.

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
Kiedy: zawsze, na zatwierdzonym kodzie. Blok jest we wbudowanym przepływie, a nie ma go na listach typów
bloków.
Skutek: `every_seeded_node_type_has_modality_decision` nie przechodzi.
Propozycja: dopisać blok do właściwej listy.
Miejsce: `services/catalog/provider.rs:472` i `services/catalog/provider.rs:913`.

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
