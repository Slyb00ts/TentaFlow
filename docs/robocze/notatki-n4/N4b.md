# N4b. Współedycja między węzłami

## Obecność

Core obsługuje pokoje wszystkich addonów z magazynem współedycji. Węzły z otwartym dokumentem wymieniają ogłoszenia UFP/2 w kanale mesh (rodzaj 0x2A, priorytet interaktywny). Odbiorca korzysta z osobnej kolejki 32 wiadomości po maksymalnie 256 KiB. Numer schematu pozostaje bez zmian. Nie dodano kodu widoku Notatek w JS.

Ogłoszenie pokoju jest tablicą CBOR. Kolejne pola to organizacja, instancja addonu, dokument, numer wiadomości, informacja o otwartym pokoju, lista identyfikatorów aktywnych kursorów oraz zmienione kursory. Ostatnie pole (7) zawiera opcjonalny skrót stanu Yjs. Każdy kursor zawiera numer klienta Yjs, użytkownika, nazwę, zegar, kotwicę i koniec zaznaczenia. Pozycje są opcjonalnymi ciągami bajtów. Odbiorca sam wyznacza kolor użytkownika.

Węzeł ogłasza pokój po dopuszczeniu lokalnego uczestnika i utworzeniu wiersza dokumentu. Dane uczestników wysyła po odebraniu ogłoszenia drugiej strony. Oba węzły muszą dopuszczać synchronizację wiersza nadrzędnego. Kontrola uwzględnia środowisko, zaufanie i uprawnienia dla lokalnego rowid oraz logicznego ID dokumentu. Polityki asymetryczne i różne rowid na replikach mogą ograniczyć widoczność. Zdalna tożsamość pochodzi od zaufanego Core drugiego węzła.

Próbkowanie co 100 ms łączy ruchy kursora. Pełne odświeżenie co 5 s naprawia pominięte delty. Odbiorca usuwa stan po wyjściu, utracie połączenia, zmianie połączenia albo 30 s ciszy. Kursor zdalny nie wraca na mesh. Stan obecności pozostaje w pamięci. Przeglądarka korzysta z istniejących komunikatów PeerPresence i PresenceGone.

## Przesyłanie zmian dokumentu

Po wymianie stanu Core skraca czas oczekiwania na zebranie pierwszej paczki edycji z 300 do 100 ms. Limit rozmiaru paczki pozostaje bez zmian. Harmonogram rejestru zachowuje kolejność operacji autora. Gdy cała paczka zawiera wyłącznie wiersze aktualizacji aktywnych pokojów z odpowiednimi uprawnieniami i mieści się w 256 KiB razem z opakowaniem, wysyła ją przez kanał pokoju. Większe i mieszane paczki oraz operacje dla odbiorcy bez aktywnego pokoju idą zwykłym kanałem synchronizacji.

Ciąg bajtów CBOR w kanale pokoju zawiera niezmienioną paczkę SyncPush. Odbiorca obsługuje ją od razu, niezależnie od próbkowania kursorów. Obie strony sprawdzają bieżące połączenie i uprawnienia. Rejestr sprawdza podpisy i ciągłość, stosuje operacje oraz odsyła SyncAck. Dopiero zatwierdzone wiersze trafiają do otwartego dokumentu. Utrata ramki pozostawia operacje w kolejce do ponowienia.

Pokoje porównują skróty kanonicznych migawek Yjs obejmujących wektor stanu i zakresy usunięć. Skrót jest obliczany po zmianie rewizji, gdy zapis nie jest w toku. Różnica przy pełnym odświeżeniu uruchamia naprawę łańcucha operacji drugiego węzła. To uzgadnianie korzysta z rejestru. Nie wysyłamy surowej kopii dokumentu z pamięci pokoju. Brakujące operacje innych autorów nadal podlegają okresowej naprawie mesh.

