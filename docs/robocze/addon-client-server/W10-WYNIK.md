# W10. Odbiór w przeglądarce, dokumentacja, porządki

## Odbiór z 21 grudnia 2026

W dwóch otwartych sesjach tej samej notatki dodano po jednym tagu. W pierwszej
sesji w polu pozostał jeszcze niezatwierdzony tekst „szkic”. W Chromium i WebKit
pole zachowało tekst i fokus, a menu dokumentu pozostało w DOM.

| Zdarzenie w pierwszej sesji | Przed zmianą w Chromium | Po zmianie w Chromium i WebKit |
|---|---:|---:|
| Odczyty `note_ctx` przy dwóch zmianach tagów | 2 | 0 |
| Operacje `StatePatch` na `ed.tags.<id>` | 5 | 0 |

Wspólny komponent SDK zgłasza dodanie lub usunięcie konkretnego tagu. Klient
WASM Notatek nakłada oczekujące zmiany na potwierdzone dane wiersza. Nagłówek
korzysta z tej samej kolekcji. W `StatePatch` pozostały dwa sygnały `search.text`.
Dodanie odbiorcy i cofnięcie mu dostępu wywołały po jednym odczycie `note_ctx`.
Pierwszy zapis szkicu odsłania istniejące kontrolki we wspólnym kontenerze kart.

W oddzielnej próbie druga sesja usunęła tag przyciskiem „×”, zanim pierwsza
otrzymała potwierdzenie dodania. Po dostarczeniu spóźnionej odpowiedzi usunięty
tag pozostał niewidoczny. Test SDK klika przycisk w `tf-chip`, dzięki czemu
wykrywa również jego brak w wariancie `tag`.

Wcześniejszy pomiar Chromium z tego dnia, przed ostatnimi zmianami pola tagów,
dał p95 4,1 ms dla wpisania znaku i 4,1 ms dla filtra listy. Czynności lokalne
wysłały 0 ramek addonu. Ponad limitem 20 ms pozostało otwarcie z listy (25,7 ms)
i przełączenie otwartej karty (21,9 ms). Pierwsza aktualizacja dokumentu 200 KiB
zajęła 19,3 ms pracy głównego wątku przy limicie 16 ms. Zapis treści zmieścił
się w limicie 600 ms (279,8 ms). Potwierdzenie serwera zajęło 279,5 ms przy
informacyjnym celu 50 ms.

**Decyzja z 21 grudnia 2026.** Przy odbiorze Notatek (`0aa1033b5`) zaakceptowano
opisane wyżej odchylenia przy otwieraniu notatki, przełączaniu kart, wczytywaniu
dokumentu 200 KiB i potwierdzaniu zapisu. Progi wydajności pozostają bez zmian,
więc `addon-action-budget` nadal zgłasza przekroczenia obowiązujących limitów.

## Aktualizacja z 20 grudnia 2026

Klient Notatek działa jako `client.wasm` w przeglądarce. Obserwacja pól, obsługa drzewa,
przewijanie kart i uzgadnianie elementów DOM należą do wspólnego SDK. Addon w Rust
wybiera dane i definiuje akcje, a Core sprawdza prawo do odczytu i zapisu.

- `collection_item` pobiera konkretne pola jednego rekordu po dokładnym ID. `watch_item`
  budzi klienta po dodaniu lub usunięciu tego rekordu albo po zmianie wartości wybranych
  pól. Porównanie następuje po zatwierdzeniu całej paczki i obejmuje mapy oraz tablice.
  Zmiana tytułu innej karty nie wymaga odczytu obserwowanego wiersza.
- W pomiarze samego magazynu JS na Node 26.13.1 obserwowano po jednym polu każdego
  wiersza. Dla 16, 1000 i 10 000 obserwowanych ID każda z 2000 pojedynczych zmian dotknęła
  jednego ID. Czas p95 wyniósł odpowiednio 4,71, 4,92 i 6,62 µs. Pomiar nie obejmuje
  transportu, wywołań WASM ani kosztu przeglądarki.
