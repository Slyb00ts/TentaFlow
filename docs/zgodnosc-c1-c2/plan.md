# Jak dostarczyć C.1 i C.2 w TentaFlow

**Plan wspólny • Astra 6.3, Claude Opus 5.5 xhigh i Gemini Neon • 21.12.2026**

W obecnej wersji **C.1 i C.2 nie są gotowe do odbioru**. Każde z nich wymaga wszystkich pięciu operacji ze swojej części tabeli. Są już tabele rejestrów i fragmenty audytu AI. Do zamknięcia pozostają m.in. oba kierunki nawigacji z kontrolą praw, trwała identyfikacja wejść i modeli oraz wykaz braków. Najpierw trzeba zapewnić poprawność zapisu u źródła. Drzewo Zdarzeń i karta zadania będą dzięki temu pokazywać ten sam przebieg.

**Granica zobowiązania.** Z przekazanego fragmentu SWZ wynika, że zaznaczenie „TAK” oznacza zobowiązanie do dostarczenia funkcji w cenie oferty, z dokumentacją, gwarancją i utrzymaniem, w terminie z §17 ust. 1 wzoru umowy. Zamawiający sprawdzi czynności przy odbiorze. Fragment odsyła do §16 ust. 8 w sprawie kary za niewykonanie odpowiedniej części. Brakuje treści tych paragrafów i definicji z pozostałych stron. Plan techniczny nie przesądza decyzji ofertowej. C.2 można dostarczyć samodzielnie.

**Doprecyzowanie po wspólnej analizie.** Na życzenie użytkownika Astra uzupełniła plan o [automatyczną klasyfikację treści każdego pliku](klasyfikacja-plikow.md). Katalog powstaje w tle. Projekt może przechowywać pliki o zupełnie różnych wynikach. Ta decyzja produktowa rozwija sposób realizacji C.2.4.

## Co będzie widać w produkcie

| Pytanie użytkownika | Miejsce i wynik |
| --- | --- |
| Jak dokument trafił do katalogu? | **Pliki**. Widać źródło, wersję, kategorie rozpoznane przez model i zadanie analizy. Na liście „Do sprawdzenia” zostają wyjątki. |
| Co wolno mi zobaczyć o zbiorze? | **Katalog danych**. Karta zasobu ma jego stabilny identyfikator, źródło, wersje i dozwolone powiązania. |
| Kto odpowiada za daną czynność lub naruszenie i co zmienił? | **Ochrona danych**. Dwa rejestry, powiązane zasoby, historia i CSV. |
| Kto i na jakich danych użył konkretnego modelu? | **Zadania AI**. Jeden widok ze wszystkimi operacjami, wersjami, oznaczeniem danych osobowych, celem i odniesieniem do czynności. |
| Które zadania wymagają uzupełnienia? | **Do uzupełnienia**. Powód przy każdym wpisie oraz możliwość zapisania brakującej informacji. |
| Z którego pytania pochodzi to wywołanie? | **Zdarzenia**. Jedna rozwijana rozmowa, jej pytania i rzeczywiste gałęzie wykonania. Ze szczegółów przejście do zadania i z powrotem. |

## Decyzje projektowe i wspólne identyfikatory

Poniższe reguły są proponowanym sposobem realizacji. Zamawiający nie narzuca w pokazanym fragmencie nazw tabel, jednego systemu ról, czasu retencji ani układu Zdarzeń.

- **Zadanie** (`task_id`) odpowiada pojedynczemu zleceniu wykorzystującemu model, np. pytaniu, treningowi lub analizie filmu. Każda jego operacja ML i każda próba mają własny identyfikator, czas, inicjatora, operację, wersję modelu i przypisane wejścia, dostępne także oddzielnie. Niezależnie zlecone zadanie potomne otrzymuje własne ID i `parent_task_id`. Jedno polecenie bez użycia ML pozostaje w Zdarzeniach. Nie wolno zgubić rzeczywistych wywołań przez agregację ani policzyć ponowienia jako nowego pytania.
- **Przykład.** Jedno pytanie uruchamia embedding, wyszukiwanie tekstowe i generowanie z jednym ponowieniem. Wynik to jedno zadanie, trzy wywołania logiczne, w tym dwa modelowe, i trzy próby modelowe. Wyszukiwanie zwraca wersje dokumentów przypisane do prób generowania. Jeśli przy ponowieniu wybrano inny model, zachowujemy oba. Kolejne pytanie w tej rozmowie zaczyna osobną gałąź.
- **Źródło prawdy.** Trwały zapis w bazie organizacji obejmuje metadane wymagane do odbioru. Zdarzenia techniczne w `events.db` mogą mieć inną retencję. Oba widoki dostają ID z jednego kontekstu wykonania. Wygaśnięcie diagnostyki pozostawia działającą kartę zadania. Historyczne braki opisujemy wprost. Nie odtwarzamy domniemanych wersji z dzisiejszego stanu.
- **Tożsamość.** Wiążemy konto i aktywną organizację w chwili przyjęcia operacji. Rozróżniamy inicjatora, konto techniczne wykonawcy i węzeł. Klucz API wskazuje konto usługowe, harmonogram ma przypisanego inicjatora, a przekazanie do mesh zachowuje pierwotne dane. Sam adres klienta lub pierwsze członkostwo na liście nie rozstrzyga o przypisaniu.

## Katalog, dostępy i eksport wspólne dla obu zakresów

**Katalog danych.** Wprowadzamy indeks z kluczem `(org_id, source_kind, namespace_id, native_id)`, stałym `asset_id`, nazwą, odnośnikiem do źródła, klasyfikacją i stanem. Zmiana nazwy zachowuje ID. Ponowne utworzenie obiektu pod tą samą ścieżką daje nowe ID. Historia usuniętego zasobu zachowuje dopuszczalne metadane i stan „Usunięty”. Osobna, niezmienna wersja odwołuje się do zasobu. Powiązanie wpisu rejestru dotyczy zasobu, a zadania konkretnej wersji.

**Dokumenty.** Dodanie pliku, zmiana wersji i synchronizacja źródła automatycznie aktualizują katalog. Pierwsze uruchomienie obejmuje też już istniejące pliki. Każda wersja dokumentu ma własne ID oceny, historię odczytu, wynik modelu, dozwolone kategorie i ewentualną decyzję weryfikującego. Dla kolekcji przechowujemy skład w danej wersji. Na jej karcie pokazujemy liczby plików według wyniku. Projekt porządkuje źródła i dostęp. Jego nazwa ani przynależność do niego nie rozstrzygają o zawartości dokumentu.