Test transportu korzysta z dwóch lokalnych menedżerów iroh i osobnych rejestrów. Wysyła podpisaną zmianę Yjs, sprawdza identyfikator połączenia, stosuje operację po stronie odbiorcy i odczytuje zapisany dokument. Kwalifikację paczek sprawdza osobno, w tym odrzucenie mieszanej paczki. Test obecności kontroluje moment aktywacji szybszego zapisu i rozłączenie.

## Próba dwóch węzłów z 19 grudnia 2026

Projekt Playwright `notes-mesh` uruchamia dwa procesy release-fast na jednym komputerze z osobnymi katalogami danych. Paruje je przez dashboard, ustawia w bazach testowych profil authority i politykę replicated_by_permission. Instancja addonu pochodzi z pierwszego węzła, konto drugiej osoby z drugiego. Administrator drugiego węzła osobno zatwierdza lokalny pakiet przez `addonInstanceUpdateRequest`. Sama replikacja instancji nie nadaje zgody na uruchamianie kodu klienta. Test sprawdza widoczność kursora, zgodność treści po jednoczesnych edycjach i trwały zapis w obu bazach.

Na czas rozłączenia drugi proces startuje z wyłączonym mesh. Obie osoby dopisują tekst do tego samego akapitu. Test sprawdza osobne wersje w lokalnych bazach, uruchamia drugi proces ponownie z mesh i wymaga zachowania obu dopisków. Na końcu właściciel cofa udostępnienie i treść znika z drugiej sesji.

Pomiar obejmuje 20 próbek od keydown w pierwszej sesji Chromium do zmiany DOM w drugiej. Pierwsza próba online dała p95 294,1 ms. Dwie kolejne z rozłączeniem po pomiarze dały 260,4 i 352,6 ms. Po dodaniu kontroli obu baz po scaleniu i lokalnego zatwierdzenia pakietu wynik wyniósł 259 ms p50, 263 ms p95, maksymalnie 338 ms. Budżet to 500 ms p95. Próba nie mierzy ruchu między fizycznie odległymi urządzeniami.

## Powrót operacji do autora

Po ponownym połączeniu pośrednik mógł zwrócić autorowi jego własny INSERT. Odbiorca sprawdzał pozycję zapisaną dla operacji obcych, podczas gdy lokalne operacje przesuwają pozycję autora. Powtórzenie INSERT tworzyło konflikt w `notes` nawet przy poprawnie scalonej treści. Teraz odbiorca sprawdza podpis i tożsamość operacji, porównuje pozycję z lokalnym rejestrem i potwierdza znaną operację bez ponownego wykonania SQL. Nieznana pozycja własnego autora po odtworzeniu starszej bazy wymaga odzyskania rejestru.

Po poprawce projekt `notes-mesh` przeszedł na nowym buildzie release-fast. Obie bazy zachowały oba dopiski, liczba otwartych konfliktów wyniosła zero na każdym węźle. Z 20 próbek uzyskano p50 259,4 ms, p95 284,8 ms i maksymalnie 303,7 ms.

## Stan bazowy po parowaniu

Odbiorca utrwala wybór przed wysłaniem potwierdzenia. Przed pobraniem czeka do 5 sekund na listę zaufanych kluczy od tego samego partnera z własnym identyfikatorem. Przy każdej próbie ponownie sprawdza zaufanie. Na dwóch lokalnych węzłach testowych B ukończył import od A. Test `notes-mesh` sprawdza w bazie B stan `Completed` i identyfikator dawcy przed ustawieniem polityki replikacji. W pierwszym przebiegu na nowej wersji 20 próbek dało p50 267,6 ms, p95 299,6 ms i maksymalnie 311,5 ms. Po pracy offline i ponownym połączeniu obie bazy zawierały oba dopiski, bez otwartych konfliktów.