- Panel kontekstu odczytuje nazwę folderu z kolekcji. Zmiany drzewa są adresowane przez
  ID (`MergeMap`, `Delete`). Aktualizacja licznika zmienia tekst w istniejącym wierszu.
  Zmiana rodzica może też zmienić ścieżki potomków, zawartość filtrów przodków i kolejność.
  Nowy panel potrzebuje drzewa początkowego, a utrata ciągłości wymaga odtworzenia widoku.
- Przy szybkiej zmianie wyboru pasek przesuwał karty pod kursorem. W przebiegu z siedmioma
  kartami zmiana wynosiła 81 px. `tf-list` od razu zaznacza wybraną kartę, a automatyczne
  przewinięcie wykonuje po 120 ms bez zmiany wyboru. Klawiatura odsłania kartę od razu.
  Test `addon-ordering` sprawdza trafienie przy każdym naciśnięciu i końcowy wybór.
  Trzy przebiegi przed poprawką odtworzyły błąd, trzy po zmianie przeszły.

Wcześniejsze wyniki poniżej dokumentują przebiegi z 19 grudnia na bazie `73ab5d4ca`.
Dalszą obsługę zmian dostępu opisuje [N7](../notatki-n4/n7-prywatnosc.md).
Po instalacji nowej paczki zmienia się `bundle_hash`. Właściciel zatwierdza aktualizację
istniejącej instancji w widoku addonów.

## Małe zmiany kolekcji we wspólnym SDK

Od 21 grudnia 2026 każda z maksymalnie ośmiu kwerend i ośmiu porządków sortowania
śledzi do 64 różnych zmienionych identyfikatorów między odczytami. Zmiana pola,
którego dany filtr i sortowanie nie czytają, zachowuje gotowy wynik. Kolejne zmiany
tego samego wiersza zajmują jedno miejsce. Przy odczycie SDK sprawdza filtr tylko
dla wskazanych rekordów. Usuwa ich poprzednie pozycje z kopii wyniku i wyznacza
nowe wyszukiwaniem binarnym. Kopiowanie i przesunięcia w tablicy ID nadal kosztują
czas liniowy. Przekroczenie limitu usuwa konkretny wynik z pamięci podręcznej.
Reset, także po wycofaniu transakcji, usuwa wszystkie wyniki tej kolekcji.

W Node 26.13.1 na liście 10 000 pozycji filtrowanej po etykiecie i treści, sortowanej
po liczbie i tytule, zmierzono medianę zastosowania zmian i odczytu wyniku
(30 rozgrzewek, 100 próbek). Są to czasy samego SDK bez DOM i sieci.

| Zmiana | Przed | Po |
|---|---:|---:|
| 16 podglądów poza kryteriami | 5,144 ms | 0,016 ms |
| 16 wartości klucza sortowania | 5,369 ms | 0,241 ms |
| 3 osobne zmiany kolejności przed odczytem | 5,771 ms | 0,049 ms |

W osobnej próbie porównano 11 016 wyników i liczników z pełnym przeliczeniem,
w tym po 327 wycofaniach transakcji. Wszystkie się zgadzały. W Chromium podczas
przełączania dokumentów 200 KiB i uzupełniania listy 2000 wpisów w tle profiler
alokacji przypisał modułowi `collection-query.js` około 39 KiB na przełączenie,
poprzednio 676 KiB (30 próbek po 5 rozgrzewkach). Jest to suma przydziałów
pamięci w próbce, także tymczasowych.

Podczas dopisywania liter SDK wybiera najmniejszy zachowany wynik, który obejmuje
nowe zapytanie. Muszą zgadzać się filtry, przeszukiwane pola i kolejność sortowania.
Każdy wcześniejszy wyraz musi być początkiem odpowiedniego wyrazu nowego zapytania.
Identyfikatory zmienione od poprzedniego odczytu przechodzą ponownie pełny filtr
i sortowanie. Dotyczy to też wierszy, których wcześniej nie było w wynikach.
W próbie z mieszanymi zmianami kolekcji i dopisywaniem tekstu wszystkie 15 069
porównań z pełnym przeliczeniem dało zgodne wyniki, w tym po 321 wycofaniach.