W pierwszym przekroju sprawdzamy zbiór ML Studio, kolekcję dokumentów projektu i obiekt S3. Dalej obejmujemy wszystkie używane źródła, w tym TentaNAS, RAG, dokumenty, strumienie TentaBus, dodatki i wejścia dostarczone bezpośrednio. Dla źródła spoza katalogu tworzymy kontrolowany identyfikator wejścia i utrwalonej wersji przed użyciem. Katalog silników AI pozostaje oddzielny. C.2 korzysta z identyfikatorów i metadanych także przy wyłączonych rejestrach C.1.

**Uprawnienia.** Rozszerzamy `OrgContext`, [odpowiedź o bieżącym koncie](../../tentaflow-core/src/dispatch/handlers.rs#L1054) oraz obsługę `ComplianceAdminPayload`. Migracja rozdziela obecne `compliance.read` i `compliance.write` na jawne zakresy organizacyjne. Nadania dla inspektora i administratora weryfikujemy oddzielnie. Prawa do relacji wynikają z decyzji o wpisie, dozwolonych metadanych i rodzaju operacji. Nie potrzeba dodatkowej roli wyłącznie do powiązań. Serwer przekazuje interfejsowi dostępne akcje w bieżącej organizacji i sam weryfikuje je dla każdej operacji. Proponowane zestawy praw można nadawać niezależnie.

| Przykładowy zakres użytkownika | Dozwolone | Sprawdzana granica |
| --- | --- | --- |
| Opiekun zasobu | Źródłowy zasób według jego reguł | Sam dostęp do zasobu nie ujawnia wpisów, nazw, odnośników, podpowiedzi ani liczników. |
| Inspektor z prawem odczytu metadanych katalogu | ID, nazwa, typ, właściciel i klasyfikacja danych osobowych w przyznanym zakresie. Można wyszukać zasób, powiązać go z dozwolonym wpisem i filtrować zadania. | Odczyt metadanych nie otwiera zawartości cudzego projektu lub pliku. Zapis relacji wymaga też prawa do zmiany danego wpisu. |
| Czytający rejestr | Dozwolone wpisy określonego rodzaju i historia | Osobno sprawdzamy relację i identyfikator zasobu. Otwarcie treści wymaga uprawnienia źródłowego. |
| Prowadzący rejestr | Zapis, zmiana statusu i osoby odpowiedzialnej, edycja dozwolonych powiązań | Prawa do czynności i do naruszeń można rozdzielić. Utrata prawa nie usuwa ukrytych powiązań przy zapisie formularza. |
| Czytający ewidencję | Metadane zadań w przyznanym zakresie | Dostęp do zadania nie uprawnia do prywatnej rozmowy, pliku ani szczegółów czynności. |
| Osoba uzupełniająca | Oznaczenie danych osobowych i zapis celu oraz odwołania | Inicjator dostaje te akcje tylko po nadaniu prawa. Zmiany pozostawiają ślad. |
| Eksportujący | Dodatkowe prawo dla danego rejestru lub ewidencji | Sam eksport nie rozszerza odczytu. Próba pobrania po zmianie organizacji lub cofnięciu prawa kończy się odmową. |

Ograniczenia obowiązują przed wyliczeniem wyników, liczników, gałęzi, historii, wyszukiwarek i CSV, również dla podanego wprost ID. Wykaz dopuszczonych odwołań do czynności może ograniczyć się do identyfikatora. Szczegóły wpisu dalej chronią uprawnienia C.1. Serwer odrzuca wiązanie obiektów różnych organizacji.

**Wspólny kontrakt CSV.** Jeden filtr i zakres uprawnień dla listy i eksportu. Serwer utrwala kryteria oraz granicę odczytu, przetwarza wszystkie wyniki w porcjach, kontroluje prawa ponownie przy pobraniu i przerywa operację przy ich zmianie. Zlecenie powstaje w protokole panelu. Duży plik pobieramy strumieniowo według [wzorca eksportu projektów](../../tentaflow-core/src/services/signed_urls/issuer.rs#L39) z nowym zakresem dla danych chronionych. W tym projekcie adres jest jednorazowy, krótkotrwały i przypisany do konta oraz organizacji. Przy pobraniu serwer ponownie sprawdza uprawnienia konta w tej organizacji. Obecny eksport projektów jest wzorcem transportu, a dodatkowe kontrole wymagają implementacji. Nie wolno obciąć danych do strony tabeli ani rozmiaru jednej ramki. Raportujemy osobno liczbę wpisów i wierszy. Ustalamy stałe nagłówki, UTF-8 z BOM, średnik jako separator, poprawne cytowanie i ochronę tekstu interpretowanego przez arkusz jako formuła według wzorca [Struktury organizacji](../../tentaflow-core/src/services/org_structure/import/export.rs). Rejestrujemy wykonawcę, czas, zakres i wynik eksportu bez kopiowania zawartości do diagnostyki.

## Rejestry i powiązania (C.1)

Dwa osobne wykazy korzystają z istniejących tabel `compliance_processing_activities` i `compliance_breach_incidents`. Dodajemy odpowiedzialnego do naruszenia, numer rewizji, obsługę zapisu i archiwizacji oraz tabele powiązań obu rodzajów wpisów z katalogiem. Klucze obce muszą uwzględniać organizację. Para złożona z ID wpisu i ID zasobu występuje najwyżej raz. Indeksy obsługują oba kierunki.

**Skąd bierze się naruszenie?** Pracownik może zgłosić np. przesłanie zestawienia płac niewłaściwemu adresatowi. Źródłem informacji może być też zespół IT lub alert systemowy. Proponujemy, aby uprawniona osoba zarejestrowała zdarzenie, wskazała źródło zgłoszenia i dotknięte zbiory oraz śledziła podjęte działania. Sama nieudana odpowiedź modelu lub brak celu zadania nie tworzy wpisu naruszenia. Automatyczne wykrywanie incydentów nie jest wymienione w pokazanym kryterium.

SWZ wymaga przypisania odpowiedzialnego, statusu, powiązań z zasobami oraz historii w obu rejestrach. Konkretne statusy, moment walidacji i pozostałe pola poniżej są naszym projektem.

| Pole | Czynność przetwarzania | Naruszenie |
| --- | --- | --- |
| Status | robocza, aktywna, wycofana | otwarte, w analizie, zgłoszone, zamknięte |
| Osoba odpowiedzialna | wymagana do aktywacji | wymagana od utworzenia, niezależna od autora |
| Zasoby | jeden lub wiele | jeden lub wiele |
| Treść | cel, podstawa prawna, kategorie danych i osób, odbiorcy, przekazania, termin usunięcia, zabezpieczenia | źródło zgłoszenia, data wykrycia, opis, waga, skutki, działania, daty zawiadomień |

### Kroki użytkownika

1. Wybiera „Dodaj czynność” albo „Zgłoś naruszenie”, wypełnia opis, ustawia status i przypisuje osobę.
2. Przez „Powiąż zasoby” wyszukuje w katalogu, zaznacza jedną lub więcej pozycji i zapisuje wpis. Szkic bez kompletu pól jest wyraźnie oznaczony. Nie można odłączyć ostatniego zasobu od pełnego wpisu bez zastąpienia go innym.
3. Z wpisu otwiera kartę zasobu. Na karcie, w zakładce „Ochrona danych”, widzi wpisy z obu rejestrów i wraca do nich.
4. Zmienia osobę, status, treść lub powiązania. Wycofanie i zamknięcie wymagają powodu.
5. W zakładce „Historia” czyta autora, czas oraz wartości przed zmianą i po niej.

### Zapis i historia

- Wpis, powiązania i historia zapisują się razem albo wcale.
- Historia ma własną tabelę, obejmuje też powiązania i nie ma operacji edycji ani usuwania. Czyszczenie dziennika audytu jej nie narusza.
- Zapis na nieaktualnej wersji jest odrzucany. Użytkownik widzi obie wersje i nie traci wpisanego tekstu.
- Zachowujemy identyfikację autora i odpowiedzialnego zgodnie z polityką historii. Po dezaktywacji osoby odpowiedzialnej wpis wymaga ponownego przypisania. Usunięcie konta samego autora nie zmienia odpowiedzialnego.
- Oba rejestry i historia synchronizują się między węzłami. Dziś naruszenia nie są synchronizowane.

### Uprawnienia

Prawa odczytu i zmiany są osobne dla każdego rejestru. Serwer najpierw sprawdza prawo do wpisu, potem do relacji i metadanych katalogu. Inspektor prowadzący rejestr otrzymuje w swojej organizacji prawo wyszukiwania i odczytu metadanych potrzebnych do powiązania zasobów. Otwieranie treści zależy od praw w module źródłowym.

- Osoba z dostępem tylko do zasobu nie widzi zakładki ani liczby wpisów. Bezpośrednie zapytanie daje tę samą odmowę niezależnie od tego, czy powiązania istnieją.
- Jeśli zakres wpisu dopuszcza odczyt relacji i ID, ale nie szczegóły zasobu, pokazujemy neutralny identyfikator bez nazwy i przejścia. Bez prawa do relacji pomijamy ją również w historii i pliku.

### Eksport CSV

- Każdy rejestr ma osobny plik zgodny z filtrami ekranu, z kompletem dozwolonych identyfikatorów powiązanych zasobów.
- Wymaga prawa odczytu rejestru i prawa eksportu.
- Jeden wiersz to jeden wpis. Kolumna `asset_ids` zawiera uporządkowaną listę stabilnych ID oddzielonych znakiem pionowej kreski. Identyfikatory katalogowe nie zawierają tego znaku. Dołączamy ID wpisu, wszystkie dozwolone pola rejestru, status, odpowiedzialnego i daty.
- Serwer neutralizuje formuły, niczego nie ucina bez informacji i odnotowuje pobranie w audycie.

Punkty integracji względem `tentaflow-core` to `src/compliance/repository.rs`, `src/dispatch/compliance_admin.rs`, `src/sync/core_registry.rs`, `src/services/org_structure/import/export.rs` i `src/services/signed_urls/issuer.rs`.

## Ewidencja zadań AI (C.2)

Wymagania ze zdjęcia SWZ obejmują automatyczny zapis każdego zadania ML w jednym widoku szczegółów (C.2.1 i C.2.2), zapis celu i odwołania do czynności wewnętrznej lub zewnętrznej niezależnie od C.1 (C.2.3), oznaczanie danych osobowych z metadanych zbioru lub ręcznie z wykazem braków (C.2.4) oraz filtrowanie i eksport CSV zgodnie z uprawnieniami (C.2.5). Naszą decyzją jest osobna, trwała ewidencja metadanych w głównej bazie organizacji, niezależna od dziennika Zdarzeń o domyślnej retencji 30 dni. Ewidencja nie kopiuje treści promptów ani surowych dokumentów i ma respektować [obecną politykę audytu AI](../../tentaflow-core/src/compliance/repository.rs#L234) z minimum 183 dni. Ta liczba pochodzi z produktu. Pokazany fragment SWZ nie określa okresu.

### Kontrakt danych i gwarancje

Projekt przewiduje pięć tabel w `tentaflow.db`, replikowanych między węzłami w obrębie organizacji.

- `ml_jobs` przechowuje jedno zadanie użytkownika z `task_id`, `org_id`, opcjonalnym `parent_task_id` dla samodzielnie zleconego zadania potomnego, rodzajem operacji, czasem startu i końca, statusem oraz trwałym zrzutem konta inicjującego (typ, ID i nazwa, bez zerowania po usunięciu konta).
- `ml_job_operations` zapisuje identyfikowalne operacje zadania i łączy je wspólnym ID ze Zdarzeniami.
- `ml_job_attempts` zapisuje każdą próbę na węźle z faktycznym ID modelu, wersją, źródłem wersji, wynikiem i czasem.
- `ml_job_inputs` wiąże zadanie i próbę z wieloma wejściami przez `asset_id` katalogu oraz `manifest_id` stanu zbioru. Dla dokumentów przypina wybrane ID, wersje plików, fragmenty i wersje ocen obowiązujące w chwili użycia.
- `ml_job_privacy_history` utrwala zmiany flagi prywatności, celu i odwołania z autorem, czasem i zakresem.

Wprowadzamy dwie synchroniczne bramki. Przed startem zadania zapisujemy trwale `ml_jobs`, a przed wywołaniem modelu zapisujemy próbę z rozpoznaną wersją modelu i manifestami wejść po wyszukaniu dokumentów i wyborze wykonawcy. Wynik zamykamy osobnym zapisem z powiązanym ID, również dla błędu i anulowania. Odróżniamy przygotowaną próbę od potwierdzonego wykonania. Brak zapisu blokuje start zadania lub próby. Po awarii węzła mechanizm odzyskiwania zamyka niedomknięte wpisy statusem `przerwane_wynik_nieznany`, bez zgadywania wyniku.

### Życie zadania, pokrycie ścieżek i punkty integracji

Zadanie przyjmuje stany `w_toku`, `zakonczone`, `blad`, `anulowane` i `przerwane_wynik_nieznany`. Wymaganie C.2.1 obejmuje każde zadanie ML, dlatego przed odbiorem pokrywamy wszystkie czynne drogi platformy i weryfikujemy je testem kompletności w CI.

| Obszar | Punkty integracji w `tentaflow-core` |
| --- | --- |
| Rejestr C.2, retencja i sync | `src/compliance/`, `src/db/migrations.rs`, `src/sync/core_registry.rs`, `src/dispatch/compliance_admin.rs` |
| Czat, API OpenAI/Anthropic, routing | `src/services/runtime/executor.rs`, `src/routing/` (`chat.rs`, `streaming.rs`, `embeddings.rs`, `direct_run.rs`), `src/api/openai/server.rs` |
| Przepływy, agenty i usługi | `src/flow_engine/dispatcher.rs`, `src/flow_engine/dispatchers_impl/`, `src/agents/run_manager.rs`, `src/services/service_call.rs` |
| ML Studio (treningi, destylacja, inferencja) | `src/dispatch/ml_studio.rs`, `src/ml_studio/` (`train_*.rs`, `distill.rs`, `autolabel_recog_dataset.rs`, `export_llm.rs`, `infer.rs`, `repository.rs`) |
| Projekty, kamery, mowa i CLI | `src/project_studio/` (`generation.rs`, `summary.rs`, `tentagraf.rs`), `src/vision/`, `src/routing/stt.rs`, `src/routing/tts.rs`, `src/code_studio/` |

Ciągłą analizę kamer dzielimy na segmenty sesji zamykane i otwierane na nowo przy zmianie modelu, konfiguracji lub strumienia. Każda przetworzona porcja ma zakres klatek lub wiadomości i przypisaną wersję. W Code Studio zlecenie CLI wymaga udokumentowanej wersji i ewidencji rzeczywistych wywołań. W konfiguracji objętej C.2 każde wywołanie modelu przez narzędzie, także zagnieżdżone, kierujemy przez bramę `/v1` TentaFlow z przypiętą wersją. Wykluczamy bezpośrednią komunikację narzędzia z dostawcą poza tą bramą. Integracja, w której nie da się tego zapewnić, wymaga przebudowy i pozostaje zablokowana do wyjaśnienia.

W macierzy zestawiamy [źródła zleceń](../../tentaflow-core/src/flow_engine/dispatcher.rs#L247) z rodzajami modeli i ścieżkami wykonania. Sprawdzić również dodatki, bota spotkań, harmonogram, procesy, TentaBus, testy modeli w panelu, pracę w tle, lokalną inferencję i przekazania mesh. Oddzielnie przetestować żądania strumieniowe i zwykłe, embeddingi, reranking, mowę, obraz, wideo, OCR, generowanie oraz wszystkie aktywne usługi ML. Każde wejście omijające wspólnego wykonawcę musi korzystać z tych samych reguł zapisu.

### Wersjonowanie wejść i modeli

Wymaganie C.2.1 żąda jednoznacznego ustalenia danych i wersji modelu. Dla każdej wersji zachowujemy w katalogu trwały opis stanu, czyli manifest. Okres przechowywania surowych danych uzgadniamy oddzielnie. Manifest utrwala listę elementów i sumy SHA-256. W ML Studio obejmuje również adnotacje i podział danych. Zmiany wierszy tworzą nowe wersje. Model czyta dokładnie przypięty stan. Nie wolno wykonać ponownego odczytu zmiennej ścieżki po zapisaniu manifestu.

| Źródło | Dowód użytego stanu |
| --- | --- |
| ML Studio | Niezmienna wersja wierszy lub plików, adnotacji i podziału, również przy dostrajaniu LLM. |
| Projekt, RAG, dokumenty | Rewizja kolekcji, ID i wersje dokumentów, wybór i kolejność użytych fragmentów, rozróżnienie wejść wyszukiwania i generowania. |
| S3 i TentaNAS | ID wersji obiektu lub utrwalona migawka konkretnych obiektów. Sama ścieżka, data ani ETag nie identyfikują jednoznacznie stanu. |
| Strumień | ID źródła i segmentu, granice wiadomości lub klatek, utrwalone odniesienie do faktycznego wejścia. |
| Wejście doraźne | Tekst dostarczony jako zbiór, załącznik, strona WWW lub audio dostają ograniczone uprawnieniami ID i identyfikator utrwalonej wersji. Rozmiar i skrót są danymi pomocniczymi. Gdy źródło nie zachowuje wersji, konieczna jest dozwolona migawka lub odmowa startu. |

Zwykłe pytanie tekstowe bez żadnych zbiorów, załączników ani pobranych dokumentów nie blokuje startu. Zapisujemy `inputs = []` i „Bez zbiorów wejściowych”. Od połowicznego zapisu odróżnia je jawne potwierdzenie braku zbiorów. Sam brak zbioru nie rozstrzyga o danych osobowych w tekście pytania ani w historii rozmowy. Analiza tekstu podlega tym samym zasadom ewidencji, przy minimalnym zapisie metadanych. Cel i oznaczenie nadal można zapisać. W razie użycia danych w dalszym kroku dopisujemy je do właściwej próby.

Wersja modelu pochodzi wyłącznie z wiarygodnego źródła, takiego jak rewizja z `src/hub/model_store.rs` z identyfikacją wybranego artefaktu, SHA-256 wag i użytych adapterów lub przypięta wersja potwierdzana przez dostawcę. Sama wersja silnika lub identyfikator obrazu kontenera bez jednoznacznego powiązania z wagami nie wystarczy. Rozbieżność wersji po odpowiedzi wymaga oznaczenia, wyjaśnienia i wstrzymania kolejnych prób tej integracji. Nie zgadujemy wersji, a alias z datą nie wystarcza. Nierozpoznawalny model CLI lub dostawcy blokuje tę drogę.

Trening od zera rezerwuje przed startem ID i wersję powstającego modelu, zaznacza „bez modelu bazowego” i zapisuje identyfikator silnika oraz przypiętą wersję algorytmu lub pakietu w roli `silnik_treningu`, a po sukcesie dopina nowy model w roli `model_wynikowy` z ID i SHA-256 artefaktu. Destylacja i fine-tuning zapisują osobno role `model_nauczyciel`, `model_bazowy` i `model_wynikowy`.

### Metadane prywatności i wykaz „Do uzupełnienia”

Dla C.2.4 proponujemy trzy stany pola danych osobowych (`tak`, `nie`, `nie_okreslono`), bo brak wiedzy nie oznacza `nie`. W przypadku plików metadaną wytwarza lokalny model po odczytaniu treści, z użyciem OCR tam, gdzie jest potrzebny. Klasyfikacja jest osobnym zadaniem z dowodem wersji modelu i pliku. Zapis wyniku nie wyzwala kolejnego skanowania. Nowa wersja czeka na własną ocenę. Brak odczytu lub niepewny wynik uruchamia automatyczne ponowienie, a nierozwiązane wyjątki trafiają do „Katalog danych → Do sprawdzenia”.

Wynik zadania obliczamy tylko z wejść użytych przez jego modele, łącznie z oceną trafności i ponowieniami. Dowolne `tak` wśród faktycznie użytych wersji ustawia `tak`. Jeśli żadne wejście nie ma `tak`, ale co najmniej jedno jest nieustalone, zachowujemy `nie_okreslono`. Wartość `nie` wymaga kompletu ocen bez wykryć. Pokazujemy źródło `metadane_zbioru` z identyfikatorem konkretnej decyzji dla pliku. Inne rodzaje danych zachowują właściwe metadane swoich wersji. Ręczna zmiana wymaga osobnego uprawnienia, zapisuje źródło `reczne`, powód i wpis w historii zmian.

Zapisujemy pierwotną flagę każdego użytego wejścia. Późniejsze zmiany w katalogu jej nie nadpisują. Gdy użyta wersja dopiero później dostanie ocenę `tak`, samo zadanie dostaje `tak`, bo pracowało na tych danych. Zapis próby zostaje bez zmian, a karta podaje datę tej oceny. Inicjator z prawem uzupełnienia własnego zadania może dodać oznaczenie, ale nie zdejmuje automatycznego oznaczenia. Korekta wymaga odrębnego uprawnienia, uzasadnienia i zachowania obu stanów.

Oddzielamy cel i czynność od podstawy prawnej. Usuwamy przypisanie jednej domyślnej podstawy wszystkim zadaniom w `src/compliance/ai_gateway.rs`. Historyczna domyślna wartość nie jest dowodem osobnej decyzji dla zadania. Cel i odwołanie pochodzą z zatwierdzonej reguły dla konkretnej operacji, np. klasyfikacji lub odpowiedzi w określonym przepływie. Treść dokumentu i sam projekt nie wyznaczają celu. Odwołanie wskazuje `internal_activity_id` (gdy C.1 jest aktywne) albo `external_activity_id` z opcjonalną nazwą rejestru, więc C.2 działa także bez C.1. Wykaz „Do uzupełnienia” pokazuje zadania z `personal_data = tak` bez celu lub bez odwołania (także oba braki). Po usunięciu białych znaków puste wartości są brakami. Przechowujemy wybraną parę z jej źródłem i rozstrzygamy konflikt reguł przez świadomy wybór użytkownika. Sam brak dostępu do szczegółów czynności nie zmienia zapisanego odwołania. Osobny filtr pokazuje `nie_okreslono`.

### Szczegóły zadania, filtry i eksport CSV

Dla C.2.2 projektujemy jeden widok szczegółów w sekcji Ochrona danych z inicjatorem, czasem, operacją, wejściami i wersjami, operacjami i próbami z faktycznymi modelami, prywatnością, celem, czynnością oraz przejściem do Zdarzeń.

Dla C.2.5 serwer stosuje jednocześnie okres rozpoczęcia zadania, konto inicjujące, ID zbioru i wersję modelu. Okres ma lewą granicę domkniętą, prawą otwartą i widoczną strefę czasową. Zapytanie `EXISTS` wiąże zbiór i model z tą samą próbą. Na liście jedno zadanie występuje raz. Karta pokazuje pełny dozwolony kontekst i podświetla dopasowania.

CSV zachowuje powiązania. Jeden wiersz odpowiada dopasowanej próbie i zawiera ID zadania, operacji i próby, inicjatora, czas startu zadania i próby, operację, wynik, ID i wersję modelu, oznaczenie danych osobowych, cel oraz typ i ID odwołania. Kolumna `inputs` zawiera identyfikatory i wersje zasobów dla danej próby, a przy dokumentach również listę użytych plików z wersjami i wskazaniem decyzji. Zapisujemy JSON z obowiązkowym cytowaniem CSV, bez cytatów z dokumentów. Pozostałe wejścia tej samej próby pozostają w widocznym zakresie. Zadanie bez rozpoczętej próby ma osobny wiersz ze stanem. Nie tworzymy iloczynu wszystkich zbiorów i modeli zadania.

## Zdarzenia od rozmowy do próby

To dodatkowa potrzeba użytkownika. Samo drzewo nie zamyka żadnego z kryteriów. Zachowujemy istniejący wybór czasu, filtry, oś przebiegu, kolory źródeł i inspektor. Zmieniamy zasady wiązania i układ wierszy.

| Poziom | Co użytkownik zobaczy | Jak ustalamy przynależność |
| --- | --- | --- |
| Import wielu plików | Osobna gałąź ze zbiorem, liczbą analiz i wersją. Pod nią są nazwy lub dozwolone ID plików, wersje i wywołania. | Jedno `import_id` na operację przyjęcia, osobne `task_id` na klasyfikację pliku. Ponowiony import ani podobna nazwa nie łączą różnych operacji. |
| Rozmowa | Rozwijany wiersz z nazwą lub neutralną etykietą, źródłem, inicjatorem, czasem ostatniej aktywności, liczbą pytań i sygnałem błędu | Serwer nadaje `conversation_id` na podstawie organizacji, kanału, uprawnionego właściciela lub współdzielonego obiektu i sesji. Tekst i głos tej samej rozmowy trafiają razem. Surowe `session_id` klienta nie jest globalne. |
| Pytanie | Numer w rozmowie, czas, dopuszczalny skrót, liczba wywołań i wynik | `question_id` powstaje raz na wiadomość inicjującą. Wznowienie kontynuuje właściwe pytanie, kolejne pytanie ma nowe ID. Iteracja agenta i prośba o zgodę są krokami. `run_id` oznacza przebieg wykonawczy, których może być kilka. |
| Wywołanie | Nazwa czynności lub modelu, czas, stan i wynik. Wcięcie oraz pionowe łączniki pokazują zagnieżdżenie | Każde wykonanie bloku ma własny `span_id` i jawny `parent_span_id`. Dla operacji modelowej to ID logicznego wywołania. Narzędzia i podagenci mogą mieć dzieci. Dodatkowe zależności grafu pokazujemy w szczegółach, bez powielania wiersza. |
| Próba | Konkretny model z wersją, węzeł, czas, wynik i przyczyna ponowienia | `attempt_id` identyfikuje jedną próbę. Nowe wykonanie otrzymuje nowe ID, retransmisja tej samej wiadomości zachowuje dotychczasowe. Pojedynczą próbę można pokazać od razu w szczegółach. |

### Co trzeba zmienić w kodzie

1. **Przenosić identyfikatory przez całą ścieżkę.** [Czat](../../tentaflow-core/www/js/modules/chat.js#L864), [routing](../../tentaflow-core/src/routing/mod.rs#L445) i [bezpośrednie wykonanie](../../tentaflow-core/src/routing/direct_run.rs#L80) muszą zachować tę samą rozmowę. Kontekst pytania i rodzica przekazujemy przez przepływ, utworzenie podagenta, wywołanie narzędzia, strumień i mesh. ID wywołania podane przez dostawcę ma znaczenie lokalne. Zapewniamy zgodność kontraktu CBOR po obu stronach w jednej zmianie.
2. **Zapisywać prawdziwe relacje.** W [rejestratorze postępu](../../tentaflow-core/src/events/progress_log.rs#L627) identyfikujemy początek, dane wejścia i wyjścia, wynik, błąd i koniec po ID wykonania i próby. Przechowujemy relację uruchomienia dziecka. W [przetwarzaniu osi](../../tentaflow-core/www/js/lib/run-events.js#L304) usuwamy przypisania według ostatniego agenta i wspólnego ID bloku. Kolejność nadejścia służy wyświetlaniu, nigdy ustalaniu rodzica.
3. **Grupować przed stronicowaniem.** Rozszerzamy [protokół](../../tentaflow-protocol/src/events.rs), [zapytania](../../tentaflow-core/src/events/browse.rs) i [obsługę żądań](../../tentaflow-core/src/dispatch/events_browser.rs). Po sprawdzeniu praw serwer wybiera pasujące korzenie i zwraca ich dozwolone liczniki. Osobno doładowuje pytania i gałęzie. Indeksy zaczynają się od organizacji i ID rozmowy, pytania lub rodzica. Kursor pamięta granicę odczytu, porządek i jednoznaczne ID. Nowe elementy pojawiają się po świadomym odświeżeniu. Nie zmieniamy klucza zaznaczenia po pobraniu kolejnej strony.
4. **Pozwolić odnaleźć trafienie.** Model znaleziony jedynie w danych wywołania otwiera ścieżkę do niego. Odróżniamy liczbę dopasowań od dostępnej całości. Zachowujemy kontekst rodziców bez wyświetlania nieuprawnionej treści. Po wyborze wiersza [lista](../../tentaflow-core/www/js/modules/events.js#L181), oś i inspektor wskazują ten sam element. Powrót z karty zadania przywraca zakres, gałąź, wiersz i fokus. Na klawiaturze strzałki obsługują gałęzie, Enter szczegóły. Na wąskim ekranie pozostaje ścieżka powrotu.
5. **Pokazać ograniczenia.** Tytuł czatu pozostaje lokalny, dopóki użytkownik nie ma uprawnionego źródła tej nazwy. W innym kontekście stosujemy np. „Czat z 12:41” i „Pytanie 2”. Zadanie API bez sesji ma własny korzeń. Faktycznie brakujący rodzic daje oznaczenie „Niepowiązane”, a ubytek danych „Przebieg niepełny”. Przy opóźnionym dostarczeniu rodzica uzupełniamy gałąź na podstawie ID. Ukrycie z powodu praw nie może zdradzać istnienia niedostępnej gałęzi.

### Niezawodność między węzłami

Węzeł przyjmujący odpowiada za spójny zapis zadania. Zdalny wykonawca zgłasza ostatecznie wybraną wersję i wejścia przed wywołaniem, czeka na trwałe potwierdzenie próby i odsyła wynik z tym samym ID. Nie rozpoczyna drugiego niezależnego zadania na podstawie samego przekazania. Utrata łączności po wysłaniu wymaga uzgodnienia wyniku. Brak potwierdzenia nie upoważnia do automatycznego powtórzenia operacji o nieznanym skutku.

- Dla zapisów ewidencji wymagamy trwałości również po awarii zasilania. Zweryfikować dedykowaną ścieżkę SQLite z `synchronous=FULL` wobec [domyślnego NORMAL](../../tentaflow-core/src/db/mod.rs#L328). Zmierzyć opóźnienie startu, obciążenie i koszt przy strumieniach. Potwierdzenie może dotyczyć utrwalonej paczki prób przed ich rozpoczęciem.
- Wykorzystać [rejestr synchronizacji](../../tentaflow-core/src/sync/core_registry.rs#L725) do przesyłania do uprawnionych węzłów metadanych i zmian z deduplikacją, bez surowych rozmów. Jeden wyznaczony węzeł porządkuje rewizje każdego wpisu, także czynności i naruszeń. Przy jego niedostępności odczyt podaje stan synchronizacji, a zapis czeka na jednoznaczne rozstrzygnięcie własności. Relacje, zmiany i historia zachowują wspólną wersję. Przy braku potwierdzenia kompletności pokazujemy zakres i czas ostatniej synchronizacji. Pełny eksport czeka na spójny stan.
- Zaplanować oddzielne okresy dla manifestów, historii wpisów, materiałów wejściowych i diagnostyki. Uzgodnić je z właścicielem danych. Sprawdzić izolację według organizacji i reguły czyszczenia w istniejącym audycie przed powiązaniem go z nowymi akcjami. Egzekwować usuwanie także na replikach i w plikach tymczasowych CSV. Oznaczyć stan dostępności, datę i przyczynę usunięcia. Zweryfikować możliwość jednoznacznej identyfikacji danych w całym wymaganym okresie.

## Ekrany i nawigacja

### Miejsca

- **Ochrona danych** ma zakładki Zadania AI, Do uzupełnienia, Czynności oraz Naruszenia. Widać tylko dozwolone. Dotychczasowy generator „Dokumenty RODO” pozostaje dostępny jako ostatnia zakładka dla uprawnionych.
- **Katalog danych** ma osobną pozycję menu. Pokazuje zasoby, do których użytkownik ma dostęp na poziomie metadanych. Inspektor może znaleźć i powiązać zbiór bez otwierania jego zawartości.
- **Zdarzenia** służą diagnozie. Otwierają się jako drzewo, a oś czasu pozostaje drugim widokiem.

Menu musi zależeć od uprawnień w organizacji. Dziś `src/dispatch/handlers.rs` zwraca tylko rolę konta, więc inspektor ochrony danych nie zobaczyłby tej sekcji.

### Karta zadania AI

Jedna strona pokazuje kolejno kto i kiedy, dane z wersjami, model z wersją, cel i czynność oraz próby. Obok każdej wartości widać jej źródło, na przykład „plik PL-0012-01, wersja 3” lub „z reguły klasyfikacji plików”.

Platforma nie pyta o cel przy każdej wiadomości. Uprawniona osoba ustawia je raz dla powtarzalnej operacji. Klasyfikacja ma własną regułę, a pytanie do czatu może mieć inną. Braki trafiają do „Do uzupełnienia”, gdzie widać dokładnie, którego pola brakuje. Ewentualna edycja zbiorcza wymaga wspólnego celu i wyraźnego potwierdzenia listy zadań. Zadanie znika z wykazu dopiero po podaniu celu i odwołania.

### Przejścia

| Skąd | Dokąd |
| --- | --- |
| Dodanie dokumentu | Karta automatycznie utworzonego lub zaktualizowanego zbioru |
| Plik w katalogu | Wynik, historia decyzji, zadanie klasyfikacji oraz inne zadania, które użyły tej wersji |
| Użyty plik na karcie zadania | Właściwa wersja dokumentu i zbioru, zgodnie z uprawnieniami |
| Wiadomość w czacie | Pytanie w Zdarzeniach |
| Pytanie w Zdarzeniach | Karta zadania AI i z powrotem |
| Zbiór na karcie zadania | Karta zasobu na użytej wersji, gdy wolno czytać jej metadane |
| Czynność na karcie zadania | Wpis wewnętrzny, gdy wolno go otworzyć, albo dopuszczony do odczytu identyfikator zewnętrzny |

Powrót przywraca filtry, rozwinięcie i miejsce na liście. W adresie dopuszczamy neutralne identyfikatory i filtry bez danych wrażliwych. Tekst prywatnego wyszukiwania zostaje w stanie sesji.

### Stany

| Sytuacja | Co widzi użytkownik |
| --- | --- |
| Pusty rejestr | Krótki opis i przycisk dodania, jeśli wolno mu dodawać |
| Brak zadań do uzupełnienia | Potwierdzenie oraz liczba zadań z nieokreślonym oznaczeniem danych |
| Filtr bez wyników | „Wyczyść filtry” |
| Adres bez uprawnień | „Brak dostępu”, bez potwierdzania istnienia |
| Zasób usunięty | Identyfikator i data usunięcia |
| Szczegóły Zdarzeń wygasły | Pełna karta zadania i informacja o wygaśnięciu przebiegu |
| Węzeł nie odpowiada | „Lista niepełna” i informacja, kiedy pełny eksport będzie możliwy |
| Ewidencja nie działa | Zadanie nie startuje, a treść pytania zostaje w polu |
| Nieznana wersja modelu | Model oznaczony przed wyborem, z powodem blokady |
| C.1 wyłączone | Bez obu rejestrów, z polem na zewnętrzny identyfikator |

W produkcie stosujemy komponenty `tf-*`, mechanizm tłumaczeń panelu, dostępne motywy i pełną obsługę klawiaturą. Kierunek wizualny to [TentaQuant](../../mockups/tentaquant-20260903/SPEC.md) i obecna [przeglądarka Zdarzeń](../../tentaflow-core/www/css/events.css). Na telefonie poziomy drzewa otwierają się kolejno.

## Kolejność wdrożenia

Punktem wyjścia dla etapu 1 jest [mapa wywołań i prób C.2](pokrycie-ml.md). Obejmuje wszystkie 14 źródeł zleceń i 10 rodzajów usług zadeklarowanych w sprawdzonej wersji kodu oraz odrębne drogi ML Studio. Zespół wdrożeniowy powinien powiązać ją z konkretnymi aktywnymi integracjami, ich konfiguracją i dowodami z instalacji odbiorowej.

| Etap i odpowiedzialność | Praca i zależności | Co musi dać się pokazać przed przejściem dalej |
| --- | --- | --- |
| 1. Produkt, administrator danych i zespół wykonawczy | Spis wejść, wykonawców i źródeł każdego włączonego modelu. Uzgodnienie zakresu, dopuszczonych wersji, okresów retencji i polityki braku ewidencji. | Macierz „wejście → model → dowód wersji → źródła danych → test” z właścicielem każdego wiersza. Osobna lista integracji bez potwierdzalnej wersji wraz z wpływem na użytkowników. |
| 2. Baza, autoryzacja i protokół | Wspólny kontekst organizacji, migracje ról, identyfikatory, katalog i manifesty, dziennik zmian, synchronizacja i kontrola eksportu. | Jedna osoba w dwóch organizacjach dostaje odrębne wyniki. Start z kopii starej bazy i od zera daje te same nowe możliwości. Starsze wpisy zachowują jawny zakres braków. |
| 3A. Dokumenty i uczenie maszynowe | Po etapie 2. Automatyczny spis istniejących źródeł, odczyt całych dokumentów, OCR, lokalny model, ponowienia, wersjonowanie ocen i weryfikacja wyjątków. Zapis przed wywołaniem każdego modelu. | W mieszanym folderze wyniki dotyczą konkretnych plików. Powtórzenie importu nie tworzy duplikatów. Przejście [prób jakości i aktualizacji](klasyfikacja-plikow.md#wdrożenie-i-jakość) na danych reprezentatywnych. |
| 3B. Zespół AI i interfejs | Przekrój przez czat, dokumenty projektu, dwa modele, ponowienie i zdalne wykonanie. Utrwalenie danych, jedna karta, rozwijane Zdarzenia, eksport. | Jedno pytanie można prześledzić w obu kierunkach. Po edycji zbioru, przełączeniu modelu i usunięciu diagnostyki odczyt dawnych wersji jest zgodny ze stanem wykonawcy. |
| 4A. Rejestry i katalog | Po etapie 2, równolegle z etapami 3A i 3B. Prowadzenie obu rejestrów, linki w obie strony, odpowiedzialni, historia, obsługa konfliktów i CSV. | Przechodzą próby od C.1.1 do C.1.5 na obu rejestrach. |
| 4B. Właściciele integracji AI | Po etapach 3A i 3B objąć wszystkie pozostałe ścieżki, również działające poza wspólnym routerem. Dokończyć oznaczenia, wykaz braków i filtry. Dodać wybór wewnętrzny po 4A. | Przechodzą próby od C.2.1 do C.2.5 także bez C.1. Nie ma nieobjaśnionych różnic między uruchomieniami a zapisami. |
| 5. QA, operacje i dokumentacja | Migracja próbna, wielowęzłowość, awarie, wydajność, dostępność, odbiór i utrzymanie. | Protokół prób z dowodami, podręczniki i procedury poniżej. Akceptacja C.1 i C.2 osobno. |

### Przed zamknięciem zakresu

Do potwierdzenia z pełną SWZ i wzorem umowy pozostają definicja zadania dla strumieni i narzędzi zewnętrznych, wystarczalność manifestu po usunięciu treści, wykaz zasobów katalogu, wymagany horyzont odczytu i termin dostawy. Do tego czasu plan zakłada pełne pokrycie aktywnych ścieżek i możliwość jednoznacznego ustalenia wejść. Jeśli integracja tego nie zapewnia, wymaga zmiany po stronie wykonawcy lub udokumentowanego rozstrzygnięcia zakresu. Samo ukrycie funkcji nie stanowi dowodu spełnienia.

## Próby odbiorowe

Poniższe czynności opisują **przyszły odbiór produktu**. Makiety mogą pokazać drogę przez ekran, natomiast uprawnienia, automatyczny zapis, awarie i kompletność wymagają sprawdzenia na działającej instalacji. Dla każdej próby zachować identyfikatory, rolę, czas, oczekiwany i rzeczywisty wynik oraz zanonimizowany dowód.

**Dane próbne.** Dwie organizacje, dwie osoby, konto usługowe i inspektor. Dwa zbiory A i B, dwie wersje A, modele X i Y z wersjami. Przypadek bez rejestru wewnętrznego oraz konto z samym prawem do zasobu. Odtworzyć również na drugim węźle.

| Punkt | Czynność i wynik wymagany | Próba przeciwna |
| --- | --- | --- |
| C.1.1 | Dodać, odczytać i zmienić czynność oraz naruszenie. Po ponownym wejściu widać aktualne dane obu wpisów. | Użytkownik tylko do odczytu nie może zapisać zmiany także przez bezpośrednie żądanie. |
| C.1.2 | Każdy z obu wpisów połączyć z A i B. Przejść z wpisu do A, z A do obu wpisów. Odłączyć B od jednego i sprawdzić oba kierunki. | Zmiana nazwy A nie rozrywa relacji. Odwołanie do zasobu obcej organizacji odrzucone. |
| C.1.3 | Inspektor widzi dozwolone powiązania. Opiekun A bez odczytu rejestrów nie widzi żadnego śladu wpisów. | Wyszukiwanie, licznik, historia, eksport i bezpośredni adres nie ujawniają wpisu. Powtórzyć po cofnięciu prawa w otwartej sesji. |
| C.1.4 | Dwie osoby kolejno zmieniają odpowiedzialnego, status i zasób w obu rejestrach. Historia zawiera autora, czas i zakres każdej zmiany. | Przy równoległych edycjach tej samej wersji, także z dwóch węzłów, jeden zapis wymaga rozwiązania konfliktu. Nieudana transakcja nie pozostawia częściowej historii. |
| C.1.5 | Pobrać oba CSV dla wyniku większego niż jedna strona. Zestawić wszystkie dozwolone ID wpisów i powiązań z danymi kontrolnymi. | Zweryfikować polskie znaki, cudzysłów, wielowierszową treść, separator i dane przypominające formułę. Odczyt bez eksportu nie pozwala pobrać pliku. |
| C.2.1 | Dla każdej drogi z macierzy uruchomić zadanie. Niezależnie porównać przyjęte zlecenia i faktyczne wywołania wykonawcy z ID, inicjatorem, czasem, operacją, wersjami wejść i modeli w ewidencji. | Zmienić zawartość A pod tym samym ID, etykiety, przypisanie modelu i konto. Pierwszy rekord zachowuje poprzednie wersje. Błąd zapisu przed startem nie może dopuścić do wysłania próby. |
| C.2.2 | Otworzyć pojedynczą kartę zadania z wieloma modelami i zbiorami. Bez otwierania dzienników odczytać wszystkie pola C.2.1 z przypisaniami do prób. | Wycofać dostęp do surowego pliku i usunąć diagnostykę. Uprawniony audytor nadal widzi metadane. |
| C.2.3 | Zapisać cel i wewnętrzną czynność. Dla drugiego zadania przy wyłączonym C.1 zapisać cel i zewnętrzne ID. Odczytać po ponownym logowaniu. | Sama podstawa prawna, puste ID ani odwołanie do naruszenia lub obcej organizacji nie zamykają braku. |
| C.2.4 | Oznaczyć jedno zadanie na podstawie metadanych i drugie ręcznie. Przygotować cztery kombinacje obecności celu i odwołania. W wykazie mają być dokładnie trzy niekompletne. | Uzupełnienie jednego z dwóch braków pozostawia wiersz. Po obu znika. Niedozwolona zmiana jest odrzucana. Stan nieustalony trafia do osobnego filtra. |
| C.2.5 | Łączyć i rozdzielać filtry okresu, konta, zbioru oraz wersji modelu. Porównać ID wszystkich wyników z CSV oraz liczbę zadań i prób. | Gdy próby dotyczą wyłącznie A z X oraz B z Y, wyszukanie A z Y nie może sugerować ich użycia razem. Sprawdzić granice czasu, inne organizacje i utratę prawa przed pobraniem. |

**Dodatkowa próba automatyzacji.** Do jednego projektu dodać instrukcję, listę płac i nieczytelny skan. Upewnić się, że nie trzeba ręcznie tworzyć katalogu. Zadać pytanie tylko o instrukcję, a potem o oba czytelne pliki. Sprawdzić oznaczenia, dokumenty użyte przy porządkowaniu trafień i odpowiedzi, powiązania w CSV oraz kolejkę nierozstrzygniętych odczytów. Zastąpić wypłaty neutralnym tekstem i sprawdzić poprzednią kartę. Powtórzyć po zmianie modelu oraz podczas równoległej aktualizacji.

### Regresje Zdarzeń i odporność

**Dwa importy.** Dwukrotnie wczytać pliki o identycznych nazwach w osobnych operacjach. Rozwinąć oba importy, znaleźć plik po ID i przejść do zadania klasyfikacji. Nie mogą powstać fałszywe związki z innym importem, pytaniem w czacie ani późniejszą wersją.

1. **Dwa pytania, pięć dawnych nagłówków.** Jedna rozmowa, pierwsze pytanie z dwiema iteracjami, drugie bez nich. Oczekujemy jednego korzenia i dwóch pytań niezależnie od kolejności doładowania. Powtórzyć przy tej samej wartości sesji u innego użytkownika i w innej organizacji.
2. **Dwaj agenci z blokiem `m1`.** Przepleść początki i końce obu gałęzi, wywołanie narzędzia, ponowienie z innym modelem i zdarzenie otrzymane po czasie. Każdy wynik ma właściwego rodzica i czas, wskazanie na osi odpowiada wybranemu wierszowi.
3. **Jedno trafienie w `step_io`.** Filtr po modelu ma pokazać to trafienie i drogę do niego. Sprawdzić też sesję bez nazwy, wywołanie API bez sesji, brak rodzica i powrót z karty. Nie podwajać liczników ani nie dopasowywać po bliskości czasowej.
4. **Przerwania i przeciążenia.** Zatrzymać węzeł przed wysłaniem, w trakcie strumienia oraz po wykonaniu przed potwierdzeniem. Przepełnić diagnostykę, wznowić synchronizację, powtórzyć komunikat i zweryfikować jedną tożsamość każdej próby. Sprawdzić błąd, anulowanie, brak miejsca, nieznany wynik oraz odmowę uruchomienia bez wersji.
5. **Kontrakt dla kolejnych wersji.** Test integracyjny porównuje niezależny zapis przy wejściu do wykonawcy z ewidencją. Nowa droga modelowa bez pozycji w macierzy i pokrycia testem blokuje wydanie. Testy trwałe dotyczą uprawnień, integralności, protokołu, migracji i opisanych regresji. Przejście przez ekrany pozostaje scenariuszem odbiorowym.

**Pakiet przekazania.** Spis aktywnych integracji i ograniczeń, wyniki wszystkich prób, zanonimizowane pliki CSV ze słownikiem pól, instrukcje użytkownika i administratora, matryca uprawnień, procedura retencji, kopii, odtworzenia i obsługi przerwanej synchronizacji. Utrzymanie obejmuje alarmy o brakujących wpisach i nieuzgodnionych wynikach, pomiar czasu zapisu i test po każdej zmianie wykonawcy. Przed zobowiązaniem ustalić z właścicielem kontraktu odpowiedzialność za dokumentację, gwarancję, utrzymanie i termin z wzoru umowy.