Gdy węzły po sprawdzeniu ilości danych odwracają role, druga strona także ponawia połączenie do czasu otrzymania adresu partnera. Sam import rozdziela dane z migawki od oczekujących operacji. Po potwierdzeniu odbioru instalacji addonu nadawca może już nigdy jej nie powtórzyć, a migawka nie zawiera tabeli `addons`. Dlatego import najpierw czeka na zakończenie trwającego zapisu z kolejki. Przy zerowaniu rejestru zachowuje w jednej transakcji odebraną operację, jej treść i wpis indeksu, o ile pochodzi od dawcy, ma jego podpis i właściwą epokę oraz dotyczy trwałej tabeli aktywnej organizacji poza migawką, w tym samym środowisku. Przetworzone operacje odtwarzają się ze stanu SQLite. Zwykłe zerowanie rejestru nadal usuwa wszystkie operacje Core.

## Położenie magazynu współedycji

Przeglądarkowe `Open` i wywołania WASM `collab_open_v1` oraz `collab_apply_v1` używają `store_location` z `addon/host_functions/collab.rs`. Polityki tabeli nadrzędnej, dokumentu, aktualizacji, opcjonalnej historii i załączników muszą wskazywać jeden magazyn. Węzeł przechowujący dokument sprawdza także fizyczny `rowid` rodzica. Dotyczy to również pierwszego zapisu szkicu, kiedy ten identyfikator pojawia się w transakcji. Rozbieżne cele, błędna reguła albo nieznany stan uprawnień blokują operację. Dla zdalnego magazynu węzeł sesji nie odczytuje lokalnej treści w celu ustalenia `rowid`.

Dla instancji bez aktywnych reguł jedno zapytanie odczytuje epokę i potwierdza brak reguł, także deklarowanych dla pojedynczych dokumentów. Wtedy samo sprawdzenie położenia nie zajmuje połączenia z bazą addonu. Każde sprawdzenie uprawnień użytkownika obejmuje bieżące zgody i jeden odczyt manifestu dla całego zestawu wymaganych uprawnień.

Przed zatwierdzeniem Core sprawdza politykę na połączeniu transakcji po `BEGIN IMMEDIATE`. Pod koniec zapisu, po uzyskaniu dostępu do bazy addonu, bierze blokadę zapisu bazy Core, porównuje epokę uprawnień i trzyma blokadę do końca `COMMIT`. Odmowa wycofuje rodzica, aktualizacje, wpisy rejestru, znacznik materializacji i ewentualne potwierdzenie operacji. Kontrola obejmuje też przydział identyfikatora klienta, migawki, wersje, załączniki oraz inicjalizację starszych dokumentów. Przetwarzanie starszych dokumentów pomija te przechowywane gdzie indziej.

Pętla utrzymania aktywnych pokojów co sekundę odczytuje epokę uprawnień organizacji. Sprawdza dokumenty po zmianie epoki oraz co 60 sekund. Wykryte przeniesienie kończy lokalny pokój bez następnego lokalnego zapisu generacji i bez ponownego odczytu danych. Przejściowy błąd odczytu uprawnień blokuje zatwierdzenie, kolejne próby odłączonego pokoju odbywają się coraz rzadziej. Samo przeniesienie danych pomiędzy magazynami pozostaje zadaniem mechanizmu synchronizacji.

## Pierwsze otwarcie starszych dokumentów

Przy migracji z Markdownu Core grupuje pierwsze porcje dla maksymalnie 16 dokumentów
i 256 KiB tekstu źródłowego. Większy dokument zapisuje osobno. Przygotowuje dane przed
zajęciem połączenia do zapisu. Każda porcja ma własnego autora, wpis w rejestrze zmian
i trwały znacznik do odtworzenia widoku po ponownym uruchomieniu.

Tylko instancja bez aktywnych reguł położenia danych może zapisać wiele dokumentów
w jednej transakcji. Core sprawdza numer epoki ponownie przy zatwierdzeniu. Jeżeli
w międzyczasie zmieniły się reguły, wycofuje całą partię i rozstrzyga położenie dla
każdego dokumentu z osobna. Węzeł sesji pomija rodziców obsługiwanych na innym węźle.