Lista zbiera zmienione ID do najbliższej klatki. Przy tej samej kolejności ID odczytuje
z kolekcji tylko zmienione wiersze z widocznego okna. Wiersz wchodzący do okna przy
przewijaniu pobiera aktualną wartość. Po resecie lista sprawdza wszystkie widoczne
wiersze. Zmiana tekstu, ikony lub etykiety zachowuje fokus wewnątrz wiersza.
Zmiana licznika folderu przy niezmienionym poddrzewie nie przewija listy na początek.
Podczas przeciągania lista sprawdza aktualny filtr osobno dla źródła i celu, również
przed kolejną klatką. Wiersz, który wypadł z wyników, od razu traci podświetlenie.

Dla tablic w stanie SDK `subscribeChildren` zbiera zmienione indeksy podczas zatwierdzania
operacji. Zapis kilku pól w jednym wierszu wywołuje jedną aktualizację szablonu. Przy
stałym identyfikatorze i długości listy widoczne wiersze zachowują swoje elementy DOM.
Zmiana kolejności, usunięcie elementu lub podstawienie całej tablicy wymaga ponownego
ustalenia pozycji. Usunięcie wiersza unieważnia także powiązania przesuniętych pozycji.
Oczekująca edycja pozostaje przy swoim wierszu. Sprawdzono 2025 kolejnych zmian tablicy
przez porównanie wyniku z pełnym odczytem po każdym zatwierdzeniu.

Karta może mieć warunek widoczności `TabItem.visible_when`. W Notatkach zmiana
prawa do edycji dodaje lub usuwa pozycję historii. Pozostałe karty korzystają z tych
samych elementów i subskrypcji. Gdy znika karta z fokusem, fokus przechodzi na
dostępną kartę. Jeśli aktywną kartę wskazuje stan lokalny, SDK pamięta wybór na
wypadek ponownego pokazania karty. Kliknięcie aktualnie podświetlonej karty
zapisuje nowy wybór.

Mikropomiar w Node 26.13.1 obejmował zastosowanie jednej zmiany i odczyt wyniku. W kolekcji 10 000 pozycji filtr równości wybierał połowę, sortowanie malejące po liczbie przenosiło zmieniony wiersz na początek. Po 20 rozgrzewkach z 200 próbek mediana spadła z 3,14 do 0,015 ms, p95 z 3,71 do 0,028 ms. Pomiary nie obejmują DOM, sieci ani edytora. W osobnym sprawdzeniu 8000 wyników przyrostowych zgadzało się z pełnym sortowaniem i filtrowaniem.

Kompilacja `release-fast` przeszła. JS 1032/1033 (znany błąd TentaNas). Playwright 21/22 w pierwszym przebiegu. Po zmianie tagu w 300 notatkach stary tag pozostał na liście przez co najmniej 5 s, choć po teście w bazie wszystkie 300 wpisów i indeks miały już nowy tag. Przyczyna pozostaje otwarta. Dwie osobne powtórki zmiany tagu oraz ponowny przebieg `notes-folders-trash` (4/4) przeszły. Po kompilacji ponowiono `addon-collections` na osadzonych zasobach SDK Showcase (2/2).

## Aktualizacje fragmentów po drugim przeglądzie

Wiersze drzewa zachowują tożsamość w obrębie gałęzi według ID. Zmiana nazwy, licznika lub rozwinięcia aktualizuje odpowiednią etykietę, licznik lub gałąź. Przeniesienie do innego rodzica tworzy wiersz w nowej gałęzi. Zwykła lista zachowuje wiersze po ID (bez ID według pozycji). Lista wirtualna nadal montuje tylko okno widocznych wierszy z zapasem. W szablonie zmiana pola trafia do subskrybentów tego pola, także przy modyfikacji zagnieżdżonej wartości w miejscu.

