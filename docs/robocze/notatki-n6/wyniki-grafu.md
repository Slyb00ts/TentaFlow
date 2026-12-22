# N6. Pomiar wspólnego komponentu RelationGraph

20 grudnia 2026 r. Trzy uruchomienia Chromium 149.0.7827.55 na Apple M1, macOS 27.2.1 arm64, ANGLE Metal, Playwright 1.61.1, Node 26.13.1. Rozmiar okna 1280 × 800, odświeżanie 60 Hz. [Surowe wyniki](webgl2.json) zawierają po dziewięć próbek dla każdej metryki, po trzy dla każdego rozmiaru grafu.

**Budżety grafu z [planu, sekcja 3](../../NOTATKI_PLAN.md#3-cele-i-budżety-mierzalne-sprawdzane-testami) spełniono na tym sprzęcie.** W najmniejszym wariancie celem jest 60 kl./s, przy 20 tys. węzłów co najmniej 30 kl./s. Dla 50 tys. węzłów sprawdzono także zapas przy górnym limicie danych. Pierwsze wyszukiwanie trwało najwyżej 11,3 ms przy limicie 30 ms. Przy zapamiętanym układzie pierwszy obraz pojawiał się w ciągu 128,7 ms przy limicie 200 ms.

## Czasy

Zakres od minimum do maksimum z trzech uruchomień. P95 jest liczone dla odstępów między klatkami osobno w każdym przebiegu. Czasy podano w milisekundach, poza kolumną kl./s.

| Węzły / krawędzie | kl./s | P95 klatki | Pierwszy obraz | Powrót do grafu | Wyszukanie | Filtr | Koniec symulacji |
|---|---:|---:|---:|---:|---:|---:|---:|
| 5 000 / 20 000 | 60 | 16,8–17,5 | 21,8–24,4 | 33,2–33,5 | 0,9–1,1 | 2,3–2,5 | 1 504–1 549 |
| 20 000 / 100 000 | 60 | 16,8–17,1 | 83,0–91,5 | 33,4–66,5 | 2,6–6,8 | 10,6–11,2 | 4 253–4 481 |
| 50 000 / 250 000 | 60 | 16,8–18,5 | 163,8–183,7 | 100,0–128,7 | 6,7–11,3 | 3,8–4,4 | 10 627–11 006 |

- [Skrypt](../../../tests/e2e/relation-graph-benchmark.mjs) ładuje rzeczywiste moduły SDK, tabelę normalizacji z WASM, workera, arkusz stylów i shadery. Graf syntetyczny ma powtarzalny rozkład połączeń, ziarno 501, grupy po 250 węzłów i 90% losowań w obrębie grupy.
- Pomiar zaczyna się przy przekazaniu gotowych obiektów JS do komponentu. Pierwszy obraz oznacza zgłoszenie rysowania w klatce przeglądarki. Worker nadal przelicza układ metodą Barnes-Huta, a użytkownik może już pracować na grafie. Ponowne otwarcie korzysta z pozycji oraz stabilnych kluczy w pamięci strony. Test odrzuca uruchomienie drugiego workera dla tego samego, ustabilizowanego zbioru.
- Pierwsze wyszukanie frazy `wdrozenie` uwzględnia m.in. etykiety z wyrazem „Wdrożenie”. Normalizacja liter odbywa się podczas budowania indeksu, a nowa etykieta jest normalizowana przy następnym wyszukiwaniu. Wcześniejszy pomiar pierwszego wyszukania dla 50 tys. węzłów wyniósł 29,0–32,4 ms. Filtr obejmuje dwa kroki od węzła i próg wagi 0,25. Oba czasy dotyczą lokalnej pracy JS do zaplanowania klatki.
- Pomiar kl./s obejmuje 120 następujących po sobie kroków zbliżania i oddalania po stabilizacji. Pomijane jest pierwszych pięć odstępów. Wyniki dotyczą sprzętowej akceleracji Metal. Renderowanie programowe, inny układ graficzny, rozdzielczość i obciążenie komputera mogą dać inne wyniki.
- Osobno pozostają czas przygotowania widoku w Core, przesłanie i dekodowanie CBOR, wyszukiwanie hybrydowe oraz czas do fizycznego wyświetlenia obrazu na ekranie. Czasy komponentu nie dowodzą spełnienia budżetów całej aplikacji.

## Co się zmienia przy edycji

Zmierzono bajty przekazane przez JS do WebGL2 w wywołaniach `texSubImage2D`, `bufferData` i `bufferSubData`. To pomiar wejścia do API. Nie obejmuje wewnętrznych kopii sterownika, uniformów kamery, warstwy etykiet Canvas 2D ani ruchu WebSocket.

| Operacja | 5 tys. węzłów | 20 tys. | 50 tys. | Wywołania rysowania instancyjnego |
|---|---:|---:|---:|---:|
| Otwarcie z zapamiętanymi pozycjami | 326 560 B | 1 562 912 B | 3 902 288 B | 2 |
| Wyszukanie albo zaznaczenie | 5 120 B | 20 224 B | 50 176 B | 2 |
| Filtr widoczności | 25 120 B | 120 224 B | 300 176 B | 2 |
| Zbliżenie albo oddalenie | 0 B | 0 B | 0 B | 2 na klatkę |
| Zmiana tytułu i czasu zapisu | 0 B | 0 B | 0 B | 0 |
| Zmiana wagi jednego połączenia | 4 B | 4 B | 4 B | 2 |

- Dla N węzłów tekstury mają T = 256 × ⌈N / 256⌉ pól. Na pole przypada 8 bajtów pozycji, 4 bajty koloru i promienia oraz 1 bajt flag. Krawędź zajmuje 12 bajtów danych instancji i 1 bajt maski. Pełne załadowanie wymaga 13 × (T + liczba krawędzi) bajtów. Wyszukanie lub zaznaczenie odświeża flagi węzłów, filtr również maskę połączeń. Aktualizacja kamery pozostawia te bufory bez zmian.
- W ustabilizowanym grafie, z otwartymi filtrami i polem wyboru z fokusem, zmieniono tytuł wybranego węzła oraz czas zapisu o sekundę w obrębie tej samej doby. Obsługa zmiany zajęła do 0,4 ms. `MutationObserver` za każdym razem zarejestrował dokładnie jedną zmianę `characterData` w tym samym węźle tekstowym. Test sprawdza tożsamość modelu i płótna, zachowanie fokusu, brak nowego workera oraz brak rysowania geometrii WebGL2. Etykiety mają oddzielną warstwę 2D.
- Zmiana wagi pojedynczej krawędzi zapisuje jedno 32-bitowe słowo. Przekroczenie aktywnego progu wymaga również zmiany maski. Przy zmianie wielu wag renderer łączy przesłania. Dodanie lub usunięcie węzła czy krawędzi wciąż wymaga przeliczenia indeksu sąsiedztwa i utworzenia buforów geometrii. Komponent zachowuje płótno, wybór i pozycje pozostałych węzłów.
- Po stronie transportu [Core](../../../tentaflow-core/src/addon/knowledge/graph.rs) porównuje wynik po kontroli dostępu z poprzednim stanem tego samego uchwytu. Wysyła zmienione węzły z ich etykietami, zmienione krawędzie oraz identyfikatory usuniętych elementów. [Klient](../../../tentaflow-core/www/js/lib/knowledge/view-client.js) przyjmuje całą zmianę po ostatniej stronie. Wielkość tej wiadomości zależy od metadanych i kodowania CBOR.

Ponowny pomiar po rozszerzeniu `setGraph` objął wszystkie trzy rozmiary. Przy aktywnej osi czasu dostarczenie jeszcze raz wszystkich węzłów i krawędzi z nowszym czasem zapisu jednego węzła w tym samym dniu dało zero zmian DOM, zero bajtów przekazanych do GPU i zero wywołań rysowania WebGL2. Komponent zachował maskę widoczności, układ i fokus. Ustawienie daty o milisekundę przed początkiem zakresu ukryło ten węzeł.

## Odświeżanie po kontroli dostępu

[Subskrypcja Core](../../../tentaflow-core/src/addon/knowledge/view.rs) sprawdza uprawnienia po zmianie członkostwa oraz co trzy sekundy podczas bezczynności. Ponowne odczytanie zbioru dokumentów następuje po zmianie źródła lub uprawnień, a przy włączonych projektach również co minutę. Odstęp jednej sekundy dotyczy oczekiwania na gotowość źródeł i kontroli trwającej odpowiedzi. Każdy uchwyt ma własny stan. Zmiana wspólnego magazynu budzi również widoki innych odbiorców, którzy mogą niczego nowego nie zobaczyć.

[Katalog projektów](../../../tentaflow-core/src/project_studio/repository.rs) zaczyna od członkostw i własnych projektów głównych użytkownika. Rekurencyjne zapytanie SQL dodaje potomków, a następnie `project_access_on` sprawdza każdy projekt w tej samej transakcji. Uwzględnia m.in. wygaśnięcie członkostwa, prywatne podprojekty i dostęp do modułu wiedzy.

Panel SDK może obserwować `PROJECT_ACCESS_REVISION`. [Core](../../../tentaflow-core/src/addon/knowledge/directory.rs) porównuje katalog po zmianie członkostwa i co 10 sekund na wypadek wygaśnięcia uprawnień. Gdy uwzględnione projekty, ich nazwy i statusy pozostają takie same, panel nie dostaje wiadomości. W przeciwnym razie dostaje pojedynczą zmianę znacznika. Klient Notatek zamyka nieaktualny szkic udostępnienia, usuwa wybór projektu z wyszukiwania i ponownie pobiera metadane aktywnej notatki. Odrzuca też odpowiedzi rozpoczęte przed zmianą uprawnień.

[Czytnik](../../../tentaflow-core/src/addon/knowledge/reader.rs) ponownie sprawdza bieżące uprawnienia do dokumentów. Dopiero wtedy [graf](../../../tentaflow-core/src/addon/knowledge/graph.rs) porównuje dostępne dane, osobno dla struktury i etykiet. Jeśli zmiany dotyczą wyłącznie treści bez wpływu na graf, pomija zapytania do tabel fragmentów i faktów, budowę sieci oraz transmisję stron. Widoczna zmiana etykiety, np. przeniesienie do innego folderu lub nowy dzień UTC, zachowuje połączenia. Wycofanie dostępu do dokumentu lub zmiana jego opublikowanej ekstrakcji unieważnia strukturę. Zmiana stanu indeksowania może wymagać osobnej ramki statusu.

## Pomiar SQL

[Skrypt](pomiar-sql.py) pobiera schemat i zapytania z aktualnych plików Rust. Tworzy tymczasową bazę SQLite z 20 000 dokumentów w dwóch klasach dostępu. Każdy dokument ma jeden fragment, własną encję i fakt łączący ją ze wspólną encją. Pola wektorów zawierają po 2048 bajtów, co odpowiada 512 liczbom `f32`. Jedna widoczna pozycja ma gotowy wektor i starszą, już niedostępną ekstrakcję. Skrypt sprawdza liczby zwracanych wierszy, pisownię wspólnej nazwy, ograniczenie klasy dostępu oraz odcięcie niewidocznych krawędzi synonimów.

Mediany z trzech powtórzeń w ms na Apple M1, Python 3.9.6 i SQLite 3.54.0. Każde powtórzenie otwiera osobne połączenie tylko do odczytu. W krótkiej próbie tekst zawiera pojedyncze zdanie, w długiej ma dodatkowo 3840 bajtów. Czas obejmuje wykonanie zapytania i pobranie wszystkich wyników do Pythona.

| Widoczne z 20 000 | Fragment | Widoki tymczasowe | Fakty | Fragmenty | Wzmianki | Pary faktów | Synonimy | Etykiety | Ograniczenie klasy |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 10 | krótki | 0,45 | 0,50 | 0,05 | 0,04 | 0,17 | 0,08 | 0,18 | 0,04 |
| 10 000 | krótki | 8,46 | 214,41 | 67,30 | 12,47 | 68,75 | 13,08 | 112,13 | 2,75 |
| 10 | długi | 0,44 | 0,60 | 0,05 | 0,04 | 0,17 | 0,08 | 0,21 | 0,04 |
| 10 000 | długi | 8,33 | 322,29 | 71,51 | 12,27 | 64,16 | 13,05 | 150,74 | 2,77 |

Lista widocznych identyfikatorów jest w tym pomiarze podana bezpośrednio. Poza zakresem są sprawdzanie uprawnień w WASM, dekodowanie wektorów, wyszukiwanie, odpowiedź modelu, składanie sieci w Rust, przesyłanie stron i rysowanie. [Test różnicowy Core](../../../tentaflow-core/src/addon/knowledge/reader/tests.rs) osobno porównuje bazę wspólną i fizycznie odseparowane bazy dwóch czytelników.

## Powtórzenie

Pomiar SQL wymaga Pythona z obsługą SQLite, FTS5 i JSON. Test różnicowy korzysta z kompilacji biblioteki Core.

```sh
python3 docs/robocze/notatki-n6/pomiar-sql.py
./scripts/build.sh test -p tentaflow-core --lib -- scoped_graph_matches_a_database_containing_only_the_readers_documents
./scripts/build.sh test -p tentaflow-core --lib -- function_catalogue_and_membership_mutations_change_real_access
./scripts/build.sh test -p tentaflow-addon-notes --lib -- migration_tests::every_write_statement_respects_the_local_table_split db::sharing::tests
```

Wymagane są zależności Playwright w `tests/e2e`, jego Chromium oraz wygenerowane zasoby `protocol-wasm` w `tentaflow-core/www`. W katalogu głównym repozytorium polecenie uruchamia wszystkie trzy rozmiary. Opcjonalne argumenty liczbowe ograniczają próbę, np. do 5000.

```sh
node tests/e2e/relation-graph-benchmark.mjs
```

Skrypt podaje wersję przeglądarki i renderer. Sprawdza też obraz z GPU po zmianie maski i przeciągnięciu, sterowanie klawiaturą przy ograniczonym ruchu oraz odtworzenie kontekstu po wymuszonej utracie WebGL2. Podczas utraty kontekstu na ekranie 335 × 322 px musi zostać miejsce na co najmniej jeden wiersz listy przy wybranym węźle i aktywnej ścieżce.

Poniższe projekty E2E wymagają aktualnego binarium zawierającego zasoby i addony. Uruchamiają własne instancje aplikacji. Ich wyniki są osobne od pomiarów silnika powyżej.

```sh
cd tests/e2e
npx playwright test --workers=1 --project=notes-graph --project=notes-project --project=notes-sharing --project=sdk-showcase-components --project=addon-ordering
```

- `notes-graph` obejmuje wiki-link, tag, lokalny graf, zmianę głębokości, przejście między szerokością 390 i 1440 px, brak wysyłania ramek UI i wiedzy podczas lokalnych interakcji, nawigację, filtrowanie i źródła odpowiedzi bez modelu.
- `notes-project` obejmuje filtr projektu, przejście z grafu do Studio oraz cofnięcie członkostwa przy zachowanym osobnym prawie odczytu notatki. Sprawdza jednocześnie usunięcie projektu z otwartego grafu bez wymiany płótna, zamknięcie okna przypisania we własnej notatce użytkownika i wycofanie dostępu w Studio.
- `notes-sharing` obejmuje konkurencyjne zapisy uprawnień folderu, powiadomienia, kopiowanie odsyłacza oraz zmiany dziedziczonych praw przy przenoszeniu notatek. Kontrola wersji uprawnień działa w lokalnym wyzwalaczu SQL, a do replikacji trafiają zmiany poszczególnych uprawnień.
- `sdk-showcase-components` sprawdza udostępniony innym addonom komponent i warstwę mostów do projektów. `addon-ordering` obejmuje zmianę widoku podczas strumieniowania odpowiedzi.