## Sesja na węźle nadrzędnym

Dla węzła bez prawa do replikowania dokumentu Core otwiera osobny dwukierunkowy strumień QUIC `0x54`. Obsługę kanału replik `0x2A`, sesji zdalnej i transakcji SQL węzły sygnalizują w `MeshHelloPayload` i `HeartbeatMetrics`. Bramki nie wysyłają żądań funkcji, której dany partner nie ogłosił. Zwykłe zapytania SQL i transakcje addonu rozpoznają faktyczne tabele przy przygotowaniu SQL w SQLite, także w złączeniach i wyrażeniach CTE. Wszystkie tabele operacji muszą mieć wspólny cel.

Węzeł nadrzędny ustala tożsamość węzła sesji z połączenia mesh. Sprawdza zaufanie i środowisko, przypisanie węzła do aktywnego członka organizacji, dostęp do instancji, uprawnienie addonu, reguły dostępu do zasobu oraz wynik `on_collab_access`. Przy zimnym starcie przygotowuje pulę organizacji. Sesja ma odrębne połączenie w Core, związane z panelem i jego epoką. Węzeł sesji mapuje uchwyty i przekazuje ramki CBOR z ograniczeniem kolejki. Przeglądarka korzysta z tych samych `CollabFrame` jak przy lokalnym pokoju, łącznie z `Part` i `Resync`. Załączniki idą osobnymi strumieniami i wymagają aktywnego uchwytu oraz powiązanego ze strumieniem uprawnienia do odczytu.

Węzeł nadrzędny prowadzi pokój, przyjmuje aktualizacje i wysyła `Saved` po transakcji. Sprawdza uprawnienia sesji co sekundę i ponownie przed zapisem partii, po jednym sprawdzeniu na zdalny uchwyt. Utrata połączenia po przekazaniu dopisku nadal pozwala zatwierdzić przyjętą partię, o ile uprawnienia węzła i użytkownika pozostają ważne. Cofnięcie uprawnień zamyka uchwyt przez `Closed{Revoked}`. Zmiana połączenia mesh wymaga nowej sesji.

Przy ponownym sprawdzeniu uprawnień do źródeł wiedzy Core wywołuje `on_knowledge_check` w kontekście zalogowanego czytelnika. Zdalne zapytanie o metadane podlega tym samym regułom przypisania co sesja dokumentu. Zadanie indeksujące działa bez tożsamości czytelnika i może odczytywać dane wyłącznie z lokalnego magazynu. Dzięki temu węzeł bez prawa do replikacji nie buduje zdalnym odczytem trwałego indeksu treści notatek.

Wywołanie `collab_apply_v1` bez panelu korzysta z identyfikatora operacji. Po urwaniu odpowiedzi ponawia żądanie z tym samym identyfikatorem wyłącznie na tym samym węźle nadrzędnym. Dla procesu identyfikator wynika z procesu i treści żądania, dla pozostałych wywołań jest losowany na wywołanie WASM. Osobne wywołania bez procesu pozostają osobnymi operacjami. Węzeł nadrzędny wiąże potwierdzenie z węzłem sesji, użytkownikiem i skrótem żądania, utrwala je w transakcji zapisu i usuwa potwierdzenia starsze niż siedem dni.

Węzły z `MESH_FEATURE_KNOWLEDGE` obsługują również `IndexShares` i `ProjectNotes`. Pierwsza operacja zleca węzłowi nadrzędnemu ponowne sprawdzenie do 64 dokumentów po zapisie udziałów. Druga zwraca strony do 256 wierszy w kolejności identyfikatorów. Każdy wiersz zawiera identyfikator, tytuł, autora i czas aktualizacji. Zasady dostępu opisuje [N7](n7-prywatnosc.md). Węzeł sesji sprawdza obsługę operacji przed wysłaniem żądania.