Migracja 010 oznacza zmiany liczników folderów przy dodaniu, przeniesieniu, usunięciu i przywróceniu notatki. Przypięcie i zmiana tagów nie powodują już wysyłki drzewa w tle. Zapis identycznej wartości w `__ui` nie budzi powiązanych kontrolek. Edytor pomija ponowny zapis tych samych etykiet tytułu, stanu zapisu, wersji i statystyk tekstu.

Panel nadal może odebrać pełne dane drzewa i przejść po widocznych węzłach. Ograniczenie dotyczy zmian DOM. Zmiana struktury kontrolki może wymienić jej wiersz. Ponowne otwarcie panelu po utracie sesji odtwarza widok.

W tej rundzie pole tagów pobierało bieżącą listę z kontrolki, ponieważ ostatni zapis mógł jeszcze nie być widoczny w stanie panelu. Usunięcie ostatniego tagu przed poprawką zawiodło w 3/3 próbach, po poprawce przeszło 3/3. Obsługę równolegle zapisywanych zmian opisuje odbiór z 21 grudnia.

Końcowy build `release-fast` przeszedł. Biblioteka Notatek zaliczyła 182 testy. Playwright z aktualnymi zasobami z dysku zaliczył 34/34 scenariusze w projektach `notes-folders-trash`, `notes-client`, `notes-client-webkit`, `notes-editor`, `notes-editor-webkit`, `addon-collections` i `addon-ordering`. Test folderów sprawdza tożsamość wiersza w sąsiedniej gałęzi. Test odtworzenia szkicu pomija etykiety kursorów Yjs przy odczycie DOM i sprawdza treść także w bazie. JS 1031/1032, pozostał test TentaNas. Przeszły kontrole workspace, rozmiarów WASM oraz `git diff --check`.

## Zwykłe konta i otwarta lista wyników

Na koncie z rolą użytkownika, prawem `ui` i bez `llm` Core odrzucał
`ui.main.new_note` przed wejściem do dodatku. Ten przypadek dotyczył
także innych paneli. Akcje i zadania z panelu mają teraz oddzielną
kontrolę uprawnień. Test kanału uruchamia ten sam handler z panelu
i jako zwykłe narzędzie, żeby sprawdzić obie ścieżki.

Gdy panel otwiera kontekst i wznawia wyszukiwanie przez jedno zdarzenie
`Loaded`, wspólny runtime SDK uruchamia wszystkie kroki sekwencji
złożonej z wywołań klienta. Zachowuje ich kolejność przed pierwszą
akcją użytkownika. Kroki startowe nie otrzymują uprawnień gestu.
SDK sprawdza całą sekwencję przed uruchomieniem pierwszego kroku.

Po wpisaniu zapytania i zapisaniu pasującej treści przez drugą osobę
lista pozostawała pusta aż do następnego naciśnięcia klawisza. Wersja
WASM obserwuje rewizję tekstu i dostęp użytkownika. `Watch::changed_any`
w SDK odbiera razem zmiany kilku obserwowanych pól. Otwarta w tle karta
łączy zmiany tekstu w jeden odczyt po 1,2 s spokoju. Zamknięcie karty
wstrzymuje zapytania. Cofnięcie dostępu unieważnia podglądy
także w ukrytej karcie. Taka sama odpowiedź pomija zapis do stanu UI.
Zwykła zmiana tekstu nie wymusza odczytu metadanych otwartej notatki.

