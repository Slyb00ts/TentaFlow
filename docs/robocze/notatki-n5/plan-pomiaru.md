# N5. Pomiar zapisu, wyszukiwania i izolacji notatek

Zbudowano [korpus 200 000 dokumentów](wyniki-korpusu.md). Osobne pomiary obejmują
[odczyt w addonie i podpisane udziały](../notatki-n4/n5-acl.md), [referencję FTS5](wyniki-fts5.md)
oraz [wyszukiwanie wektorowe](wektory.md). [Stan integracji](#stan-integracji) opisuje
aktualne połączenie z panelem i z magazynem na innym węźle.

Pierwsza część dokumentu zachowuje założenia sprzed wyboru topologii z
[planu Notatek, sekcje 6 i 12](../../NOTATKI_PLAN.md). Rozkłady danych i obciążenie w tej
części są propozycją. Parametry użyte w pomiarach zawierają poszczególne raporty.

## Prace równoległe z N4b

1. Przygotować generator, niezależną listę oczekiwanych uprawnień, zestaw zapytań i dokładne wyszukiwanie referencyjne. Dane syntetyczne trzymać w osobnym katalogu testowym. Współedycja i transport pokojów nie uczestniczą w tych obliczeniach.
2. Zmierzyć osobno koszt zapisu TentaGrafu i wyszukiwania wektorowego na istniejących ścieżkach projektowych. Zachować migawkę schematu projektu przed parametryzacją tabeli dokumentów. Ta próba daje punkt odniesienia wyłącznie dla silnika.
3. Po dodaniu źródła addonu wykonać próbę przez Core z prawdziwymi zakresami, grantami, kolejką i filtrem dokumentów. Dopiero ten przebieg rozstrzyga o N5. Osobno sprawdzić odtworzenie zapisu na drugim węźle przez rejestr.

## Stan wyjściowy kodu i miejsca pomiaru

- W `tentaflow-core/src/services/knowledge/scope.rs` rodzaj źródła obejmuje tylko `Project`, a `for_project` sprawdza członkostwo. Brakuje `AddonSource` i ograniczenia zakresu do dokumentów. Samo członkostwo w organizacji nie wystarczy do odczytu wspólnego magazynu.
- W `tentaflow-core/addons/notes/src/db.rs` funkcja `acl_read_clause` obejmuje właściciela oraz aktywne udostępnienia użytkownikowi, grupie i organizacji. W `feed.rs` funkcja `visible_sql` uwzględnia kosz właściciela. Wyszukiwanie wiedzy ma pomijać usunięte dokumenty. Treść pobierać z aktualnego widoku `note_view`. Migrację `008` z pierwotnego planu zajęły już rezerwacje szkiców. Po `010_folder_counts.sql` następnym wolnym numerem jest obecnie `011`.
- W `tentaflow-core/src/flow_engine/node_adapters/tentagraf_build.rs` mierzyć oddzielnie oczekiwanie na `write_gate(source.source_id())` i czas pod blokadą. W N5 rozdzielić klucze według rodzaju źródła, organizacji i magazynu. Sprawdzić izolację na dwóch organizacjach z powtórzonymi identyfikatorami.
- Obserwować `op_search` i `tentagraf_hits` w `node_adapters/vector.rs` oraz `search_namespace` i `fetch_fragments` w `services/vector/doc_vectors.rs`. Sprawdzić również bezpośrednią ścieżkę hybrydową. Dla grafu porównać wejścia `fact_rows`, `passage_rows`, `passage_entity_links` i `entity_pair_weights` w `services/tentagraf/store.rs` z dozwolonym zbiorem.

## Dane i porównanie

Użyć ziarna 501, 200 właścicieli, po 1000 aktywnych notatek, 20 rozłącznych grup po 10 osób. Dla każdego właściciela przygotować 600 krótkich tekstów po 30 słów, 350 po 250 i 50 po 2000. Rozkład długości przetasować niezależnie od udostępnień. Dodać unikalne słowa, fakty, encje, polskie znaki, powtarzające się akapity i encje wspólne dla tekstów prywatnych i udostępnionych. Na każdą notatkę zapisać osobno klucz źródła i dokumentu, autora, listę udostępnień oraz identyfikatory oczekiwanych trafień.

| Wariant | Na właściciela | Osobiste / wspólne łącznie |
|---|---|---|
| Prywatny | 1000 prywatnych | 200 000 / 0 |
| Mieszany | 800 prywatnych, 100 dla następnego użytkownika cyklicznie, 80 dla własnej grupy, 20 dla organizacji | 160 000 / 40 000 |
| Wąski dostęp | 1000 dla następnego użytkownika cyklicznie | 0 / 200 000 |
| Pełny dostęp | 1000 dla organizacji | 0 / 200 000 |

W wariancie wąskim każdy widzi 2000 dokumentów, w tym 1000 własnych. W mieszanym każdy widzi 800 prywatnych i 5000 wspólnych. Zmiany członkostwa oraz nakładające się udostępnienia badać po sprawdzeniu tych liczebności. Na tym samym materiale porównać proponowany podział z jednym magazynem z filtrem w odizolowanym eksperymencie. Użyć tych samych modeli, normalizacji, wymiarów i parametrów indeksu. Do porównania samego silnika odtworzyć te same wyniki ekstrakcji i embeddingi. W pełnym przebiegu liczyć rzeczywiste wywołania modeli.

## Przebieg i metryki

1. Na pustym węźle otworzyć najpierw konto jednego właściciela i sprawdzić, czy nie powstały indeksy osobiste pozostałych. Następnie aktywować wszystkie konta. Zmierzyć czas do opróżnienia kolejki, dokumenty/s, wielkość baz i wektorów, szczyt RAM, rozmiar macierzy synonimów, wypieranie indeksów i liczbę wywołań modeli.
2. Z gotowej migawki uruchamiać osobno 1, 8 i 32 równoległych klientów. Każdy wykonuje 100 operacji rozgrzewki i 1000 mierzonych w proporcji 8 wyszukiwań do 2 edycji różnych dokumentów. Rozdzielać zapisy równomiernie między właścicieli. Osobno skierować wszystkie zapisy do wspólnego magazynu. Powtórzyć 3 razy z tej samej migawki. Odczyty po restarcie raportować osobno od rozgrzanych.
3. Mierzyć od ostatniego znaku do potwierdzenia trwałego zapisu, od potwierdzenia do widoczności zmiany w wyszukiwaniu oraz od zapytania do wyników bez generowania odpowiedzi. Rozdzielić uzgodnienie ACL, oczekiwanie w kolejce, blokadę, modele, wyszukiwanie i łączenie wyników. Rejestrować p50/p95/p99, liczbę próbek, błędy, wiek najstarszego zadania oraz czas opróżniania kolejki po zatrzymaniu ruchu.
4. Dla każdego użytkownika wykonać 10 zapytań o rzadkie słowa w krótkich notatkach i 10 o treści podobne do niedostępnych tekstów. Porównać pierwsze 10 wyników wektorowych z pełnym przeglądem wyłącznie widocznych fragmentów w tej samej metryce. Liczyć recall@10 jako liczbę wspólnych trafień podzieloną przez mniejszą z wartości 10 i liczby dostępnych fragmentów. Przy remisie użyć klucza źródła i fragmentu. Pusty zakres musi dać zero wyników. Osobno podać odsetek zapytań słownych z właściwą notatką w pierwszej dziesiątce.

## Test różnicowy ACL

Wyliczyć widoczność niezależnie z danych generatora, bez użycia produkcyjnego SQL, klas ACL ani metadanych wektorów. Dla każdego czytelnika zbudować zbiór dozwolonych dokumentów i porównać go z wynikiem enumeracji zakresu. Dla wszystkich 39 800 uporządkowanych par różnych użytkowników wyszukać znacznik prywatny drugiego oraz znacznik dokumentu, który udostępnił. Brak wyniku dla obu nie dowodzi poprawności. Sprawdzić dodatnie trafienia po identyfikatorze w katalogu i w odczycie fragmentu.

- Kontrolować pochodzenie wyników, przypisów, danych wejściowych filtra faktów, grafu i jego pokrycia. Fakt wymaga widocznego fragmentu wspierającego, encja widocznej wzmianki, synonim obu widocznych końców. Cudzy niedokończony dokument nie może zmienić pokrycia ani wyłączyć grafu. Kontrolować też metadane zdarzeń.
- Sprawdzić brak grantu, cofnięcie dostępu bezpośredniego przy zachowanym grupowym, wyjście z grupy, cofnięcie ostatniego dostępu, kosz, przywrócenie i trwałe usunięcie. Powtórzyć na rozgrzanym indeksie i po restarcie. Dla przeniesienia bez zmiany treści i modeli wymagać zera nowych wywołań modeli oraz jednego trafienia w końcowym stanie.
- Przerwać proces po zawężeniu ACL w bazie przed aktualizacją pól wektorowych. Po wznowieniu stare pole wektora nie może dać dostępu. Na drugim węźle rozłączyć replikację, cofnąć dostęp na pierwszym, wznowić replikację i po zastosowaniu zapisu wymusić odczyt przed ukończeniem indeksowania. Pierwszy odczyt musi respektować cofnięcie. Osobno podać opóźnienie replikacji.
- Sprawdzić pominięcie źródła o niezgodnym modelu lub normalizacji z podaniem powodu, limit wektorów zakresu oraz zgodność schematu projektów z zachowaną migawką.

## Decyzja

Warunkiem odbioru jest zero ujawnień oraz poprawność dodatnich odczytów. Z planu obowiązuje p95 poniżej 600 ms dla potwierdzenia zapisu i poniżej 400 ms dla wyszukiwania hybrydowego bez odpowiedzi modelu. Nie przypisywać tych limitów opóźnieniu indeksowania. Dla jakości wyszukiwania, pamięci i przepustowości raportować zmierzone wartości bez dopisywania progów. Jeśli kolejka narasta, ustalić osobno koszt blokady i modeli. Gdy dominuje macierz synonimów, powtórzyć wariant pełny z indeksem wektorowym synonimów i porównać zużycie pamięci oraz trafność.

Do raportu dołączyć rewizję i lokalne zmiany, sprzęt, konfigurację modeli, wersję generatora, rozkład klas ACL oraz wyniki każdego przebiegu. Zapisywać wyłącznie identyfikatory syntetyczne i metryki, bez treści dokumentów.

## Zakres implementacji w Core z 19 grudnia 2026

`services::knowledge::addon_source` udostępnia lokalny indeks FTS5. Baza zapamiętuje organizację, instancję, źródło i opcjonalnego właściciela. Ponowne otwarcie z innym zakresem kończy się odmową. Publikacja dokumentu i listy czytelników jest atomowa. Zmiana samych czytelników nie zapisuje treści do FTS5. Zapytanie zwraca identyfikatory dokumentów, uwzględnia bieżące grupy użytkownika i ogranicza liczbę wyników po sprawdzeniu dostępu.

Deklaracja `[[knowledge_source]]` wymaga pola `id` i uprawnienia `knowledge.read`. Kod obsługujący panel w `addon::knowledge` sprawdza pochodzenie wywołania, organizację, instancję, deklarację źródła i uprawnienie. Listę zatwierdzonych czytelników przekazuje kod Core. Nie wolno przekazywać tu bezpośrednio danych z WASM.

### Uzgadnianie prywatnego indeksu

Core udostępnia `AddonManager::refresh_knowledge`. W trybie prywatnym wymaga otwartej bazy prywatnej i zgodności użytkownika z właścicielem. Sprawdza organizację, widoczność instancji, uprawnienie i deklarację źródła. Dopiero wtedy pobiera strony przez `on_knowledge_manifest`. Ostatni identyfikator strony jest kursorem wyłącznym, a pusta strona kończy skan. Krótka strona może wynikać z limitu bajtów. W Notatkach jedna strona ma do 128 dokumentów i 8 MiB tekstu, z wyjątkiem pojedynczego większego dokumentu.

Manifest zawiera tylko identyfikator i numer rewizji. Notatki sumują rozmiary tytułów i treści funkcją SQLite `octet_length` bez zwracania tekstu do WASM. Core pobiera treść i metadane po zmianie rewizji. Dla każdej strony ponownie sprawdza zgodność odpowiedzi z manifestem, a do porównania tekstu używa skrótu obliczonego z tytułu i treści. Zapisuje stronę w jednej transakcji i po przejściu całego zakresu usuwa dokumenty spoza listy. Zmiany wprowadzone równolegle mają pierwszeństwo przed starszą stroną.

Test `private_notes_wasm_only_indexes_the_authorized_owner` uruchamia skompilowany moduł Notatek z testową deklaracją źródła i prawdziwymi migracjami. Sprawdza odmowę dla innego użytkownika, pierwsze pobranie, brak zmian przy ponownym skanie i usunięcie dokumentu po przeniesieniu do kosza. Testy źródła obejmują też wycofanie niezgodnego skanu, izolację bazy i odwołanie praw. Do zmierzenia pozostają koszty obliczania skrótów, wykorzystanie paliwa i pamięci przy największym dokumencie oraz czas zajęcia blokady zapisu.

### Automatyczne aktualizacje

Manifest Notatek deklaruje źródło `notes`. Po otwarciu panelu Core uzgadnia w tle bazę właściciela w `knowledge/notes/u/<SHA-256 identyfikatora>/knowledge.db` w katalogu instancji i organizacji. Dopuszcza dwa równoczesne zadania. Błąd aktualizacji powoduje ponowne uzgodnienie po 10 sekundach, jeśli panel nadal jest otwarty.

Notatki wysyłają przez SDK identyfikatory z partii `feed::fan_out_batch`, także po replikacji. Poprzedni właściciel pochodzi z `note_feed_removals`. Core scala powtórzenia i odczytuje bieżącą wersję każdego wskazanego dokumentu przez WASM. Brak dokumentu w poprawnej odpowiedzi oznacza usunięcie go z prywatnego indeksu. Po zamknięciu panelu indeks może pozostawać nieaktualny do kolejnego otwarcia. Odrzucenie powiadomienia przez hosta jest logowane i nie blokuje dostarczania zmian do UI.

Test `notes-knowledge` na aplikacji release-fast sprawdził zawartość katalogu i FTS5 po zapisie, zmianie tekstu, udostępnieniu, cofnięciu udostępnienia i przeniesieniu do kosza. Czytelnik bez otwartego panelu nie dostał własnej bazy.

Edycje budzą proces aktualizacji tekstu osobnym sygnałem. Core sprawdza terminowe
zadania dla wektorów i grafu co pięć sekund, także podczas ciągłego pisania.
Zakończenie zadania budzi proces do sprawdzenia kolejnego wpisu. Każdy magazyn
wykonuje najwyżej jedno zadanie modelu naraz.

### Wspólny indeks i podpisy

Baza `knowledge/notes/shared/knowledge.db` jest wspólna dla jednej organizacji i instancji. Aktywny panel z prawem odczytu uruchamia uzgodnienie również wtedy, gdy właściciel udostępnionej notatki jest offline. Powiadomienia z kolejki zmian trafiają do wspólnego zadania i do aktywnego zadania właściciela. Odczyt eksportu wspólnego nie zwraca prywatnych notatek.

Migracja 011 dodaje do udziału podpis oraz aktualizuje zegar przy zmianie samego podpisu lub jego wersji. Podpis i cofnięcie są częścią tego samego zapisu LWW co poziom dostępu. Przy uzgadnianiu Core sprawdza dowody także przy niezmienionej treści. Zmiana czytelników przy tym samym skrócie nie przepisuje FTS. Pełny skan nadal pobiera tekst każdego udostępnionego dokumentu w celu pobrania podpisów. Koszt trzeba zmierzyć na dużym korpusie.

Test `notes-knowledge` sprawdził również przeniesienie wpisu do wspólnego katalogu, FTS i listy czytelników oraz powrót do prywatnego indeksu po cofnięciu udziału. W `notes-mesh` węzeł B przyjął podpis z A i po cofnięciu udziału usunął powiązanie czytelnika z dokumentem. Na dwóch procesach lokalnych 20 próbek współedycji dało p50 290,9 ms, p95 305,1 ms i maksimum 326,4 ms. To czas do aktualizacji edytora, a nie czas indeksowania.

### Zmiana udziałów i odczyt przed zakończeniem indeksowania

Po zapisie udziałów Notatki najpierw cofają dostęp do otwartych edytorów. Następnie `knowledge_share_apply` zleca Core ponowny odczyt jednego dokumentu w zakresie wspólnym. Core sprawdza `PRAGMA data_version` przed odczytem WASM i po rozpoczęciu transakcji zapisu. Gdy w tym czasie inna sesja zmieniła indeks, odrzuca odpowiedź i powtarza odczyt do pięciu razy. Dzięki temu starsza odpowiedź nie nadpisze nowszego cofnięcia, a WASM nie blokuje zapisu. Przy zajętym indeksie akcja czeka na blokadę SQLite do 100 ms. Błąd aktualizacji nie cofa zapisu udziałów. Użytkownik dostaje osobny komunikat, a kolejka zmian nadal przetwarza zapis.

W `addon::knowledge::panel::search_ids` Core sprawdza aktualny zakres i rewizję kandydatów przez `on_knowledge_check`. Wspólny indeks wymaga też ważnych podpisów i dostępu osoby pytającej. Przy zdalnym magazynie węzeł sesji sprawdza dostęp do źródła, a węzeł magazynu dodatkowo weryfikuje uprawnienia użytkownika i reguły odczytu każdego dokumentu dla danego węzła sesji. Odrzucone pozycje nie zużywają limitu wyników. Odczyt nie czeka na pełne uzgodnienie, więc nowo dostępne dokumenty mogą pojawić się z opóźnieniem. [Pomiar przy cofnięciu uprawnienia](../notatki-n4/n5-acl.md#weryfikacja-uprawnień-w-core-przez-wasm) obejmuje prawdziwy moduł WASM.

Na buildzie release-fast test `notes-knowledge` sprawdził wspólny katalog, czytelników i FTS bez ponawiania odczytu po zamknięciu okna udziałów. Test `notes-mesh` potwierdził przyjęcie i cofnięcie udziału na drugim procesie oraz brak otwartych konfliktów. Współedycja na jednym komputerze dała 197,7 ms p50, 281,2 ms p95 i 297,8 ms maksimum dla 20 próbek. Testy Rust sprawdzają weryfikację podpisów oraz pomijanie całej strony nieaktualnych trafień. Sam widok wyników N5 nie był testowany w E2E.

### Wyszukiwanie frazy w panelu

W zakładce wyszukiwania słów i w palecie zapytanie w cudzysłowie uruchamia `knowledge_search_ids`. SQLite FTS5 dopasowuje kolejne tokeny w tytule lub treści. Zwykłe zapytania nadal obsługują prefiksy, tagi i transliterację. Dodatek pobiera maksymalnie 10 identyfikatorów i odczytuje własne tytuły oraz fragmenty tekstu z kontrolą dostępu w jednym zapytaniu. Przed gotowością obu baz klient zakładki pokazuje już zweryfikowane wyniki i ponawia próbę po 250 ms. Czas między próbami podwaja się do 8 s. Zmiana treści lub wybranej karty przerywa oczekiwanie. Przy utracie dostępu do dokumentu lub członkostwa klient sprawdza ponownie bieżące zapytanie. Aktualizacja dotyczy listy trafień.

Węzeł przechowujący dokumenty uruchamia odświeżanie obu indeksów niezależnie, również dla pierwszego zapytania bez otwartego strumienia. Odczyt gotowego indeksu może się zakończyć podczas budowania drugiego. Przed pracą w tle Core ponownie sprawdza prawa osoby, która zleciła wyszukiwanie. Flaga `pending` obejmuje niezakończoną aktualizację, zajętą bazę oraz zmianę wersji dokumentu między wyborem kandydatów i sprawdzeniem odczytu. Dodatek uwzględnia dostępne dokumenty czekające na wysłanie zmian kolekcji oraz te z kolejki powiadomień. Przejście między tymi etapami odbywa się w jednej transakcji.

Na buildzie release-fast przeszły cztery scenariusze E2E z projektów `notes-knowledge`, `notes-wikilinks-fts` i `notes-mesh`. Test na dwóch kontach rozróżnia kolejność słów, sprawdza wyniki prywatne i wspólne oraz usunięcie cofniętego udziału bez ponownego wpisywania zapytania. Pole wyszukiwania i nadal dostępny wynik zachowały te same elementy DOM. Pomiar współedycji dwóch procesów na jednym komputerze dał p50 293,4 ms, p95 372,5 ms i maksymalnie 392,3 ms dla 20 próbek.

### Koszt ponownego skanowania i zmiany czytelników

Core przy pełnym skanowaniu pobiera zmienione prywatne dokumenty po maksymalnie osiem w jednym wywołaniu WASM w granicach strony manifestu. Sprawdza identyfikatory i skróty całej odpowiedzi, niezależnie od kolejności dokumentów. Niespójność przerywa transakcję. Przy dokumentach wspólnych podpisy mogą wypełnić bufor odpowiedzi, więc Core pobiera je pojedynczo. Ponowna weryfikacja tych samych uprawnień i treści nie zmienia wierszy w bazie. Zmiana czytelników usuwa tylko wycofane wpisy i dodaje tylko nowe.

Lokalny backend zvec obsługuje `VectorBackend::update_fields`. Test po ponownym otwarciu indeksu sprawdza zmianę `acl_class` z zachowaniem drugiej kolumny oraz obu rodzajów wektorów. Brakujący klucz nie tworzy dokumentu. Milvus i zdalny backend mesh odrzucają tę operację. Wtedy Core ponownie zapisuje fragmenty z bieżącą klasą dostępu, wykorzystując zachowane wyniki modeli dla tej samej treści.

Zanim Core zmieni klasę istniejących wektorów, usuwa znacznik gotowości dokumentu. Dopiero zakończenie pracy nad aktualną generacją kolejki przywraca gotowość. Jeżeli w trakcie zapisu właściciel cofnie udział, następna generacja musi ponownie uzgodnić klasę, nawet gdy zestaw czytelników wrócił do stanu początkowego.

21 grudnia węzeł release-fast zaindeksował pakiet czterech dokumentów po 6 400 000 bajtów i krótką notatkę. W drugim przebiegu zaindeksował jeden dokument o rozmiarze 19 999 300 bajtów i krótką notatkę. W obu przypadkach kontrola obejmowała liczbę dokumentów oraz wyszukanie wspólnego słowa przez FTS.

Po zmianie skanowania przeszły cztery scenariusze E2E w projektach `notes-knowledge`, `notes-wikilinks-fts` i `notes-mesh` na buildzie release-fast. Przy cofnięciu udziału pole zapytania i nadal dostępny wynik pozostały w DOM. Test Rust potwierdził brak zapisów SQLite przy powtórzeniu identycznej aktualizacji wspólnego dokumentu.

### Stan integracji

Wyniki są dostępne przez `KnowledgeView` w SDK. Core wiąże uchwyt widoku z połączeniem
i uprawnieniami czytelnika. Przeglądarka otrzymuje osobno zmienione wyniki, kolejność,
porcje odpowiedzi i dane grafu. Zmiana kolejności zachowuje istniejące wiersze. Zmiana
uprawnień lub treści cytowanego dokumentu unieważnia wyświetlaną odpowiedź. Dodanie do
zakresu plików projektów wymaga uprawnienia `knowledge.federate` i dostępu osoby do źródła.

Jeżeli podczas zbierania wyników zmieni się przypisanie modelu lub członkostwo,
Core ponawia odczyt na aktualnym stanie przed rozpoczęciem generacji. Po rozpoczęciu
odpowiedzi nadal sprawdza uprawnienia, wersje źródeł i połączenie. Sama zmiana
dostępności modelu nie unieważnia wyświetlonej odpowiedzi. Każda próba dotarcia
do tego samego modelu przez inny węzeł mesh liczy odległość od bieżącego węzła.
Nieudana próba nie wydłuża trasy następnego kandydata.

Uprawniony właściciel może udostępnić notatkę całej organizacji do odczytu. W przypadku
dawnych udziałów bez podpisu okno udostępniania pozwala właścicielowi potwierdzić je ponownie.
Wspólny indeks uwzględnia dokument dla odbiorcy dopiero po weryfikacji bieżącego uprawnienia.
[Opis kontroli dostępu](../notatki-n4/n7-prywatnosc.md) obejmuje też rozmowy, zadania i przypisy.

Indeks łączy FTS, wektory fragmentów i graf. Każdy autor ma osobną bazę `reuse.db` z wynikami
modeli. Przy zmianie między zakresem prywatnym i wspólnym Core może wykorzystać zachowane
wektory i wyniki ekstrakcji dla tej samej treści i modelu. Po zmianie zakresu ponownie wyznacza
widoczność. Po usunięciu ostatniego odwołania usuwa powiązane wyniki z pamięci podręcznej.
Dzienny limit ekstrakcji na użytkownika i organizację obejmuje oba magazyny na węźle.

Dla dokumentu z wybranym modelem indeks i wyszukiwarka przekazują żądanie z `exact_model`.
Przy zmianie katalogu nazwa musi nadal wskazywać na model usługi. Dotyczy to również
zapytań do węzła obliczeniowego przez mesh. Przekazanie takiego żądania wymaga uzgodnienia
`MESH_FEATURE_EXACT_MODEL`. Ustawienie indeksowania grafu jest osobne dla każdej organizacji,
instancji addonu, źródła i właściciela.

[Wyniki dla SQLite addonu](../notatki-n4/n5-acl.md) i [wyniki generatora](wyniki-korpusu.md)
mierzą odrębne części przetwarzania. Czas odczytu pojedynczej zmiany nie określa czasu pełnego
wyszukiwania z modelem.

### Pomiar z lokalnymi modelami MLX, 21 grudnia 2026

Chromium otwierał panel Notatek na węźle `release-fast`. Wyszukiwanie korzystało z modelu
`jina-v5-text-small-retrieval-mlx`, a generowanie z `gemma-4-e2b-it-mlx-4bit`.
Każda seria obejmowała 30 pytań po rozgrzaniu modeli. Obserwator DOM mierzył czas
od kliknięcia do pojawienia się nowych wyników. Dla zapytania obejmującego Projekty
czekał na oba źródła. Pomiar kończył się przed generowaniem odpowiedzi.

| Zakres | p50 | p95 | Maksimum |
|---|---:|---:|---:|
| Jedna notatka | 77,2 ms | 81,6 ms | 110,8 ms |
| Notatka i plik projektu | 79,2 ms | 84,3 ms | 107,4 ms |

To pomiar pełnej ścieżki na małym zbiorze. Skalowanie na dużych zbiorach pokazują
[próby tekstowe](wyniki-korpusu.md) i [oddzielne pomiary wektorów](wektory.md).

W próbie z generowaniem model wskazał 317 biletów z notatki oraz Gdynię i 12 maja
z pliku `orion-plan.md`. Odpowiedź miała dwa właściwe przypisy. Po wyłączeniu
i ponownym włączeniu kolejno obu aliasów modelu zachowała treść i ten sam element
w przeglądarce. Udostępnienie i cofnięcie dostępu przeniosły dane do indeksu wspólnego
i z powrotem. W poprzednim indeksie zniknęły dokument, fragmenty i fakty. Licznik
wywołań ekstrakcji pozostał równy 2.

W osobnej próbie użytkownik zapisywał drugą notatkę podczas oczekiwania na indeks
pierwszej. Po 21 zapisach, 9,1 s po osiągnięciu terminu zadania, kolejka nie zawierała
już pierwszego dokumentu, a skrót gotowej wersji zgadzał się z ostatnią edycją.