Ten sam bit obejmuje `Knowledge`, `KnowledgeView` i `Source`. Krótkie zapytania pobierają identyfikatory, ustawienia albo stronę wyników. Widok wyszukiwania, grafu lub odpowiedzi zajmuje strumień do zamknięcia przez klienta. Węzeł sesji zastępuje uchwyt widoku uchwytem przeglądarki. Raz na sekundę sprawdza trasę i prawa czytelnika. Kontrola działa równolegle z odczytem, więc nie przerywa składania ramki. Narzędzia przepływów pobierają katalog, podsumowania i wyniki z tego samego magazynu. Wektor można wykorzystać, gdy obie strony używają tego samego modelu osadzeń.

## Archiwa w magazynie zdalnym

Węzły z `MESH_FEATURE_ARCHIVE` obsługują operację `Archive`. Sesja dotyczy jednego połączenia przeglądarki, organizacji, użytkownika, instancji addonu i magazynu plików. Węzeł nadrzędny nadaje własny identyfikator połączenia. W tym samym strumieniu odbiera części pliku z pola `FileInput`, obsługuje wywołania `file_archive_v1` i wysyła części gotowego ZIP. Nie wymaga otwartego edytora. Zamknięcie strumienia zwalnia niezakończone transfery.

Przed wykonaniem polecenia węzeł nadrzędny sprawdza przypisanie użytkownika do węzła sesji, uprawnienia panelu i magazynu oraz reguły synchronizacji. Odczyt źródła i zapis do celu wymagają osobnej kontroli dokumentu. Na końcu operacji musi zgadzać się epoka uprawnień. Szczegóły importu i eksportu opisuje [N8](n8.md).

## Zmiany w otwartej liście, również bez otwartego dokumentu

Panel SDK może zadeklarować w stanie początkowym pusty tekst pod kluczem `COLLAB_STORE_REVISION` i opcjonalnie `null` pod `COLLAB_NOTICE_REVISION`. Po udanym otwarciu zdalny panel nawiązuje jedną subskrypcję niezależną od liczby otwartych dokumentów. Węzły uzgadniają tę funkcję bitem `MESH_FEATURE_COLLAB_PANEL` w komunikatach Hello i Heartbeat. Strumień edytora zachowuje ramki `CollabFrame`.

Węzeł nadrzędny wybudza tylko adresatów `ui::render_to` danej organizacji, instancji addonu i panelu. Łączy zmiany przez 32 ms. Pomija puste okna kolekcji. Węzeł sesji przekazuje nazwy zadeklarowanych kolekcji serwerowych przy otwarciu subskrypcji. Odpowiedź zawiera maskę zmienionych kolekcji oraz informację o oczekującym powiadomieniu. Identyfikatory dokumentów, dane użytkowników i zawartość komunikatu UI zostają u nadawcy. Obie strony ponownie sprawdzają uprawnienia przy wysyłaniu i odbiorze oraz w czasie bezczynności.

Dla każdej kolekcji węzeł sesji osobno przechowuje identyfikator ostatniej zmiany i kursor. Gdy przeglądarka połączy kilka kolejnych powiadomień, klient WASM nadal widzi wszystkie zmienione kolekcje. Wznawia listę przez `feed::catch_up` i drzewo przez `folders::catch_up`, każdorazowo w zakresie uprawnień użytkownika. Przy nowym otwarciu panelu kursor przekazany przez przeglądarkę pozwala wznowić listę. Drzewo wymaga też stanu `folders.tree` z bieżącego otwarcia.

Pierwszy zapis zdalnego szkicu włącza kontrolki właściciela na podstawie widocznego wiersza. Odbiór powiadomienia korzysta z osobnego uwierzytelnionego wywołania. Zamknięcie panelu lub zmiana jego epoki anuluje subskrypcję. Utrata połączenia uruchamia ponowienie, zmiana węzła nadrzędnego wymaga ustalenia nowego kursora, a cofnięcie przypisania użytkownika do węzła zamyka jego panel.