Słowa korzystają z lokalnego FTS5. Dla fraz w cudzysłowie Core sprawdza
stan publikacji indeksu prywatnego i wspólnego. Dodatek wysyła sygnał
dla otwartej listy po przekazaniu zmian z kolejki do Core. Scenariusz
`notes-knowledge` obejmuje oba zapytania, fokus pola, odwołanie udostępnienia
i zachowanie elementu listy, do którego czytelnik nadal ma dostęp.
Test utrzymuje stare wpisy w indeksie mimo odebrania uprawnień.
`Watch::until_changed` w SDK przerywa oczekiwanie na odpowiedź lub zegar
ponowienia po zmianie dostępu. Lista od razu odrzuca pozycje usunięte
z kolekcji, również po wznowieniu połączenia. Jeżeli zmiana członkostwa
wyprzedziła aktualizację kolekcji, dodatek uwzględnia zależność dostępu
od projektu lub grupy bez wysyłania odbiorcy listy udziałów. Gdy Core
zwróci sprawdzone dopasowania z flagą `pending`, aktywna karta pokazuje je
i ponawia odczyt z rosnącym odstępem do 8 s. W tle ponowienia są wstrzymane.

## Anulowanie odczytów i dostępność wyników

Po zmianie frazy, przejściu do wyszukiwania po znaczeniu lub zamknięciu karty
klient WASM przestaje czekać na poprzednie wyszukiwanie. Wspólne SDK anuluje
wysłany odczyt `latest` przez `CancelRead`. Core sprawdza połączenie, panel,
epokę i numer żądania. Zamknięcie panelu unieważnia jego odczyty również przy
utraconym połączeniu. Zapisy pozostają w swoim dotychczasowym trybie.
Na węźle nadrzędnym oczekiwanie na wolne miejsce w kolejce odczytów nie zajmuje
miejsca potrzebnego do przyjęcia połączenia z pokojem. Rozpoczęta operacja
SQLite kończy się przed zwolnieniem miejsca. Po anulowaniu nie zaczyna się
odczyt następnej strony.

Zmiana wersji między wyszukaniem frazy a sprawdzeniem uprawnień uruchamia
naprawę konkretnego wpisu. Przy braku dokumentu w poprzednim zakresie Core
sprawdza też możliwość przeniesienia między indeksem prywatnym a wspólnym.
Odczyt cudzej notatki nie uruchamia prywatnego indeksu właściciela.
Trwała odmowa kończy żądanie. Sam powrót na kartę nie powtarza odmowy.

## Pomiary po zmianie kolejności wysyłki

Odczyt w trybie `latest` po lokalnej zmianie widoku czeka na następną klatkę, po czym trafia do kolejnego zadania przeglądarki. Samo zatwierdzenie wyszukiwania bez lokalnych zmian wysyła zapytanie od razu. Odwołanie wywołania lub zamknięcie panelu anuluje oczekiwanie. Karta w tle nie czeka na klatkę. Zapisy nie przechodzą przez ten mechanizm.

W obu silnikach wszystkie cztery mierzone zmiany były widoczne w pierwszej klatce. Zero wywołań przed wyświetleniem i zero brakujących znaczników. Test zaczyna liczyć ramki sieciowe od kliknięcia i najpierw pobiera ich listę, dopiero potem odczytuje znaczniki. Dzięki temu wysyłka pomiędzy odczytami nie daje fałszywego alarmu.

| Praca głównego wątku, p95 w ms | Chromium | WebKit | Limit |
|---|---:|---:|---:|
| Otwarcie z listy, lokalna zmiana widoku | 9,1 | 19 | 16 |
| Przełączenie karty, lokalna zmiana widoku | 9,2 | 20 | 16 |
| Nowy folder | 7,2 | 11 | 16 |
| Przenoszenie | 11,7 | 11 | 16 |
| Odpowiedź panelu bocznego | 4,6 | 5 | 16 |
| Wczytanie treści 10 KB | 5,9 | 10 | 16 |
| Wczytanie treści 200 KB | 27,3 | 41 | 16 |

Testy budżetów pozostają czerwone. W osobnym pomiarze C.8 w Chromium p95 otwarcia wynosi 24,5 ms, przełączenia otwartej karty 33,4 ms i wyszukiwania pełnotekstowego 9,9 ms przy limicie 20 ms. Dla 10 000 notatek wyszukiwanie zajęło 10,9 ms przy limicie 200 ms. Trzy pomiary lokalnych kliknięć w kolejnych wariantach dały po 56 ms przy limicie 64 ms. Nie wykonano trzech powtórzeń na identycznej wersji.

## Wyniki pierwszej rundy przed poprawkami

Poniższe pomiary pochodzą ze starszej wersji testu. Nie potwierdzają wyświetlenia okna w pierwszej klatce ani wysłania żądania dopiero po jej namalowaniu.

**Wynik w skrócie:** wszystkie scenariusze funkcjonalne przechodzą. Spec budżetów czasu **nie przechodzi**: część limitów jest przekroczona (tabele niżej). Progów nie podniesiono.

## Co uruchomiono

Węzły z binarki `release-fast`, tymczasowe katalogi danych, mesh wyłączony, komputer z Apple M1 i 16 GB RAM.

| Sprawdzenie | Wynik |
|---|---|
| Playwright, 23 projekty (notes-*, addon-*, sdk-*, cztery istniejące projekty i nowy `notes-client` także w WebKit) | wszystkie przeszły na końcowej binarce |
| `addon-action-budget` w Chromium i WebKit | nie przechodzi, przekroczone budżety czasu |
| Testy JS | 1031 przeszło, 1 znany błąd (`tentanas/format.test.js`) |
| `tentaflow-sdk-spec` | 723 + 7 przeszło |
| `tentaflow-addon-sdk`, walidator UI | przeszły |
| Biblioteka Notatek | 178 przeszło |
| Core: sesja i kanał UI, `server_call`, pakiety wbudowane | 173 przeszły, 1 pominięty |
| `bundled_panels_pass_the_routing_checks` (z `--include-ignored`) | przeszedł |
| `e2e_smoke_cbor_test` | 7 przeszło |
| `check-wasm-size.sh` | przeszedł (Notatki 707/768 KB, walidator 771/816, kodek 1544/1600) |
| `check-cargo-workspace.py` | 74 pakiety, poprawny |
| Klucze tłumaczeń w pięciu językach | zgodne |

Po zbudowaniu końcowej binarki zmieniły się tylko numery wierszy katalogu w `limits.rs`. Używa ich wyłącznie test w `sdk-spec`, który po tej zmianie przeszedł.

## Reguła jednej klatki (limit 16 ms p95)

Praca głównego wątku, 3 serie po 30 próbek, po 5 rozgrzewkowych. Wartości p50 / p95 w ms.

| Krok | Chromium | WebKit |
|---|---|---|
| Otwarcie notatki z listy (rama) | 8,7 / 9,7 | 18 / 22 **przekroczone** |
| Przełączenie karty | 8,8 / 9,9 | 17 / 20 **przekroczone** |
| Okno nowego folderu | 6,4 / 6,7 | 8 / 10 |
| Okno przenoszenia | 10,9 / 12,0 | 11 / 12 |
| `show_ctx` | 0,6 / 0,8 | 1 / 1 |
| Nałożenie odpowiedzi `note_ctx` | 4,0 / 4,4 | 4 / 5 |
| Nałożenie `Hello`, krótka notatka | 6,5 / 11,3 | 10 / 17 **przekroczone** |
| Nałożenie `Hello`, 10 KB | 11,5 / 12,4 | 16 / 20 **przekroczone** |
| Nałożenie `Hello`, 200 KB | 57,1 / 61,2 **przekroczone** | 35 / 47 **przekroczone** |

Pełne otwarcie: 10 KB 37,5 / 39,9 ms w Chromium i 44 / 49 w WebKit, 200 KB 87 / 91 i 103 / 117.

- W obu przeglądarkach rama notatki, karty i okna stoi w pierwszej klatce. Przed nią nie wychodzi żaden `Action` ani `ServerCall`.
- `Hello` krótkiej notatki w WebKit waha się między seriami i przebiegami od 10 do 21 ms. Pierwsza seria po starcie jest najwolniejsza.
- Notatka 200 KB nie zmieści się w klatce, dopóki edytor buduje cały dokument naraz. Wymaga to budowania częściami, czyli osobnej decyzji.
- Metoda: Chromium z zapisu śladu (zadania głównego wątku), bo zegar strony doliczał czekanie na klatkę. WebKit nie ma takiego śladu, więc mierzy go kolejka komunikatów z zegarem 1 ms, po odjęciu obsługi gniazda. Liczby WebKit są mniej dokładne.