Po zapisie w bieżącym panelu Notatki pobierają kursor listy i folderów przez `ui_v1::collection_cursor`. Liczą zmiany widoczne od tego miejsca. Po pominięciu pustych okien wspólny znacznik rozsyłania na węźle nadrzędnym może wyprzedzać kursor odbiorcy. Użycie tego znacznika jako początku kolejnego okna powodowało reset panelu i przerwanie obsługi odpowiedzi na zapis. Test `notes-mesh` po restarcie magazynu sprawdza zamknięcie okna przypinania projektu oraz ciągłość edytora. Gdy panel faktycznie trzeba odtworzyć, nowa instancja WASM usuwa osierocone żądanie udostępniania i kończy stan zajętości przerwanego transferu.

Numery sekwencji obowiązują tylko w magazynie, który je nadał. Core wyprowadza z identyfikatora węzła 53-bitowy znacznik `origin`, bezpieczny do przeniesienia przez `Number` w JS. Przy otwieraniu panelu usuwa kursory z innych magazynów. Pierwszy odczyt, kolejne wywołania SQL i publikacja odpowiedzi muszą dotyczyć tego samego magazynu. Zmiana trasy przerywa wywołanie. Obserwator rozpoczyna porównania już od węzła wybranego dla `PanelOpen`. Gdy pierwszy sygnał gotowości nadejdzie z innego węzła, lista i foldery odbudują własne kolekcje, choćby licznik nowego węzła był większy.

## Powrót edytora po utracie trasy

Nagłe zakończenie procesu węzła nadrzędnego nie wysyła komunikatu o zamknięciu QUIC. Pokój i subskrypcja panelu korzystają ze wspólnej kontroli połączenia mesh. Po co najmniej 3 sekundach ciszy uruchamia się jedna próba dla całej sesji z dwoma oknami odpowiedzi, 1 i 4 sekundy. Każda odebrana odpowiedź zatrzymuje rozłączanie. Prawidłowy ruch mesh nie wymaga dodatkowych zapytań. Węzeł może dzięki temu zwolnić uchwyt przed 40-sekundowym limitem bezczynności QUIC.

Przy `Unavailable` i `RemoteStorage` panel ponawia otwarcie po 0,5, 1, 2, 4, 8, 15 i 30 sekundach. Odpowiedzi starego uchwytu nie potwierdzają nowej sesji. Zmiany oczekują w pamięci karty. Po wyczerpaniu prób można je skopiować lub odrzucić.

Po nieczystym zatrzymaniu procesu rośnie górna połowa `epoch`. Karta może wysłać własne niepotwierdzone zmiany przez nowy uchwyt z prawem zapisu, jeżeli dolna połowa generacji dokumentu jest bez zmian, a `Hello` zawiera pełny stan. Z tego stanu i samych lokalnych zmian buduje nową kopię Yjs. Sprawdza brakujące zależności oraz pełny stan wraz z usunięciami. Jeżeli stara kopia wniosłaby cokolwiek więcej, karta odkłada ją do decyzji użytkownika. Tak samo postępuje po zmianie generacji dokumentu, przy braku pełnego stanu w `Hello` lub utracie prawa edycji.

Przy zatrzymywaniu węzła bramka przerywa oczekiwanie na odpowiedź magazynu,
otwarcie dokumentu i ponowienie zapisu. Gdy w czasie ponawiania operacji magazyn
przejdzie na inny węzeł lub stanie się lokalny, bramka kończy próbę. Przy awarii
strumienia archiwum usuwa powiązanie sesji przed dopuszczeniem kolejnego żądania.
Odmowa dla pojedynczego pliku zachowuje pozostałe transfery tej sesji.

Gdy poza otwartymi kartami czeka niezapisany dokument, powrót jego wiersza do kolekcji
po odpowiedzi `retry` wznawia próbę zapisu. Nie trzeba wracać do tej notatki. Odpowiedź
`gone` odkłada kopię do decyzji autora. [Test zapisu ukrytego szkicu](../../../tentaflow-core/www/js/lib/collab/doc-panel.test.js)
sprawdza sytuację, w której dokument ponownie staje się dostępny bez zmian w widocznym edytorze.