## Budżety C.8 (Chromium, 2000 i 10 000 notatek)

| Czynność | p50 / p95 ms | Limit p95 | Stan zaakceptowany w N4 |
|---|---|---|---|
| Otwarcie z listy | 20,6 / 36,3 | 20 **przekroczone** | 22,7 / 60,2 |
| Przełączenie karty, ciepłe | 20,1 / 21,5 | 20 **przekroczone** | 23,2 / 58,7 |
| Przełączenie karty, zimne | 20,9 / 22,5 | 150 | |
| Filtr listy | 3,6 / 4,3 | 30 | |
| Wyszukiwanie słów | 9,6 / 18,8 | 20 | |
| Wyszukiwanie słów, 10 000 | 9,4 / 10,1 | 200 | |
| Zapis treści | 248 / 280 | 600 | |
| Znak na ekranie | 2,6 / 4,6 | 16 | |
| Pierwsze otwarcie aplikacji | 147 / 291 | 800, informacyjnie | |
| Pierwsze otwarcie, 10 000 | 380 / 387 | 800, informacyjnie | |
| Potwierdzenie zapisu przez serwer | 248 / 279 | 50, informacyjnie, **przekroczone** | |
| Czynności lokalne (Event Timing) | p95 56 | 64 | 56 |

- Oba przekroczone limity były przekroczone już w N4. Pogorszenia nie ma, ale limitu też nie. We wcześniejszych przebiegach p95 otwarcia wynosiło 27-54 ms, a przełączenia 22-55.
- Czynności lokalne są **niestabilne**: dwa przebiegi dały 56 ms, trzy wcześniejsze 72, czyli ponad limit 64. Kliknięcie folderu lub „Przypięte” zajmuje 18-29 ms skryptu (rysowanie wierszy listy i wymuszone układanie strony), „Wszystkie” 2-4 ms.
- Treści notatek nie ma w logach serwera ani w konsoli.

## Błędy produktu znalezione i naprawione

1. **Panel otwierał się w kółko.** Gdy zmiany rozsyłane w tle trafiły między części pierwszego przesłania kolekcji, Core uznawał to za lukę i resetował panel. Teraz wstrzymuje takie okno (do 4 MiB, najdłużej 10 s) i wysyła je po zakończeniu. Jest test regresji.
2. **Panel nie otwierał się przy dużych zbiorach.** 10 000 notatek zużywało ok. 868 mln jednostek paliwa, a z 2000 folderów przekraczało limit 1 mld. Podgląd notatki i drzewo folderów liczone są oszczędniej. Zestaw 10 005 notatek i 2000 folderów otwiera się za pierwszym razem.
3. **Zadanie cykliczne addonu padało przy 1000 folderów.** Ścieżki folderów liczone są teraz liniowo.
4. **Okno „Przenieś” wyczerpywało paliwo przy 500 folderach.** Zamiast listy wyboru jest lista z filtrem, która rysuje tylko widoczne wiersze.
5. **Moduł przeglądarkowy Notatek przekroczył limit rozmiaru** (847 KB przy 768) po zmianie z punktu 4. Usunięto zbędne dekodery i podwójnie linkowane enkodery w `tentaflow-sdk-spec`. Ma teraz 707 KB, a bajty na drucie się nie zmieniły.
6. **Safari gubiło kliknięcia.** Ponowne wpisanie tego samego tekstu podmieniało węzeł pod wskaźnikiem i WebKit nie wysyłał `click` (4 z 7 przebiegów przełączania kart). Tekst zapisywany jest tylko przy zmianie. Jest test regresji.
7. **Utrata połączenia nie odświeżała edytora**, więc nie pokazywał trybu tylko do odczytu. Jest test.
8. **Drzewo folderów przebudowywało się dwa razy na kliknięcie.** Niezmieniona wartość już tego nie powoduje.
9. **Wygląd:** przyciski usuwania mają kolor ostrzegawczy, przyciski okien są po prawej, zniknęła pusta stopka okna i podwójna ramka wyszukiwarki, etykiety grafu nie wychodzą poza płótno, wyniki wyszukiwania nie pokazują znaczników Markdown, a „Bez folderu” znika, gdy notatka jest już w korzeniu.

## Zmiany w specach

| Spec | Powód |
|---|---|
| `helpers/notes-workspace.js`, `notes-collab`, `notes-wikilinks-fts`, `notes-editor`, `addon-ordering`, `addon-local-ui`, `addon-workspace`, `sdk-showcase-components` | spec opisywał usunięte zachowanie |
| `notes-folders-trash` | produkt zmieniony celowo (nowe okno przenoszenia) |
| `addon-action-budget` | dodana reguła klatki. Ramka `leave` dokumentu liczona osobno i musi być dokładnie jedna. Progi bez zmian |
| `notes-client` (nowy, 6 testów, Chromium i WebKit) | scenariusz modułu klienta: okno, zapis, zerwane połączenie przy otwartym oknie, odmowa modułu, dwa testy dużych zbiorów |
| `playwright.config.js` | projekty dla powyższych |

Dwie osoby w jednej notatce sprawdza `notes-collab` w dwóch kontekstach przeglądarki, także w WebKit.

## Dokumentacja i porządki

Uzupełniono `ADDON_BINARY_PROTOCOL_v1.md`, `ADDON_UI_COMPONENT_CATALOG_v1.md`, `ADDON_HOST_FUNCTIONS.md` oraz w `CLAUDE.md` część „Addon UI channel” i wiersz `notes`. Zdania o `SCHEMA_VERSION` nie ruszano. Dopiski w katalogu przesunęły wiersze, na które powołuje się `limits.rs`, więc poprawiono tam 18 numerów. Poprawiono też nieaktualny komentarz w `e2e_smoke_cbor_test.rs`.

## Otwarte punkty z 19 grudnia

- W pomiarach z 19 grudnia przekroczono limity otwierania i przełączania kart w WebKit, obsługi `Hello` w WebKit, `Hello` dla 200 KB w obu przeglądarkach oraz dwa limity 20 ms w C.8. Wyniki czynności lokalnych były niestabilne. Nowsze wyniki i decyzję opisuje [odbiór z 21 grudnia](#odbiór-z-21-grudnia-2026).
- Lista folderów w prawym panelu wysyła wszystkie foldery przy każdej zmianie notatki (2000 folderów: 163 KB i 89 mln jednostek paliwa).
- Przy zaległościach rozsyłania każda paczka 32 notatek niesie całą kolekcję folderów (2000 folderów: 442 KB).
- Drobne w wyglądzie: bardzo długa etykieta grafu jest ucięta, tagi w wierszu metadanych zwijają się do „+2”, telefon pokazuje tytuł dwa razy.

## Do wiadomości właściciela

Tak działa projekt, to nie błędy:

- Do czasu połączenia z pokojem notatka jest tylko do odczytu. Nie ma pisania bez połączenia.
- Po nagłym zabiciu serwera niewysłany tekst jest odkładany osobno. Po zwykłym zatrzymaniu łączy się z notatką.

## Czego nie sprawdzono 19 grudnia

- Prawdziwych telefonów i prawdziwego Safari. WebKit pochodzi z Playwright, widok telefonu to tylko wąskie okno.
- Trybu Lockdown, WebKit bez JIT i aplikacji w tle.
- Budżetu czasu walidatora, walidacji strukturalnej `Batch` z W7 i limitów z W11.
- Jasnego motywu, bo panel ma tylko ciemny.

Zrzuty ekranu (21, z końcowej binarki) są w katalogu `w10-shots` obok briefu, poza repozytorium.