## Sprawdzenie

[Test zdalnego magazynu](../../../tests/e2e/notes-mesh.spec.js) przechodzi przez restart
węzła nadrzędnego, zmianę udostępnienia, zapis własnego szkicu i podpięcie go do projektu.
Sprawdza, że otwarty edytor pozostaje zamontowany, gdy zmienia się drzewo folderów lub
przypisanie do projektu. Po odpięciu dokumentu znikają wyniki w projekcie, historia
odpowiedzi i jej podgląd. Osobne karty sprawdzają widoczność w wyszukiwarce i na grafie.
Na końcu test sprawdza cofnięcie przypisania użytkownika do węzła sesji.
W przebiegu z 21 grudnia panel zachował edytor także podczas zapisu po restarcie.

W [teście pięciu autorów](../../../tests/e2e/notes-collab.spec.js) cztery osoby zaczynają
pisać w jednym akapicie, gdy piąta otwiera tę samą notatkę. W drugiej rundzie pisze
już cała piątka. Każdy autor ma inny znak, więc oprócz zgodności pięciu widoków z
Markdownem w bazie test sprawdza liczbę znaków każdej osoby. Wszystkie 360 dopisanych
znaków zachowało się w Chromium i WebKit. Próba dotyczy pięciu sesji na jednym węźle.

Przeglądarka udostępnia kontrolki zapisu dopiero po otrzymaniu `Hello`.
Sama rezerwacja `Opened` nie przesądza, czy odczyt i zapis nadal są dozwolone.
[Test panelu](../../../tentaflow-core/www/js/lib/collab/doc-panel.test.js) zatrzymuje
otwieranie między tymi zdarzeniami i sprawdza stan kontrolek po upływie limitu czasu.

21 grudnia w obu scenariuszach `notes-mesh` konto edytujące na drugim węźle
miało zwykłą rolę użytkownika. Instalację aplikacji wykonał administrator.
Do utworzenia testowego projektu przyznał użytkownikowi osobne uprawnienie.
Przy lokalnych replikach 20 zmian osiągnęło 289,9 ms p50, 304,2 ms p95
i 383,6 ms maksimum. Scenariusz ze zdalnym magazynem objął również ponowne
otwarcie po awarii, zmianę roli i zamknięcie procesów. W dodatkowych trzech
próbach odrzucenie pliku nie przerwało transferu sąsiadującego pliku.

Pomiar lokalnych replik z 20 grudnia na dwóch procesach release-fast obejmował 20 próbek. Opóźnienie wyniosło 259,7 ms p50, 290,6 ms p95 i 337,4 ms maksimum. Na obu węzłach liczba otwartych konfliktów wyniosła zero. Te liczby dotyczą wyłącznie replik.

Testy Rust obejmują zmianę położenia między przyjęciem dopisku a zapisem partii, cofnięcie przypisania użytkownika po zimnym starcie, odtworzenie odpowiedzi na dopisek po ponownym otwarciu pokoju i zmianę polityki podczas transakcji SQL. Testy JS odtwarzają restart, zaległe potwierdzenie ze starego uchwytu i utracone usunięcie innej osoby. Drugi scenariusz projektu Playwright `notes-mesh` wymaga braku danych notatki w bazie, indeksie wyszukiwania i plikach załączników węzła sesji. Zatrzymuje węzeł nadrzędny przez `SIGKILL` w czasie zapisu, sprawdza ponowne otwarcie i trwałość treści, odczyt załącznika po przeładowaniu, wycofanie udostępnienia oraz pierwszy zapis nowego szkicu. Zmiana folderu w drugim panelu tego samego użytkownika ma pozostawić otwarty edytor i wiersz notatki w pierwotnym panelu. Cofnięcie przypisania węzła ma usunąć również listę i otwarte okno uprawnień.
